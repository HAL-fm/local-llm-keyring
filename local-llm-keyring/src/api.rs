//! The keyring's API: what an agent's program reads to connect to the model server, and what
//! became of it. Three requests, beneath `/api`, which the daemon carries from an agent (or, for
//! `status`, a person with the grant) to this program. The rules:
//!
//! 1. **The asker is read from the daemon's stamp**, in its `diverge.network` header, and never
//!    from what the request says of itself.
//! 2. **`POST /api/connection`** is for an **agent** only. It answers the connection with the API
//!    key in it, where one is set:
//!    `{"connection":{"name":…,"base_url":…,"backend_type":…,"default_model":…,"allow_private_urls":…,
//!    "timeout_seconds":…,"api_key":…|absent,"api_key_id":…|absent}}`. This and the MCP-less
//!    credential handoff of the other keyrings are the only places the key leaves the tool.
//! 3. **`POST /api/status`** is for an agent or a client: the same connection with no key,
//!    `{"connection":{…,"api_key_set":true,"api_key_ending":"1234"}}`. It lets a person with the
//!    `api` grant (`diverge run dependency-tools api`) check the keyring.
//! 4. **`POST /api/reports`** is for an agent: `{"status":"success"|"authorization_failure"|
//!    "unreachable"|"model_not_found"|"usage_limited"|"error","model":…}`. It answers `204` and a
//!    run is recorded, for `list_runs`.
//! 5. **A body that is not the request's is `400`**, a store that fails is `503`. Every refusal is
//!    a JSON object with a `kind` and an `error`, and none ever carries the API key.

use std::sync::Arc;

use axum::Json;
use axum::extract::State as Shared;
use axum::http::{HeaderMap, StatusCode};
use diverge_sdk::shared::mcp::attestation::Caller;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::server::State;
use crate::tools;

pub const CONNECTION: &str = "/api/connection";
pub const STATUS: &str = "/api/status";
pub const REPORTS: &str = "/api/reports";
pub const WARDS: &str = "/api/wards";
pub const WARD: &str = "/api/wards/{name}";
pub const PROFILES: &str = "/api/profiles";

type Refusal = (StatusCode, Json<Value>);

fn refused(status: StatusCode, kind: &str, error: &str) -> Refusal {
    (status, Json(json!({ "kind": kind, "error": error })))
}

/// Who asks, as the daemon stamped it.
fn caller(headers: &HeaderMap) -> Result<Caller, Refusal> {
    if crate::register::registered().is_none() {
        return Err(refused(
            StatusCode::CONFLICT,
            "unregistered",
            "the keyring is not registered",
        ));
    }
    let stamp = headers
        .get(diverge_sdk::shared::mcp::KEY)
        .and_then(|stamp| stamp.to_str().ok())
        .ok_or_else(|| {
            refused(
                StatusCode::FORBIDDEN,
                "forbidden",
                "the request carries no stamp of the daemon's",
            )
        })?;
    serde_json::from_str::<Caller>(stamp).map_err(|_| {
        refused(
            StatusCode::FORBIDDEN,
            "forbidden",
            "the daemon's stamp does not read as a caller",
        )
    })
}

/// Rule 2 and 4: an agent, or a refusal.
fn agent(headers: &HeaderMap) -> Result<(), Refusal> {
    match caller(headers)? {
        Caller::Agent(_) => Ok(()),
        _ => Err(refused(
            StatusCode::FORBIDDEN,
            "forbidden",
            "only an agent is given the connection's API key",
        )),
    }
}

/// Rule 3: an agent or a client, or a refusal.
fn agent_or_client(headers: &HeaderMap) -> Result<(), Refusal> {
    match caller(headers)? {
        Caller::Agent(_) | Caller::Client { .. } => Ok(()),
        _ => Err(refused(
            StatusCode::FORBIDDEN,
            "forbidden",
            "only an agent or a client is answered",
        )),
    }
}

/// The estate's reads: an agent, a client, or a **tool**. Atrium is a tool that draws the estate,
/// and reading it there is the same act as reading it in a console — no secret is in a ward or a
/// lease, and what bounds who sees it is who holds this keyring. A public caller is still refused:
/// the board is the estate's, not the internet's.
fn estate_reader(headers: &HeaderMap) -> Result<(), Refusal> {
    match caller(headers)? {
        Caller::Agent(_) | Caller::Client { .. } | Caller::Tool { .. } => Ok(()),
        _ => Err(refused(
            StatusCode::FORBIDDEN,
            "forbidden",
            "only an agent, a client or a tool is answered",
        )),
    }
}

