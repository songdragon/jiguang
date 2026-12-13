//! User decisions are separate from the disposable index and from execution policy.
use super::*;
use crate::{Behavior, Catalog, Store};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

#[derive(Serialize, Deserialize)]
pub(super) struct Decision {
    pub id: String,
    pub path: String,
    pub action: String,
    anchor: String,
    command: Vec<String>,
    digest: String,
    conditions: Vec<String>,
}
impl Decision {
    pub fn matches(&self, g: &Recommendation) -> bool {
        self.anchor == g.anchor
            && self.command == g.check.argv
            && self.digest == g.check.digest
            && self.conditions == g.check.conditions
            && (self.id == g.id || self.path != g.path)
    }
}
pub(super) fn decisions(ws: &Workspace) -> Result<Vec<Decision>, String> {
    let path = ws.state.join("associations.sqlite3");
    if !path.try_exists().map_err(err)? {
        return Ok(vec![]);
    }
    let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(err)?;
    let mut stmt = db
        .prepare("SELECT data FROM choices ORDER BY id")
        .map_err(err)?;
    let mut result = vec![];
    for row in stmt.query_map([], |r| r.get::<_, String>(0)).map_err(err)? {
        result.push(serde_json::from_str(&row.map_err(err)?).map_err(err)?);
    }
    Ok(result)
}
fn save(ws: &Workspace, action: &str, items: &[&Recommendation]) -> Result<(), String> {
    let mut db = Connection::open(ws.state.join("associations.sqlite3")).map_err(err)?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS choices(id TEXT PRIMARY KEY,data TEXT NOT NULL)")
        .map_err(err)?;
    let tx = db.transaction().map_err(err)?;
    for g in items {
        if let Some(previous) = &g.previous_id
            && previous != &g.id
        {
            tx.execute("DELETE FROM choices WHERE id=?1", [previous])
                .map_err(err)?;
        }
        if action == "reset" {
            tx.execute("DELETE FROM choices WHERE id=?1", [&g.id])
                .map_err(err)?;
        } else {
            let d = Decision {
                id: g.id.clone(),
                path: g.path.clone(),
                action: action.into(),
                anchor: g.anchor.clone(),
                command: g.check.argv.clone(),
                digest: g.check.digest.clone(),
                conditions: g.check.conditions.clone(),
            };
            tx.execute(
                "INSERT OR REPLACE INTO choices VALUES(?1,?2)",
                params![g.id, serde_json::to_string(&d).map_err(err)?],
            )
            .map_err(err)?;
        }
    }
    tx.commit().map_err(err)
}

