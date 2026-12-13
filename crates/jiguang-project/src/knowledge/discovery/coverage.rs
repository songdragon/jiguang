//! Private observations never enter the catalog or the verification ledger.
pub(super) mod mutation;
use super::*;
use crate::Behavior;
use jiguang_platform::tools::{ConditionEdit, CoverageRun, measure_test};
use std::{
    fs,
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Debug, Serialize, Deserialize)]
struct Hit {
    path: String,
    symbol: String,
    kind: String,
    digest: String,
    first_line: usize,
    hit_lines: usize,
    #[serde(default)]
    lines: Vec<usize>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Observation {
    behavior: String,
    revision: u64,
    snapshot: Snapshot,
    time: u64,
    host: String,
    passed: bool,
    check: Check,
    hits: Vec<Hit>,
}

fn location(project: &Project, id: &str) -> PathBuf {
    project
        .workspace
        .state
        .join("coverage-v1")
        .join(format!("{}.json", sha256(id.as_bytes())))
}

fn read(project: &Project, id: &str) -> Result<Option<Observation>, String> {
    let path = location(project, id);
    if !path.try_exists().map_err(err)? {
        return Ok(None);
    }
    let observation: Observation =
        serde_json::from_reader(fs::File::open(path).map_err(err)?).map_err(err)?;
    if observation.behavior != id {
        return Err("Mismatched coverage record.".into());
    }
    Ok(Some(observation))
}

fn atomic_json(path: PathBuf, value: &impl Serialize) -> Result<(), String> {
    let dir = path.parent().ok_or("Missing coverage directory.")?;
    fs::create_dir_all(dir).map_err(err)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir).map_err(err)?;
    serde_json::to_writer(&mut temp, value).map_err(err)?;
    temp.as_file().sync_all().map_err(err)?;
    temp.persist(path).map_err(err)?;
    Ok(())
}

fn selected<'a>(tests: &'a [Test<'a>], b: &Behavior) -> Result<&'a Test<'a>, String> {
    let mut items = tests.iter().filter(|t| t.registered(b));
    let test = items.next().ok_or(
        "Expected an indexed, registered Cargo test with package, target, --locked, --offline and --exact."
    )?;
    if items.next().is_some() || test.unavailable() || test.symbol.signals.assertions.is_empty() {
        return Err(
            "The selected test is ambiguous, unavailable or lacks an indexed assertion.".into(),
        );
    }
    Ok(test)
}

#[derive(Debug, Serialize)]
pub struct CoverageReport {
    authority: &'static str,
    freshness: &'static str,
    #[serde(flatten)]
    data: Observation,
}

impl CoverageReport {
    pub fn passed(&self) -> bool {
        self.data.passed
    }
}

impl Project {
    /// A deliberate instrumented execution, or a read of the last observation.
    /// Neither operation can write an attempt or satisfy the gate.
    pub async fn coverage(
        &self,
        id: &str,
        show: bool,
        work: &WorkControl,
    ) -> Result<CoverageReport, String> {
        let _guard = if show { None } else { Some(self.acquire()?) };
        self.current()?;
        let b = self
            .catalog
            .behaviors
            .iter()
            .find(|b| b.id == id)
            .ok_or("Choose one registered behavior ID.")?;
        let index = Knowledge::load(&self.workspace, work).await?;
        if show {
            let obs = read(self, id)?.ok_or("No local coverage observation for this check.")?;
            let valid = obs.matches(self, b, &index.tests());
            return Ok(obs.display(&index, valid));
        }
        let tests = index.tests();
        let t = selected(&tests, b)?;
        let observed = self.observe(&index, b, &[], work).await?;
        let mut check = Check::new(t);
        check.argv = b.argv.clone();
        let obs = Observation {
            behavior: id.into(),
            revision: self.revision,
            snapshot: index.snapshot.clone(),
            time: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(err)?
                .as_secs(),
            hits: hits(&index, &observed),
            host: observed.host,
            passed: observed.passed,
            check,
        };
        self.current()?;
        if self.workspace.snapshot(work).await? != index.snapshot {
            return Err("Candidate changed while measuring. Observation discarded.".into());
        }
        atomic_json(location(self, id), &obs)?;
        Ok(obs.display(&index, true))
    }

