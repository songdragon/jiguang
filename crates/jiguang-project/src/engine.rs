//! Inject the CLI's own run loop into the workbench without a second process,
//! duplicate workspace lock or native-session emulation.
use crate::{NativeTurn, Project, Report};
use jiguang_core::{
    model::ModelBinding,
    ports::WorkControl,
    run::{Budget, RunOutcome, RunReport, RunSettings, TaskTokenLimits},
    task::Task,
};
use jiguang_platform::{
    storage::{billing::Price, sqlite::SqliteStore},
    workspace::Workspace,
};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct EngineProfile {
    #[serde(flatten)]
    pub settings: RunSettings,
    pub pricing: Option<Price>,
}

impl EngineProfile {
    fn validate(&self) -> Result<(), String> {
        match (&self.settings.model, &self.pricing) {
            (ModelBinding::Fake { .. }, None) => Ok(()),
            (ModelBinding::Fake { .. }, Some(_)) => Err("Fake is never billed.".into()),
            (_, None) => Err("Paid workbench turns require --pricing <reviewed.json>.".into()),
            (_, Some(price)) => price.validate(),
        }
    }
}

pub type Engine = fn(EngineJob, WorkControl) -> Result<(RunOutcome, Option<RunReport>), String>;

pub struct EngineJob {
    pub workspace: Workspace,
    pub settings: RunSettings,
    pub task: Task,
}

impl Project {
    pub fn set_engine(&self, settings: Option<&EngineProfile>) -> Result<(), String> {
        let _guard = self.acquire()?;
        if let Some(config) = settings {
            config.validate()?;
        }
        self.store.set_engine(self.revision, settings)
    }

    pub fn engine(&self) -> Result<Option<EngineProfile>, String> {
        self.current()?;
        let config = self.store.engine(self.revision)?;
        if let Some(c) = &config {
            c.validate()?;
        }
        Ok(config)
    }

    pub fn billing(&self) -> Result<serde_json::Value, String> {
        let file = self.workspace.state.join("tasks.sqlite3");
        if !file.try_exists().map_err(crate::store::err)? {
            return Ok(serde_json::json!({"currencies":[],"pending":[]}));
        }
        SqliteStore::open(&file)?.billing()
    }

    pub fn engine_status(&self) -> Result<String, String> {
        let bill = self.billing()?;
        let pending = bill["pending"].as_array().map_or(0, Vec::len);
        let Some(config) = self.engine()? else {
            return Ok(format!("Engine disabled · {pending} outstanding requests"));
        };
        let model = match &config.settings.model {
            ModelBinding::Responses { model, .. }
            | ModelBinding::Messages { model, .. }
            | ModelBinding::DeepSeek { model, .. } => model,
            ModelBinding::Fake { .. } => {
                return Ok(format!("Fake · offline · {pending} outstanding requests"));
            }
        };
        let price = config.pricing.ok_or("Missing engine pricing.")?;
        let amounts = bill["currencies"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|row| row["currency"] == price.currency);
        let total = |key: &str| amounts.and_then(|v| v[key].as_u64()).unwrap_or(0);
        let room = price
            .limit_nanos
            .saturating_sub(total("pending_nanos"))
            .saturating_sub(total("settled_nanos"));
        Ok(format!(
            "{model} · {} {}.{:09} available · {pending} outstanding requests",
            price.currency,
            room / 1_000_000_000,
            room % 1_000_000_000
        ))
    }

    pub fn settle(&self, task: &str, seq: u64, nanos: u64) -> Result<(), String> {
        let _guard = self.acquire()?;
        SqliteStore::open(&self.workspace.state.join("tasks.sqlite3"))?
            .reconcile_charge(task, seq, nanos)
    }

    pub fn prepare_engine(
        &self,
        owner: &NativeTurn,
        report: &Report,
        selector: &str,
        packed: String,
    ) -> Result<EngineJob, String> {
        if self.store.pending()?.as_deref() != Some(&owner.turn) {
            return Err("An active worktree owner is required.".into());
        }
        let settings = self
            .engine()?
            .ok_or("Enable this catalog with jiguang project engine enable first.")?;
        let mut task = self.task(report, selector, owner.turn.clone(), packed)?;
        // The daemon already included the reviewed brief in the budgeted context.
        task.constraints.clear();
        self.bind_task(&task.id)?;
        Ok(EngineJob {
            workspace: self.workspace.clone(),
            settings: settings.settings,
            task,
        })
    }

