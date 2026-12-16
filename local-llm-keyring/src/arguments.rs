//! What the tool takes as its arguments.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Which kind of local model server answers at `base_url`.
///
/// Every kind speaks the OpenAI-compatible API under `base_url`. The
/// kind decides only which *health* endpoints are probed. `auto`
/// works it out from what answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub enum BackendType {
    /// Work it out by probing: LiteLLM, then llama.cpp / vLLM, then Ollama, then any OpenAI-compatible server.
    #[default]
    #[serde(rename = "auto")]
    Auto,
    /// A LiteLLM proxy (`/health/liveliness`, `/health/readiness`, virtual keys `sk-...`).
    #[serde(rename = "litellm")]
    Litellm,
    /// vLLM's OpenAI-compatible server (`/health`).
    #[serde(rename = "vllm")]
    Vllm,
    /// llama.cpp's `llama-server` (`/health`).
    #[serde(rename = "llama.cpp")]
    LlamaCpp,
    /// Ollama (`/`, `/api/version`) and its `/v1` compatibility layer.
    #[serde(rename = "ollama")]
    Ollama,
    /// LM Studio's local server (only `/v1/models` to go on).
    #[serde(rename = "lmstudio")]
    Lmstudio,
    /// Anything else that speaks `/v1/models` and `/v1/chat/completions`.
    #[serde(rename = "openai-compatible")]
    OpenaiCompatible,
}

impl BackendType {
    /// The name as it is written in the arguments.
    pub fn as_str(self) -> &'static str {
        match self {
            BackendType::Auto => "auto",
            BackendType::Litellm => "litellm",
            BackendType::Vllm => "vllm",
            BackendType::LlamaCpp => "llama.cpp",
            BackendType::Ollama => "ollama",
            BackendType::Lmstudio => "lmstudio",
            BackendType::OpenaiCompatible => "openai-compatible",
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_timeout() -> u64 {
    10
}

/// The arguments the tool is made with.
///
/// The keyring holds the connection to **one** local OpenAI-compatible
/// model server: where it is, which kind it is, and the API key to it
/// where it needs one. It is a dependency tool, one container for
/// every agent that declares it with the same arguments, so another
/// server is another declaration (give it its own `name`).
///
/// Nothing secret is an argument: arguments are hashed into the
/// tool's identity and are readable by whoever may read the template.
/// The API key is set with the `set_api_key` tool instead, kept in the
/// tool's database, and never returned by any tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Arguments {
    /// The server's OpenAI-compatible base URL, as a client library takes it, usually ending in `/v1`:
    /// `http://localhost:4000/v1` (LiteLLM), `http://localhost:8000/v1` (vLLM),
    /// `http://localhost:8080/v1` (llama.cpp), `http://localhost:11434/v1` (Ollama),
    /// `http://localhost:1234/v1` (LM Studio). Note that `localhost` inside a tool's container is the
    /// container itself, not the machine it runs on: see this image's document.
    pub base_url: String,
    /// A label for this keyring, so that two keyrings for two servers are two distinct ones.
    /// Letters, digits, `.`, `_` and `-`, at most 64 characters. Absent is `default`.
    #[serde(default)]
    #[schemars(length(max = 64))]
    pub name: Option<String>,
    /// Which kind of server it is. Absent is `auto`.
    #[serde(default)]
    pub backend_type: BackendType,
    /// The model an agent is to use when it names none. Absent is none: the caller names one.
    #[serde(default)]
    pub default_model: Option<String>,
    /// Whether the tool may connect to loopback and private-network addresses (`127.0.0.0/8`,
    /// `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `100.64.0.0/10`, `fc00::/7`). A local model
    /// server is usually exactly that, so absent is `true`. Link-local addresses (including the
    /// `169.254.169.254` cloud metadata address), unspecified and multicast addresses are
    /// refused whatever this says. Set `false` to allow only public addresses.
    #[serde(default = "default_true")]
    pub allow_private_urls: bool,
    /// How long one request to the server may take, in seconds: 1 to 300. Absent is 10. A
    /// `chat_completion` waits up to six times as long, since a model may be loading.
    #[serde(default = "default_timeout")]
    #[schemars(range(min = 1, max = 300))]
    pub timeout_seconds: u64,
}

impl Arguments {
    /// The label, or `default`.
    pub fn label(&self) -> &str {
        self.name.as_deref().unwrap_or("default")
    }

