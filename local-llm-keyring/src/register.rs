//! `POST /register`: the arguments, once, and what the tool asks of the daemon (nothing).

use std::sync::Arc;

use axum::Json;
use axum::extract::State as Shared;
use axum::http::StatusCode;
use diverge_sdk::container_proxy::inside::register;
use diverge_sdk::container_proxy::inside::register::response::Response;
use serde_json::{Value, json};
use tokio::sync::OnceCell;

use crate::arguments::Arguments;
use crate::endpoint::Endpoint;
use crate::server::State;

/// The arguments of the one registration, once it has happened.
static REGISTERED: OnceCell<Arguments> = OnceCell::const_new();

/// What the tool was registered with; none before it was.
pub fn registered() -> Option<&'static Arguments> {
    REGISTERED.get()
}

/// Judge the registration's arguments. A refusal is the text a person reads as the start error.
pub fn accept(arguments: Value) -> Result<Arguments, String> {
    let arguments: Arguments =
        serde_json::from_value(arguments).map_err(|error| error.to_string())?;
    arguments.validate()?;
    Ok(arguments)
}

/// `POST /register`: arguments that are not [`Arguments`] or fail its checks are `400`, naming the
/// member and never a secret; a second registration, whatever it carries, is `409`; otherwise `200`.
/// It depends on nothing, and does not need the model server to be up: after it answers, one
/// best-effort probe is made and a warning written to stderr if the server is not reachable.
pub async fn register(
    Shared(state): Shared<Arc<State>>,
    Json(request): Json<register::request::Request>,
) -> Result<(StatusCode, Json<Response>), (StatusCode, Json<Value>)> {
    let declared = match accept(request.arguments) {
        Ok(arguments) => arguments,
        Err(error) => {
            return Err((
                StatusCode::BAD_REQUEST,
                Json(json!({ "kind": "arguments", "error": error })),
            ));
        }
    };
    // A declaration by reference is read here: this is the moment the tool becomes what it is,
    // so a reference that does not resolve is a refusal to start rather than a tool that starts
    // and lies about where its settings are.
    let arguments = match declared.resolve(&state).await {
        Ok(arguments) => arguments,
        Err(error) => {
            return Err((
                StatusCode::BAD_REQUEST,
                Json(json!({ "kind": "arguments", "error": error })),
            ));
        }
    };
    match REGISTERED.set(arguments) {
        Ok(()) => {
            tokio::spawn(warm(state));
            Ok((StatusCode::OK, Json(Response::default())))
        }
        Err(_) => Err((
            StatusCode::CONFLICT,
            Json(
                json!({ "kind": "registered", "error": "the tool is registered, and it never changes" }),
            ),
        )),
    }
}

/// Best-effort, once, after registering: seed the estate from the arguments where its tables are
/// empty, then look at the model server. Neither can fail the registration: the database may still
/// be starting, and a cold model server is normal.
async fn warm(state: Arc<State>) {
    let Some(arguments) = registered() else {
        return;
    };
    let wards = arguments.wards.clone();
    let profiles = arguments.profiles.clone();
    match crate::wards::seed(&state.store, &state.client, &wards).await {
        Ok(0) => {}
        Ok(seeded) => eprintln!("local-llm-keyring: seeded {seeded} ward(s)"),
        Err(why) => eprintln!("local-llm-keyring: warning: wards were not seeded: {why}"),
    }
    match crate::apothecary::seed(&state.store, &state.client, &profiles).await {
        Ok(0) => {}
        Ok(seeded) => eprintln!("local-llm-keyring: seeded {seeded} profile(s)"),
        Err(why) => eprintln!("local-llm-keyring: warning: profiles were not seeded: {why}"),
    }
    warn_if_unreachable().await;
}

/// A cold or sleeping model server is normal, so this only says so, once, and never fails anything.
async fn warn_if_unreachable() {
    use crate::remote::Remote;
    let Some(arguments) = registered() else {
        return;
    };
    let Some(base_url) = arguments.base_url.as_deref() else {
        return;
    };
    let Ok(endpoint) = Endpoint::parse(base_url) else {
        return;
    };
    let remote = Remote {
        endpoint,
        allow_private: arguments.allow_private_urls,
        timeout: std::time::Duration::from_secs(3),
        api_key: None,
    };
    let report = crate::ops::health(&remote, arguments.backend_type).await;
    if !report.reachable {
        eprintln!(
            "local-llm-keyring: warning: {} did not answer at registration (this is fine if the model server is asleep).",
            remote.endpoint.base_str()
        );
        for hint in report.hints {
            eprintln!("local-llm-keyring: hint: {hint}");
        }
    }
}
