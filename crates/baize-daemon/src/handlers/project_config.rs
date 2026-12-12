use crate::{
    helpers::{bad_request, format_error_chain, internal_error, not_found, ok_json, with_store},
    state::AppState,
};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use baize_core::{BaizeEvent, WorkspaceId};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigRequest {
    action: String,
    #[serde(default)]
    replace: Vec<String>,
    plan_id: Option<String>,
    backup_id: Option<String>,
}

pub async fn inspect(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> (StatusCode, Json<Value>) {
    dispatch(
        state,
        WorkspaceId(id),
        ConfigRequest {
            action: "plan".into(),
            replace: vec![],
            plan_id: None,
            backup_id: None,
        },
    )
    .await
}

pub async fn change(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(request): Json<ConfigRequest>,
) -> (StatusCode, Json<Value>) {
    dispatch(state, WorkspaceId(id), request).await
}

async fn dispatch(
    state: AppState,
    id: WorkspaceId,
    request: ConfigRequest,
) -> (StatusCode, Json<Value>) {
    match tokio::task::spawn_blocking(move || execute(&state, &id, request)).await {
        Ok(response) => response,
        Err(_) => internal_error("Project configuration worker failed".into()),
    }
}

fn execute(
    state: &AppState,
    id: &WorkspaceId,
    request: ConfigRequest,
) -> (StatusCode, Json<Value>) {
    if !matches!(
        request.action.as_str(),
        "plan" | "apply" | "restore" | "history"
    ) {
        return bad_request("Expected action plan, apply, history or restore");
    }
    if (request.action == "apply" && request.plan_id.as_deref().is_none_or(str::is_empty))
        || (request.action == "restore" && request.backup_id.as_deref().is_none_or(str::is_empty))
    {
        return bad_request("Apply requires plan_id; restore requires backup_id");
    }
    if request.replace.len() > 128 {
        return bad_request("Too many replacement names");
    }
    let (root, backup_root) = match with_store(state, |store| {
        let Some(workspace) = store.get_workspace(id)? else {
            return Ok(None);
        };
        Ok(store
            .get_primary_project(&workspace)?
            .map(|project| (project.root, store.project_config_backup_dir())))
    }) {
        Ok(Some(root)) => root,
        Ok(None) => return not_found("Workspace or project not found"),
        Err(error) => return internal_error(format_error_chain(error.as_ref())),
    };
    // Read-only filesystem I/O must not hold the daemon-wide storage mutex.
    let result = (|| -> anyhow::Result<Value> {
        if matches!(request.action.as_str(), "history" | "plan") {
            #[cfg(test)]
            tests::before_read_only_io();
        }
        if request.action == "history" {
            return Ok(
                json!({"backups":baize_config::project::history(&root,&backup_root)?,"preview_only":true}),
            );
        }
        if request.action == "plan" {
            return Ok(
                json!({"project_config":baize_config::project::plan(&root,&request.replace)?,"preview_only":true}),
            );
        }
        // Keep the check and mutation atomic with TurnGuard::begin. Releasing this
        // lock would permit a provider turn to start while its config is replaced.
        with_store(state, |store| {
            anyhow::ensure!(!store.has_active_execution_in_workspace(id)?,"Workspace has a running or uncertain execution; wait for confirmed stop or reconcile before changing provider configuration");
            let change = if request.action == "apply" {
                baize_config::project::apply(
                    &root,
                    request.plan_id.as_deref().unwrap_or_default(),
                    &request.replace,
                    &backup_root,
                )?
            } else {
                baize_config::project::restore(
                    &root,
                    request.backup_id.as_deref().unwrap_or_default(),
                    &backup_root,
                )?
            };
            Ok(change)
        }).map(|change| json!({"change":change,"project_config":baize_config::project::plan(&root,&[]).ok(),"preview_only":false}))
    })();
    match result {
        Ok(value) => {
            if matches!(request.action.as_str(), "apply" | "restore") {
                let mut event = BaizeEvent::new(
                    "workspace.config.changed",
                    json!({"action":request.action,"change":value["change"]}),
                );
                event.workspace_id = Some(id.clone());
                state.record_event(event);
            }
            ok_json(value)
        }
        Err(error) => config_error(&request.action, &error),
    }
}

fn config_error(action: &str, error: &anyhow::Error) -> (StatusCode, Json<Value>) {
    use baize_config::project::ProjectConfigError;
    let status = match error.downcast_ref::<ProjectConfigError>() {
        Some(ProjectConfigError::InvalidBackupId) => StatusCode::BAD_REQUEST,
        Some(ProjectConfigError::BackupNotFound) => StatusCode::NOT_FOUND,
        Some(ProjectConfigError::InvalidBackup) => StatusCode::INTERNAL_SERVER_ERROR,
        None if error.downcast_ref::<std::io::Error>().is_some() || action == "history" => {
            StatusCode::INTERNAL_SERVER_ERROR
        }
        None if action == "plan" => StatusCode::BAD_REQUEST,
        None => StatusCode::CONFLICT,
    };
    (
        status,
        Json(json!({"error":format_error_chain(error.as_ref())})),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    thread_local! {
        static BEFORE_READ: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
    }

    pub(super) fn before_read_only_io() {
        let callback = BEFORE_READ.with(|slot| slot.borrow_mut().take());
        if let Some(callback) = callback {
            callback();
        }
    }

    #[tokio::test]
    async fn read_only_filesystem_work_does_not_hold_the_global_store_lock() {
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let state = AppState::new(
            baize_config::BaizeConfig::default(),
            baize_storage::EventStore::open(data.path().join("baize.db")).unwrap(),
        );
        let created = crate::handlers::workspaces::create_workspace(
            State(state.clone()),
            Json(crate::state::CreateWorkspaceRequest {
                path: project.path().to_path_buf(),
                name: None,
            }),
        )
        .await;
        assert_eq!(created.0, StatusCode::OK);
        let id = WorkspaceId(created.1 .0["workspace"]["id"].as_str().unwrap().into());
        for action in ["plan", "history"] {
            let state_for_check = state.clone();
            BEFORE_READ.with(|slot| {
                *slot.borrow_mut() = Some(Box::new(move || {
                    assert!(
                        state_for_check.store.try_lock().is_ok(),
                        "read-only filesystem I/O must not block all daemon storage"
                    );
                }))
            });
            let response = execute(
                &state,
                &id,
                ConfigRequest {
                    action: action.into(),
                    replace: vec![],
                    plan_id: None,
                    backup_id: None,
                },
            );
            assert_eq!(response.0, StatusCode::OK, "{:?}", response.1);
            assert!(BEFORE_READ.with(|slot| slot.borrow().is_none()));
        }
    }
}