    /// Everything that can be said of the arguments without touching the network. The returned
    /// error is for a person to read as a start error: it names the member and never a secret.
    pub fn validate(&self) -> Result<(), String> {
        if let Some(name) = &self.name {
            let fine = !name.is_empty()
                && name.len() <= 64
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
            if !fine {
                return Err(
                    "`name` is 1 to 64 characters: letters, digits, `.`, `_` and `-`".to_owned(),
                );
            }
        }
        if !(1..=300).contains(&self.timeout_seconds) {
            return Err("`timeout_seconds` is at least 1 and at most 300".to_owned());
        }
        if let Some(model) = &self.default_model
            && (model.trim().is_empty() || model.len() > 256)
        {
            return Err("`default_model` is not empty, and at most 256 characters".to_owned());
        }
        crate::endpoint::Endpoint::parse(&self.base_url)
            .map_err(|why| format!("`base_url` {why}"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn parse(value: Value) -> Result<Arguments, String> {
        crate::register::accept(value)
    }

    #[test]
    fn minimal_and_full_arguments_are_accepted() {
        let minimal = parse(json!({"base_url": "http://localhost:4000/v1"})).unwrap();
        assert_eq!(minimal.backend_type, BackendType::Auto);
        assert!(minimal.allow_private_urls);
        assert_eq!(minimal.timeout_seconds, 10);
        assert_eq!(minimal.label(), "default");
        for kind in [
            "auto",
            "litellm",
            "vllm",
            "llama.cpp",
            "ollama",
            "lmstudio",
            "openai-compatible",
        ] {
            let full = parse(json!({"base_url": "http://host.containers.internal:4000/v1", "backend_type": kind, "default_model": "m", "name": "room-1", "allow_private_urls": false, "timeout_seconds": 30})).unwrap();
            assert_eq!(full.backend_type.as_str(), kind);
        }
    }

    #[test]
    fn bad_arguments_are_refused_naming_the_member() {
        for (bad, member) in [
            (json!({}), "base_url"),
            (json!({"base_url": ""}), "base_url"),
            (json!({"base_url": "localhost:4000"}), "base_url"),
            (json!({"base_url": "http://u:p@localhost/v1"}), "base_url"),
            (
                json!({"base_url": "http://localhost/v1", "backend_type": "tgi"}),
                "unknown variant `tgi`",
            ),
            (
                json!({"base_url": "http://localhost/v1", "timeout_seconds": 301}),
                "timeout_seconds",
            ),
            (
                json!({"base_url": "http://localhost/v1", "name": "has space"}),
                "name",
            ),
            (
                json!({"base_url": "http://localhost/v1", "default_model": "  "}),
                "default_model",
            ),
            (
                json!({"base_url": "http://localhost/v1", "api_key": "sk-secret-value"}),
                "api_key",
            ),
        ] {
            let why = parse(bad.clone()).unwrap_err();
            assert!(why.contains(member), "{bad}: {why}");
            assert!(
                !why.contains("sk-secret-value"),
                "an error must never echo a secret: {why}"
            );
        }
    }

    /// The image's document states the schema the program generates, and follows the document's rules.
    #[test]
    fn diverge_md_matches_the_programs_schema() {
        let document = include_str!("../.diverge/DIVERGE.md");
        let mut lines = document.lines();
        assert_eq!(lines.next(), Some("---"), "the first line is exactly ---");
        let front: Vec<&str> = lines.by_ref().take_while(|l| *l != "---").collect();
        let front: Value =
            serde_json::from_str(&front.join("\n")).expect("the frontmatter is one JSON object");
        let generated = serde_json::to_value(schemars::schema_for!(Arguments)).unwrap();
        assert_eq!(
            front["schema"], generated,
            "run `python3 scripts/gen_diverge_md.py` after changing the arguments"
        );
        let object = front.as_object().unwrap();
        let mut members: Vec<&str> = object.keys().map(String::as_str).collect();
        members.sort_unstable();
        assert_eq!(
            members,
            [
                "api",
                "description",
                "disk",
                "memory",
                "mode",
                "name",
                "schema",
                "scope",
                "type"
            ]
        );
        assert_eq!(front["type"], "tool");
        assert_eq!(front["scope"], "template");
        assert_eq!(front["mode"], "lazy");
        let description = front["description"].as_str().unwrap();
        assert!(
            (1..=132).contains(&description.chars().count())
                && description == description.trim()
                && !description.chars().any(char::is_control)
        );
        assert!(front["memory"].is_u64() && front["disk"].is_u64());
        // The image's name is its crate's and its registry repository's.
        assert_eq!(front["name"], env!("CARGO_PKG_NAME"));
        // No secret is an argument.
        assert!(front["schema"]["properties"].get("api_key").is_none());
        assert_eq!(front["schema"]["additionalProperties"], false);
        assert_eq!(front["schema"]["required"], json!(["base_url"]));
    }
}