    /// Recheck the private grant even on explicit CLI resume. A new definition
    /// requires a fresh task instead of reusing an old task's command list.
    pub fn authorize_run(
        &self,
        task: &Task,
        settings: &mut RunSettings,
        previous: Option<&RunSettings>,
    ) -> Result<Option<Price>, String> {
        if self.store.bound(&task.id)? != Some(self.revision) || task.revision != 1 {
            return Err(
                "Previous workbench task no longer matches this revision. Start a new /work task."
                    .into(),
            );
        }
        let config = self.engine()?.ok_or("Workbench engine is disabled.")?;
        if config.settings.model != settings.model || config.settings.profile != settings.profile {
            return Err(
                "Select this model and profile with project engine enable before resuming the workbench task."
                    .into(),
            );
        }
        // CLI overrides can narrow a grant, never reset prior task ceilings.
        if let Some(saved) = previous {
            restrict(&mut settings.budget, &saved.budget)?;
        }
        restrict(&mut settings.budget, &config.settings.budget)?;
        Ok(config.pricing)
    }
}

fn restrict(requested: &mut Budget, cap: &Budget) -> Result<(), String> {
    if requested.uses_task_token_budget() != cap.uses_task_token_budget() {
        return Err("The workbench token accounting scope changed. Start a new /work task.".into());
    }
    requested.steps = requested.steps.min(cap.steps);
    requested.tools = requested.tools.min(cap.tools);
    requested.seconds = requested.seconds.min(cap.seconds);
    requested.request_seconds = requested.request_seconds.min(cap.request_seconds);
    requested.input_bytes = requested.input_bytes.min(cap.input_bytes);
    requested.output_tokens = requested.output_tokens.min(cap.output_tokens);
    requested.tokens = requested.tokens.min(cap.tokens);
    if let Some(limit) = cap.task_tokens {
        requested.task_tokens = Some(requested.task_tokens.unwrap_or(limit).min(limit));
    }
    if let Some(limit) = cap.task_token_limits {
        let current = requested.task_token_limits.unwrap_or(limit);
        requested.task_token_limits = Some(TaskTokenLimits {
            input_tokens: current.input_tokens.min(limit.input_tokens),
            output_tokens: current.output_tokens.min(limit.output_tokens),
            input_margin_bps: current.input_margin_bps.max(limit.input_margin_bps),
        });
    }
    if let Some(window) = cap.model_policy.as_ref().and_then(|p| p.window)
        && let Some(policy) = requested.model_policy.take()
    {
        requested.model_policy = Some(policy.with_configured_window(window.context_tokens));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workbench_intersects_grants_without_replenishing_cumulative_caps() {
        let mut requested = Budget {
            steps: 8,
            tools: 2,
            task_tokens: Some(4000),
            task_token_limits: Some(TaskTokenLimits {
                input_tokens: 900,
                output_tokens: 400,
                input_margin_bps: Some(250),
            }),
            ..Budget::default()
        };
        let grant = Budget {
            steps: 1,
            tools: 4,
            seconds: 20,
            request_seconds: 10,
            tokens: 900,
            input_bytes: 2000,
            output_tokens: 300,
            task_tokens: Some(3000),
            task_token_limits: Some(TaskTokenLimits {
                input_tokens: 800,
                output_tokens: 500,
                input_margin_bps: Some(500),
            }),
            ..Budget::default()
        };
        restrict(&mut requested, &grant).unwrap();
        assert_eq!(
            (
                requested.steps,
                requested.tools,
                requested.seconds,
                requested.request_seconds
            ),
            (1, 2, 20, 10)
        );
        assert_eq!(
            (
                requested.tokens,
                requested.input_bytes,
                requested.output_tokens
            ),
            (900, 2000, 300)
        );
        assert_eq!(requested.task_tokens, Some(3000));
        let limits = requested.task_token_limits.unwrap();
        assert_eq!(
            (
                limits.input_tokens,
                limits.output_tokens,
                limits.input_margin_bps
            ),
            (800, 400, Some(500))
        );
        let mut switched = grant;
        switched.model_policy = Some(jiguang_core::model_policy::ModelContextPolicy::resolve(
            &ModelBinding::Fake { script: "x".into() },
        ));
        assert!(restrict(&mut requested, &switched).is_err());
    }
}
