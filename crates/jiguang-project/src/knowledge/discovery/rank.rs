use super::{delta::Delta, review::Decision, *};
use crate::knowledge::graph::{symbol_visible, visible};
use std::path::Path;

pub(super) struct Analysis<'a> {
    index: &'a Knowledge,
    tests: Vec<Test<'a>>,
    definitions: BTreeMap<&'a str, Vec<(&'a str, &'a Symbol)>>,
    callers: BTreeMap<&'a str, Vec<(&'a str, &'a Symbol)>>,
    decisions: &'a [Decision],
    project: Option<&'a Project>,
    seen: BTreeSet<String>,
    history: coverage::History,
}
use super::score::{Reason, reason};
impl<'a> Analysis<'a> {
    pub fn new(
        index: &'a Knowledge,
        decisions: &'a [Decision],
        project: Option<&'a Project>,
        warnings: &mut Vec<String>,
    ) -> Self {
        let tests = index.tests();
        let mut result = Self {
            index,
            history: coverage::History::load(project, index, &tests, warnings),
            tests,
            definitions: BTreeMap::new(),
            callers: BTreeMap::new(),
            decisions,
            project,
            seen: BTreeSet::new(),
        };
        for (path, f) in &index.files {
            for s in &f.symbols {
                // A re-export is a route to a definition, not another implementation.
                if !matches!(s.kind.as_str(), "test" | "export") {
                    result
                        .definitions
                        .entry(&s.name)
                        .or_default()
                        .push((path, s));
                }
                for name in &s.uses {
                    result.callers.entry(name).or_default().push((path, s));
                }
            }
        }
        result
    }

