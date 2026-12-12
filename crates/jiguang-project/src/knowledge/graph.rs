use super::{Facts, Knowledge, Symbol};
use crate::{Project, catalog};
use jiguang_core::ports::WorkControl;
use jiguang_platform::workspace::Workspace;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Default)]
pub(super) struct Walk<'a> {
    pub(super) roots: BTreeSet<&'a str>,
    pub(super) affected: BTreeMap<String, (&'a str, &'a Symbol, String)>,
    ambiguous: BTreeSet<&'a str>,
}

pub(super) fn location(path: &str, s: &Symbol) -> String {
    format!("{path}:{}#{}", s.line, s.qualified)
}

impl Knowledge {
    pub(super) fn manifest(&self, file: &str) -> Option<&Facts> {
        std::path::Path::new(file)
            .ancestors()
            .skip(1)
            .find_map(|dir| {
                self.files
                    .get(dir.join("Cargo.toml").to_str()?)
                    .filter(|f| f.package.is_some())
            })
    }

    pub(super) fn walk<'a>(&'a self, query: &[String]) -> Walk<'a> {
        let mut walk = Walk::default();
        let mut definitions = BTreeMap::<&str, Vec<(&str, &Symbol)>>::new();
        let packages = self
            .files
            .keys()
            .map(|p| (p.as_str(), self.manifest(p)))
            .collect::<BTreeMap<_, _>>();
        let mut incoming = BTreeMap::<&str, Vec<(&str, &Symbol)>>::new();
        let mut queue = VecDeque::new();
        for (path, f) in &self.files {
            let whole = query.iter().any(|q| path == q);
            if whole {
                walk.roots.insert(path);
            }
            for s in &f.symbols {
                if s.kind != "export" {
                    definitions.entry(&s.name).or_default().push((path, s));
                }
                for name in &s.uses {
                    incoming.entry(name).or_default().push((path, s));
                }
                if whole || query.iter().any(|q| matches_symbol(q, path, s)) {
                    walk.roots.insert(path);
                    queue.push_back((path.as_str(), s, String::new()));
                }
            }
        }
        while let Some((path, s, via)) = queue.pop_front() {
            let key = location(path, s);
            if walk.affected.contains_key(&key) {
                continue;
            }
            walk.affected.insert(key.clone(), (path, s, via));
            for (next, target) in incoming.get(&*s.name).into_iter().flatten() {
                if !symbol_visible(packages[next], packages[path], s) {
                    continue;
                }
                // An external re-export may have no indexed definition.
                if definitions
                    .get(s.name.as_str())
                    .into_iter()
                    .flatten()
                    .filter(|(f, def)| symbol_visible(packages[next], packages[f], def))
                    .take(2)
                    .count()
                    != 1
                {
                    walk.ambiguous.insert(&s.name);
                    continue;
                }
                queue.push_back((next, *target, key.clone()));
            }
        }
        walk
    }

    /// The behavior projection is separate from the reviewed 'changed' selector.
    pub fn inferred(&self, paths: &[String], project: Option<&Project>) -> Value {
        let walk = self.walk(paths);
        let callers: BTreeSet<_> = walk
            .affected
            .values()
            .filter(|(_, _, via)| !via.is_empty())
            .map(|(path, _, _)| path.to_string())
            .collect();
        let tests = walk
            .affected
            .values()
            .filter(|(_, s, _)| s.kind == "test")
            .map(|(path, s, _)| location(path, s))
            .collect::<Vec<_>>();
        let paths = callers.into_iter().collect::<Vec<_>>();
        json!({"caller_files":paths,"test_candidates":tests,"ambiguous":walk.ambiguous,
            "possible_impact":project.map(|p|p.catalog.impact(&paths)),"incomplete":self.errors})
    }

    pub fn trace(
        &self,
        ws: &Workspace,
        query: &str,
        project: Option<&Project>,
        work: &WorkControl,
    ) -> Result<Value, String> {
        catalog::validate_path(query)?;
        let mut walk = self.walk(&[query.to_owned()]);
        if let Some(path) = self.paths.get(query) {
            walk.roots.insert(path);
        }
        let mut roots: Vec<String> = walk.roots.iter().map(|p| p.to_string()).collect();
        if roots.is_empty() {
            if !ws.changed_paths(work)?.iter().any(|p| p == query) {
                return Err(format!("No indexed file or symbol matches {query:?}"));
            }
            roots.push(query.to_owned());
        }
        let commits = roots
            .iter()
            .take(8)
            .map(|p| Ok((p, ws.project_history(p, work)?)))
            .collect::<Result<BTreeMap<_, _>, String>>()?;
        let mut mentions: BTreeSet<&str> = roots.iter().map(String::as_str).collect();
        for (_, s, _) in walk.affected.values().filter(|(_, _, via)| via.is_empty()) {
            mentions.extend([s.name.as_str(), s.qualified.as_str()]);
        }
        let docs = self.documents(&mentions);
        let relations = walk
            .affected
            .into_iter()
            .map(|(id, (_, s, via))| json!({"symbol":id,"kind":s.kind,"via":via,"uses":s.uses}))
            .collect::<Vec<_>>();
        let reviewed = project.map(|p| {
            let impact = p.catalog.impact(&roots);
            p.catalog.select("changed", &impact).unwrap_or_default()
        });
        Ok(
            json!({"query":query,"snapshot":self.snapshot.fingerprint,"roots":roots,
            "registered":reviewed,"commits":commits,"history_limited":roots.len()>8,"documents":docs,
            "syntax_candidates":relations,"ambiguous":walk.ambiguous,"incomplete":self.errors}),
        )
    }

    fn documents(&self, names: &BTreeSet<&str>) -> Vec<Value> {
        let mut docs = vec![];
        for (path, f) in &self.files {
            for section in &f.sections {
                if let Some(found) = section.mentions.iter().find(|v| names.contains(v.as_str())) {
                    docs.push(json!({"path":path,"line":section.line,"heading":section.title,"mention":found}));
                }
            }
        }
        docs
    }
}

/// Cross-package calls require a public item. This is a necessary condition,
/// not full Rust name resolution (e.g. traits, re-exports and module visibility).
pub(super) fn symbol_visible(
    caller: Option<&Facts>,
    source: Option<&Facts>,
    symbol: &Symbol,
) -> bool {
    visible(caller, source)
        && (symbol.signals.public
            || caller.and_then(|f| f.package.as_ref()) == source.and_then(|f| f.package.as_ref()))
}

pub(super) fn visible(caller: Option<&Facts>, source: Option<&Facts>) -> bool {
    match (caller, source) {
        (Some(c), Some(s)) => {
            c.package == s.package
                || s.package
                    .as_ref()
                    .is_some_and(|name| c.dependencies.contains(name))
        }
        (None, None) => true,
        _ => false,
    }
}

fn matches_symbol(query: &str, path: &str, s: &Symbol) -> bool {
    let name = if let Some((file, name)) = query.split_once('#') {
        if path != file {
            return false;
        }
        name
    } else {
        query
    };
    s.name == name || s.qualified == name
}
