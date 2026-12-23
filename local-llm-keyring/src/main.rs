//! `local-llm-keyring`, as a tool container: the connection to a local OpenAI-compatible model
//! server (a LiteLLM proxy, vLLM, llama.cpp, Ollama, LM Studio), and the tools that test it.
//!
//! It is a dependency tool of the scope `template`: one container for every agent that declares it
//! with the same arguments. It serves seven MCP tools at `/mcp`, none of which returns the API
//! key, and three requests beneath `/api` for an agent's program, one of which (`connection`) does.
//!
//! The program is an HTTP server on the container's loopback, at the port the proxy beside it
//! expects, and the proxy is its only caller. `--schema` prints the JSON Schema of the arguments,
//! which is the `schema` of the image's `/.diverge/DIVERGE.md` frontmatter.
//!
//! The daemon and the database are reached when a call first needs them, since the proxy the host
//! injects may not be up when the program starts.

mod api;
mod apothecary;
mod arguments;
mod config;
mod endpoint;
mod failure;
#[cfg(test)]
mod integration_tests;
mod ops;
mod register;
mod remote;
mod server;
mod store;
#[cfg(test)]
mod testing;
mod tools;
mod wards;

use std::io::Write as _;
use std::sync::Arc;

use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::{StreamableHttpServerConfig, StreamableHttpService};

use crate::arguments::Arguments;
use crate::server::Server;

fn main() {
    let mut arguments = std::env::args_os().skip(1);
    match (arguments.next(), arguments.next()) {
        (None, None) => {}
        (Some(argument), None) if argument == "--schema" => return schema(),
        _ => {
            let _ = writeln!(std::io::stderr(), "usage: local-llm-keyring [--schema]");
            std::process::exit(2);
        }
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("the runtime could not be built");
    runtime.block_on(serve());
}

/// `--schema`: the JSON Schema of [`Arguments`], pretty-printed on stdout with a trailing newline.
fn schema() {
    let text = match serde_json::to_string_pretty(&schemars::schema_for!(Arguments)) {
        Ok(text) => text,
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "{error}");
            std::process::exit(1);
        }
    };
    if let Err(error) = writeln!(std::io::stdout(), "{text}") {
        let _ = writeln!(std::io::stderr(), "{error}");
        std::process::exit(1);
    }
}

/// The router: registration, the API, and the MCP server, all sharing one state.
pub fn router(server: Server) -> axum::Router {
    let state = server.state();
    // No session ends for being idle, and none for being slow to begin: the only caller is the
    // proxy beside this program, which keeps one session for the container's life.
    let mut sessions = LocalSessionManager::default();
    sessions.session_config.keep_alive = None;
    sessions.session_config.init_timeout = None;
    let mcp = StreamableHttpService::new(
        move || Ok(server.clone()),
        Arc::new(sessions),
        StreamableHttpServerConfig::default(),
    );
    axum::Router::new()
        .route("/register", axum::routing::post(register::register))
        .route(api::CONNECTION, axum::routing::post(api::connection))
        .route(api::STATUS, axum::routing::post(api::status))
        .route(api::REPORTS, axum::routing::post(api::reports))
        .route(api::WARDS, axum::routing::get(api::wards))
        .route(api::WARD, axum::routing::get(api::ward))
        .route(api::PROFILES, axum::routing::get(api::profiles))
        .with_state(state)
        .nest_service("/mcp", mcp)
}

async fn serve() {
    let app = router(Server::default());
    let listener =
        tokio::net::TcpListener::bind(("127.0.0.1", diverge_sdk::container_proxy::inside::port()))
            .await
            .expect("the port could not be bound");
    axum::serve(listener, app)
        .await
        .expect("the server stopped unexpectedly");
}
