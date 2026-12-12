use std::{fs, path::Path};

use jiguang_core::memory::DocumentInput;
use jiguang_core::task::{AcceptanceCriterion, AcceptanceKind, Task};
use serde::{Deserialize, Deserializer};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TaskContract {
    pub(crate) goal: String,
    #[serde(default)]
    pub(crate) documents: Option<Vec<DocumentInput>>,
    #[serde(default)]
    pub(crate) constraints: Vec<String>,
    #[serde(deserialize_with = "strict_checks")]
    pub(crate) acceptance_criteria: Vec<AcceptanceCriterion>,
}

impl TaskContract {
    pub(crate) fn read(path: &Path) -> Result<Self, String> {
        let bytes = fs::read(path)
            .map_err(|error| format!("Read task file {}: {error}", path.display()))?;
        let contract: Self = serde_json::from_slice(&bytes)
            .map_err(|error| format!("Parse task file {}: {error}", path.display()))?;
        if contract.acceptance_criteria.is_empty() {
            return Err(format!(
                "Task file {} requires at least one acceptance check.",
                path.display()
            ));
        }
        for check in &contract.acceptance_criteria {
            jiguang_platform::tools::validate_argv(&check.argv).map_err(|result| {
                format!(
                    "Task file {} check {:?}: {}",
                    path.display(),
                    check.id,
                    result.output
                )
            })?;
        }
        Ok(contract)
    }

    pub(crate) fn replace(self, task: &mut Task) {
        task.goal = self.goal;
        task.constraints = self.constraints;
        task.acceptance_criteria = self.acceptance_criteria;
    }
}

// Keep the durable and inline formats readable while rejecting mistyped fields in task files.
#[derive(Deserialize)]
#[serde(remote = "AcceptanceCriterion", deny_unknown_fields)]
struct StrictCheck {
    id: String,
    requirement: String,
    argv: Vec<String>,
    #[serde(default)]
    kind: Option<AcceptanceKind>,
    #[serde(default)]
    after_write: Option<String>,
}

fn strict_checks<'de, D: Deserializer<'de>>(
    input: D,
) -> Result<Vec<AcceptanceCriterion>, D::Error> {
    #[derive(Deserialize)]
    struct Check(#[serde(with = "StrictCheck")] AcceptanceCriterion);

    Vec::<Check>::deserialize(input)
        .map(|checks| checks.into_iter().map(|Check(check)| check).collect())
}
