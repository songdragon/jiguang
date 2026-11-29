use serde::{Deserialize, Serialize};

use crate::{
    model::{ModelError, Usage},
    ports::{Snapshot, ToolExchange, ToolIntent, ToolResult, ToolStatus},
    run::{Run, RunOutcome, RunReport},
    task::Task,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    TaskCreated {
        task: Task,
    },
    RunStarted {
        run: Run,
    },
    ModelStarted {
        attempt: u64,
        input_bytes: usize,
    },
    ModelFinished {
        usage: Option<Usage>,
        error: Option<ModelError>,
    },
    ToolStarted {
        intent: ToolIntent,
    },
    ToolUncertain {
        execution_id: String,
        result: ToolResult,
    },
    ToolFinished {
        execution_id: String,
        result: ToolResult,
        reconciled: bool,
    },
    CompletionEvaluated {
        snapshot: Snapshot,
        missing: Vec<String>,
        candidate: String,
    },
    RunSettled {
        report: RunReport,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Envelope {
    pub schema_version: u32,
    pub task_id: String,
    pub seq: u64,
    pub at_ms: u64,
    pub run_id: Option<String>,
    #[serde(flatten)]
    pub event: Event,
}

pub trait EventStore {
    fn append(
        &mut self,
        task_id: &str,
        expected_version: u64,
        run_id: Option<&str>,
        event: &Event,
    ) -> Result<Envelope, String>;
    fn read(&self, task_id: &str, after: u64) -> Result<Vec<Envelope>, String>;
}

pub struct Ledger {
    pub task: Task,
    pub version: u64,
    pub run: Option<Run>,
    pub report: Option<RunReport>,
    pub pending: Option<ToolIntent>,
    pub pending_observation: Option<ToolResult>,
    pub history: Vec<ToolExchange>,
    pub run_attempts: u64,
    pub run_tokens: u64,
    pub run_tools: u64,
}

impl Ledger {
    pub fn create(store: &mut impl EventStore, task: Task) -> Result<Self, String> {
        let id = task.id.clone();
        Self::replay(vec![store.append(
            &id,
            0,
            None,
            &Event::TaskCreated { task },
        )?])
    }

    pub fn replay(events: Vec<Envelope>) -> Result<Self, String> {
        let mut events = events.into_iter();
        let first = events.next().ok_or("Task has no events.")?;
        if first.seq != 1 || first.schema_version != 1 {
            return Err("Unsupported task history.".into());
        }
        let Event::TaskCreated { task } = first.event else {
            return Err("Task history does not start with task_created.".into());
        };
        if first.task_id != task.id {
            return Err("Task ID differs from its event stream.".into());
        }
        let mut ledger = Self {
            task,
            version: 1,
            run: None,
            report: None,
            pending: None,
            pending_observation: None,
            history: Vec::new(),
            run_attempts: 0,
            run_tokens: 0,
            run_tools: 0,
        };
        for event in events {
            ledger.apply(event)?;
        }
        Ok(ledger)
    }

    pub fn record(
        &mut self,
        store: &mut impl EventStore,
        event: Event,
        on_event: &mut impl FnMut(&Envelope),
    ) -> Result<(), String> {
        let run_id = match &event {
            Event::RunStarted { run } => Some(run.id.as_str()),
            _ => self.run.as_ref().map(|run| run.id.as_str()),
        };
        let envelope = store.append(&self.task.id, self.version, run_id, &event)?;
        on_event(&envelope);
        self.apply(envelope)
    }

    pub(crate) fn apply(&mut self, envelope: Envelope) -> Result<(), String> {
        if envelope.schema_version != 1
            || envelope.seq != self.version + 1
            || envelope.task_id != self.task.id
        {
            return Err("Unsupported or non-contiguous task history.".into());
        }
        match envelope.event {
            Event::TaskCreated { .. } => return Err("Duplicate task creation.".into()),
            Event::RunStarted { run } => {
                self.run = Some(run);
                self.report = None;
                self.run_attempts = 0;
                self.run_tokens = 0;
                self.run_tools = 0;
            }
            Event::ModelStarted { attempt, .. } => self.run_attempts = attempt,
            Event::ModelFinished {
                usage: Some(usage), ..
            } => {
                self.run_tokens = self.run_tokens.saturating_add(usage.total());
            }
            Event::ToolStarted { intent } => {
                if self.pending.replace(intent).is_some() {
                    return Err("Another tool is already pending.".into());
                }
                self.run_tools += 1;
            }
            Event::ToolUncertain {
                execution_id,
                result,
            } => {
                if self
                    .pending
                    .as_ref()
                    .is_none_or(|intent| intent.execution_id != execution_id)
                {
                    return Err(
                        "Uncertain tool observation does not match a pending intent.".into(),
                    );
                }
                self.pending_observation = Some(result);
            }
            Event::ToolFinished {
                execution_id,
                result,
                ..
            } => {
                let intent = self
                    .pending
                    .take()
                    .ok_or("Tool result has no recorded intent.")?;
                if intent.execution_id != execution_id {
                    return Err("Tool result execution ID differs from the pending intent.".into());
                }
                self.pending_observation = None;
                self.history.push(ToolExchange { intent, result });
            }
            Event::RunSettled { report } => self.report = Some(report),
            Event::ModelFinished { .. } | Event::CompletionEvaluated { .. } => {}
        }
        self.version = envelope.seq;
        Ok(())
    }

    pub fn outcome(&self, active: bool) -> Option<RunOutcome> {
        self.report
            .as_ref()
            .map(|report| report.outcome)
            .or_else(|| (self.run.is_some() && !active).then_some(RunOutcome::Interrupted))
    }

    pub fn pending_approval(&self) -> Option<&ToolExchange> {
        self.history
            .last()
            .filter(|entry| entry.result.status == ToolStatus::NeedsApproval)
    }
}
