//! Disposable, content-addressed local knowledge. References are candidates, never grants.
mod discovery;
mod graph;
pub use discovery::{CoverageReport, Discovery, MutationReport, Strengthen, StrengthenReport};
mod rust;
mod suggest;
mod targets;

use crate::{Catalog, Project, store::err};
use jiguang_core::ports::{Snapshot, WorkControl};
use jiguang_platform::{storage::artifacts::sha256, workspace::Workspace};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Symbol {
    name: String,
    qualified: String,
    line: usize,
    kind: String,
    uses: BTreeSet<String>,
    digest: String,
    signals: rust::Signals,
    conditions: Vec<String>,
}

#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Facts {
    digest: String,
    symbols: Vec<Symbol>,
    modules: Vec<rust::Module>,
    targets: Vec<targets::Target>,
    disabled_auto: BTreeSet<String>,
    routes: Vec<rust::Route>,
    package: Option<String>,
    dependencies: BTreeSet<String>,
    sections: Vec<Section>,
    error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Section {
    title: String,
    line: usize,
    mentions: BTreeSet<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct Cache {
    files: BTreeMap<String, Facts>,
}

pub struct Knowledge {
    files: BTreeMap<String, Facts>,
    paths: BTreeSet<String>,
    errors: Vec<String>,
    snapshot: Snapshot,
}

impl Knowledge {
    pub fn today(
        &self,
        ws: &Workspace,
        project: Option<&Project>,
        work: &WorkControl,
    ) -> Result<String, String> {
        use std::fmt::Write;
        let changes = ws.changed_paths(work)?;
        let summary = self.summary();
        let mut text = format!(
            "Index: {} files, {} Rust symbols, {} tests. {} changed paths.\n",
            summary["files"],
            summary["symbols"],
            summary["tests"],
            changes.len()
        );
        if let Some(project) = project {
            for issue in project.conflicts(self) {
                let _ = writeln!(text, "Review: {issue}");
            }
        } else {
            text.push_str("No registered checks. Use project trace <path|symbol> and project suggest [symbol] to review candidates.\n");
        }
        Ok(text)
    }

    /// Cache only derived facts outside the worktree. Recheck candidate after the scan.
    pub async fn load(ws: &Workspace, work: &WorkControl) -> Result<Self, String> {
        let snapshot = ws.snapshot(work).await?;
        let (workspace, control, before) = (ws.clone(), work.clone(), snapshot.clone());
        let index = tokio::task::spawn_blocking(move || Self::scan(&workspace, &control, before))
            .await
            .map_err(err)??;
        if snapshot != ws.snapshot(work).await? {
            return Err(
                "Worktree changed while building the index. Refresh before using it.".into(),
            );
        }
        Ok(index)
    }

    fn scan(ws: &Workspace, work: &WorkControl, snapshot: Snapshot) -> Result<Self, String> {
        let file = ws.state.join("knowledge-v4.json");
        let mut cache: Cache = fs::read(&file)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let mut index = Self {
            files: BTreeMap::new(),
            paths: BTreeSet::new(),
            errors: vec![],
            snapshot,
        };
        let mut refresh = false;
        for path in ws.files(work)? {
            work.check()?;
            let Some(name) = path.to_str() else {
                index.errors.push("Skipped non-UTF8 path".into());
                continue;
            };
            if !ws
                .root
                .join(&path)
                .symlink_metadata()
                .is_ok_and(|m| m.is_file())
            {
                continue;
            }
            index.paths.insert(name.to_owned());
            if !(name.ends_with(".rs") || name.ends_with(".md") || path.ends_with("Cargo.toml")) {
                continue;
            }
            let text = match ws.project_text(&path) {
                Ok(t) => t,
                Err(e) => {
                    index.errors.push(format!("{name}: {e}"));
                    continue;
                }
            };
            let digest = sha256(text.as_bytes());
            let facts = cache
                .files
                .remove(name)
                .filter(|f| f.digest == digest)
                .unwrap_or_else(|| {
                    refresh = true;
                    extract(name, &text, digest)
                });
            if let Some(e) = &facts.error {
                index.errors.push(format!("{name}: {e}"));
            }
            index.files.insert(name.into(), facts);
        }
        if refresh || !cache.files.is_empty() {
            let mut tmp = tempfile::NamedTempFile::new_in(&ws.state).map_err(err)?;
            serde_json::to_writer(
                &mut tmp,
                &CacheRef {
                    files: &index.files,
                },
            )
            .map_err(err)?;
            tmp.persist(file).map_err(err)?;
        }
        Ok(index)
    }

    pub fn summary(&self) -> serde_json::Value {
        let symbols = self.files.values().flat_map(|f| &f.symbols);
        serde_json::json!({
            "snapshot":self.snapshot.fingerprint,"files":self.files.len(),
            "symbols":symbols.clone().count(),"tests":symbols.filter(|s|s.kind=="test").count(),
            "documents":self.files.values().filter(|f|!f.sections.is_empty()).count(),
            "incomplete":self.errors,"authority":"advisory"
        })
    }

    /// Structural conflicts prompt review. They cannot tell whether prose is semantically correct.
    pub fn conflicts(&self, catalog: &Catalog) -> Vec<String> {
        let mut issues = vec![];
        let tests = self.tests();
        for b in &catalog.behaviors {
            for path in b.paths.iter().chain(&b.references) {
                if !self.paths.iter().any(|p| Path::new(p).starts_with(path)) {
                    issues.push(format!("{}: missing mapping {path}", b.id));
                }
            }
            if let Some(test) = &b.cargo_test
                && !tests
                    .iter()
                    .any(|t| &t.name == test && !t.unavailable() && t.matches(&b.argv))
            {
                issues.push(format!(
                    "{}: no indexed test on the selected target named {test}. Check target or macro expansion",
                    b.id
                ));
            }
        }
        issues
    }
}

#[derive(Serialize)]
struct CacheRef<'a> {
    files: &'a BTreeMap<String, Facts>,
}