impl Discovery {
    fn selected<'a>(&'a self, ids: &[String]) -> Result<Vec<&'a Recommendation>, String> {
        if ids.is_empty() {
            return Err("Select one or more recommendation IDs.".into());
        }
        let selected: Vec<_> = self.groups.iter().filter(|g| ids.contains(&g.id)).collect();
        if selected.len() != ids.len() {
            return Err("Missing, duplicate or outdated recommendation ID. Refresh.".into());
        }
        Ok(selected)
    }
    async fn guard(
        &self,
        ws: &Workspace,
        work: &WorkControl,
    ) -> Result<jiguang_platform::workspace::WorktreeGuard, String> {
        let guard = crate::lock(ws)?;
        if self.root != sha256(ws.root.as_os_str().as_encoded_bytes())
            || self.snapshot != ws.snapshot(work).await?
            || self.revision != Project::registered(ws)?.as_ref().map(Project::revision)
        {
            return Err("Project or candidate changed. Refresh recommendations.".into());
        }
        Ok(guard)
    }
    /// Explicit preference only. Nothing in this method can register an argv.
    pub async fn decide(
        &self,
        ws: &Workspace,
        action: &str,
        ids: &[String],
        work: &WorkControl,
    ) -> Result<Value, String> {
        if !matches!(action, "saved" | "dismissed" | "deferred" | "reset") {
            return Err("Unknown decision.".into());
        }
        let _guard = self.guard(ws, work).await?;
        let selected = self.selected(ids)?;
        save(ws, action, &selected)?;
        Ok(json!({"decision":action,"associations":ids,"registered":false}))
    }
    /// Rebuild the exact merge from local facts. A preview file is never trusted as input.
    pub async fn propose(
        &self,
        ws: &Workspace,
        ids: &[String],
        confirm: Option<&str>,
        work: &WorkControl,
    ) -> Result<Value, String> {
        let _guard = self.guard(ws, work).await?;
        let selected = self.selected(ids)?;
        let mut catalog = match Project::registered(ws)? {
            Some(project) => {
                crate::ensure_idle(&project.store)?;
                if !project.store.blocked_edits(project.revision)?.is_empty() {
                    return Err("Resolve failed edits before changing registration.".into());
                }
                project.catalog
            }
            None => Catalog {
                version: 1,
                objective: "Protect the reviewed behavior of this project.".into(),
                behaviors: vec![],
            },
        };
        let changes = merge(&mut catalog, &selected)?;
        catalog.validate()?;
        let bytes = serde_json::to_vec(&catalog).map_err(err)?;
        if bytes.len() > 1024 * 1024 {
            return Err("Project definition exceeds 1 MiB.".into());
        }
        let pin = sha256(
            &serde_json::to_vec(&(
                crate::LANGUAGE_POLICY,
                &self.root,
                &self.base,
                &self.snapshot,
                self.revision,
                &catalog,
                &selected,
            ))
            .map_err(err)?,
        );
        let mut preview = json!({"revision":self.revision,"base":self.base,"snapshot":self.snapshot,"changes":changes,
            "catalog":catalog,"confirm":pin,"registered":false,"verify_after_work":false,
            "contract_policy":crate::LANGUAGE_POLICY,"notice":"UTF-8 limits, conditions and signed adjustments are shadow only. Reviewed premises may support explicit strengthen --apply. Review the full argv and paths. A new revision needs fresh verification and separate engine and automatic-check authorization."});
        if let Some(expected) = confirm {
            if expected != pin {
                return Err("Preview changed. Review the new proposal before confirming.".into());
            }
            if changes.is_empty() {
                return Err("Selected checks are already registered.".into());
            }
            work.check()?;
            if self.snapshot != ws.snapshot(work).await? {
                return Err("Candidate changed before registration. Refresh first.".into());
            }
            let revision = Store::open(&ws.state)?.register(&catalog, false)?;
            preview["registered"] = json!(true);
            preview["revision"] = json!(revision);
        }
        Ok(preview)
    }
}

fn merge(catalog: &mut Catalog, selected: &[&Recommendation]) -> Result<Vec<Value>, String> {
    let mut changes = vec![];
    for group in selected {
        let check = &group.check;
        if !matches!(group.decision.as_str(), "saved" | "new")
            || !check.available
            || check.assertions == 0
        {
            return Err("Review a current, eligible test before registration.".into());
        }
        let mut paths = vec![group.path.clone(), check.file.clone()];
        paths.sort();
        paths.dedup();
        if let Some(existing) = catalog
            .behaviors
            .iter_mut()
            .find(|b| b.argv == check.argv && b.cargo_test.as_ref() == Some(&check.name))
        {
            let added: Vec<_> = paths
                .into_iter()
                .filter(|p| {
                    !existing
                        .paths
                        .iter()
                        .any(|a| std::path::Path::new(p).starts_with(a))
                })
                .collect();
            if !added.is_empty() {
                changes.push(json!({"extend":existing.id,"add_paths":added}));
                existing.paths.extend(added);
            }
            continue;
        }
        let id = format!(
            "check-{}",
            &sha256(&serde_json::to_vec(&check.argv).map_err(err)?)[..16]
        );
        changes.push(json!({"add":id,"paths":paths,"argv":check.argv}));
        catalog.behaviors.push(Behavior {
            id,
            requirement: group.behavior.clone(),
            decision: format!(
                "Review {} against {} in {}",
                group.symbol, check.name, check.file
            ),
            paths,
            references: vec![],
            depends_on: vec![],
            argv: check.argv.clone(),
            cargo_test: Some(check.name.clone()),
            timeout_seconds: 300,
        });
    }
    Ok(changes)
}
