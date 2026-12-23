//! atrium: the estate's face.
//!
//! One container, serving a page a person reads (`/frontend`), a plain JSON read for a caller that
//! knows the protocol (`/api/floor`), and the MCP tools an agent would use (`/mcp`). It holds no
//! data: every ward and every lease it shows is read from the keyring's api doors over the daemon,
//! so there is one authority for the estate and this is only the view of it.
//!
//! Two doors are declared because both are true of it: a `frontend` for pages and an `api` for
//! readers that would rather not parse HTML. Neither can change anything.

mod floor;
mod page;

use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Html;
use axum::response::sse::{Event, Sse};
use axum::routing::{get, post};
use axum::{Json, Router};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::OnceCell;

/// What this atrium was made with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Arguments {
    /// The tool template id of the keyring whose wards and leases this page shows: a `scope:
    /// template` tool, named by its template alone. Absent, the page says it has no estate to read
    /// rather than showing an empty one.
    #[serde(default)]
    pub estate: Option<String>,
    /// How often the page's feed re-reads the estate, in seconds: 2 to 300. Absent is 10.
    #[serde(default = "default_refresh")]
    #[schemars(range(min = 2, max = 300))]
    pub refresh_seconds: u64,
}

fn default_refresh() -> u64 {
    10
}

impl Default for Arguments {
    fn default() -> Self {
        Arguments {
            estate: None,
            refresh_seconds: default_refresh(),
        }
    }
}

impl Arguments {
    fn validate(&self) -> Result<(), String> {
        if let Some(estate) = &self.estate {
            let fine = estate.len() == 64 && estate.chars().all(|c| c.is_ascii_hexdigit());
            if !fine {
                return Err(
                    "`estate` is a tool template id: 64 lowercase hex characters".to_owned(),
                );
            }
        }
        if !(2..=300).contains(&self.refresh_seconds) {
            return Err("`refresh_seconds` is at least 2 and at most 300".to_owned());
        }
        Ok(())
    }
}

/// What every request shares: the arguments of the one registration, once it has happened.
#[derive(Clone, Default)]
struct Atrium {
    arguments: Arc<OnceCell<Arguments>>,
}

impl Atrium {
    fn arguments(&self) -> Option<&Arguments> {
        self.arguments.get()
    }

    fn estate(&self) -> Option<&str> {
        self.arguments()
            .and_then(|arguments| arguments.estate.as_deref())
    }

    fn every(&self) -> u64 {
        self.arguments()
            .map(|arguments| arguments.refresh_seconds)
            .unwrap_or_else(default_refresh)
    }
}

/// `POST /register`: once, and it answers what this program declares. It depends on no tool of its
/// own, and asks for one grant: `api` over tools, so it may read the keyring's doors. The estate it
/// reads is one template, named in the arguments; the grant is over any, because a template id is
/// not known to the image until it is registered.
async fn register(
    State(atrium): State<Atrium>,
    Json(request): Json<diverge_sdk::container_proxy::inside::register::request::Request>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let arguments: Arguments = match serde_json::from_value(request.arguments) {
        Ok(arguments) => arguments,
        Err(error) => {
            return Err((
                StatusCode::BAD_REQUEST,
                Json(json!({ "kind": "arguments", "error": error.to_string() })),
            ));
        }
    };
    if let Err(error) = arguments.validate() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "kind": "arguments", "error": error })),
        ));
    }
    match atrium.arguments.set(arguments) {
        Ok(()) => Ok(Json(json!({
            "dependencies": [],
            "permissions": [{ "tools": { "actions": ["api"], "within": "any" } }],
        }))),
        Err(_) => Err((
            StatusCode::CONFLICT,
            Json(
                json!({ "kind": "registered", "error": "the tool is registered, and it never changes" }),
            ),
        )),
    }
}

/// The page.
async fn frontend(State(atrium): State<Atrium>) -> Html<&'static str> {
    let _ = &atrium;
    Html(page::PAGE)
}

/// The floor as JSON: what the page draws, for a caller that would rather read it directly.
async fn snapshot(State(atrium): State<Atrium>) -> Json<Value> {
    let mut floor = floor::floor(atrium.estate()).await;
    if let Some(object) = floor.as_object_mut() {
        object.insert("every_seconds".to_owned(), json!(atrium.every()));
    }
    Json(floor)
}

/// The feed: the floor again, on a timer, as one server-sent event per read.
async fn events(
    State(atrium): State<Atrium>,
) -> Sse<impl futures_util::Stream<Item = Result<Event, std::convert::Infallible>>> {
    let estate = atrium.estate().map(str::to_owned);
    let every = atrium.every();
    let stream = futures_util::stream::unfold((), move |()| {
        let estate = estate.clone();
        async move {
            tokio::time::sleep(Duration::from_secs(every)).await;
            let floor = floor::floor(estate.as_deref()).await;
            let event = Event::default().event("floor").data(floor.to_string());
            Some((Ok::<_, std::convert::Infallible>(event), ()))
        }
    });
    Sse::new(stream).keep_alive(axum::response::sse::KeepAlive::default())
}

