use super::{Knowledge, Symbol};
use crate::{Behavior, Catalog};
use jiguang_platform::storage::artifacts::sha256;
use std::path::Path;

impl Knowledge {
    /// Conventional library modules only. Cargo's real --exact result remains authoritative.
    pub(super) fn tests(&self) -> impl Iterator<Item = (&str, &str, &Symbol, String)> {
        self.files.iter().flat_map(move |(path, f)| {
            let owner = self.library(path);
            f.symbols
                .iter()
                .filter(|s| s.kind == "test")
                .filter_map(move |s| {
                    let (package, prefix) = owner.as_ref()?;
                    Some((
                        path.as_str(),
                        *package,
                        s,
                        format!("{prefix}{}", s.qualified),
                    ))
                })
        })
    }

    fn library(&self, path: &str) -> Option<(&str, String)> {
        let file = Path::new(path);
        let src = file.ancestors().find(|p| p.ends_with("src"))?;
        let dir = src.parent()?;
        let package = self
            .files
            .get(dir.join("Cargo.toml").to_str()?)?
            .package
            .as_deref()?;
        if !self.paths.contains(src.join("lib.rs").to_str()?) {
            return None;
        }
        let module = file.strip_prefix(src).ok()?.with_extension("");
        if module.starts_with("bin") || module == Path::new("main") {
            return None;
        }
        let mut parts = module
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        if matches!(parts.last().map(String::as_str), Some("lib" | "mod")) {
            parts.pop();
        }
        let prefix = parts.into_iter().map(|part| format!("{part}::")).collect();
        Some((package, prefix))
    }

    /// Produce a reviewable import, never write repository configuration or grant a command.
    pub fn suggest(&self, query: Option<&str>) -> Result<Catalog, String> {
        let walk = query.map(|q| self.walk(&[q.to_owned()]));
        let mut behaviors = vec![];
        for (path, package, test, name) in self.tests() {
            if walk
                .as_ref()
                .is_some_and(|w| !w.affected.contains_key(&super::graph::location(path, test)))
            {
                continue;
            }
            let digest = sha256(format!("{package}/{path}/{name}").as_bytes());
            let mut paths = vec![path.to_string()];
            if let Some(walk) = &walk {
                paths.extend(walk.roots.iter().map(|p| p.to_string()));
                paths.sort();
                paths.dedup();
            }
            let argv = [
                "cargo",
                "test",
                "--locked",
                "--offline",
                "-p",
                package,
                "--lib",
                &name,
                "--",
                "--exact",
            ];
            behaviors.push(Behavior {
                id: format!("test-{}", &digest[..16]),
                requirement: format!("Preserve the behavior tested by {name}"),
                decision: format!(
                    "Candidate from {path}:{}. Review target and coverage.",
                    test.line
                ),
                paths,
                references: vec![],
                depends_on: vec![],
                argv: argv.into_iter().map(str::to_owned).collect(),
                cargo_test: Some(name),
                timeout_seconds: 300,
            });
        }
        if behaviors.is_empty() {
            return Err("No matching conventional Cargo library tests. Review project trace or supply explicit checks.".into());
        }
        let catalog = Catalog {
            version: 1,
            objective: "Review inferred checks and replace this objective before registration."
                .into(),
            behaviors,
        };
        catalog.validate()?;
        Ok(catalog)
    }
}
