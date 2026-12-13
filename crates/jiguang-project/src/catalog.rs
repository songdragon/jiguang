//! Portable, reviewed facts. A path is an ownership hint, never an edit grant.
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use jiguang_core::task::{AcceptanceCriterion, AcceptanceKind};
use jiguang_platform::tools::validate_argv;
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    pub version: u32,
    pub objective: String,
    pub behaviors: Vec<Behavior>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Behavior {
    pub id: String,
    pub requirement: String,
    pub decision: String,
    pub paths: Vec<String>,
    #[serde(default)]
    pub references: Vec<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    pub argv: Vec<String>,
    #[serde(default)]
    pub cargo_test: Option<String>,
    /// Local verifier deadline. The model loop retains its own task deadline.
    #[serde(default = "default_timeout")]
    pub timeout_seconds: u32,
}

fn default_timeout() -> u32 {
    300
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Impact {
    pub direct: BTreeMap<String, Vec<String>>,
    /// Each downstream behavior points back one hop to the reason it was selected.
    pub downstream: BTreeMap<String, String>,
    pub unmapped: Vec<String>,
}

impl Behavior {
    pub(crate) fn check(&self) -> AcceptanceCriterion {
        AcceptanceCriterion {
            id: self.id.clone(),
            requirement: self.requirement.clone(),
            argv: self.argv.clone(),
            kind: Some(match &self.cargo_test {
                Some(name) => AcceptanceKind::IsolatedCargoTest { name: name.clone() },
                None => AcceptanceKind::IsolatedBehavior,
            }),
            after_write: None,
        }
    }

    fn validate(&self) -> Result<(), String> {
        if self.timeout_seconds == 0 {
            return Err("Expected a positive verification timeout.".into());
        }
        if !valid_id(&self.id) || matches!(self.id.as_str(), "all" | "changed") {
            return Err(format!("Invalid or reserved behavior id: {:?}", self.id));
        }
        if self.requirement.trim().is_empty()
            || self.decision.trim().is_empty()
            || self.paths.is_empty()
        {
            return Err(format!("{} needs requirement, decision and paths", self.id));
        }
        for path in self.paths.iter().chain(&self.references) {
            validate_path(path)?;
        }
        if self
            .cargo_test
            .as_ref()
            .is_some_and(|s| s.trim().is_empty())
        {
            return Err("Empty cargo_test selector".into());
        }
        validate_argv(&self.argv).map_err(|e| e.output)?;
        Ok(())
    }
}

fn valid_id(id: &str) -> bool {
    (1..=80).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

pub(crate) fn validate_path(path: &str) -> Result<(), String> {
    if path
        .split('/')
        .any(|p| matches!(p, "" | "." | ".." | ".git"))
        || path.contains(['\\', '\0'])
    {
        return Err(format!(
            "Expected a relative file or directory, got {path:?}"
        ));
    }
    Ok(())
}

impl Catalog {
    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.version != 1 || self.objective.trim().is_empty() || self.behaviors.is_empty() {
            return Err("Expected project version 1 with objective and behaviors".into());
        }
        let mut ids = BTreeSet::new();
        for item in &self.behaviors {
            item.validate()?;
            if !ids.insert(&item.id) {
                return Err(format!("Duplicate behavior: {}", item.id));
            }
        }
        for item in &self.behaviors {
            for dep in &item.depends_on {
                if dep == &item.id || !ids.contains(dep) {
                    return Err(format!("Invalid dependency {} -> {dep}", item.id));
                }
            }
        }
        Ok(())
    }

    /// Compute transitive impact with a stable first cause, including cyclic dependencies.
    pub fn impact(&self, paths: &[String]) -> Impact {
        let mut direct = BTreeMap::<String, Vec<String>>::new();
        let mut unmapped = vec![];
        for path in paths {
            let mut matched = false;
            for item in &self.behaviors {
                if item
                    .paths
                    .iter()
                    .chain(&item.references)
                    .any(|owner| Path::new(path).starts_with(owner))
                {
                    direct
                        .entry(item.id.clone())
                        .or_default()
                        .push(path.clone());
                    matched = true;
                }
            }
            if !matched {
                unmapped.push(path.clone());
            }
        }
        let mut downstream = BTreeMap::new();
        let mut pending: std::collections::VecDeque<_> = direct.keys().cloned().collect();
        while let Some(id) = pending.pop_front() {
            for item in self
                .behaviors
                .iter()
                .filter(|item| item.depends_on.contains(&id))
            {
                if direct.contains_key(&item.id) || downstream.contains_key(&item.id) {
                    continue;
                }
                downstream.insert(item.id.clone(), id.clone());
                pending.push_back(item.id.clone());
            }
        }
        Impact {
            direct,
            downstream,
            unmapped,
        }
    }

    pub(crate) fn select(&self, selector: &str, impact: &Impact) -> Result<Vec<&Behavior>, String> {
        let selected: Vec<_> = self
            .behaviors
            .iter()
            .filter(|item| match selector {
                "all" => true,
                "changed" => {
                    impact.direct.contains_key(&item.id) || impact.downstream.contains_key(&item.id)
                }
                id => item.id == id,
            })
            .collect();
        if selected.is_empty() {
            return Err(format!(
                "No behavior selected by {selector:?}. Use project status to see registered behaviors and unmapped files."
            ));
        }
        Ok(selected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn catalog() -> Catalog {
        let behaviors = ["library", "cli", "client"]
            .into_iter()
            .enumerate()
            .map(|(i, id)| Behavior {
                id: id.into(),
                requirement: "works".into(),
                decision: "regression".into(),
                paths: vec![format!("src/{id}")],
                references: vec![],
                depends_on: vec![["client", "library", "cli"][i].into()],
                argv: vec!["cargo".into(), "test".into()],
                cargo_test: None,
                timeout_seconds: 300,
            })
            .collect();
        Catalog {
            version: 1,
            objective: "product".into(),
            behaviors,
        }
    }

    #[test]
    fn impact_follows_dependencies_once_and_observes_directory_boundaries() {
        let c = catalog();
        c.validate().expect("valid");
        assert_eq!(
            c,
            serde_json::from_str(&serde_json::to_string(&c).expect("json")).expect("read")
        );
        let impact = c.impact(&["src/library/a".into(), "src/library2/b".into()]);
        assert_eq!(impact.unmapped, ["src/library2/b"]);
        assert_eq!(impact.downstream["client"], "cli");
        assert_eq!(c.select("changed", &impact).expect("selection").len(), 3);
        assert_eq!(
            impact,
            serde_json::from_str(&serde_json::to_string(&impact).expect("json")).expect("read")
        );
        assert!(c.select("missing", &impact).is_err());
    }

    #[test]
    fn registration_rejects_an_empty_program_or_a_nul_argument() {
        let mut c = catalog();
        c.behaviors[0].argv = vec!["cargo".into(), String::new()];
        assert!(c.validate().is_ok());
        c.behaviors[0].argv = vec![String::new(), "test".into()];
        assert!(c.validate().is_err());
        c.behaviors[0].argv = vec!["cargo".into(), "te\0st".into()];
        assert!(c.validate().is_err());
    }

    #[test]
    fn malformed_ownership_and_references_fail_closed() {
        let mut c = catalog();
        c.behaviors[0].paths = vec!["../private".into()];
        assert!(c.validate().is_err());
        c.behaviors[0].paths = vec!["src".into()];
        c.behaviors[1].id = "client".into();
        assert!(c.validate().is_err());
        c.behaviors[1].id = "unknown".into();
        assert!(c.validate().is_err());
        assert!(c.select("changed", &c.impact(&[])).is_err());
    }
}
