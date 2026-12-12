use super::*;
use crate::knowledge::extract;

#[derive(Default)]
pub(super) struct Delta<'a> {
    pub changed: Vec<&'a Symbol>,
    pub removed: Vec<Symbol>,
    pub tests: BTreeSet<String>,
    pub role: &'static str,
    pub incomplete: bool,
}
impl<'a> Delta<'a> {
    pub fn read(
        index: &'a Knowledge,
        ws: &Workspace,
        path: &str,
        report: &mut Discovery,
        focus: bool,
        work: &WorkControl,
    ) -> Result<Self, String> {
        let current = index.files.get(path);
        let mut delta = Self {
            role: role(path, current),
            ..Default::default()
        };
        if !path.ends_with(".rs") {
            return Ok(delta);
        }
        if focus {
            delta.changed = current
                .into_iter()
                .flat_map(|f| &f.symbols)
                .filter(|s| s.kind != "test")
                .collect();
            return Ok(delta);
        }
        let (old, indexed) = match ws.project_versions(report.base.as_deref(), path, work) {
            Ok(parts) => parts,
            Err(e) => {
                work.check()?;
                delta.incomplete = true;
                report.warnings.push(format!("{path}: {e}"));
                return Ok(delta);
            }
        };
        let before = previous(path, old.as_deref());
        let staged = if indexed == old {
            None
        } else {
            Some(previous(path, indexed.as_deref()))
        };
        let now = current.map_or(&[][..], |f| f.symbols.as_slice());
        if let Some(e) = before
            .error
            .as_ref()
            .or_else(|| staged.as_ref()?.error.as_ref())
            .or_else(|| current?.error.as_ref())
        {
            report
                .warnings
                .push(format!("{path}: incomplete syntax comparison: {e}"));
            delta.incomplete = true;
            return Ok(delta);
        }
        delta.compare(path, before, staged.as_ref(), now, report);
        Ok(delta)
    }
    fn compare(
        &mut self,
        path: &str,
        before: Facts,
        staged: Option<&Facts>,
        now: &'a [Symbol],
        report: &mut Discovery,
    ) {
        let old = by_key(&before);
        let intermediate = staged.map(by_key);
        for s in now {
            let k = key(s);
            let prior = old.get(&k);
            if prior.is_some_and(|o| o.digest == s.digest)
                && intermediate
                    .as_ref()
                    .is_none_or(|m| m.get(&k).is_some_and(|o| o.digest == s.digest))
            {
                continue;
            }
            if s.kind == "test" {
                self.tests.insert(s.qualified.clone());
                if let Some(o) = prior
                    && o.signals.assertions != s.signals.assertions
                {
                    report.warnings.push(format!(
                        "{path}#{}: assertions changed ({} → {}), recheck expected behavior",
                        s.qualified,
                        o.signals.assertions.len(),
                        s.signals.assertions.len()
                    ));
                }
            } else {
                self.changed.push(s);
            }
        }
        let current: BTreeSet<_> = now.iter().map(key).collect();
        let mut removed = BTreeSet::new();
        for s in before
            .symbols
            .iter()
            .chain(staged.into_iter().flat_map(|f| &f.symbols))
        {
            if current.contains(&key(s)) || !removed.insert(key(s)) {
                continue;
            }
            if s.kind == "test" {
                report.warnings.push(format!(
                    "{path}#{}: test removed or moved, confirm replacement",
                    s.qualified
                ));
            } else {
                self.removed.push(s.clone());
            }
        }
    }
}
fn key(s: &Symbol) -> (&str, &str) {
    (&s.qualified, &s.kind)
}
fn by_key(f: &Facts) -> BTreeMap<(&str, &str), &Symbol> {
    f.symbols.iter().map(|s| (key(s), s)).collect()
}
fn previous(path: &str, text: Option<&str>) -> Facts {
    text.map(|text| extract(path, text, sha256(text.as_bytes())))
        .unwrap_or_default()
}
fn role(path: &str, current: Option<&Facts>) -> &'static str {
    if path.ends_with(".md") {
        return "documentation";
    }
    if path.ends_with(".py") || path.ends_with(".sh") {
        return "script";
    }
    if !path.ends_with(".rs") {
        return "other";
    }
    let test = current.is_some_and(|f| f.symbols.iter().any(|s| s.kind == "test"));
    if path.contains("/tests/")
        || path.starts_with("tests/")
        || path.ends_with("/tests.rs")
        || path.ends_with("_tests.rs")
    {
        "tests"
    } else if test {
        "mixed"
    } else {
        "source"
    }
}
