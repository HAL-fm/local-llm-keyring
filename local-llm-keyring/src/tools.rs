//! The keyring's MCP tools. No tool returns the API key.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::arguments::Arguments;
use crate::endpoint::Endpoint;
use crate::failure::Failure;
use crate::ops::{self, ChatRequest, Message};
use crate::remote::Remote;
use crate::server::State;
use crate::store;

pub const GET_CONNECTION: &str = "get_connection";
pub const SET_API_KEY: &str = "set_api_key";
pub const CLEAR_API_KEY: &str = "clear_api_key";
pub const LIST_MODELS: &str = "list_models";
pub const HEALTH_CHECK: &str = "health_check";
pub const CHAT_COMPLETION: &str = "chat_completion";
pub const LIST_RUNS: &str = "list_runs";

pub const GET_CONNECTION_DESCRIPTION: &str = "Show how this keyring is connected to its local model server: the base URL, the backend type, the default model, \
the timeout, and whether an API key is set (and, for a long key, its last four characters). Never returns the API key itself.";
pub const SET_API_KEY_DESCRIPTION: &str = "Set the API key used to reach the model server (for a LiteLLM proxy, a virtual key that starts with sk-), in place of any set before. \
Servers that need no key (vLLM, llama.cpp, Ollama and LM Studio by default) need none set. The key is kept and is never returned by any tool.";
pub const CLEAR_API_KEY_DESCRIPTION: &str =
    "Forget the API key, so requests to the model server are sent with no Authorization header.";
pub const LIST_MODELS_DESCRIPTION: &str = "List the models the server offers, by GET {base_url}/models: each model's id, sorted. Fails with a clear reason if the \
server is down, refuses the key, or does not answer like an OpenAI-compatible server.";
pub const HEALTH_CHECK_DESCRIPTION: &str = "Check the model server. For LiteLLM it asks /health/liveliness and /health/readiness (never the deep /health, which calls every model); \
for vLLM and llama.cpp /health; for Ollama / and /api/version; and for every kind GET {base_url}/models. With backend type `auto` it works out which kind the server is. \
Reports reachable, ready, the detected backend, whether the API key is accepted, the model count, each check, and hints (for example about localhost inside a container).";
pub const CHAT_COMPLETION_DESCRIPTION: &str = "Send one short, non-streamed chat completion to the model server and return the reply, as a smoke test of the whole connection \
(or to use the local model as a sub-model). The model is `model`, else the keyring's default_model. `max_tokens` is 1 to 4096, default 256.";
pub const LIST_RUNS_DESCRIPTION: &str = "List the runs agents have reported on this connection, newest first, at most `limit` (1 to 1000). A run has its `index`, \
`at`, optionally the `model`, and its `status`: success, authorization_failure, unreachable, model_not_found, usage_limited or error. \
To read further back, give the `index` of the oldest run you have as `before_index`.";