fn extract(name: &str, text: &str, digest: String) -> Facts {
    let mut facts = Facts {
        digest,
        ..Facts::default()
    };
    if name.ends_with(".rs") {
        match rust::parse(text) {
            Ok(s) => {
                facts.symbols = s.symbols;
                facts.modules = s.modules;
                facts.routes = s.routes;
            }
            Err(e) => facts.error = Some(e),
        }
    } else if name.ends_with(".md") {
        facts.sections = sections(text);
    } else {
        match text.parse::<toml::Table>() {
            Ok(table) => {
                for deps in ["dependencies", "dev-dependencies", "build-dependencies"]
                    .iter()
                    .filter_map(|key| table.get(*key)?.as_table())
                {
                    for (alias, config) in deps {
                        let name = config
                            .get("package")
                            .and_then(|v| v.as_str())
                            .unwrap_or(alias);
                        facts.dependencies.insert(name.into());
                    }
                }
                facts.targets = targets::manifest(name, &table);
                if let Some(package) = table.get("package") {
                    for (kind, key) in [("test", "autotests"), ("bin", "autobins")] {
                        if package.get(key).and_then(|v| v.as_bool()) == Some(false) {
                            facts.disabled_auto.insert(kind.into());
                        }
                    }
                }
                facts.package = table
                    .get("package")
                    .and_then(|p| p.get("name"))
                    .and_then(|v| v.as_str())
                    .map(str::to_owned)
            }
            Err(e) => facts.error = Some(e.message().into()),
        }
    }
    facts
}

fn sections(text: &str) -> Vec<Section> {
    let mut result = vec![];
    let mut current = Section {
        title: String::new(),
        line: 1,
        mentions: BTreeSet::new(),
    };
    for (i, line) in text.lines().enumerate() {
        if line.starts_with('#') {
            if !current.mentions.is_empty() {
                result.push(current);
            }
            current = Section {
                title: line
                    .trim_start_matches('#')
                    .trim()
                    .chars()
                    .take(140)
                    .collect(),
                line: i + 1,
                mentions: BTreeSet::new(),
            };
        }
        // Index explicit code spans and Markdown destinations, not entire document contents.
        for span in line.split('`').skip(1).step_by(2).chain(
            line.split("](")
                .skip(1)
                .filter_map(|s| s.split_once(')').map(|v| v.0)),
        ) {
            if !span.is_empty() && span.len() <= 240 && !span.contains(char::is_whitespace) {
                current
                    .mentions
                    .insert(span.trim_end_matches("()").to_owned());
            }
        }
    }
    if !current.mentions.is_empty() {
        result.push(current);
    }
    result
}

impl Project {
    pub fn registered(ws: &Workspace) -> Result<Option<Self>, String> {
        if ws
            .state
            .join("engineering.sqlite3")
            .try_exists()
            .map_err(err)?
        {
            Self::open(ws).map(Some)
        } else {
            Ok(None)
        }
    }

    pub fn conflicts(&self, index: &Knowledge) -> Vec<String> {
        index.conflicts(&self.catalog)
    }
}
