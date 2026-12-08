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
    pub kind: Option<AcceptanceKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_write: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcceptanceKind {
    Behavior,
    CargoTest { name: String },
    IsolatedBehavior,
    IsolatedCargoTest { name: String },
}

impl AcceptanceCriterion {
    pub(crate) fn is_cargo_clippy(&self) -> bool {
        self.cargo_subcommand() == Some("clippy")
    }

    pub(crate) fn is_compile_check(&self) -> bool {
        self.id == "compile" || matches!(self.cargo_subcommand(), Some("build" | "check"))
    }

    fn cargo_subcommand(&self) -> Option<&str> {
        let [program, args @ ..] = self.argv.as_slice() else {
            return None;
        };
        if !matches!(
            Path::new(program)
                .file_name()
                .and_then(|name| name.to_str()),
            Some("cargo" | "cargo.exe")
        ) {
            return None;
        }
        let args = match args {
            [selector, rest @ ..] if selector.starts_with('+') => rest,
            _ => args,
        };
        args.first().map(String::as_str)
    }

    pub fn is_behavior(&self) -> bool {
        self.kind.is_some()
    }

    pub fn cargo_test_name(&self) -> Option<&str> {
        match self.kind.as_ref()? {
            AcceptanceKind::CargoTest { name } | AcceptanceKind::IsolatedCargoTest { name } => {
                Some(name)
            }
            AcceptanceKind::Behavior | AcceptanceKind::IsolatedBehavior => None,
        }
    }

    pub fn requires_isolation(&self) -> bool {
        matches!(
            self.kind,
            Some(AcceptanceKind::IsolatedBehavior | AcceptanceKind::IsolatedCargoTest { .. })
        )
    }
}

impl Task {
    pub fn criterion(&self, id: &str) -> Option<&AcceptanceCriterion> {
        self.acceptance_criteria.iter().find(|check| check.id == id)
    }

    pub(crate) fn compile_check(&self) -> Option<&AcceptanceCriterion> {
        self.criterion("compile").or_else(|| {
            self.acceptance_criteria
                .iter()
                .find(|check| check.is_compile_check())
        })
    }

    /// Strip a generated footer only when every line repeats a registered command.
    pub(crate) fn goal_without_registered_commands(&self) -> &str {
        let Some((goal, footer)) = self.goal.rsplit_once("\nRegistered checks:\n") else {
            return &self.goal;
        };
        if !footer.trim().is_empty()
            && footer.trim_end().lines().all(|line| {
                line.strip_prefix("- ")
                    .and_then(|line| line.split_once(": "))
                    .is_some_and(|(id, command)| {
                        self.criterion(id)
                            .is_some_and(|check| check.argv.join(" ") == command)
                    })
            })
        {
            goal.trim_end()
        } else {
            &self.goal
        }
    }

    pub(crate) fn has_registered_command_footer(&self) -> bool {
        self.goal_without_registered_commands().len() < self.goal.len()
    }

    pub(crate) fn names_path(&self, path: &Path) -> bool {
        let Some(name) = path.to_str() else {
            return false;
        };
        self.inline_references()
            .any(|reference| named_path(reference, name))
    }

