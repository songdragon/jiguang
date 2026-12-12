//! The model-start event and hold commit in one transaction before network I/O.
//! A missing receipt (including a process crash) can never release money.
use jiguang_core::{
    event::{Envelope, Event},
    model::{CacheUsage, Usage},
};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(super) const SCHEMA:&str="
CREATE TABLE IF NOT EXISTS api_charges(
 task TEXT NOT NULL, seq INTEGER NOT NULL, run TEXT NOT NULL, currency TEXT NOT NULL,
 reserved INTEGER NOT NULL, settled INTEGER, tariff TEXT NOT NULL, manual INTEGER NOT NULL DEFAULT 0,
 PRIMARY KEY(task,seq));
CREATE INDEX IF NOT EXISTS charges_by_currency ON api_charges(currency);";

/// Caller-provided flat rate per token in billionths of a currency unit.
/// Use the maximum applicable input price, including cache writes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Price {
    pub currency: String,
    pub limit_nanos: u64,
    pub input_nanos: u64,
    pub cached_nanos: u64,
    pub output_nanos: u64,
}

impl Price {
    pub fn validate(&self) -> Result<(), String> {
        if self.currency.len() != 3
            || !self.currency.bytes().all(|b| b.is_ascii_uppercase())
            || self.cached_nanos > self.input_nanos
            || [self.limit_nanos, self.input_nanos, self.output_nanos].contains(&0)
            || self.limit_nanos > i64::MAX as u64
        {
            return Err("Invalid currency, rate or limit in pricing file.".into());
        }
        Ok(())
    }

    fn amount(&self, usage: Usage, cache: Option<CacheUsage>) -> Result<u64, String> {
        let cached = cache
            .and_then(|c| c.read_tokens)
            .filter(|c| *c <= usage.input_tokens)
            .unwrap_or(0);
        let total = (usage.input_tokens - cached)
            .saturating_mul(self.input_nanos)
            .saturating_add(cached.saturating_mul(self.cached_nanos))
            .saturating_add(usage.output_tokens.saturating_mul(self.output_nanos));
        if total > i64::MAX as u64 {
            return Err("Charge overflow".into());
        }
        Ok(total)
    }
}

fn err(e: rusqlite::Error) -> String {
    format!("Billing storage: {e}")
}

