//! Scores only determine presentation order. Only call paths and endpoint matches
//! are structural links. Similar vocabulary is always labelled as a candidate.
use super::*;
#[derive(Default)]
pub(super) struct Reason {
    pub score: usize,
    pub evidence: Vec<String>,
    pub linked: bool,
    pub runtime: Option<coverage::Link>,
}
impl Reason {
    pub fn relevant(&self) -> bool {
        self.score > 0 || self.runtime.is_some()
    }

    // Prefer actual runtime contact; broken ties within a single test only
    // choose which measured symbol to display. Counts never certify coverage.
    pub fn priority(&self) -> (bool, bool, bool, usize, usize) {
        (
            self.runtime.is_some(),
            self.runtime.as_ref().is_some_and(coverage::Link::survived),
            self.runtime
                .as_ref()
                .is_some_and(|r| r.implementation_changed),
            self.score,
            self.runtime.as_ref().map_or(0, |r| r.measured_hit_lines),
        )
    }
}
pub(super) fn reason(
    s: &Symbol,
    t: &Test<'_>,
    via: Option<&String>,
    endpoints: &BTreeSet<&str>,
) -> Reason {
    let mut score = 0;
    let mut reasons = vec![];
    let a = &s.signals;
    let b = &t.symbol.signals;
    if let Some(chain) = via {
        score += if chain.contains('←') { 55 } else { 85 };
        reasons.push(format!("Calls {chain}"));
    }
    if let Some(endpoint) = b.requests.iter().find(|r| endpoints.contains(r.as_str())) {
        score += 100;
        reasons.push(format!("HTTP {endpoint}"));
        if s.uses.contains("is_absolute") && b.relative_input {
            score += 40;
            reasons.push("Relative input challenges the absolute-path guard".into());
        }
    }
    let linked = score != 0;
    score += structural_support(a, b, &mut reasons);
    let score = language_support(s, t, score, &mut reasons);
    Reason {
        score,
        evidence: reasons,
        linked,
        runtime: None,
    }
}

fn structural_support(
    a: &crate::knowledge::rust::Signals,
    b: &crate::knowledge::rust::Signals,
    reasons: &mut Vec<String>,
) -> usize {
    let mut score = 0;
    let common: Vec<_> = a
        .fields
        .intersection(&b.fields)
        .filter(|n| n.len() > 4)
        .take(5)
        .cloned()
        .collect();
    let flags: Vec<_> = a.flags.intersection(&b.flags).cloned().collect();
    let literals = a.literals.intersection(&b.literals).take(4).count();
    if !flags.is_empty() {
        score += flags.len().min(3) * 22;
        reasons.push(format!("CLI {}", flags.join(", ")));
    }
    if common.len() >= 2 {
        score += common.len() * 6;
        reasons.push(format!("Shared fields {}", common.join(", ")));
    }
    if literals >= 2 {
        score += literals * 6;
        reasons.push(format!("{literals} matching inputs or outputs"));
    }
    score
}

fn language_support(
    s: &Symbol,
    t: &Test<'_>,
    mut score: usize,
    reasons: &mut Vec<String>,
) -> usize {
    let a = &s.signals;
    let b = &t.symbol.signals;
    let terms: Vec<_> = b.words.iter().filter(|w| a.words.contains(*w)).collect();
    if terms.len() >= 3
        && t.target.kind == "test"
        && t.symbol.uses.contains("status")
        && t.symbol.uses.contains("code")
    {
        let outcomes: Vec<_> = a
            .outcomes
            .intersection(&b.outcomes)
            .filter(|w| !matches!(w.as_str(), "some" | "none" | "self" | "default" | "new"))
            .take(3)
            .collect();
        if !outcomes.is_empty() {
            reasons.push(format!(
                "External result names: {}",
                outcomes.into_iter().cloned().collect::<Vec<_>>().join(", ")
            ));
            reasons.push("Checks a process exit code".into());
            score += 38;
        }
    }
    if terms.len() >= 3 || (score > 0 && !terms.is_empty()) {
        let specificity = terms.len() * 30 / b.words.len().max(1);
        score += terms.len().min(5) * 7 + specificity;
        reasons.push(format!(
            "Shared terms: {}",
            terms
                .into_iter()
                .take(5)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    score
}