    pub(crate) fn inline_references(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.goal.as_str())
            .chain(self.constraints.iter().map(String::as_str))
            .flat_map(|text| text.split('`').skip(1).step_by(2))
    }

    pub(crate) fn named_files(&self) -> Vec<String> {
        let mut files = std::collections::BTreeSet::new();
        for reference in self.inline_references() {
            if let Some((prefix, rest)) = reference.split_once('{')
                && let Some((names, suffix)) = rest.split_once('}')
            {
                files.extend(
                    names
                        .split(',')
                        .map(|name| format!("{prefix}{name}{suffix}"))
                        .filter(|path| is_named_file(path)),
                );
            } else if is_named_file(reference) {
                files.insert(reference.to_owned());
            }
        }
        files.into_iter().collect()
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
            if let Some(name) = check.cargo_test_name()
                && (name.is_empty()
                    || name.len() > 240
                    || name.chars().any(|ch| ch.is_whitespace() || ch.is_control()))
            {
                return Err(format!(
                    "Acceptance check {} requires an exact Cargo test name of at most 240 bytes.",
                    check.id
                ));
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

fn is_named_file(path: &str) -> bool {
    let dir = Path::new(path);
    path.len() <= 240
        && !path.contains(['{', '}', '\n', '\0'])
        && dir.extension().is_some()
        && dir
            .components()
            .all(|piece| matches!(piece, Component::Normal(_)))
}

fn named_path(reference: &str, path: &str) -> bool {
    if reference == path {
        return true;
    }
    let Some((prefix, alternatives)) = reference.split_once('{') else {
        return false;
    };
    let Some((names, suffix)) = alternatives.split_once('}') else {
        return false;
    };
    path.strip_prefix(prefix)
        .and_then(|path| path.strip_suffix(suffix))
        .is_some_and(|name| names.split(',').any(|part| part == name))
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

    #[test]
    fn task_projection_only_removes_exact_registered_commands() {
        let mut task: Task = serde_json::from_value(json!({
            "id": "fixture", "revision": 1, "constraints": [], "allowed_commands": [],
            "goal": "Fix behavior.\nKeep original assertions.\n\nRegistered checks:\n- regression: cargo test\n",
            "acceptance_criteria": [
                {"id": "compile", "requirement": "Compile", "argv": ["cargo", "check"]},
                {"id": "regression", "requirement": "Cover the failure", "argv": ["cargo", "test"]}
            ]
        }))
        .unwrap();
        let original = task.goal.clone();
        assert!(task.has_registered_command_footer());
        assert_eq!(
            task.goal_without_registered_commands(),
            "Fix behavior.\nKeep original assertions."
        );
        for goal in [
            format!("{original}- custom: echo yes\n"),
            format!("{original}Only run the check after editing.\n"),
            original.replace("cargo test", "cargo test --locked"),
        ] {
            task.goal = goal;
            assert_eq!(task.goal_without_registered_commands(), task.goal);
            assert!(!task.has_registered_command_footer());
        }
    }

    #[test]
    fn recognizes_registered_clippy_by_command_instead_of_criterion_name() {
        let mut check: AcceptanceCriterion = serde_json::from_value(json!({
            "id": "lint", "requirement": "Check quality", "argv": ["cargo", "clippy", "--locked"]
        }))
        .unwrap();
        assert!(check.is_cargo_clippy());
        check.argv = [
            "/opt/bin/cargo",
            "+stable",
            "clippy",
            "--",
            "-D",
            "warnings",
        ]
        .map(String::from)
        .to_vec();
        assert!(check.is_cargo_clippy());
        check.id = "quality".into();
        for argv in [
            &["cargo", "test", "--", "clippy"][..],
            &["sh", "-c", "cargo clippy"][..],
            &["cargo-clippy-wrapper", "clippy"][..],
            &[][..],
        ] {
            check.argv = argv.iter().map(ToString::to_string).collect();
            assert!(!check.is_cargo_clippy(), "{argv:?}");
        }
    }

    #[test]
    fn selects_a_registered_compile_check_without_treating_runtime_tests_as_builds() {
        let mut task: Task = serde_json::from_value(json!({
            "id": "fixture", "revision": 1, "goal": "Fix the crate.",
            "constraints": [], "allowed_commands": [],
            "acceptance_criteria": [
                {"id": "behavior", "requirement": "Exercise behavior", "argv": ["cargo", "test"]},
                {"id": "public-build", "requirement": "Build succeeds", "argv": ["cargo", "+stable", "check"]}
            ],
        }))
        .unwrap();
        assert_eq!(task.compile_check().unwrap().id, "public-build");
        task.acceptance_criteria[1].argv = ["cargo", "build"].map(String::from).to_vec();
        assert_eq!(task.compile_check().unwrap().id, "public-build");
        task.acceptance_criteria.pop();
        assert!(task.compile_check().is_none());
        task.acceptance_criteria[0].id = "compile".into();
        task.acceptance_criteria[0].argv = ["sh", "check.sh"].map(String::from).to_vec();
        assert_eq!(task.compile_check().unwrap().id, "compile");
    }
}
