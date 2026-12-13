//! Local, independently sourced evidence about one registered test entry.
//! The model supplies data only. Neither coverage nor a kill grants a write.
mod binding;
mod language;
mod proof;
mod rules;
use super::*;
use binding::Entry;
use replay::{Insertion, Template};
use rules::{Authority, Fact, Rule};
use serde_json::{Value, json};

#[derive(Debug, Serialize)]
pub(super) struct Contract {
    entry: Option<Entry>,
    facts: Vec<Fact>,
    interpretation: language::Interpretation,
    proof: Option<proof::Proof>,
    related_tests: Vec<String>,
    missing_references: Vec<String>,
    callers: Vec<String>,
    pub survivors: usize,
    #[serde(skip)]
    confirmed: BTreeSet<String>,
    #[serde(skip)]
    dependencies: BTreeMap<String, String>,
}

fn confirmation_path(project: &Project) -> PathBuf {
    project.workspace.state.join("contracts-v1.json")
}

fn confirmations(project: &Project) -> Result<BTreeSet<String>, String> {
    let path = confirmation_path(project);
    if !path.try_exists().map_err(err)? {
        return Ok(BTreeSet::new());
    }
    serde_json::from_reader(fs::File::open(path).map_err(err)?).map_err(err)
}

fn source(ws: &Workspace, index: &Knowledge, file: &str) -> Result<String, String> {
    let text = ws.project_text(Path::new(file))?;
    if index
        .files
        .get(file)
        .is_none_or(|f| f.digest != sha256(text.as_bytes()))
    {
        return Err(format!("Contract source changed: {file}"));
    }
    Ok(text)
}

fn references(b: &Behavior, index: &Knowledge, site: &Site) -> BTreeMap<String, String> {
    let symbol = site.symbol.rsplit("::").next().unwrap_or_default();
    index
        .files
        .iter()
        .filter(|(path, _)| path.ends_with(".md"))
        .filter(|(path, facts)| {
            b.references.iter().any(|r| Path::new(path).starts_with(r))
                || facts.sections.iter().any(|s| s.mentions.contains(symbol))
        })
        .map(|(path, facts)| (path.clone(), facts.digest.clone()))
        .collect()
}

// Outer guards are prompts for inspection, never universal input rules.
fn callers(index: &Knowledge, site: &Site) -> Vec<String> {
    let leaf = site.symbol.rsplit("::").next().unwrap_or_default();
    index
        .files
        .iter()
        .flat_map(|(path, f)| {
            f.symbols
                .iter()
                .filter(move |s| {
                    matches!(s.kind.as_str(), "function" | "method") && s.uses.contains(leaf)
                })
                .map(move |s| format!("{}:{}#{}", path, s.line, s.qualified))
        })
        .take(12)
        .collect()
}

fn related(index: &Knowledge, obs: &Observation, site: &Site) -> Vec<String> {
    let leaf = site.symbol.rsplit("::").next().unwrap_or_default();
    let nearby = obs.check.name.rsplit_once("::").map_or("", |(p, _)| p);
    let mut hits = index
        .tests()
        .into_iter()
        .filter(|t| t.name != obs.check.name)
        .filter(|t| {
            t.symbol.uses.contains(leaf) || (t.file == obs.check.file && t.name.starts_with(nearby))
        })
        .map(|t| {
            (
                !t.symbol.uses.contains(leaf),
                format!("{}#{}", t.file, t.name),
            )
        })
        .collect::<Vec<_>>();
    hits.sort();
    hits.into_iter().take(8).map(|(_, name)| name).collect()
}

