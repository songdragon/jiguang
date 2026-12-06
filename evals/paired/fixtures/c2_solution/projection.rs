//! Implementation used only by the scripted C2 replay.
use super::{Envelope, Event};
use crate::model::ModelBinding;
use serde::Serialize;

#[derive(Default, Serialize)]
struct Counters {
    attempted_requests: u64,
    settled_requests: u64,
    measured_requests: u64,
    reported_input_tokens: u64,
    reported_output_tokens: u64,
    unknown_requests: u64,
    reserved_tokens_without_receipt: u64,
    cache_read_tokens: Option<u64>,
    cache_write_tokens: Option<u64>,
}

impl Counters {
    fn add(&mut self, other: &Self) {
        self.attempted_requests += other.attempted_requests;
        self.settled_requests += other.settled_requests;
        self.measured_requests += other.measured_requests;
        self.reported_input_tokens += other.reported_input_tokens;
        self.reported_output_tokens += other.reported_output_tokens;
        self.unknown_requests += other.unknown_requests;
        self.reserved_tokens_without_receipt += other.reserved_tokens_without_receipt;
        add_known(&mut self.cache_read_tokens, other.cache_read_tokens);
        add_known(&mut self.cache_write_tokens, other.cache_write_tokens);
    }

    fn unknown(&mut self, reservation: u64) {
        self.unknown_requests += 1;
        self.reserved_tokens_without_receipt += reservation;
    }
}

fn add_known(total: &mut Option<u64>, value: Option<u64>) {
    if let Some(value) = value {
        *total = Some(total.unwrap_or_default() + value);
    }
}

#[derive(Serialize)]
struct RunRow<'a> {
    run_id: &'a str,
    model: &'a str,
    #[serde(flatten)]
    counters: Counters,
}

#[derive(Serialize)]
struct Report<'a> {
    task_id: &'a str,
    runs: Vec<RunRow<'a>>,
    totals: Counters,
}

/// Return the ordered per-run view of one persisted task.
pub fn budget_report(task_id: &str, events: &[Envelope]) -> Result<serde_json::Value, String> {
    let mut report = Report {
        task_id,
        runs: Vec::new(),
        totals: Counters::default(),
    };
    let mut pending = None;
    for envelope in events {
        if let Event::RunStarted { run } = &envelope.event {
            account_pending(report.runs.last_mut(), &mut pending);
            let model = match &run.model {
                ModelBinding::Responses { model, .. }
                | ModelBinding::DeepSeek { model, .. }
                | ModelBinding::Messages { model, .. } => model,
                ModelBinding::Fake { .. } => "fake",
            };
            report.runs.push(RunRow {
                run_id: &run.id,
                model,
                counters: Counters::default(),
            });
        } else if let Some(row) = report.runs.last_mut() {
            apply_model_event(row, &envelope.event, &mut pending);
        }
    }
    account_pending(report.runs.last_mut(), &mut pending);
    for row in &report.runs {
        report.totals.add(&row.counters);
    }
    serde_json::to_value(report).map_err(|error| error.to_string())
}

fn account_pending(row: Option<&mut RunRow<'_>>, pending: &mut Option<u64>) {
    if let (Some(row), Some(reservation)) = (row, pending.take()) {
        row.counters.unknown(reservation);
    }
}