fn store(failure: crate::failure::Failure) -> Refusal {
    refused(
        StatusCode::SERVICE_UNAVAILABLE,
        "store",
        &failure.to_string(),
    )
}

/// An empty body or `{}`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Asked {}

fn body<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, Refusal> {
    serde_json::from_value(value)
        .map_err(|error| refused(StatusCode::BAD_REQUEST, "body", &error.to_string()))
}

/// Rule 2.
pub async fn connection(
    Shared(state): Shared<Arc<State>>,
    headers: HeaderMap,
    Json(asked): Json<Value>,
) -> Result<Json<Value>, Refusal> {
    agent(&headers)?;
    let _: Asked = body(asked)?;
    let shown = tools::connection(&state).await.map_err(store)?;
    let key = state.store.key(&state.client).await.map_err(store)?;
    let mut connection = json!({
        "name": shown.name,
        "base_url": shown.base_url,
        "backend_type": shown.backend_type,
        "default_model": shown.default_model,
        "allow_private_urls": shown.allow_private_urls,
        "timeout_seconds": shown.timeout_seconds,
    });
    if let Some(key) = key {
        connection["api_key"] = json!(key.secret);
        connection["api_key_id"] = json!(key.id);
    }
    Ok(Json(json!({ "connection": connection })))
}

/// Rule 3.
pub async fn status(
    Shared(state): Shared<Arc<State>>,
    headers: HeaderMap,
    Json(asked): Json<Value>,
) -> Result<Json<Value>, Refusal> {
    agent_or_client(&headers)?;
    let _: Asked = body(asked)?;
    let shown = tools::connection(&state).await.map_err(store)?;
    Ok(Json(json!({ "connection": shown })))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Success,
    AuthorizationFailure,
    Unreachable,
    ModelNotFound,
    UsageLimited,
    Error,
}

impl Status {
    fn stored(self) -> &'static str {
        match self {
            Status::Success => "success",
            Status::AuthorizationFailure => "authorization_failure",
            Status::Unreachable => "unreachable",
            Status::ModelNotFound => "model_not_found",
            Status::UsageLimited => "usage_limited",
            Status::Error => "error",
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    status: Status,
    #[serde(default)]
    model: Option<String>,
}

/// Rule 4.
pub async fn reports(
    Shared(state): Shared<Arc<State>>,
    headers: HeaderMap,
    Json(report): Json<Value>,
) -> Result<StatusCode, Refusal> {
    agent(&headers)?;
    let report: Report = body(report)?;
    if report.model.as_deref().is_some_and(|m| m.len() > 256) {
        return Err(refused(
            StatusCode::BAD_REQUEST,
            "body",
            "`model` is at most 256 characters",
        ));
    }
    state
        .store
        .add_run(
            &state.client,
            report.model.as_deref(),
            report.status.stored(),
        )
        .await
        .map_err(store)?;
    Ok(StatusCode::NO_CONTENT)
}

/// The estate's board, for a reader that knows the protocol: the shapes the console and the
/// Watchtower board already read. An agent or a client may ask.
pub async fn wards(
    Shared(state): Shared<Arc<State>>,
    headers: HeaderMap,
) -> Result<Json<Value>, Refusal> {
    estate_reader(&headers)?;
    tools::list_wards(&state, tools::NoParameters {})
        .await
        .map(Json)
        .map_err(store)
}

/// One ward, by name.
pub async fn ward(
    Shared(state): Shared<Arc<State>>,
    headers: HeaderMap,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> Result<Json<Value>, Refusal> {
    estate_reader(&headers)?;
    tools::get_ward(&state, tools::GetWard { name })
        .await
        .map(Json)
        .map_err(store)
}

/// The leases, for the same reader.
pub async fn profiles(
    Shared(state): Shared<Arc<State>>,
    headers: HeaderMap,
) -> Result<Json<Value>, Refusal> {
    estate_reader(&headers)?;
    tools::profiles(&state, tools::NoParameters {})
        .await
        .map(Json)
        .map_err(store)
}