impl Contract {
    pub fn discover(
        project: &Project,
        b: &Behavior,
        index: &Knowledge,
        obs: &Observation,
        site: &Site,
        template: &Template,
        work: &WorkControl,
    ) -> Result<Self, String> {
        let ws = &project.workspace;
        let tree = syn::parse_file(&source(ws, index, &site.path)?).map_err(err)?;
        let test = syn::parse_file(&source(ws, index, &obs.check.file)?).map_err(err)?;
        let entry = binding::resolve(index, obs, site, template, &tree, &test);
        let confirmed = confirmations(project)?;
        let dependencies = references(b, index, site);
        let scope = sha256(
            &serde_json::to_vec(&(
                "rules-v1",
                project.revision,
                b,
                &obs.check.file,
                entry
                    .as_ref()
                    .map(|e| (&e.file, &e.symbol, &e.signature, &e.calls)),
            ))
            .map_err(err)?,
        );
        let mut scan = rules::Scanner {
            scope: &scope,
            entry: entry.as_ref(),
            confirmed: &confirmed,
            facts: vec![],
        };
        scan.scan("requirement", &b.requirement, true)?;
        scan.scan("decision", &b.decision, true)?;
        for file in dependencies.keys() {
            work.check()?;
            scan.scan(file, &source(ws, index, file)?, false)?;
        }
        let facts = scan.facts;
        let missing_references: Vec<_> = b
            .references
            .iter()
            .filter(|r| !index.paths.iter().any(|p| Path::new(p).starts_with(r)))
            .cloned()
            .collect();
        let interpretation = language::Interpretation::read(
            b,
            entry.as_ref(),
            &facts,
            project.store.language_enabled(project.revision)?,
            &confirmed,
            !b.references.is_empty() || !dependencies.is_empty() || !b.depends_on.is_empty(),
        )?;
        let proof = entry
            .as_ref()
            .filter(|_| missing_references.is_empty())
            .and_then(|e| proof::analyze(e, binding::item(&tree, e)?, site, &facts));
        let survivors = Record::load(project, obs)?
            .trials
            .values()
            .filter(|t| {
                t.path == site.path && t.symbol == site.symbol && t.verdict == Verdict::Survived
            })
            .count();
        Ok(Self {
            entry,
            facts,
            interpretation,
            proof,
            related_tests: related(index, obs, site),
            missing_references,
            callers: callers(index, site),
            survivors,
            confirmed,
            dependencies,
        })
    }

    pub fn current(&self, project: &Project) -> Result<(), String> {
        if self.interpretation.registration_current
            != project.store.language_enabled(project.revision)?
        {
            return Err("Contract interpretation policy changed.".into());
        }
        if self.confirmed != confirmations(project)? {
            return Err("Local contract confirmations changed.".into());
        }
        for (path, digest) in &self.dependencies {
            if sha256(project.workspace.project_text(Path::new(path))?.as_bytes()) != *digest {
                return Err("Contract evidence changed. Refresh before applying.".into());
            }
        }
        Ok(())
    }

    pub fn change(&self, project: &Project, id: &str, confirm: bool) -> Result<(), String> {
        self.current(project)?;
        let mut ids = self.confirmed.clone();
        let direct = self.interpretation.can_identify(id);
        let fact = self.facts.iter().find(|f| f.id == id);
        let key = self.interpretation.stop_key();
        if confirm {
            if direct && self.interpretation.revoked {
                ids.remove(&key);
            } else if self.interpretation.confirmable(id)
                || fact.is_some_and(|f| f.authority == Authority::Candidate)
            {
                ids.insert(id.to_owned());
            } else {
                return Err("Choose a current, unconfirmed interpretation.".into());
            }
        } else if direct {
            ids.insert(key);
        } else if !id.starts_with("revoked:") && ids.remove(id) {
            if self.interpretation.sources.iter().any(|s| s == id) {
                ids.insert(key);
            }
        } else {
            return Err("Unknown confirmation.".into());
        }
        atomic_json(confirmation_path(project), &ids)
    }

    pub fn equivalent(&self) -> bool {
        self.proof.as_ref().is_some_and(|p| p.equivalent)
    }

    // Only project interpretations of already-disclosed registration fields.
    // No private notes, raw referenced documents or confirmation tokens.
    pub fn prompt(&self) -> Value {
        let rules = self
            .facts
            .iter()
            .filter(|f| {
                matches!(f.source.as_str(), "requirement" | "decision") && f.rule != Rule::Hint
            })
            .map(|f| json!({"rule":f.rule,"confirmed":f.trusted()}))
            .collect::<Vec<_>>();
        json!({"rules":rules,"differences":self.proof.as_ref().map(|p|&p.differences)})
    }
}

#[derive(Clone, Copy, Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Decision {
    Invalid,
    Abstained,
    Equivalent,
    Rejected,
    Suggestion,
    Supported,
    Survived,
    Inconclusive,
    PossibleDefect,
    Eligible,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub(super) struct Assessment {
    derivation: Option<language::Derivation>,
    pub decision: Decision,
    input: &'static str,
    expected: &'static str,
    scope: &'static str,
    pub reason: &'static str,
    evidence: Vec<String>,
    insertion_sha256: String,
    pub probe: bool,
}

impl Assessment {
    fn status(mut self, decision: Decision, reason: &'static str, probe: bool) -> Self {
        self.decision = decision;
        self.reason = reason;
        self.probe = probe;
        self
    }

