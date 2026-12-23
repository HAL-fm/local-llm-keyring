//! The MCP server: the keyring's state, and its tools.

use std::sync::Arc;

use diverge_sdk::container_proxy::inside::Client;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler};
use schemars::JsonSchema;
use serde_json::Value;

use crate::failure::Failure;
use crate::store::Store;
use crate::tools;

/// What every MCP session and every API route shares: the proxy beside the program (which the
/// database is reached through) and the store, made on first use.
#[derive(Default)]
pub struct State {
    pub client: Client,
    pub store: Store,
}

/// The server one MCP session is served by: every session the proxy opens is a clone of one, so
/// the state is the container's.
#[derive(Clone, Default)]
pub struct Server {
    state: Arc<State>,
}

impl Server {
    /// A server on a store of the caller's: for tests.
    #[cfg(test)]
    pub fn with_store(store: Store) -> Server {
        Server {
            state: Arc::new(State {
                client: Client::default(),
                store,
            }),
        }
    }

    /// The state, which the API's routes share with the tools.
    pub fn state(&self) -> Arc<State> {
        Arc::clone(&self.state)
    }
}

const INSTRUCTIONS: &str = "The keyring holds the connection to one local OpenAI-compatible model server (LiteLLM, vLLM, llama.cpp, Ollama, LM Studio). \
`get_connection` shows it, `health_check` and `list_models` test it, `chat_completion` sends one short test prompt, `set_api_key` and `clear_api_key` manage the key, \
and `list_runs` shows what agents reported. No tool returns the API key.";

fn tool<P: JsonSchema>(name: &'static str, description: &'static str) -> Tool {
    let schema = serde_json::to_value(schemars::schema_for!(P))
        .ok()
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    Tool::new(name, description, Arc::new(schema))
}

/// The keyring's tools.
pub fn all() -> Vec<Tool> {
    vec![
        tool::<tools::NoParameters>(tools::GET_CONNECTION, tools::GET_CONNECTION_DESCRIPTION),
        tool::<tools::NoParameters>(tools::HEALTH_CHECK, tools::HEALTH_CHECK_DESCRIPTION),
        tool::<tools::NoParameters>(tools::LIST_MODELS, tools::LIST_MODELS_DESCRIPTION),
        tool::<tools::ChatCompletion>(tools::CHAT_COMPLETION, tools::CHAT_COMPLETION_DESCRIPTION),
        tool::<tools::SetApiKey>(tools::SET_API_KEY, tools::SET_API_KEY_DESCRIPTION),
        tool::<tools::NoParameters>(tools::CLEAR_API_KEY, tools::CLEAR_API_KEY_DESCRIPTION),
        tool::<tools::ListRuns>(tools::LIST_RUNS, tools::LIST_RUNS_DESCRIPTION),
        tool::<tools::NoParameters>(tools::LIST_WARDS, tools::LIST_WARDS_DESCRIPTION),
        tool::<tools::GetWard>(tools::GET_WARD, tools::GET_WARD_DESCRIPTION),
        tool::<tools::NoParameters>(tools::REFRESH, tools::REFRESH_DESCRIPTION),
        tool::<tools::SetContract>(tools::SET_CONTRACT, tools::SET_CONTRACT_DESCRIPTION),
        tool::<tools::NoParameters>(tools::PROFILES, tools::PROFILES_DESCRIPTION),
        tool::<tools::LeaseRequest>(tools::LEASE, tools::LEASE_DESCRIPTION),
        tool::<tools::OneLease>(tools::LEASE_GET, tools::LEASE_GET_DESCRIPTION),
        tool::<tools::RenewRequest>(tools::RENEW, tools::RENEW_DESCRIPTION),
        tool::<tools::OneLease>(tools::RELEASE, tools::RELEASE_DESCRIPTION),
        tool::<tools::ChangeCapacity>(tools::SET_CAPACITY, tools::SET_CAPACITY_DESCRIPTION),
    ]
}

fn parameters<P: serde::de::DeserializeOwned>(
    request: CallToolRequestParams,
) -> Result<P, Failure> {
    serde_json::from_value(Value::Object(request.arguments.unwrap_or_default()))
        .map_err(|error| Failure::Parameters(error.to_string()))
}

/// The call, by the tool's name, to its answer.
async fn call(state: &State, request: CallToolRequestParams) -> Result<Value, Failure> {
    let name = request.name.to_string();
    match name.as_str() {
        tools::GET_CONNECTION => {
            tools::structured(tools::get_connection(state, parameters(request)?).await?)
        }
        tools::HEALTH_CHECK => {
            tools::structured(tools::health_check(state, parameters(request)?).await?)
        }
        tools::LIST_MODELS => {
            tools::structured(tools::list_models(state, parameters(request)?).await?)
        }
        tools::CHAT_COMPLETION => {
            tools::structured(tools::chat_completion(state, parameters(request)?).await?)
        }
        tools::SET_API_KEY => {
            tools::structured(tools::set_api_key(state, parameters(request)?).await?)
        }
        tools::CLEAR_API_KEY => {
            tools::structured(tools::clear_api_key(state, parameters(request)?).await?)
        }
        tools::LIST_RUNS => tools::structured(tools::list_runs(state, parameters(request)?).await?),
        tools::LIST_WARDS => {
            tools::structured(tools::list_wards(state, parameters(request)?).await?)
        }
        tools::REFRESH => tools::structured(tools::refresh(state, parameters(request)?).await?),
        tools::GET_WARD => tools::structured(tools::get_ward(state, parameters(request)?).await?),
        tools::SET_CONTRACT => {
            tools::structured(tools::set_contract(state, parameters(request)?).await?)
        }
        tools::PROFILES => tools::structured(tools::profiles(state, parameters(request)?).await?),
        tools::LEASE => tools::structured(tools::lease(state, parameters(request)?).await?),
        tools::LEASE_GET => {
            tools::structured(tools::lease_get(state, parameters(request)?).await?)
        }
        tools::RENEW => tools::structured(tools::renew(state, parameters(request)?).await?),
        tools::RELEASE => tools::structured(tools::release(state, parameters(request)?).await?),
        tools::SET_CAPACITY => {
            tools::structured(tools::set_capacity(state, parameters(request)?).await?)
        }
        other => Err(Failure::Parameters(format!(
            "the keyring has no tool named {other}"
        ))),
    }
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                "local-llm-keyring",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(INSTRUCTIONS)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(all()))
    }

    /// One of the keyring's tools, by name. The call runs on a task of its own, and is waited for,
    /// so a request dropped part way does not leave a write half made. The call's own failure is
    /// its error result, for the caller to read; it never carries the API key.
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        if !all().iter().any(|tool| tool.name == request.name) {
            return Err(ErrorData::invalid_params(
                format!("the keyring has no tool named {}", request.name),
                None,
            ));
        }
        let state = Arc::clone(&self.state);
        let outcome = match tokio::spawn(async move { call(&state, request).await }).await {
            Ok(outcome) => outcome,
            Err(error) => Err(Failure::Ended(error.to_string())),
        };
        Ok(CallToolResponse::from(match outcome {
            Ok(value) => CallToolResult::structured(value),
            Err(failure) => CallToolResult::error(vec![ContentBlock::text(failure.to_string())]),
        }))
    }
}
