//! Inject the CLI's own run loop into the workbench without a second process,
//! duplicate workspace lock or native-session emulation.
use crate::{NativeTurn, Project, Report};
use jiguang_core::{
    model::ModelBinding,
    ports::WorkControl,
    run::{RunOutcome, RunReport, RunSettings},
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
        model: &ModelBinding,
    ) -> Result<Option<Price>, String> {
        if self.store.bound(&task.id)? != Some(self.revision) || task.revision != 1 {
            return Err(
                "Previous workbench task no longer matches this revision. Start a new /work task."
                    .into(),
            );
        }
        let config = self.engine()?.ok_or("Workbench engine is disabled.")?;
        if config.settings.model != *model {
            return Err(
                "Select this model with project engine enable before resuming the workbench task."
                    .into(),
            );
        }
        Ok(config.pricing)
    }
}
