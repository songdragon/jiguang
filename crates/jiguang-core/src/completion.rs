use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::{
    ports::{Artifact, Effect, Snapshot, ToolCall, ToolExchange, ToolResult, ToolStatus},
    task::Task,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerifiedCheck {
    pub criterion_id: String,
    pub argv: Vec<String>,
    pub artifacts: Vec<Artifact>,
}

pub fn missing(task: &Task, history: &[ToolExchange], snapshot: &Snapshot) -> Vec<String> {
    let evidence = current_evidence(history, snapshot);
    task.acceptance_criteria
        .iter()
        .filter(|check| !evidence.contains_key(check.id.as_str()))
        .map(|check| check.id.clone())
        .collect()
}

pub(crate) fn verified(
    task: &Task,
    history: &[ToolExchange],
    snapshot: &Snapshot,
) -> Vec<VerifiedCheck> {
    let evidence = current_evidence(history, snapshot);
    task.acceptance_criteria
        .iter()
        .filter_map(|check| {
            evidence.get(check.id.as_str()).map(|result| VerifiedCheck {
                criterion_id: check.id.clone(),
                argv: check.argv.clone(),
                artifacts: result.artifacts.clone(),
            })
        })
        .collect()
}

fn current_evidence<'a>(
    history: &'a [ToolExchange],
    snapshot: &Snapshot,
) -> HashMap<&'a str, &'a ToolResult> {
    let mut evidence = HashMap::new();
    for exchange in history {
        if exchange.result.status == ToolStatus::Uncertain {
            evidence.clear();
        }
        match &exchange.intent.call {
            ToolCall::Verify { criterion_id } => {
                if exchange.result.status == ToolStatus::Ok
                    && exchange.result.verification.as_ref() == Some(snapshot)
                {
                    evidence.insert(criterion_id.as_str(), &exchange.result);
                } else {
                    evidence.remove(criterion_id.as_str());
                }
            }
            ToolCall::RunCommand { .. } if exchange.intent.effect == Effect::Command => {
                evidence.clear();
            }
            _ => {}
        }
    }
    evidence
}