/// `/mcp`: the tools an agent would call. One call is enough to say what the estate is; `refresh`
/// is the same read under the name a caller reaches for when it means "now".
async fn mcp(State(atrium): State<Atrium>, Json(request): Json<Value>) -> Json<Value> {
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let method = request
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let answer = match method {
        "initialize" => json!({
            "protocolVersion": request
                .get("params")
                .and_then(|params| params.get("protocolVersion"))
                .cloned()
                .unwrap_or_else(|| json!("2025-06-18")),
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "atrium", "version": env!("CARGO_PKG_VERSION") },
            "instructions": "The estate's face. `floor` is every ward and the leases out on it, \
                             read from the keyring; nothing here changes anything.",
        }),
        "notifications/initialized" | "notifications/cancelled" => return Json(Value::Null),
        "ping" => json!({}),
        "tools/list" => json!({ "tools": [
            {
                "name": "floor",
                "description": "Every ward of the estate and the leases out on it, as the page draws them.",
                "inputSchema": { "type": "object", "additionalProperties": false },
            },
            {
                "name": "refresh",
                "description": "The floor, read now. The page reads it on its own timer; this is for a \
                                caller that means to say so.",
                "inputSchema": { "type": "object", "additionalProperties": false },
            },
        ] }),
        "tools/call" => {
            let called = request
                .get("params")
                .and_then(|params| params.get("name"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            match called {
                "floor" | "refresh" => {
                    let floor = floor::floor(atrium.estate()).await;
                    json!({
                        "content": [{ "type": "text", "text": floor.to_string() }],
                        "structuredContent": floor,
                    })
                }
                other => {
                    return Json(json!({
                        "jsonrpc": "2.0", "id": id,
                        "error": { "code": -32602, "message": format!("atrium has no tool named {other}") },
                    }));
                }
            }
        }
        other => {
            return Json(json!({
                "jsonrpc": "2.0", "id": id,
                "error": { "code": -32601, "message": format!("atrium does not answer {other}") },
            }));
        }
    };
    Json(json!({ "jsonrpc": "2.0", "id": id, "result": answer }))
}

fn app(atrium: Atrium) -> Router {
    Router::new()
        .route("/register", post(register))
        .route("/mcp", post(mcp))
        .route("/frontend", get(frontend))
        .route("/frontend/", get(frontend))
        .route("/frontend/snapshot", get(snapshot))
        .route("/frontend/events", get(events))
        .route("/api/floor", get(snapshot))
        .with_state(atrium)
}

#[tokio::main]
async fn main() {
    if std::env::args().any(|argument| argument == "--schema") {
        let schema = serde_json::to_string(&schemars::schema_for!(Arguments))
            .unwrap_or_else(|_| "{}".to_owned());
        println!("{schema}");
        return;
    }
    let port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|port| port.parse().ok())
        .unwrap_or(8080);
    let address = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let listener = match tokio::net::TcpListener::bind(address).await {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("atrium: {address} could not be bound: {error}");
            std::process::exit(1);
        }
    };
    if let Err(error) = axum::serve(listener, app(Atrium::default())).await {
        eprintln!("atrium: the server ended: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_estate_is_a_template_id_or_nothing() {
        assert!(Arguments::default().validate().is_ok());
        let fine = Arguments {
            estate: Some("a".repeat(64)),
            refresh_seconds: 10,
        };
        assert!(fine.validate().is_ok());
        for bad in ["", "abc", &"z".repeat(64)] {
            let argued = Arguments {
                estate: Some(bad.to_owned()),
                refresh_seconds: 10,
            };
            assert!(argued.validate().unwrap_err().contains("estate"), "{bad}");
        }
    }

    #[test]
    fn a_refresh_outside_the_bounds_is_refused() {
        for bad in [0, 1, 301] {
            let argued = Arguments {
                estate: None,
                refresh_seconds: bad,
            };
            assert!(
                argued.validate().unwrap_err().contains("refresh_seconds"),
                "{bad}"
            );
        }
        for fine in [2, 10, 300] {
            let argued = Arguments {
                estate: None,
                refresh_seconds: fine,
            };
            assert!(argued.validate().is_ok(), "{fine}");
        }
    }

    /// The image's document states the schema the program generates.
    #[test]
    fn diverge_md_matches_the_programs_schema() {
        let document = include_str!("../.diverge/DIVERGE.md");
        let mut lines = document.lines();
        assert_eq!(lines.next(), Some("---"), "the first line is exactly ---");
        let front: Vec<&str> = lines.by_ref().take_while(|line| *line != "---").collect();
        let front: Value =
            serde_json::from_str(&front.join("\n")).expect("the frontmatter is one JSON object");
        let generated = serde_json::to_value(schemars::schema_for!(Arguments)).unwrap();
        assert_eq!(
            front["schema"], generated,
            "the document's schema is the program's: keep them in step"
        );
        assert_eq!(front["type"], "tool");
        assert_eq!(front["name"], "atrium");
        assert_eq!(front["mode"], "lazy");
        assert_eq!(front["scope"], "template");
        assert_eq!(front["frontend"], true);
        assert_eq!(front["api"], true);
    }
}
