use super::Knowledge;
use crate::{Behavior, Catalog};
use jiguang_platform::storage::artifacts::sha256;

impl Knowledge {
    /// Produce a reviewable import, never write repository configuration or grant a command.
    pub fn suggest(&self, query: Option<&str>) -> Result<Catalog, String> {
        let walk = query.map(|q| self.walk(&[q.to_owned()]));
        let mut behaviors = vec![];
        for target in self.tests() {
            if target.unavailable() {
                continue;
            }
            let (path, package, test, name) =
                (target.file, target.package, target.symbol, &target.name);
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
                argv: target.argv(),
                cargo_test: Some(name.clone()),
                timeout_seconds: 300,
            });
        }
        if behaviors.is_empty() {
            return Err("No matching supported Cargo tests. Review project trace or supply explicit checks.".into());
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