pub(super) fn observe(db: &Connection, price: &Price, item: &Envelope) -> Result<(), String> {
    match &item.event {
        Event::ModelStarted {
            token_reservation,
            input_bytes,
            ..
        } => {
            let bound =
                token_reservation.ok_or("Billing hold: model has no bounded token reservation.")?;
            let pending: bool = db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM api_charges WHERE settled IS NULL)",
                    [],
                    |r| r.get(0),
                )
                .map_err(err)?;
            if pending {
                return Err(
                    "Billing hold: reconcile the outstanding request before another paid call."
                        .into(),
                );
            }
            let spent: u64 = db
                .query_row(
                    "SELECT coalesce(sum(settled),0) FROM api_charges WHERE currency=?",
                    [&price.currency],
                    |r| r.get(0),
                )
                .map_err(err)?;
            // The byte-based allowance protects spend independently of the model context threshold.
            let reservation = price.amount(
                Usage {
                    input_tokens: bound.input.tokens.max(*input_bytes as u64),
                    output_tokens: bound.output_tokens,
                },
                None,
            )?;
            if reservation > price.limit_nanos.saturating_sub(spent) {
                return Err(
                    "Billing hold: the next request exceeds the authorized balance.".into(),
                );
            }
            db.execute("INSERT INTO api_charges(task,seq,run,currency,reserved,tariff) VALUES(?,?,?,?,?,?)",
                params![item.task_id,item.seq,item.run_id,price.currency,reservation,serde_json::to_string(price).map_err(|e|e.to_string())?]).map_err(err)?;
        }
        Event::ModelFinished {
            usage: Some(usage),
            cache_usage,
            ..
        } => {
            let total = price.amount(*usage, *cache_usage)?;
            let changed=db.execute("UPDATE api_charges SET settled=? WHERE task=? AND run=? AND settled IS NULL AND tariff=?",
                params![total,item.task_id,item.run_id,serde_json::to_string(price).map_err(|e|e.to_string())?]).map_err(err)?;
            if changed != 1 {
                return Err("Missing unique charge for this model receipt.".into());
            }
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn reconcile(db: &Connection, task: &str, seq: u64, nanos: u64) -> Result<(), String> {
    let n=db.execute("UPDATE api_charges SET settled=?,manual=1 WHERE task=? AND seq=? AND (settled IS NULL OR (manual=1 AND settled=?))",
        params![nanos,task,seq,nanos]).map_err(err)?;
    if n != 1 {
        return Err(
            "No matching unsettled charge or amount conflicts with existing receipt.".into(),
        );
    }
    Ok(())
}

pub(super) fn summary(db: &Connection) -> Result<Value, String> {
    let mut totals=db.prepare("SELECT currency,sum(coalesce(settled,0)),sum(CASE WHEN settled IS NULL THEN reserved ELSE 0 END),count(*) FROM api_charges GROUP BY currency ORDER BY currency").map_err(err)?;
    let currencies = totals
        .query_map([], |r| {
            Ok(
                json!({"currency":r.get::<_,String>(0)?,"settled_nanos":r.get::<_,u64>(1)?,
        "pending_nanos":r.get::<_,u64>(2)?,"requests":r.get::<_,u64>(3)?}),
            )
        })
        .map_err(err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(err)?;
    let mut rows = db
        .prepare("SELECT task,seq,currency,reserved FROM api_charges WHERE settled IS NULL")
        .map_err(err)?;
    let pending = rows
        .query_map([], |r| {
            Ok(
                json!({"task":r.get::<_,String>(0)?,"seq":r.get::<_,u64>(1)?,
        "currency":r.get::<_,String>(2)?,"reserved_nanos":r.get::<_,u64>(3)?}),
            )
        })
        .map_err(err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(err)?;
    Ok(json!({"currencies":currencies,"pending":pending}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::sqlite::SqliteStore;
    use jiguang_core::{
        event::{EventStore, Ledger},
        model::{InputEstimateMethod, InputTokenEstimate, TokenReservation},
        task::Task,
    };

    fn price() -> Price {
        Price {
            currency: "USD".into(),
            limit_nanos: 340,
            input_nanos: 2,
            cached_nanos: 1,
            output_nanos: 5,
        }
    }
    fn start() -> Event {
        Event::ModelStarted {
            attempt: 1,
            input_bytes: 100,
            cache_prefix: None,
            presented_source: vec![],
            tool_recovery_batch: None,
            completion_only: false,
            contract_review: false,
            token_reservation: Some(TokenReservation {
                input: InputTokenEstimate::new(80, InputEstimateMethod::EncodedBytes),
                output_tokens: 20,
            }),
        }
    }
    fn finish(usage: Option<Usage>) -> Event {
        Event::ModelFinished {
            usage,
            cache_usage: CacheUsage::reported(Some(10), None),
            error: None,
            input_sample: None,
            tool_rejection: None,
        }
    }
    #[test]
    fn charges_and_events_commit_together_and_survive_model_changes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("test.sqlite3");
        let mut db = SqliteStore::open(&file).unwrap();
        assert!(!db.requires_usage_receipt());
        let mut tariff = price();
        assert_eq!(
            tariff,
            serde_json::from_str(&serde_json::to_string(&tariff).unwrap()).unwrap()
        );
        db.set_pricing(Some(tariff.clone())).unwrap();
        assert!(db.requires_usage_receipt());
        let task = Task {
            id: "evt_1".into(),
            goal: "test".into(),
            revision: 1,
            acceptance_criteria: vec![],
            constraints: vec![],
            allowed_commands: vec![],
        };
        Ledger::create(&mut db, task, None).unwrap();
        db.append("evt_1", 1, Some("a"), &start()).unwrap();
        assert_eq!(db.billing().unwrap()["pending"][0]["reserved_nanos"], 300);
        db.append(
            "evt_1",
            2,
            Some("a"),
            &finish(Some(Usage {
                input_tokens: 20,
                output_tokens: 4,
            })),
        )
        .unwrap();
        assert_eq!(db.billing().unwrap()["currencies"][0]["settled_nanos"], 50);
        assert!(db.append("evt_1", 2, Some("a"), &finish(None)).is_err());
        assert!(db.append("evt_1", 3, Some("b"), &start()).is_err());
        assert_eq!(db.read("evt_1", 0).unwrap().len(), 3);
        tariff.currency = "CNY".into();
        db.set_pricing(Some(tariff)).unwrap();
        db.append("evt_1", 3, Some("b"), &start()).unwrap();
        db.append("evt_1", 4, Some("b"), &finish(None)).unwrap();
        drop(db);
        let mut db = SqliteStore::open(&file).unwrap();
        db.set_pricing(Some(Price {
            limit_nanos: 1000,
            ..price()
        }))
        .unwrap();
        assert!(
            db.append("evt_1", 5, Some("c"), &start())
                .unwrap_err()
                .contains("outstanding")
        );
        assert!(db.reconcile_charge("evt_1", 2, 1).is_err());
        db.reconcile_charge("evt_1", 4, 99).unwrap();
        db.reconcile_charge("evt_1", 4, 99).unwrap();
        assert!(db.reconcile_charge("evt_1", 4, 100).is_err());
        assert_eq!(db.billing().unwrap()["currencies"][0]["settled_nanos"], 99);
        db.append("evt_1", 5, Some("c"), &start()).unwrap();
        assert!(
            db.set_pricing(Some(Price {
                cached_nanos: 10,
                ..price()
            }))
            .is_err()
        );
    }
}
