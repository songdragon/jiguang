use crate::{
    compaction::{self, Request},
    helpers::{internal_error, not_found, ok_json, with_store},
    state::AppState,
};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use baize_core::TaskSessionId;
use serde_json::{json, Value};

pub async fn inspect(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> (StatusCode, Json<Value>) {
    dispatch(
        state,
        TaskSessionId(id),
        Request::Plan {
            keep_event_ids: vec![],
        },
    )
    .await
}

pub async fn change(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(request): Json<Request>,
) -> (StatusCode, Json<Value>) {
    dispatch(state, TaskSessionId(id), request).await
}

async fn dispatch(
    state: AppState,
    id: TaskSessionId,
    request: Request,
) -> (StatusCode, Json<Value>) {
    match tokio::task::spawn_blocking(move|| {
        match with_store(&state,|store|store.get_task_session(&id)) {
            Ok(None)=>return not_found("session not found"),
            Err(e)=>return internal_error(e.to_string()),
            _=>{}
        }
        match compaction::execute(&state,&id,request) {
            Ok(value)=>ok_json(value),
            Err(error)=>(if error.is::<compaction::StorageFailure>() {StatusCode::INTERNAL_SERVER_ERROR} else {StatusCode::CONFLICT},Json(json!({"error":crate::helpers::format_error_chain(error.as_ref()),"not_submitted":true}))),
        }
    }).await {
        Ok(response)=>response,
        Err(_)=>internal_error("Compaction worker failed".into()),
    }
}
