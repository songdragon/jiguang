//! Derive one result from complete registered clauses and a typed call.
//! The parser never sees the implementation, mutation or proposed expectation.
mod parse;
mod premises;
use premises::{PartialRule, Premise};
mod roles;
use super::*;
use serde_json::Value;

#[derive(Debug, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Family {
    Bytes,
    Necessary,
    Branch,
    Reviewed,
}

impl Family {
    // A grammar change requires new independent evaluation and policy version.
    fn released(self) -> bool {
        const RELEASED: &[Family] = &[];
        // Only the library test target runs the full candidate policy.
        // No runtime switch, debug CLI feature or untrusted project can enable it.
        // Reviewed rules also require all applicable explicit confirmations.
        matches!(self, Self::Reviewed) || cfg!(test) || RELEASED.contains(&self)
    }
}

#[derive(Debug, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Direction {
    Necessary,
    Sufficient,
    Both,
}

impl Direction {
    // The result is forced only if exactly one truth value satisfies
    // the implication(s). In particular, "only if" cannot prove success.
    fn consequence(self, predicate: bool) -> Option<Value> {
        match (self, predicate) {
            (Self::Necessary, true) | (Self::Sufficient, false) => None,
            _ => Some(Value::Bool(predicate)),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum Meaning {
    RequiresReview(PartialRule),
    Bytes {
        limit: u64,
        inclusive: bool,
        direction: Direction,
    },
    Condition {
        flag: usize,
        stock: Option<(usize, usize)>,
        direction: Direction,
    },
    Adjustment {
        base: usize,
        change: usize,
        flag: usize,
        subtract_when_true: bool,
    },
}

impl Meaning {
    fn family(&self) -> Family {
        match self {
            Self::RequiresReview(_) => Family::Reviewed,
            Self::Bytes { .. } => Family::Bytes,
            Self::Condition { .. } => Family::Necessary,
            Self::Adjustment { .. } => Family::Branch,
        }
    }

    fn evaluate(&self, args: &[Value], output: &str) -> Option<(Value, String)> {
        match *self {
            Self::RequiresReview(ref rule) => rule.evaluate(args, output),
            Self::Bytes {
                limit,
                inclusive,
                direction,
            } => {
                let size = u64::try_from(args.first()?.as_str()?.len()).ok()?;
                let valid = if inclusive {
                    size <= limit
                } else {
                    size < limit
                };
                let op = if inclusive { "<=" } else { "<" };
                Some((
                    direction.consequence(valid)?,
                    format!("UTF-8 byte count {size} {op} {limit} is {valid}"),
                ))
            }
            Self::Condition {
                flag,
                stock,
                direction,
            } => {
                let signed = args.get(flag)?.as_bool()?;
                let predicate = match stock {
                    Some((s, r)) => {
                        signed && binding::integer(args.get(s)?)? >= binding::integer(args.get(r)?)?
                    }
                    None => signed,
                };
                Some((
                    direction.consequence(predicate)?,
                    format!(
                        "args[{flag}]={signed}, required condition={predicate}, direction={direction:?}"
                    ),
                ))
            }
            Self::Adjustment {
                base,
                change,
                flag,
                subtract_when_true,
            } => {
                let x = binding::integer(args.get(base)?)?;
                let y = binding::integer(args.get(change)?)?;
                let subtract = args.get(flag)?.as_bool()? == subtract_when_true;
                let (op, total) = if subtract {
                    ("-", x.checked_sub(y)?)
                } else {
                    ("+", x.checked_add(y)?)
                };
                let value = Value::from(i64::try_from(total).ok()?);
                binding::fits(output, &value)
                    .then(|| (value, format!("{x} {op} {y} = {total} ({output})")))
            }
        }
    }
}

#[derive(Debug, Serialize, Default)]
pub(super) struct Interpretation {
    pub policy: &'static str,
    pub id: String,
    pub registration_current: bool,
    pub released: bool,
    pub revoked: bool,
    pub sources: Vec<String>,
    pub unresolved: Vec<&'static str>,
    pub premises: Vec<Premise>,
    rule: Option<Meaning>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub(super) struct Derivation {
    pub interpretation: String,
    pub arguments_sha256: String,
    pub value: Option<Value>,
    pub explanation: String,
    pub active: bool,
    pub missing: Vec<String>,
    pub reviewed: Vec<String>,
}

impl Interpretation {
    pub fn read(
        b: &Behavior,
        entry: Option<&Entry>,
        facts: &[Fact],
        current: bool,
        confirmed: &BTreeSet<String>,
        external: bool,
    ) -> Result<Self, String> {
        let mut reading = Self {
            policy: crate::LANGUAGE_POLICY,
            registration_current: current,
            ..Self::default()
        };
        let Some(entry) = entry else {
            reading
                .unresolved
                .push("Unresolved entry or fixture ownership; see related_tests.");
            return Ok(reading);
        };
        // A revocation follows the clause across re-registration and across
        // different sites of the same entry. It never confers a grant.
        reading.id = sha256(
            &serde_json::to_vec(&(
                "clause",
                &b.id,
                &entry.file,
                &entry.symbol,
                &entry.signature,
                &b.requirement,
                &b.decision,
            ))
            .map_err(err)?,
        );
        reading.revoked = confirmed.contains(&reading.stop_key());
        reading.sources = facts
            .iter()
            .filter(|f| matches!(f.source.as_str(), "requirement" | "decision"))
            .map(|f| f.id.clone())
            .collect();
        if external {
            reading
                .unresolved
                .push("Referenced material may qualify this rule. Review its scope.");
        }
        if !parse::background(&b.decision) {
            reading
                .unresolved
                .push("Decision contains additional terms or unclassified context.");
        }
        match parse::meaning(&b.requirement, entry) {
            Ok(rule) => {
                if let Meaning::RequiresReview(partial) = &rule
                    && reading.unresolved.is_empty()
                {
                    reading.premises =
                        partial.questions(&reading.id, &reading.sources, confirmed)?;
                }
                reading.released = rule.family().released();
                reading.rule = Some(rule);
            }
            Err(gaps) => reading.unresolved.extend(gaps),
        }
        Ok(reading)
    }

    pub fn stop_key(&self) -> String {
        format!("revoked:{}", self.id)
    }
    pub fn can_identify(&self, id: &str) -> bool {
        self.available() && self.id == id
    }

    fn available(&self) -> bool {
        self.rule.is_some() && self.unresolved.is_empty()
    }

    pub fn confirmable(&self, id: &str) -> bool {
        self.available()
            && self.registration_current
            && !self.revoked
            && self.premises.iter().any(|p| p.id == id && !p.confirmed)
    }

    fn required(&self, args: &[Value], confirmed: bool) -> Vec<String> {
        self.premises
            .iter()
            .filter(|p| p.confirmed == confirmed && p.relevant(args))
            .map(|p| p.id.clone())
            .collect()
    }

    pub fn derive(&self, entry: &Entry, args: &[Value]) -> Option<Derivation> {
        let rule = self.rule.as_ref()?;
        let active = self.released && self.registration_current && !self.revoked;
        let missing = if entry.accepts_input(args) {
            self.required(args, false)
        } else {
            vec![]
        };
        let (value, explanation) = if !self.unresolved.is_empty() {
            (None, "Incomplete context; no independent outcome.".into())
        } else if !entry.accepts_input(args) {
            (None, "Call outside the bound parameter types.".into())
        } else if !missing.is_empty() {
            (
                None,
                "Review the applicable premises before deriving a result.".into(),
            )
        } else if let Some((value, reason)) = rule.evaluate(args, &entry.result) {
            (Some(value), reason)
        } else {
            (
                None,
                "No unique representable result follows from the clause.".into(),
            )
        };
        Some(Derivation {
            interpretation: self.id.clone(),
            arguments_sha256: sha256(&serde_json::to_vec(args).ok()?),
            active: active && value.is_some(),
            missing,
            reviewed: self.required(args, true),
            value,
            explanation,
        })
    }
}
