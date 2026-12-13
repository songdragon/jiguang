//! Partial clauses cannot authorize a result. Review separate, reusable
//! propositions, each bound to the exact registration and typed entry.
use super::*;

#[derive(Debug, Serialize)]
pub(in super::super) struct Premise {
    pub id: String,
    pub statement: String,
    pub confirmed: bool,
    only_when_zero: Option<usize>,
}

impl Premise {
    pub(super) fn relevant(&self, args: &[Value]) -> bool {
        self.only_when_zero
            .is_none_or(|i| args.get(i).and_then(Value::as_u64) == Some(0))
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum PartialRule {
    Threshold {
        amount: usize,
        discount: usize,
        minimum: u64,
    },
    Points {
        tier: usize,
        count: usize,
        level: u64,
    },
}

fn unsigned(t: &str) -> bool {
    matches!(t, "u8" | "u16" | "u32" | "u64")
}

impl PartialRule {
    pub(super) fn parse(s: &str, e: &Entry) -> Option<Self> {
        if !e.parameters.iter().all(|(_, t)| unsigned(t)) {
            return None;
        }
        let name = roles::leaf(e);
        if e.result == "bool" && matches!(name, "free_delivery" | "free_shipping" | "ships_free") {
            let threshold = s
                .strip_prefix("free delivery starts at an order total of ")?
                .strip_suffix(
                    " cents after a discount. a discount cannot take the total below zero",
                )?;
            return Some(Self::Threshold {
                amount: roles::slot(e, &["goods", "subtotal", "amount", "order_total"])?,
                discount: roles::slot(e, &["discount", "rebate"])?,
                minimum: parse::number(threshold)?,
            });
        }
        if !unsigned(&e.result) || !matches!(name, "points" | "credits" | "reward_points") {
            return None;
        }
        let tier = roles::slot(e, &["tier", "level"])?;
        let level = parse::number(s.strip_prefix("a returning tier-")?.strip_suffix(
            " customer receives a point for each purchase. all other tiers receive none",
        )?)?;
        binding::fits(&e.parameters[tier].1, &Value::from(level)).then_some(())?;
        Some(Self::Points {
            tier,
            level,
            count: roles::slot(e, &["purchases", "purchase_count"])?,
        })
    }

    pub(super) fn questions(
        &self,
        clause: &str,
        scope: &[String],
        confirmed: &BTreeSet<String>,
    ) -> Result<Vec<Premise>, String> {
        let statements = match *self {
            Self::Threshold {
                amount,
                discount,
                minimum,
            } => vec![
                (
                    format!(
                        "args[{amount}] and args[{discount}] are amounts in cents. A nonzero discount subtracts its face value. Free delivery iff max(0, amount - discount) >= {minimum} cents."
                    ),
                    None,
                ),
                (
                    format!(
                        "A zero discount in args[{discount}] is valid and leaves the amount unchanged."
                    ),
                    Some(discount),
                ),
            ],
            Self::Points { tier, count, level } => vec![(
                format!(
                    "This entry accepts returning customers only. args[{tier}] is the tier and args[{count}] the purchase count. Return one point per purchase at tier {level}, zero for other tiers."
                ),
                None,
            )],
        };
        statements
            .into_iter()
            .map(|(statement, only_when_zero)| {
                let id = sha256(
                    &serde_json::to_vec(&(
                        "premise",
                        crate::LANGUAGE_POLICY,
                        clause,
                        scope,
                        &statement,
                    ))
                    .map_err(err)?,
                );
                Ok(Premise {
                    confirmed: confirmed.contains(&id),
                    id,
                    statement,
                    only_when_zero,
                })
            })
            .collect()
    }

    pub(super) fn evaluate(&self, args: &[Value], output: &str) -> Option<(Value, String)> {
        let num = |i: usize| args.get(i)?.as_u64();
        match *self {
            Self::Threshold {
                amount,
                discount,
                minimum,
            } => {
                let (x, y) = (num(amount)?, num(discount)?);
                let total = x.saturating_sub(y);
                Some((
                    Value::Bool(total >= minimum),
                    format!("max(0, {x} - {y}) = {total} cents, threshold {minimum} cents"),
                ))
            }
            Self::Points { tier, count, level } => {
                let t = num(tier)?;
                let points = Value::from(if t == level { num(count)? } else { 0 });
                binding::fits(output,&points).then(||(points,format!("Returning customer, tier {t}. One point per purchase at tier {level} only.")))
            }
        }
    }
}
