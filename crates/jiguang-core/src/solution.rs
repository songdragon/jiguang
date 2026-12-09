//! Structured, provider-independent proposals for multi-step coding tasks.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    ports::{ChangePlan, SourceAnchor, SourceGap, ToolCall},
    tool_specs::ToolSpec,
};

mod arguments;
pub use arguments::decode_submission;
pub(crate) use arguments::diagnose;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Solution {
    pub problem: Problem,
    pub evidence: Vec<SourceEvidence>,
    pub approach: Approach,
    pub steps: Vec<Step>,
    pub revision_of: Option<Revision>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Problem {
    pub current: String,
    pub expected: Vec<Expected>,
    pub constraints: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Expected {
    pub id: String,
    pub observation: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceEvidence {
    pub id: String,
    pub read_execution_id: String,
    #[serde(
        default,
        deserialize_with = "present_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub path: Option<String>,
    #[serde(
        default,
        deserialize_with = "present_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub sha256: Option<String>,
    pub symbol: String,
    pub finding: String,
}

fn present_string<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<String>, D::Error> {
    String::deserialize(input).map(Some)
}

impl SourceEvidence {
    pub(crate) fn location(&self) -> Option<(&str, &str)> {
        Some((self.path.as_deref()?, self.sha256.as_deref()?))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Approach {
    pub flow: String,
    pub invariants: Vec<String>,
    pub failure_handling: String,
    pub tradeoff: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub id: String,
    pub covers: Vec<String>,
    pub behavior: String,
    pub entrypoint: String,
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_edits: Vec<String>,
    pub evidence_ids: Vec<String>,
    pub criterion_id: String,
    pub behavior_check: Option<BehaviorCheck>,
    pub gap: Option<SourceGap>,
}

impl Step {
    pub(crate) fn change_plan(&self, evidence: Vec<SourceAnchor>) -> ChangePlan {
        ChangePlan {
            behavior: self.behavior.clone(),
            entrypoint: self.entrypoint.clone(),
            paths: self.paths.clone(),
            criterion_id: self.criterion_id.clone(),
            evidence,
            gap: self.gap.clone(),
        }
    }

    pub(crate) fn behavior_call(&self) -> Option<ToolCall> {
        match self.behavior_check.as_ref()? {
            BehaviorCheck::Registered { criterion_id, .. }
                if criterion_id != &self.criterion_id =>
            {
                Some(ToolCall::Verify {
                    criterion_id: criterion_id.clone(),
                })
            }
            BehaviorCheck::AuthorizedCommand { argv, .. } => {
                Some(ToolCall::VerifyCommand { argv: argv.clone() })
            }
            BehaviorCheck::Registered { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BehaviorCheck {
    Registered {
        criterion_id: String,
        expected_signal: String,
    },
    AuthorizedCommand {
        argv: Vec<String>,
        expected_signal: String,
    },
}

impl BehaviorCheck {
    pub(crate) fn expected_signal(&self) -> &str {
        match self {
            Self::Registered {
                expected_signal, ..
            }
            | Self::AuthorizedCommand {
                expected_signal, ..
            } => expected_signal,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Revision {
    pub solution_id: String,
    pub version: u64,
    pub reason: String,
    pub receipt_ids: Vec<String>,
}

fn object(fields: Value, required: &[&str]) -> Value {
    json!({"type":"object","additionalProperties":false,"properties":fields,"required":required})
}

fn array(items: Value, max: usize) -> Value {
    json!({"type":"array","items":items,"minItems":1,"maxItems":max})
}

pub(crate) fn spec() -> ToolSpec {
    let string = json!({"type":"string","minLength":1});
    let integer = json!({"type":"integer","minimum":1});
    let issue = object(
        json!({"id":string,"observation":string}),
        &["id", "observation"],
    );
    let problem = object(
        json!({"current":string,"expected":array(issue,16),"constraints":{"type":"array","items":string,"maxItems":16}}),
        &["current", "expected", "constraints"],
    );
    let approach = object(
        json!({"flow":string,"invariants":array(string.clone(),12),"failure_handling":string,"tradeoff":{"anyOf":[string,{"type":"null"}]}}),
        &["flow", "invariants", "failure_handling"],
    );
    let source = object(
        json!({"id":string,"read_execution_id":{"type":"string","minLength":1,"description":"Execution ID of the successful read_file receipt. The runner binds its exact path and SHA-256."},
               "path":{"type":"string","minLength":1,"description":"Optional legacy assertion. Must match the receipt path exactly when supplied."},
               "sha256":{"type":"string","minLength":1,"description":"Optional legacy assertion. Must match the receipt SHA-256 exactly when supplied."},
               "symbol":{"type":"string","minLength":1,"description":"Copy an exact fragment from a complete numbered source line in that receipt, without the line number, markdown delimiters or inferred qualification."},
               "finding":string}),
        &["id", "read_execution_id", "symbol", "finding"],
    );
    let revision = object(
        json!({"solution_id":string,"version":integer,"reason":string,"receipt_ids":array(string.clone(),8)}),
        &["solution_id", "version", "reason", "receipt_ids"],
    );
    let registered = object(
        json!({"kind":{"type":"string","enum":["registered"]},"criterion_id":string,"expected_signal":string}),
        &["kind", "criterion_id", "expected_signal"],
    );
    let authorized = object(
        json!({"kind":{"type":"string","enum":["authorized_command"]},"argv":array(string.clone(),32),"expected_signal":string}),
        &["kind", "argv", "expected_signal"],
    );
    let gap = object(
        json!({"path":string,"question":string,"symbol":string,"start_line":integer,"end_line":integer}),
        &["path", "question", "symbol", "start_line", "end_line"],
    );
    let step = object(
        json!({"id":string,"covers":array(string.clone(),16),"behavior":string,
               "entrypoint":{"type":"string","minLength":1,"description":"An existing workspace-relative file path included in both paths and the cited source evidence."},"paths":array(string.clone(),6),"evidence_ids":array(string.clone(),6),
               "required_edits":{"type":"array","items":string,"maxItems":6,"description":"Optional subset of paths that must each have a confirmed net edit before the step can automatically verify or finish. Declare it for coupled multi-file changes."},
               "criterion_id":string,"behavior_check":{"anyOf":[registered,authorized,{"type":"null"}]},
               "gap":{"anyOf":[gap,{"type":"null"}]}}),
        &[
            "id",
            "covers",
            "behavior",
            "entrypoint",
            "paths",
            "evidence_ids",
            "criterion_id",
        ],
    );
    let solution = object(
        json!({"problem":problem,"approach":approach,"evidence":array(source,24),"steps":array(step,12),
               "revision_of":{"anyOf":[revision,{"type":"null"}]}}),
        &["problem", "approach", "evidence", "steps"],
    );
    ToolSpec {
        name: "submit_solution",
        description: "Submit the complete grounded solution in its own call. Cite successful current read receipts. List ordered steps; the runner dispatches plan_change. To revise, reference the accepted version and contradictory tool receipts.",
        parameters: object(json!({"solution":solution}), &["solution"]),
    }
}

/// The adaptive profile can bind future steps once their source is relevant.
pub(crate) fn adaptive_spec() -> ToolSpec {
    let mut tool = spec();
    tool.description = "Use for dependent changes that need a shared plan. Cite current reads for the first active step. A future step can use an empty evidence_ids array; read its entry point when the step becomes active. The runner dispatches plan_change. Revise only when evidence invalidates the plan.";
    let step = &mut tool.parameters["properties"]["solution"]["properties"]["steps"]["items"]["properties"];
    step["entrypoint"]["description"] = json!(
        "A workspace-relative file in paths. Cite a current read for the active step; read a future entry point when it becomes active."
    );
    step["evidence_ids"]["minItems"] = json!(0);
    step["evidence_ids"]["description"] = json!(
        "IDs of current source receipts for the active step. Use [] to defer a future step's source binding."
    );
    tool
}

/// Links a locally scheduled plan to the proposal that selected it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepBinding {
    pub solution_id: String,
    pub version: u64,
    pub task_revision: u64,
    pub step_id: String,
}
