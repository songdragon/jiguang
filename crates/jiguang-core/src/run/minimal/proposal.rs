use super::*;

/// A short-lived, tool-free sampling session. Admission, deadlines and usage
/// receipts follow the normal model path. A proposal can never complete a task.
pub struct ProposalSession<M, S> {
    run: Run,
    work: WorkControl,
    ledger: Ledger,
    store: S,
    model: M,
}

impl<M: ModelAdapter, S: EventStore> ProposalSession<M, S> {
    pub fn start(
        settings: RunSettings,
        snapshot: Snapshot,
        mut store: S,
        control: &WorkControl,
        factory: impl FnOnce(&Run) -> Result<M, String>,
    ) -> Result<Self, String> {
        let task = crate::task::Task {
            id: uuid::Uuid::new_v4().to_string(),
            revision: 1,
            goal: "Propose test inputs".into(),
            constraints: vec![],
            acceptance_criteria: vec![],
            allowed_commands: vec![],
        };
        let mut run = Run {
            id: task.id.clone(),
            resumed_from: None,
            task_revision: task.revision,
            baseline: snapshot,
            baseline_diff: None,
            model: settings.model,
            profile: settings.profile,
            client: None,
            budget: settings.budget,
            user_input: String::new(),
            granted_commands: vec![],
            format_on_closeout: None,
            review_before_completion: false,
            repair_regression: None,
            acknowledge_uncertain: false,
        };
        if !matches!(run.model, ModelBinding::Fake { .. }) && !store.requires_usage_receipt() {
            return Err("A metered proposal requires reviewed pricing.".into());
        }
        let model = factory(&run)?;
        run.client = Some(model.client_id().into());
        let mut ledger = Ledger::create(&mut store, task, None)?;
        start_run(&mut ledger, &mut store, &run, &mut |_| {})?;
        let mut work = control.clone();
        let end = Instant::now() + Duration::from_secs(run.budget.seconds);
        work.deadline = Some(work.deadline.map_or(end, |d| d.min(end)));
        Ok(Self {
            run,
            work,
            ledger,
            store,
            model,
        })
    }

    pub fn id(&self) -> &str {
        &self.run.id
    }

    pub fn control(&self) -> &WorkControl {
        &self.work
    }

    pub async fn propose(
        &mut self,
        instructions: &str,
        context: serde_json::Value,
    ) -> Result<String, String> {
        self.work.check()?;
        let budget = &self.run.budget;
        let remaining = budget.remaining(&self.ledger);
        if let Some(reason) = model_budget_stop(budget, self.ledger.run_attempts, remaining) {
            return Err(reason);
        }
        let request = ModelRequest {
            items: vec![
                PromptItem::Instructions(instructions),
                PromptItem::TaskProjection(context),
            ],
            tools: &[],
            max_output_tokens: budget.initial_output(),
            allow_tools: false,
        };
        let (bytes, reservation) = prepare(
            &self.model,
            request,
            remaining,
            budget,
            budget.directional_room(&self.ledger),
        )
        .map_err(|(_, reason)| reason)?;
        let reply = ask(
            &mut self.ledger,
            &mut self.store,
            &mut self.model,
            bytes,
            reservation,
            None,
            &self.work,
            &self.run,
            &mut RunControl {
                work: &self.work,
                on_event: |_: &Envelope| {},
                on_text: |_: &str| {},
            },
        )
        .await?
        .map_err(|e| e.message)?;
        if self.store.requires_usage_receipt() && reply.usage.is_none() {
            return Err("Missing proposal usage receipt. The billing hold remains.".into());
        }
        if let Some(reason) = budget.usage_overrun(&self.ledger, None) {
            return Err(reason);
        }
        self.work.check()?;
        match reply.turn {
            ModelTurn::Finish { message } => Ok(message),
            _ => Err("Expected one final test proposal. No tools are authorized.".into()),
        }
    }
}