    fn unsupported(self, reason: &'static str) -> Self {
        self.status(Decision::Suggestion, reason, false)
    }
}

impl Contract {
    pub fn assess(&self, insert: &Insertion) -> Assessment {
        let case = &insert.case;
        let mut a = Assessment {
            derivation: None,
            decision: Decision::Suggestion,
            input: "unknown",
            expected: "unknown",
            scope: "unresolved",
            reason: "Independent contract evidence required.",
            evidence: vec![],
            insertion_sha256: sha256(insert.text.as_bytes()),
            probe: false,
        };
        if !self.missing_references.is_empty() {
            return a
                .unsupported("Some registered references are missing. Review missing_references.");
        }
        if case.fixture.is_some() {
            return a.unsupported(
                "Fixture state and responsibility not established. Review related_tests.",
            );
        }
        let Some(entry) = &self.entry else {
            return a
                .unsupported("No unique direct binding between this test and the selected site.");
        };
        if !entry.calls.contains(&case.call) {
            return a.unsupported("Call is outside the selected entry.");
        }
        a.scope = "direct";
        a.derivation = self.interpretation.derive(entry, &case.args);
        if !entry.accepts(&case.args, &case.expect) {
            return a.unsupported("Literal or result cannot be bound to the declared types.");
        }
        if entry.existing.contains(&case.args) {
            return a.unsupported("This input is already present. Review the existing assertion.");
        }
        self.decide(case, a)
    }

    fn decide(&self, case: &replay::Case, mut a: Assessment) -> Assessment {
        let mut excluded = false;
        let mut suspected = false;
        let mut outcomes = a.independent(&self.interpretation);
        let mut hints = vec![];
        for fact in &self.facts {
            let matched = fact.rule.matches(&case.args);
            if fact.rule == Rule::ExcludeZero && case.args == [Value::from(0)] {
                excluded |= fact.trusted();
                suspected |= !fact.trusted();
            } else if matched.is_empty() {
                continue;
            }
            if !a.evidence.contains(&fact.id) {
                a.evidence.push(fact.id.clone());
            }
            if fact.trusted() {
                outcomes.extend(matched);
            } else {
                hints.extend(matched);
            }
        }
        if excluded || suspected {
            return a.outside(excluded, !outcomes.is_empty() || !hints.is_empty());
        }
        result(a, &case.expect, &outcomes, &hints)
    }
}

impl Assessment {
    fn independent(&mut self, interpretation: &language::Interpretation) -> Vec<Value> {
        let Some(proof) = self.derivation.as_ref().filter(|d| d.active) else {
            return vec![];
        };
        self.evidence.clone_from(&interpretation.sources);
        self.evidence.extend(proof.reviewed.iter().cloned());
        proof.value.iter().cloned().collect()
    }

    fn outside(mut self, excluded: bool, conflict: bool) -> Self {
        if conflict {
            return self
                .unsupported("Conflicting domain and result evidence. Review the cited sources.");
        }
        if excluded {
            self.input = "outside";
            self.expected = "unspecified";
            return self.status(
                Decision::Rejected,
                "args[0] must be nonzero. No result is specified for zero.",
                false,
            );
        }
        self.input = "suspected_outside";
        self.unsupported("args[0] may violate the nonzero requirement. Confirm the domain.")
    }
}

fn result(mut a: Assessment, expect: &Value, outcomes: &[Value], hints: &[Value]) -> Assessment {
    if hints.windows(2).any(|w| w[0] != w[1]) {
        a.expected = "conflict";
        return a.unsupported("Conflicting candidate outcomes. Review the cited sources.");
    }
    let Some(first) = outcomes.first() else {
        return a.status(
            Decision::Suggestion,
            "Input or expected result lacks an independent, reviewed contract.",
            true,
        );
    };
    if outcomes.iter().chain(hints).any(|v| v != first) {
        a.expected = "conflict";
        return a.unsupported("Conflicting result evidence. Review the cited sources.");
    }
    a.input = if first == "err" {
        "specified_rejection"
    } else {
        "covered"
    };
    if first != expect {
        a.expected = "contradicted";
        return a.status(
            Decision::Rejected,
            "expect contradicts the independent acceptance result.",
            false,
        );
    }
    a.expected = "supported";
    a.status(
        Decision::Supported,
        "Confirmed input and expected result. Requires isolated comparison.",
        true,
    )
}

#[cfg(test)]
mod tests;
