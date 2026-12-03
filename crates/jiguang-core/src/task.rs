use std::path::{Component, Path};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub revision: u64,
    pub goal: String,
    pub constraints: Vec<String>,
    pub acceptance_criteria: Vec<AcceptanceCriterion>,
    pub allowed_commands: Vec<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcceptanceCriterion {
    pub id: String,
    pub requirement: String,
    pub argv: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_write: Option<String>,
}

impl Task {
    pub fn criterion(&self, id: &str) -> Option<&AcceptanceCriterion> {
        self.acceptance_criteria.iter().find(|check| check.id == id)
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        use std::collections::HashSet;

        if self.goal.trim().is_empty() {
            return Err("Provide a coding task goal.".into());
        }
        let mut ids = HashSet::new();
        for check in &self.acceptance_criteria {
            if check.id.trim().is_empty()
                || check.requirement.trim().is_empty()
                || check
                    .argv
                    .first()
                    .is_none_or(|program| program.trim().is_empty())
            {
                return Err("Acceptance checks require an ID, a requirement and a command.".into());
            }
            if !ids.insert(&check.id) {
                return Err(format!("Duplicate acceptance check ID: {}.", check.id));
            }
            if let Some(path) = &check.after_write
                && (path.trim().is_empty()
                    || path.contains('\0')
                    || !Path::new(path)
                        .components()
                        .all(|component| matches!(component, Component::Normal(_))))
            {
                return Err(format!(
                    "Acceptance check {} after_write requires a workspace-relative file path.",
                    check.id
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn accepts_existing_json_and_requires_a_relative_trigger_path() {
        let original = json!({
            "id": "test", "revision": 1, "goal": "Test the fixture",
            "constraints": [], "allowed_commands": [],
            "acceptance_criteria": [{
                "id": "regression", "requirement": "Verify regression", "argv": ["true"]
            }]
        });
        let mut task: Task = serde_json::from_value(original.clone()).unwrap();
        task.validate().unwrap();
        assert_eq!(serde_json::to_value(&task).unwrap(), original);

        task.acceptance_criteria[0].after_write = Some("tests/regression.rs".into());
        task.validate().unwrap();
        let decoded: Task = serde_json::from_value(serde_json::to_value(&task).unwrap()).unwrap();
        assert_eq!(decoded, task);
        for path in ["", ".", "../check", "/check", "src/../check", "src/\0check"] {
            task.acceptance_criteria[0].after_write = Some(path.into());
            assert!(task.validate().unwrap_err().contains("after_write"));
        }
    }
}
