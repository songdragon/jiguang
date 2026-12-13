//! Test sensitivity is advisory. The project verification database is never
//! written here. One explicit site, three independent copies, one named test.
mod contract;
mod replay;
mod sites;
mod strengthen;
use super::*;
use sites::Site;
use std::path::Path;
pub use strengthen::{Strengthen, StrengthenReport};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Verdict {
    Killed,
    Survived,
    Inconclusive,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Trial {
    path: String,
    symbol: String,
    line: usize,
    time: u64,
    baseline: Option<bool>,
    mutant: Option<bool>,
    control: Option<bool>,
    verdict: Verdict,
    problem: Option<String>,
}

impl Trial {
    fn new(site: &Site) -> Self {
        Self {
            path: site.path.clone(),
            symbol: site.symbol.clone(),
            line: site.line,
            time: 0,
            baseline: None,
            mutant: None,
            control: None,
            verdict: Verdict::Inconclusive,
            problem: None,
        }
    }
    fn classify(&self) -> Verdict {
        match (self.baseline, self.mutant, self.control) {
            (Some(true), Some(false), Some(true)) => Verdict::Killed,
            (Some(true), Some(true), Some(true)) => Verdict::Survived,
            _ => Verdict::Inconclusive,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub(in crate::knowledge::discovery) struct Finding {
    site: String,
    line: usize,
    verdict: Verdict,
}

impl Finding {
    pub(in crate::knowledge::discovery) fn survived(&self) -> bool {
        self.verdict == Verdict::Survived
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Record {
    key: String,
    trials: BTreeMap<String, Trial>,
}

fn location(p: &Project, id: &str) -> PathBuf {
    p.workspace
        .state
        .join("mutations-v1")
        .join(format!("{}.json", sha256(id.as_bytes())))
}
impl Record {
    pub(super) fn findings(&self, hit: &Hit) -> Vec<Finding> {
        self.trials
            .iter()
            .filter(|(_, t)| {
                t.path == hit.path && t.symbol == hit.symbol && t.verdict == t.classify()
            })
            .map(|(site, t)| Finding {
                site: site.clone(),
                line: t.line,
                verdict: t.verdict,
            })
            .collect()
    }

    pub(super) fn load(p: &Project, obs: &Observation) -> Result<Self, String> {
        let key = sha256(&serde_json::to_vec(obs).map_err(err)?);
        let path = location(p, &obs.behavior);
        if path.try_exists().map_err(err)? {
            let old: Self =
                serde_json::from_reader(fs::File::open(path).map_err(err)?).map_err(err)?;
            if old.key == key {
                return Ok(old);
            }
        }
        Ok(Self {
            key,
            trials: BTreeMap::new(),
        })
    }
}

#[derive(Debug, Serialize)]
pub struct MutationReport {
    authority: &'static str,
    behavior: String,
    revision: u64,
    snapshot: Snapshot,
    argv: Vec<String>,
    sites: Vec<Site>,
    results: BTreeMap<String, Trial>,
    selected: Option<String>,
}
impl MutationReport {
    pub fn needs_review(&self) -> bool {
        self.selected
            .as_ref()
            .is_some_and(|id| self.results[id].verdict != Verdict::Killed)
    }
}

impl Project {
    /// With no selection this is a local preview. A selection is an opaque ID
    /// bound to the complete observation, the source span and the actual change.
    pub async fn mutate(
        &self,
        id: &str,
        symbol: Option<&str>,
        run: Option<&str>,
        work: &WorkControl,
    ) -> Result<MutationReport, String> {
        let _guard = if run.is_some() {
            Some(self.acquire()?)
        } else {
            None
        };
        self.current()?;
        let b = self
            .catalog
            .behaviors
            .iter()
            .find(|b| b.id == id)
            .ok_or("Choose one registered behavior ID.")?;
        let index = Knowledge::load(&self.workspace, work).await?;
        let obs = self.mutation_input(b, &index)?;
        let mut record = Record::load(self, &obs)?;
        let mut sites =
            sites::candidates(&self.workspace, &index, &obs, &record.key, symbol, work)?;
        if let Some(key) = run {
            sites.retain(|s| s.id == key);
            let [site] = sites.as_slice() else {
                return Err("Unknown, ambiguous or outdated mutation ID. Preview again.".into());
            };
            let mut trial = Trial::new(site);
            let probe = Probe {
                project: self,
                b,
                index: &index,
                site,
                host: &obs.host,
                addition: None,
            };
            probe.evaluate(&mut trial, work).await?;
            record.trials.insert(key.into(), trial);
        }
        self.current()?;
        if self.workspace.snapshot(work).await? != index.snapshot {
            return Err("Workspace changed. Discarding the mutation report.".into());
        }
        if run.is_some() {
            atomic_json(location(self, id), &record)?;
        }
        let results = sites
            .iter()
            .filter_map(|s| record.trials.remove_entry(&s.id))
            .collect();
        Ok(MutationReport {
            authority: "advisory",
            behavior: id.into(),
            revision: self.revision,
            snapshot: index.snapshot,
            argv: b.argv.clone(),
            sites,
            results,
            selected: run.map(str::to_owned),
        })
    }

    fn mutation_input(&self, b: &Behavior, index: &Knowledge) -> Result<Observation, String> {
        let obs = read(self, &b.id)?.ok_or("Run project coverage for this check first.")?;
        if !obs.passed || obs.snapshot != index.snapshot || !obs.matches(self, b, &index.tests()) {
            return Err("Need a passing project coverage observation on the current snapshot and registration.".into());
        }
        if obs.hits.iter().any(|hit| hit.lines.is_empty()) {
            return Err(
                "Legacy observation lacks exact lines. Refresh project coverage first.".into(),
            );
        }
        Ok(obs)
    }
}

struct Probe<'a> {
    project: &'a Project,
    b: &'a Behavior,
    index: &'a Knowledge,
    site: &'a Site,
    host: &'a str,
    addition: Option<(&'a replay::Template, &'a replay::Insertion)>,
}

impl Probe<'_> {
    async fn evaluate(&self, trial: &mut Trial, work: &WorkControl) -> Result<(), String> {
        match self.compare(trial, work).await {
            Ok(()) => trial.verdict = trial.classify(),
            Err(e) => trial.problem = Some(e),
        }
        trial.time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(err)?
            .as_secs();
        Ok(())
    }

    async fn compare(&self, trial: &mut Trial, work: &WorkControl) -> Result<(), String> {
        trial.baseline = Some(self.probe(false, work).await?);
        if trial.baseline != Some(true) {
            return Err("Unmodified baseline failed.".into());
        }
        trial.mutant = Some(self.probe(true, work).await?);
        trial.control = Some(self.probe(false, work).await?);
        if trial.control != Some(true) {
            return Err("Unmodified control failed. Check for an unstable test.".into());
        }
        Ok(())
    }

    async fn probe(&self, change: bool, work: &WorkControl) -> Result<bool, String> {
        let mutation = change.then(|| self.site.edit());
        let addition = self
            .addition
            .map(|(template, insert)| template.edit(insert));
        let edits = mutation.iter().chain(addition.iter()).collect::<Vec<_>>();
        let run = self
            .project
            .observe(self.index, self.b, &edits, work)
            .await?;
        if run.host != self.host {
            return Err("The Rust target differs from the measured coverage.".into());
        }
        let mut anchor = self.site.anchor;
        if let Some((template, insert)) = self.addition {
            let test = template.edit(insert);
            if test.path == self.site.path && test.start < self.site.edit().start {
                anchor += insert.added_lines;
            }
            assertion_evidence(&run, test.path, insert.assertion)?;
        }
        if !run
            .lines
            .get(&self.site.path)
            .is_some_and(|lines| lines.contains(&anchor))
        {
            return Err("No execution evidence for the selected expression line.".into());
        }
        Ok(run.passed)
    }
}

fn assertion_evidence(run: &CoverageRun, file: &str, line: usize) -> Result<(), String> {
    if !run
        .lines
        .get(file)
        .is_some_and(|lines| lines.contains(&line))
    {
        return Err("The added assertion was not executed.".into());
    }
    if !run.passed
        && !run.panic_location.as_ref().is_some_and(|(path, n)| {
            *n == line && (Path::new(path).ends_with(file) || Path::new(file).ends_with(path))
        })
    {
        return Err("Failure not attributable to the added assertion.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_unrelated_failure_cannot_be_credited_to_the_new_assertion() {
        let mut run = CoverageRun {
            passed: false,
            host: "fixture".into(),
            lines: BTreeMap::from([("src/lib.rs".to_string(), BTreeSet::from([23]))]),
            panic_location: Some(("src/lib.rs".into(), 23)),
        };
        assert!(assertion_evidence(&run, "src/lib.rs", 23).is_ok());
        run.panic_location = Some(("src/lib.rs".into(), 9));
        assert!(assertion_evidence(&run, "src/lib.rs", 23).is_err());
        run.panic_location = Some(("src/other.rs".into(), 23));
        assert!(assertion_evidence(&run, "src/lib.rs", 23).is_err());
        run.panic_location = None;
        assert!(assertion_evidence(&run, "src/lib.rs", 23).is_err());
        run.passed = true;
        assert!(assertion_evidence(&run, "src/lib.rs", 2).is_err());
    }

    #[test]
    fn only_two_passing_controls_and_an_observed_outcome_support_a_verdict() {
        let mut trial = Trial {
            path: "src/lib.rs".into(),
            symbol: "check".into(),
            line: 1,
            time: 1,
            baseline: None,
            mutant: None,
            control: None,
            verdict: Verdict::Inconclusive,
            problem: None,
        };
        for baseline in [None, Some(false), Some(true)] {
            for mutant in [None, Some(false), Some(true)] {
                for control in [None, Some(false), Some(true)] {
                    trial.baseline = baseline;
                    trial.mutant = mutant;
                    trial.control = control;
                    let outcome = trial.classify();
                    assert_eq!(
                        outcome != Verdict::Inconclusive,
                        baseline == Some(true) && control == Some(true) && mutant.is_some()
                    );
                    if outcome != Verdict::Inconclusive {
                        assert_eq!(outcome == Verdict::Killed, mutant == Some(false));
                    }
                }
            }
        }
    }
}
