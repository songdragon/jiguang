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
        }
        Ok(())
    }
}