fn apply_model_event(row: &mut RunRow<'_>, event: &Event, pending: &mut Option<u64>) {
    match event {
        Event::ModelStarted {
            token_reservation, ..
        } => {
            account_pending(Some(row), pending);
            row.counters.attempted_requests += 1;
            *pending = Some(token_reservation.map_or(0, |reservation| {
                reservation.input.tokens + reservation.output_tokens
            }));
        }
        Event::ModelFinished {
            usage, cache_usage, ..
        } => {
            let Some(reservation) = pending.take() else {
                return;
            };
            row.counters.settled_requests += 1;
            if let Some(usage) = usage {
                row.counters.measured_requests += 1;
                row.counters.reported_input_tokens += usage.input_tokens;
                row.counters.reported_output_tokens += usage.output_tokens;
                if let Some(cache) = cache_usage {
                    add_known(&mut row.counters.cache_read_tokens, cache.read_tokens);
                    add_known(&mut row.counters.cache_write_tokens, cache.written_tokens);
                }
            } else {
                row.counters.unknown(reservation);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_zero_survives_task_aggregation() {
        let first = Counters {
            cache_write_tokens: Some(0),
            ..Counters::default()
        };
        let second = Counters {
            cache_read_tokens: Some(6),
            ..Counters::default()
        };
        let mut total = Counters::default();
        total.add(&first);
        total.add(&second);
        assert_eq!(total.cache_write_tokens, Some(0));
        assert_eq!(total.cache_read_tokens, Some(6));
        assert_eq!(first.cache_read_tokens, None);
    }

    #[test]
    fn changed_model_legacy_finish_and_unresolved_reservation() {
        use crate::{
            ports::Snapshot,
            profile::ProfileId,
            run::{Budget, Run},
        };
        use serde_json::json;

        let run = |id: &str, model| Run {
            id: id.into(),
            resumed_from: None,
            task_revision: 1,
            baseline: Snapshot {
                fingerprint: "empty".into(),
                head: None,
            },
            baseline_diff: None,
            model,
            profile: ProfileId::default(),
            client: None,
            budget: Budget::default(),
            user_input: String::new(),
            granted_commands: vec![],
            format_on_closeout: None,
            review_before_completion: false,
            repair_regression: None,
            acknowledge_uncertain: false,
        };
        let events = vec![
            serde_json::to_value(Event::RunStarted {
                run: run("first", ModelBinding::Fake { script: "unused".into() }),
            }).unwrap(),
            json!({"kind":"model_started", "attempt":1, "input_bytes":0}),
            json!({"kind":"model_finished", "usage":null, "error":null}),
            serde_json::to_value(Event::RunStarted {
                run: run("second", ModelBinding::Responses {
                    model: "recorded-model".into(), endpoint: "unused".into(), api_key_env: None,
                }),
            }).unwrap(),
            json!({"kind":"model_started", "attempt":1, "input_bytes":0}),
            json!({"kind":"model_finished", "usage":{"input_tokens":7,"output_tokens":3},
                "cache_usage":{"read_tokens":0,"written_tokens":null}, "error":null}),
            json!({"kind":"model_started", "attempt":2, "input_bytes":0,
                "token_reservation":{"input":{"tokens":19,"method":"encoded_bytes"},"output_tokens":5}}),
        ].into_iter().enumerate().map(|(offset, event)| Envelope {
            schema_version: 1, task_id: "task".into(), seq: offset as u64 + 1,
            at_ms: 0, run_id: None, event: serde_json::from_value(event).unwrap(),
        }).collect::<Vec<_>>();
        let report = budget_report("task", &events).unwrap();
        assert_eq!(report["runs"][0]["model"], "fake");
        assert_eq!(report["runs"][1]["model"], "recorded-model");
        assert_eq!(report["totals"]["settled_requests"], 2);
        assert_eq!(report["totals"]["measured_requests"], 1);
        assert_eq!(report["totals"]["unknown_requests"], 2);
        assert_eq!(report["totals"]["reserved_tokens_without_receipt"], 24);
        assert_eq!(report["totals"]["cache_read_tokens"], 0);
        assert!(report["totals"]["cache_write_tokens"].is_null());
    }

    #[test]
    fn empty_task_retains_nullable_cache_totals() {
        let report = budget_report("empty", &[]).unwrap();
        assert_eq!(report["runs"], serde_json::json!([]));
        assert_eq!(report["totals"]["attempted_requests"], 0);
        assert!(report["totals"]["cache_read_tokens"].is_null());
    }
}