    async fn observe(
        &self,
        index: &Knowledge,
        b: &Behavior,
        edits: &[&ConditionEdit<'_>],
        work: &WorkControl,
    ) -> Result<CoverageRun, String> {
        let mut control = work.clone();
        control.cancel = work.cancel.child_token();
        let end = tokio::time::Instant::now() + Duration::from_secs(b.timeout_seconds.into());
        let deadline = work.deadline.map_or(end, |d| d.min(end));
        control.deadline = Some(deadline);
        let criterion = b.check();
        let run = measure_test(
            &self.workspace,
            &index.snapshot,
            &criterion,
            edits,
            &control,
        );
        tokio::pin!(run);
        let observed = tokio::select! {
            outcome=&mut run=>outcome,
            _=tokio::time::sleep_until(deadline)=>{
                control.cancel.cancel();
                let _=run.await;
                Err("Coverage timed out. No new observation.".into())
            }
        }?;
        let tests = index.tests();
        let t = selected(&tests, b)?;
        if !observed.lines.get(t.file).is_some_and(|hits| {
            hits.range(t.symbol.line..=t.symbol.signals.end)
                .next()
                .is_some()
        }) {
            return Err("The selected test body has no attributable workspace hits.".into());
        }
        Ok(observed)
    }
}

impl Observation {
    fn matches(&self, p: &Project, b: &Behavior, tests: &[Test<'_>]) -> bool {
        if p.revision != self.revision || self.check.argv != b.argv {
            return false;
        }
        selected(tests, b).is_ok_and(|t| {
            t.file == self.check.file
                && t.symbol.digest == self.check.digest
                && t.conditions == self.check.conditions
        })
    }
    fn display(self, index: &Knowledge, valid: bool) -> CoverageReport {
        let freshness = if !valid {
            "invalidated"
        } else if index.snapshot == self.snapshot {
            "observed"
        } else {
            "historical"
        };
        CoverageReport {
            authority: "advisory",
            freshness,
            data: self,
        }
    }
}

fn implementation(path: &str, s: &Symbol) -> bool {
    matches!(s.kind.as_str(), "function" | "method")
        && !s
            .conditions
            .iter()
            .any(|condition| condition == "cfg (test)")
        && !path.split('/').any(|part| part == "tests")
}

// LCOV gives lines, not column intervals. Never assign a shared line to
// either of two functions or to an implementation beside an inline test.
fn hits(index: &Knowledge, run: &CoverageRun) -> Vec<Hit> {
    let mut hits = vec![];
    for (path, lines) in &run.lines {
        let Some(file) = index.files.get(path) else {
            continue;
        };
        let mut counts = BTreeMap::new();
        for (i, s) in file.symbols.iter().enumerate() {
            for line in lines.range(s.line..=s.signals.end) {
                counts
                    .entry(*line)
                    .and_modify(|owner| *owner = None)
                    .or_insert(Some(i));
            }
        }
        let mut by_symbol = BTreeMap::<usize, Vec<usize>>::new();
        for (line, owner) in counts {
            if let Some(i) = owner {
                by_symbol.entry(i).or_default().push(line);
            }
        }
        for (i, lines) in by_symbol {
            let s = &file.symbols[i];
            if implementation(path, s) {
                hits.push(Hit {
                    path: path.clone(),
                    symbol: s.qualified.clone(),
                    kind: s.kind.clone(),
                    digest: s.digest.clone(),
                    first_line: lines[0],
                    hit_lines: lines.len(),
                    lines,
                });
            }
        }
    }
    hits
}

/// Coordinates refer to the measured revision, never to the new source file.
#[derive(Debug, Serialize, Clone)]
pub(super) struct Link {
    pub behavior: String,
    snapshot: Snapshot,
    revision: u64,
    time: u64,
    host: String,
    pub passed: bool,
    pub freshness: &'static str,
    pub implementation_changed: bool,
    measured_first_line: usize,
    pub measured_hit_lines: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mutations: Vec<mutation::Finding>,
}

impl Link {
    pub fn survived(&self) -> bool {
        self.mutations.iter().any(mutation::Finding::survived)
    }
}

#[derive(Default)]
pub(super) struct History {
    by_path: BTreeMap<String, BTreeMap<String, Vec<(usize, Link)>>>,
}

impl History {
    pub fn load(
        project: Option<&Project>,
        index: &Knowledge,
        tests: &[Test<'_>],
        warnings: &mut Vec<String>,
    ) -> Self {
        let mut history = Self::default();
        let Some(p) = project else {
            return history;
        };
        for b in &p.catalog.behaviors {
            let obs = match read(p, &b.id) {
                Ok(None) => continue,
                Ok(Some(data)) => data,
                Err(e) => {
                    warnings.push(format!("{}: unreadable coverage record: {e}", b.id));
                    continue;
                }
            };
            if !obs.matches(p, b, tests) {
                warnings.push(format!(
                    "{}: coverage invalidated by a test, target or registration change",
                    b.id
                ));
                continue;
            }
            if let Some(test) = tests.iter().position(|t| t.registered(b)) {
                let evidence = if obs.snapshot == index.snapshot && obs.passed {
                    mutation::Record::load(p, &obs)
                        .map_err(|e| {
                            warnings.push(format!("{}: unreadable mutation record: {e}", b.id))
                        })
                        .ok()
                } else {
                    None
                };
                history.include(index, test, obs, evidence.as_ref());
            }
        }
        history
    }

    fn include(
        &mut self,
        index: &Knowledge,
        test: usize,
        obs: Observation,
        record: Option<&mutation::Record>,
    ) {
        for hit in obs.hits {
            let Some(f) = index.files.get(&hit.path) else {
                continue;
            };
            let mut matches = f
                .symbols
                .iter()
                .filter(|s| s.qualified == hit.symbol && s.kind == hit.kind);
            let Some(s) = matches.next() else { continue };
            if matches.next().is_some() || !implementation(&hit.path, s) {
                continue;
            }
            let implementation_changed = hit.digest != s.digest;
            let freshness = if index.snapshot == obs.snapshot && !implementation_changed {
                "observed"
            } else {
                "historical"
            };
            let link = Link {
                behavior: obs.behavior.clone(),
                snapshot: obs.snapshot.clone(),
                revision: obs.revision,
                time: obs.time,
                host: obs.host.clone(),
                passed: obs.passed,
                freshness,
                implementation_changed,
                measured_first_line: hit.first_line,
                measured_hit_lines: hit.hit_lines,
                mutations: record.map(|r| r.findings(&hit)).unwrap_or_default(),
            };
            self.by_path
                .entry(hit.path)
                .or_default()
                .entry(hit.symbol)
                .or_default()
                .push((test, link));
        }
    }

    pub fn links(&self, path: &str, s: &Symbol) -> &[(usize, Link)] {
        self.by_path
            .get(path)
            .and_then(|m| m.get(&s.qualified))
            .map_or(&[], Vec::as_slice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn skip_shared_lines_test_helpers_and_unmeasured_functions() {
        let path = "src/lib.rs";
        let code = "fn one(){} fn two(){}\nfn live(){}\nfn missed(){}\n#[cfg(test)] mod tests {fn setup(){}}\n#[test] fn entry(){assert!(true)}";
        let facts = crate::knowledge::extract(path, code, sha256(code.as_bytes()));
        let index = Knowledge {
            files: BTreeMap::from([(path.to_string(), facts)]),
            paths: BTreeSet::new(),
            errors: vec![],
            snapshot: Snapshot {
                head: None,
                fingerprint: "fixture".into(),
            },
        };
        let run = CoverageRun {
            passed: true,
            host: "fixture".into(),
            panic_location: None,
            lines: BTreeMap::from([(path.to_string(), BTreeSet::from([1, 2, 4, 5]))]),
        };
        let found = hits(&index, &run);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].symbol, "live");
        assert_eq!(found[0].first_line, 2);
    }
}