const MOST_RUNS: u32 = 1000;
const MOST_TOKENS: u32 = 4096;

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NoParameters {}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetApiKey {
    /// The API key. Not empty, and no whitespace.
    pub api_key: String,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChatCompletion {
    /// The conversation: at least one message. Roles are `system`, `user` and `assistant`.
    pub messages: Vec<Message>,
    /// The model. Absent uses the keyring's `default_model`.
    #[serde(default)]
    pub model: Option<String>,
    /// The most tokens to generate: 1 to 4096. Absent is 256.
    #[serde(default)]
    #[schemars(range(min = 1, max = 4096))]
    pub max_tokens: Option<u32>,
    /// The sampling temperature, 0 to 2. Absent leaves it to the server.
    #[serde(default)]
    #[schemars(range(min = 0.0, max = 2.0))]
    pub temperature: Option<f64>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListRuns {
    /// The most runs to list: 1 to 1000.
    #[schemars(range(min = 1, max = 1000))]
    pub limit: u32,
    /// List only runs older than the run of this index. Absent lists from the newest.
    #[serde(default)]
    pub before_index: Option<i64>,
}

/// What a tool with nothing to say answers.
#[derive(Debug, Clone, Serialize)]
pub struct Done {}

/// `get_connection`'s answer, and the API's `status`: the connection with no secret in it.
#[derive(Debug, Clone, Serialize)]
pub struct Connection {
    pub name: String,
    pub base_url: String,
    pub backend_type: &'static str,
    pub default_model: Option<String>,
    pub allow_private_urls: bool,
    pub timeout_seconds: u64,
    pub api_key_set: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key_ending: Option<String>,
}

/// The arguments the tool was registered with, or the failure of its not being.
pub fn registered() -> Result<&'static Arguments, Failure> {
    crate::register::registered()
        .ok_or_else(|| Failure::Parameters("the keyring is not registered yet".to_owned()))
}

/// The connection as the arguments and the store say it.
pub async fn remote(state: &State) -> Result<Remote, Failure> {
    let arguments = registered()?;
    let endpoint = Endpoint::parse(&arguments.base_url)
        .map_err(|why| Failure::Parameters(format!("`base_url` {why}")))?;
    let key = state.store.key(&state.client).await?.map(|key| key.secret);
    Ok(Remote {
        endpoint,
        allow_private: arguments.allow_private_urls,
        timeout: std::time::Duration::from_secs(arguments.timeout_seconds),
        api_key: key,
    })
}

pub async fn connection(state: &State) -> Result<Connection, Failure> {
    let arguments = registered()?;
    let endpoint = Endpoint::parse(&arguments.base_url)
        .map_err(|why| Failure::Parameters(format!("`base_url` {why}")))?;
    let key = state.store.key(&state.client).await?;
    Ok(Connection {
        name: arguments.label().to_owned(),
        base_url: endpoint.base_str(),
        backend_type: arguments.backend_type.as_str(),
        default_model: arguments.default_model.clone(),
        allow_private_urls: arguments.allow_private_urls,
        timeout_seconds: arguments.timeout_seconds,
        api_key_set: key.is_some(),
        api_key_ending: key.as_ref().and_then(|key| store::ending(&key.secret)),
    })
}

pub async fn get_connection(state: &State, _: NoParameters) -> Result<Connection, Failure> {
    connection(state).await
}

pub async fn set_api_key(state: &State, parameters: SetApiKey) -> Result<Done, Failure> {
    let key = parameters.api_key.trim();
    if key.is_empty() {
        return Err(Failure::Parameters(
            "`api_key` is empty, and a key is not".to_owned(),
        ));
    }
    if key.chars().any(char::is_whitespace) || key.chars().any(char::is_control) {
        return Err(Failure::Parameters(
            "`api_key` has whitespace or control characters in it, which no API key has".to_owned(),
        ));
    }
    state.store.set_key(&state.client, key).await?;
    Ok(Done {})
}

#[derive(Debug, Clone, Serialize)]
pub struct Cleared {
    pub was_set: bool,
}

pub async fn clear_api_key(state: &State, _: NoParameters) -> Result<Cleared, Failure> {
    Ok(Cleared {
        was_set: state.store.clear_key(&state.client).await?,
    })
}

pub async fn list_models(state: &State, _: NoParameters) -> Result<ops::Models, Failure> {
    ops::list_models(&remote(state).await?).await
}

pub async fn health_check(state: &State, _: NoParameters) -> Result<ops::Health, Failure> {
    let arguments = registered()?;
    Ok(ops::health(&remote(state).await?, arguments.backend_type).await)
}

pub async fn chat_completion(
    state: &State,
    parameters: ChatCompletion,
) -> Result<ops::Chat, Failure> {
    let arguments = registered()?;
    if parameters.messages.is_empty() || parameters.messages.len() > 64 {
        return Err(Failure::Parameters(
            "`messages` has at least 1 and at most 64 messages".to_owned(),
        ));
    }
    for message in &parameters.messages {
        if !matches!(message.role.as_str(), "system" | "user" | "assistant") {
            return Err(Failure::Parameters(format!(
                "a message's `role` is system, user or assistant, not {:?}",
                message.role
            )));
        }
    }
    let model = parameters
        .model
        .or_else(|| arguments.default_model.clone())
        .ok_or_else(|| Failure::Parameters("no `model` was given and the keyring has no default_model: name one (see list_models)".to_owned()))?;
    let max_tokens = parameters.max_tokens.unwrap_or(256);
    if !(1..=MOST_TOKENS).contains(&max_tokens) {
        return Err(Failure::Parameters(format!(
            "`max_tokens` is at least 1 and at most {MOST_TOKENS}"
        )));
    }
    if let Some(t) = parameters.temperature
        && !(0.0..=2.0).contains(&t)
    {
        return Err(Failure::Parameters(
            "`temperature` is at least 0 and at most 2".to_owned(),
        ));
    }
    let request = ChatRequest {
        model,
        messages: parameters.messages,
        max_tokens,
        temperature: parameters.temperature,
    };
    ops::chat(&remote(state).await?, &request).await
}

#[derive(Debug, Clone, Serialize)]
pub struct Runs {
    pub runs: Vec<store::Run>,
}

pub async fn list_runs(state: &State, parameters: ListRuns) -> Result<Runs, Failure> {
    if parameters.limit == 0 || parameters.limit > MOST_RUNS {
        return Err(Failure::Parameters(format!(
            "`limit` is at least 1 and at most {MOST_RUNS}"
        )));
    }
    Ok(Runs {
        runs: state
            .store
            .runs(
                &state.client,
                parameters.before_index,
                i64::from(parameters.limit),
            )
            .await?,
    })
}

/// A tool's answer as JSON.
pub fn structured<T: Serialize>(answer: T) -> Result<Value, Failure> {
    serde_json::to_value(answer).map_err(|error| Failure::Parameters(error.to_string()))
}