    fn unique(&self, caller: &str, path: &str, symbol: &Symbol) -> bool {
        let package = self.index.manifest(caller);
        symbol_visible(package, self.index.manifest(path), symbol)
            && self
                .definitions
                .get(symbol.name.as_str())
                .into_iter()
                .flatten()
                .filter(|(p, def)| symbol_visible(package, self.index.manifest(p), def))
                .take(2)
                .count()
                == 1
    }
    fn reachable(&self, path: &str, s: &Symbol) -> BTreeMap<(&'a str, &'a str), String> {
        let mut found = BTreeMap::new();
        // Unqualified standard method names routinely alias unrelated types.
        if matches!(
            s.name.as_str(),
            "new"
                | "from"
                | "default"
                | "success"
                | "get"
                | "set"
                | "read"
                | "write"
                | "open"
                | "drop"
                | "next"
                | "clone"
                | "fmt"
                | "eq"
                | "to_string"
        ) {
            return found;
        }
        let mut stack = vec![(path, s, String::new())];
        while let Some((source, symbol, via)) = stack.pop() {
            let name = symbol.name.as_str();
            for &(file, target) in self.callers.get(name).into_iter().flatten() {
                if !self.unique(file, source, symbol) {
                    continue;
                }
                if target.kind == "test" {
                    found.insert((file, target.qualified.as_str()), format!("{via}{name}"));
                } else if via.is_empty() {
                    stack.push((file, target, format!("{name} ← ")));
                }
            }
        }
        found
    }
    fn endpoints(&self, path: &str, s: &Symbol) -> BTreeSet<&'a str> {
        let mut found = BTreeSet::new();
        for (file, f) in &self.index.files {
            for route in &f.routes {
                if route.handler.rsplit("::").next() == Some(&s.name) && self.unique(file, path, s)
                {
                    found.insert(route.endpoint.as_str());
                }
            }
        }
        found
    }
    fn registered(&self, path: &str) -> BTreeMap<String, &'static str> {
        let mut result = BTreeMap::new();
        for b in self.project.into_iter().flat_map(|p| &p.catalog.behaviors) {
            let file = Path::new(path);
            let role = if b.paths.iter().any(|p| p == path) {
                "file"
            } else if b.paths.iter().any(|p| file.starts_with(p)) {
                "directory"
            } else if b.references.iter().any(|p| file.starts_with(p)) {
                "reference"
            } else {
                continue;
            };
            result.insert(b.id.clone(), role);
        }
        result
    }
    fn documents(&self, path: &str) -> Vec<String> {
        self.index
            .files
            .iter()
            .flat_map(|(p, f)| {
                f.sections
                    .iter()
                    .filter(move |section| {
                        section
                            .mentions
                            .iter()
                            .any(|m| m == path || m.trim_start_matches("../") == path)
                    })
                    .map(move |section| format!("{p}:{}", section.line))
            })
            .take(8)
            .collect()
    }
    pub fn recommend(&mut self, path: &str, delta: Delta<'_>, blind: bool, report: &mut Discovery) {
        let symbols: Vec<_> = delta
            .changed
            .iter()
            .copied()
            .chain(&delta.removed)
            .collect();
        let mut row = PathSummary {
            path: path.into(),
            role: delta.role,
            symbols: symbols.iter().map(|s| s.qualified.clone()).collect(),
            registered: self.registered(path),
            references: self.documents(path),
            suggestions: vec![],
            gap: None,
        };
        let mut best = BTreeMap::<usize, (&Symbol, Reason)>::new();
        for symbol in &delta.changed {
            self.score(path, symbol, self.history.links(path, symbol), &mut best);
        }
        for symbol in &delta.removed {
            self.score(path, symbol, &[], &mut best);
        }
        self.changed_checks(path, &delta, blind, report, &mut best);
        let mut results = vec![];
        for (id, (source, reason)) in best {
            let mut item = self.candidate(path, source, &self.tests[id], reason);
            self.apply_history(&mut item, source, report);
            results.push(item);
        }
        results.sort_by_key(|item| {
            (
                item.decision != "saved",
                item.runtime.is_none(),
                item.risk != "high" || item.runtime.is_none(),
                std::cmp::Reverse(item.score),
                item.id.clone(),
            )
        });
        self.select(results, &mut row, report);
        if row.suggestions.is_empty() {
            row.gap = Some(match delta.role {
                "documentation" => "Check links and claims. References cannot prove behavior.",
                "script" => "Review script manually. Execution is not authorized.",
                _ if delta.incomplete => "Incomplete comparison",
                _ => "No supported test with sufficient evidence",
            });
        }
        report.paths.push(row);
    }
    fn apply_history(&mut self, item: &mut Recommendation, source: &Symbol, report: &Discovery) {
        if item.runtime.as_ref().is_some_and(coverage::Link::survived) {
            item.risk = "high";
            item.evidence.push("This test passed with a changed predicate. Review the inputs and assertions before relying on it.".into());
        }
        for id in &item.registered {
            if let Some(attempt) = report.previous_failures.get(id) {
                item.evidence.push(format!(
                    "Recent failure: {id} attempt {attempt}. Check current status."
                ));
                item.risk = "high";
            }
        }
        if let Some(d) = self
            .decisions
            .iter()
            .find(|d| d.matches(item) && (d.path == item.path || self.moved(d, source)))
        {
            self.seen.insert(d.id.clone());
            item.previous_id = Some(d.id.clone());
            item.decision = d.action.clone();
        }
    }

    fn moved(&self, d: &Decision, s: &Symbol) -> bool {
        !self.index.paths.contains(&d.path)
            && self.definitions.get(s.name.as_str()).is_some_and(|defs| {
                defs.iter()
                    .filter(|(_, def)| def.digest == s.digest)
                    .count()
                    == 1
            })
    }
    fn select(&self, results: Vec<Recommendation>, row: &mut PathSummary, report: &mut Discovery) {
        let mut assertions = BTreeSet::new();
        let mut count = 0;
        for item in results {
            if item.decision == "new"
                && (count >= 2
                    || !assertions.insert((
                        item.check.file.clone(),
                        item.check.assertions_digest.clone(),
                    )))
            {
                report.omitted += 1;
                continue;
            }
            if matches!(item.decision.as_str(), "new" | "saved") {
                report
                    .by_check
                    .entry(item.check.argv.join(" "))
                    .or_default()
                    .push(item.id.clone());
                row.suggestions.push(item.id.clone());
                count += 1;
            }
            report.groups.push(item);
        }
    }
    pub fn finish(&self, report: &mut Discovery) {
        for d in self.decisions.iter().filter(|d| !self.seen.contains(&d.id)) {
            if report.paths.iter().any(|p| p.path == d.path) || !self.index.paths.contains(&d.path)
            {
                report.warnings.push(format!("{}: {} association {} is stale or missing. Review the implementation and assertions",d.path,d.action,d.id));
            }
        }
        report
            .groups
            .sort_by_key(|g| (g.risk != "high", std::cmp::Reverse(g.score), g.id.clone()));
        report.changed_tests.sort_by_key(|t| t.argv.clone());
        report.warnings.sort();
        report.warnings.dedup();
    }
    fn changed_checks<'s>(
        &self,
        path: &str,
        delta: &Delta<'_>,
        blind: bool,
        report: &mut Discovery,
        best: &mut BTreeMap<usize, (&'s Symbol, Reason)>,
    ) where
        'a: 's,
    {
        if blind {
            return;
        }
        for (id, t) in self
            .tests
            .iter()
            .enumerate()
            .filter(|(_, t)| t.file == path && delta.tests.contains(&t.symbol.qualified))
        {
            report.changed_tests.push(Check::new(t));
            if !eligible(t) {
                report.warnings.push(format!(
                    "{path}#{}: ignored, conditional or missing assertion",
                    t.name
                ));
                continue;
            }
            let (_, reason) = best
                .entry(id)
                .or_insert_with(|| (t.symbol, Reason::default()));
            reason.score += 110;
            reason
                .evidence
                .push("Changed test with observable assertions".into());
        }
    }

    fn score<'s>(
        &self,
        path: &str,
        source: &'s Symbol,
        links: &[(usize, coverage::Link)],
        best: &mut BTreeMap<usize, (&'s Symbol, Reason)>,
    ) {
        let direct = self.reachable(path, source);
        let endpoints = self.endpoints(path, source);
        let src = self.index.manifest(path);
        let mut packages = BTreeMap::new();
        for (id, t) in self.tests.iter().enumerate() {
            if !eligible(t) {
                continue;
            }
            let measured = links.iter().find(|(n, _)| *n == id);
            let allowed = *packages
                .entry(t.package)
                .or_insert_with(|| visible(self.index.manifest(t.file), src));
            // The observed path can cross a transitive dependency that the
            // two-hop syntax walk cannot resolve.
            if !allowed && measured.is_none() {
                continue;
            }
            let via = direct.get(&(t.file, t.symbol.qualified.as_str()));
            let mut evidence = reason(source, t, via, &endpoints);
            evidence.runtime = measured.map(|(_, link)| link.clone());
            if evidence.relevant()
                && best
                    .get(&id)
                    .is_none_or(|(_, r)| evidence.priority() > r.priority())
            {
                best.insert(id, (source, evidence));
            }
        }
    }

    fn candidate(
        &self,
        path: &str,
        s: &Symbol,
        t: &Test<'_>,
        Reason {
            score,
            mut evidence,
            linked,
            runtime,
        }: Reason,
    ) -> Recommendation {
        let mut check = Check::new(t);
        let registered = self
            .project
            .into_iter()
            .flat_map(|p| &p.catalog.behaviors)
            .filter(|b| t.registered(b))
            .map(|b| {
                check.argv = b.argv.clone();
                b.id.clone()
            })
            .collect();
        let behavior = t.symbol.name.replace('_', " ");
        let risk = if runtime.as_ref().is_some_and(|link| !link.passed)
            || behavior.split_whitespace().any(|w| {
                matches!(
                    w,
                    "denied"
                        | "rejected"
                        | "refused"
                        | "grants"
                        | "workspace"
                        | "write"
                        | "conflicted"
                        | "unresolved"
                        | "approval"
                        | "permission"
                        | "authority"
                        | "budget"
                        | "unauthorized"
                        | "overwrites"
                        | "lock"
                )
            }) {
            "high"
        } else {
            "normal"
        };
        let id = sha256(format!("{path}\0{}\0{:?}", s.qualified, check.argv).as_bytes())[..16]
            .to_owned();
        let strength = if let Some(link) = &runtime {
            let status = if link.passed { "passed" } else { "failed" };
            evidence.push(format!(
                "{}: {} instrumented test {}. Execution alone does not prove the assertion.",
                link.behavior, link.freshness, status
            ));
            link.freshness
        } else if linked {
            "linked"
        } else {
            "candidate"
        };
        Recommendation {
            id,
            behavior,
            path: path.into(),
            symbol: s.qualified.clone(),
            line: s.line,
            end_line: s.signals.end,
            evidence,
            strength,
            runtime,
            check,
            decision: "new".into(),
            registered,
            risk,
            score,
            anchor: s.digest.clone(),
            previous_id: None,
        }
    }
}
fn eligible(test: &Test<'_>) -> bool {
    !test.unavailable() && !test.symbol.signals.assertions.is_empty()
}
