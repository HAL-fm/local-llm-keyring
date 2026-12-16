//! What the tool does against the model server: the health check, listing models, and one
//! chat completion. Each is a function of a [`Remote`], so each is tested against a stand-in server.

use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};

use crate::arguments::BackendType;
use crate::endpoint::{Probe, detect, plan};
use crate::failure::Failure;
use crate::remote::{Answer, Remote, Unreached};

/// Replace the API key, wherever it appears in text that came from the server, before the text is shown.
pub fn redact(text: &str, key: Option<&str>) -> String {
    match key {
        Some(key) if key.len() >= 4 => text.replace(key, "[redacted]"),
        _ => text.to_owned(),
    }
}

/// The first `limit` characters of a server's reply, with the key taken out, on one line.
fn snippet(answer: &Answer, key: Option<&str>) -> String {
    let text = redact(&answer.text(), key);
    let one: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    one.chars().take(240).collect()
}

/// One request of the health check, as it is reported.
#[derive(Debug, Clone, Serialize)]
pub struct Check {
    pub name: String,
    /// The request's URL, which carries no secret.
    pub url: String,
    /// The HTTP status, absent when nothing answered.
    pub status: Option<u16>,
    pub ok: bool,
    pub millis: Option<u128>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// The health check's answer.
#[derive(Debug, Clone, Serialize)]
pub struct Health {
    /// Whether the server answered over HTTP at all.
    pub reachable: bool,
    /// Whether every required check passed.
    pub ready: bool,
    pub configured_backend: &'static str,
    /// What the probing found, where `configured_backend` is `auto`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detected_backend: Option<&'static str>,
    /// `not_required`, `ok`, `required` (the server wants a key and none is set) or `rejected` (the key set was refused).
    pub auth: &'static str,
    pub api_key_set: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_count: Option<usize>,
    pub checks: Vec<Check>,
    pub hints: Vec<String>,
}

fn url_of(remote: &Remote, probe: &Probe) -> String {
    if probe.under_root {
        remote.endpoint.at_root(probe.path)
    } else {
        remote.endpoint.api(probe.path)
    }
}

async fn run_probe(
    remote: &Remote,
    name: &str,
    url: &str,
) -> (Check, Option<Answer>, Option<Unreached>) {
    match remote.get(url).await {
        Ok(answer) => {
            let ok = (200..300).contains(&answer.status);
            let check = Check {
                name: name.to_owned(),
                url: url.to_owned(),
                status: Some(answer.status),
                ok,
                millis: Some(answer.millis),
                note: None,
            };
            (check, Some(answer), None)
        }
        Err(why) => {
            let check = Check {
                name: name.to_owned(),
                url: url.to_owned(),
                status: None,
                ok: false,
                millis: None,
                note: Some(why.to_string()),
            };
            (check, None, Some(why))
        }
    }
}

/// Probe the server. `configured` is the backend the arguments name; `auto` is worked out here.
pub async fn health(remote: &Remote, configured: BackendType) -> Health {
    let key = remote.api_key.as_deref();
    let mut report = Health {
        reachable: false,
        ready: false,
        configured_backend: configured.as_str(),
        detected_backend: None,
        auth: if key.is_some() { "ok" } else { "not_required" },
        api_key_set: key.is_some(),
        model_count: None,
        checks: Vec::new(),
        hints: Vec::new(),
    };
    let mut effective = configured;

    if configured == BackendType::Auto {
        let live_url = remote.endpoint.at_root("health/liveliness");
        let (check, live, unreached) =
            run_probe(remote, "detect: litellm liveliness", &live_url).await;
        report.checks.push(check);
        if let Some(why) = unreached {
            // Nothing to ask the rest of: the server is not there.
            hints_for_unreached(remote, &why, &mut report.hints);
            return report;
        }
        let live_view = live.as_ref().map(|a| (a.status, a.text()));
        let mut detected = detect(
            live_view.as_ref().map(|(s, t)| (*s, t.as_str())),
            None,
            None,
        );
        if detected.is_none() {
            let health_url = remote.endpoint.at_root("health");
            let (check, health, _) = run_probe(remote, "detect: /health", &health_url).await;
            report.checks.push(check);
            let health_view = health.as_ref().map(|a| (a.status, a.text()));
            detected = detect(
                None,
                health_view.as_ref().map(|(s, t)| (*s, t.as_str())),
                None,
            );
            if detected.is_none() {
                let root_url = remote.endpoint.at_root("");
                let (check, root, _) = run_probe(remote, "detect: ollama root", &root_url).await;
                report.checks.push(check);
                let root_view = root.as_ref().map(|a| (a.status, a.text()));
                detected = detect(
                    None,
                    None,
                    root_view.as_ref().map(|(s, t)| (*s, t.as_str())),
                );
            }
        }
        report.detected_backend = Some(detected.unwrap_or(BackendType::OpenaiCompatible).as_str());
        effective = detected.unwrap_or(BackendType::OpenaiCompatible);
    }

    for probe in plan(effective) {
        let url = url_of(remote, &probe);
        let name = probe.name.to_owned();
        let (mut check, answer, unreached) = run_probe(remote, &name, &url).await;
        if let Some(why) = &unreached {
            hints_for_unreached(remote, why, &mut report.hints);
        }
        if let Some(answer) = &answer {
            report.reachable = true;
            if probe.name == "models" {
                match answer.status {
                    200 => {
                        report.model_count = answer
                            .json()
                            .and_then(|v| v.get("data").and_then(Value::as_array).map(Vec::len));
                    }
                    401 | 403 => {
                        report.auth = if key.is_some() {
                            "rejected"
                        } else {
                            "required"
                        };
                        check.note = Some(if key.is_some() {
                            "the server refused the API key that is set".to_owned()
                        } else {
                            "the server wants an API key (a LiteLLM virtual key looks like sk-...): set one with set_api_key".to_owned()
                        });
                    }
                    other => {
                        check.note = Some(format!(
                            "unexpected status {other}: {}",
                            snippet(answer, key)
                        ))
                    }
                }
            } else if answer.status == 503
                && matches!(effective, BackendType::LlamaCpp | BackendType::Vllm)
            {
                check.note = Some(
                    "503: the server is up but not ready (usually a model still loading)"
                        .to_owned(),
                );
            } else if !check.ok && probe.name == "readiness" {
                check.note = Some(format!(
                    "LiteLLM reports it is not ready: {}",
                    snippet(answer, key)
                ));
            }
        }
        report.checks.push(check);
    }
    // Ready is every required check passing, and the server having answered.
    let required_ok = {
        let names: Vec<&str> = plan(effective)
            .iter()
            .filter(|p| p.required)
            .map(|p| p.name)
            .collect();
        names.iter().all(|n| {
            report
                .checks
                .iter()
                .rev()
                .find(|c| c.name == *n)
                .map(|c| c.ok)
                .unwrap_or(false)
        })
    };
    report.ready = report.reachable && required_ok;
    if !remote.endpoint.ends_in_v1() && effective != BackendType::Litellm {
        report.hints.push("base_url does not end in /v1: vLLM, llama.cpp, Ollama and LM Studio serve the OpenAI API under /v1".to_owned());
    }
    report
}

fn hints_for_unreached(remote: &Remote, why: &Unreached, hints: &mut Vec<String>) {
    if let Unreached::Connect(_) | Unreached::Timeout = why {
        if remote.endpoint.is_loopback_host() {
            hints.push(
                "base_url points at localhost, and inside a Diverge tool container localhost is the container itself, not the machine it runs on. \
                 Use the machine's address instead (for podman, host.containers.internal), and make sure the model server listens on that interface, not only on 127.0.0.1."
                    .to_owned(),
            );
        } else {
            hints.push("the server did not accept the connection: check that it is running, that it listens on a network interface (not only 127.0.0.1), and that a firewall lets the container reach the port".to_owned());
        }
    }
    if let Unreached::NotAllowed(_) = why {
        hints.push(
            "the address policy refused this host: see allow_private_urls in the arguments"
                .to_owned(),
        );
    }
}

/// A model as listed.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Model {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owned_by: Option<String>,
}

/// `list_models`'s answer.
#[derive(Debug, Clone, Serialize)]
pub struct Models {
    pub count: usize,
    pub models: Vec<Model>,
}

/// `GET {base}/models`.
pub async fn list_models(remote: &Remote) -> Result<Models, Failure> {
    let key = remote.api_key.as_deref();
    let url = remote.endpoint.api("models");
    let answer = remote
        .get(&url)
        .await
        .map_err(|why| Failure::Remote(format!("GET {url} failed: {why}")))?;
    match answer.status {
        200 => {}
        401 | 403 => {
            return Err(Failure::Remote(if key.is_some() {
                format!(
                    "the server answered {} to GET {url}: it refused the API key that is set",
                    answer.status
                )
            } else {
                format!(
                    "the server answered {} to GET {url}: it wants an API key, and none is set (use set_api_key)",
                    answer.status
                )
            }));
        }
        other => {
            return Err(Failure::Remote(format!(
                "the server answered {other} to GET {url}: {}",
                snippet(&answer, key)
            )));
        }
    }
    if answer.truncated {
        return Err(Failure::Remote(format!(
            "GET {url} answered more than {} bytes, which is not a model list",
            crate::remote::MOST_BYTES
        )));
    }
    let Some(value) = answer.json() else {
        return Err(Failure::Remote(format!(
            "GET {url} answered 200 but not with JSON: {}",
            snippet(&answer, key)
        )));
    };
    let Some(data) = value.get("data").and_then(Value::as_array) else {
        return Err(Failure::Remote(format!(
            "GET {url} answered JSON with no `data` list: not an OpenAI-compatible /models answer"
        )));
    };
    let mut models: Vec<Model> = data
        .iter()
        .filter_map(|entry| {
            let id = entry.get("id")?.as_str()?.to_owned();
            let owned_by = entry
                .get("owned_by")
                .and_then(Value::as_str)
                .map(str::to_owned);
            Some(Model { id, owned_by })
        })
        .collect();
    models.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(Models {
        count: models.len(),
        models,
    })
}

/// One message of a conversation.
#[derive(Debug, Clone, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Message {
    /// `system`, `user` or `assistant`.
    pub role: String,
    /// The text.
    pub content: String,
}

/// What `chat_completion` takes, beyond the connection.
pub struct ChatRequest {
    pub model: String,
    pub messages: Vec<Message>,
    pub max_tokens: u32,
    pub temperature: Option<f64>,
}

/// `chat_completion`'s answer.
#[derive(Debug, Clone, Serialize)]
pub struct Chat {
    pub model: String,
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finish_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Value>,
    pub millis: u128,
}

/// `POST {base}/chat/completions`, not streamed.
pub async fn chat(remote: &Remote, request: &ChatRequest) -> Result<Chat, Failure> {
    let key = remote.api_key.as_deref();
    let url = remote.endpoint.api("chat/completions");
    let mut body = json!({
        "model": request.model,
        "messages": request.messages.iter().map(|m| json!({"role": m.role, "content": m.content})).collect::<Vec<_>>(),
        "max_tokens": request.max_tokens,
        "stream": false,
    });
    if let Some(temperature) = request.temperature {
        body["temperature"] = json!(temperature);
    }
    // A model may have to be loaded first.
    let wait = remote
        .timeout
        .saturating_mul(6)
        .min(Duration::from_secs(600));
    let answer = remote
        .post_json(&url, &body, wait)
        .await
        .map_err(|why| Failure::Remote(format!("POST {url} failed: {why}")))?;
    if answer.status != 200 {
        let hint = match answer.status {
            401 | 403 => " (the API key is missing or refused)",
            404 => " (the model may not exist on this server: see list_models)",
            429 => " (rate or budget limit)",
            _ => "",
        };
        return Err(Failure::Remote(format!(
            "the server answered {} to POST {url}{hint}: {}",
            answer.status,
            snippet(&answer, key)
        )));
    }
    if answer.truncated {
        return Err(Failure::Remote(format!(
            "POST {url} answered more than {} bytes; ask for fewer tokens",
            crate::remote::MOST_BYTES
        )));
    }
    let Some(value) = answer.json() else {
        return Err(Failure::Remote(format!(
            "POST {url} answered 200 but not with JSON: {}",
            snippet(&answer, key)
        )));
    };
    let choice = value.get("choices").and_then(|c| c.get(0));
    let content = match choice
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
    {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(""),
        _ => {
            return Err(Failure::Remote(format!(
                "POST {url} answered 200 with no choices[0].message.content: {}",
                snippet(&answer, key)
            )));
        }
    };
    Ok(Chat {
        model: value
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or(&request.model)
            .to_owned(),
        content,
        finish_reason: choice
            .and_then(|c| c.get("finish_reason"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        usage: value.get("usage").cloned(),
        millis: answer.millis,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::endpoint::Endpoint;
    use crate::testing::{Req, Resp, serve};

    fn remote(base: &str, key: Option<&str>) -> Remote {
        Remote {
            endpoint: Endpoint::parse(base).unwrap(),
            allow_private: true,
            timeout: Duration::from_secs(3),
            api_key: key.map(str::to_owned),
        }
    }

    fn litellm(request: &Req) -> Resp {
        let authed = request.headers.get("authorization").map(String::as_str)
            == Some("Bearer sk-test-virtual-key-1234");
        match request.path.as_str() {
            "/health/liveliness" => Resp::new(200, "\"I'm alive!\""),
            "/health/readiness" => Resp::new(
                200,
                "{\"status\":\"healthy\",\"db\":\"connected\",\"litellm_version\":\"1.0\"}",
            ),
            "/v1/models" if authed => Resp::new(
                200,
                "{\"object\":\"list\",\"data\":[{\"id\":\"qwen3-32b\",\"owned_by\":\"openai\"},{\"id\":\"gemma-3\",\"owned_by\":\"openai\"}]}",
            ),
            "/v1/models" => Resp::new(
                401,
                "{\"error\":{\"message\":\"Authentication Error, Invalid proxy server token passed. Received API Key = sk-test-virtual-key-1234\"}}",
            ),
            "/v1/chat/completions" if authed => {
                assert!(
                    request.body.contains("\"stream\":false"),
                    "{}",
                    request.body
                );
                Resp::new(
                    200,
                    "{\"model\":\"qwen3-32b\",\"choices\":[{\"message\":{\"role\":\"assistant\",\"content\":\"pong\"},\"finish_reason\":\"stop\"}],\"usage\":{\"total_tokens\":7}}",
                )
            }
            _ => Resp::new(404, "{}"),
        }
    }

    #[tokio::test]
    async fn litellm_is_detected_and_probed_without_the_deep_health_endpoint() {
        let mock = serve(litellm).await;
        let report = health(
            &remote(&mock.base(), Some("sk-test-virtual-key-1234")),
            BackendType::Auto,
        )
        .await;
        assert!(report.reachable && report.ready, "{report:?}");
        assert_eq!(report.detected_backend, Some("litellm"));
        assert_eq!(report.auth, "ok");
        assert_eq!(report.model_count, Some(2));
        let paths = mock.paths();
        assert!(paths.contains(&"GET /health/liveliness".to_owned()));
        assert!(paths.contains(&"GET /health/readiness".to_owned()));
        assert!(
            !paths.contains(&"GET /health".to_owned()),
            "the deep health check must never be called: {paths:?}"
        );
    }

    #[tokio::test]
    async fn litellm_without_a_key_reports_that_one_is_required() {
        let mock = serve(litellm).await;
        let report = health(&remote(&mock.base(), None), BackendType::Litellm).await;
        assert!(report.reachable);
        assert!(!report.ready);
        assert_eq!(report.auth, "required");
        assert!(
            report
                .checks
                .iter()
                .any(|c| c.name == "models"
                    && c.note.as_deref().unwrap_or("").contains("set_api_key"))
        );
    }

    #[tokio::test]
    async fn a_wrong_key_is_rejected_and_never_echoed() {
        let mock = serve(litellm).await;
        let wrong = "sk-test-virtual-key-1234x";
        let report = health(&remote(&mock.base(), Some(wrong)), BackendType::Litellm).await;
        assert_eq!(report.auth, "rejected");
        let failure = list_models(&remote(&mock.base(), Some(wrong)))
            .await
            .unwrap_err()
            .to_string();
        assert!(failure.contains("refused the API key"), "{failure}");
        assert!(!failure.contains(wrong));
    }

    #[tokio::test]
    async fn the_key_in_a_servers_error_text_is_redacted() {
        let mock = serve(|_| {
            Resp::new(
                500,
                "boom: Received API Key = sk-test-virtual-key-1234 trace",
            )
        })
        .await;
        let failure = list_models(&remote(&mock.base(), Some("sk-test-virtual-key-1234")))
            .await
            .unwrap_err()
            .to_string();
        assert!(failure.contains("[redacted]"), "{failure}");
        assert!(!failure.contains("sk-test-virtual-key-1234"), "{failure}");
    }

    #[tokio::test]
    async fn lists_models_sorted_and_sends_the_key_as_a_bearer_token() {
        let mock = serve(litellm).await;
        let models = list_models(&remote(&mock.base(), Some("sk-test-virtual-key-1234")))
            .await
            .unwrap();
        assert_eq!(models.count, 2);
        assert_eq!(models.models[0].id, "gemma-3");
        assert_eq!(models.models[1].id, "qwen3-32b");
    }

    #[tokio::test]
    async fn chat_completion_returns_the_reply() {
        let mock = serve(litellm).await;
        let request = ChatRequest {
            model: "qwen3-32b".into(),
            messages: vec![Message {
                role: "user".into(),
                content: "ping".into(),
            }],
            max_tokens: 8,
            temperature: Some(0.0),
        };
        let chat = chat(
            &remote(&mock.base(), Some("sk-test-virtual-key-1234")),
            &request,
        )
        .await
        .unwrap();
        assert_eq!(chat.content, "pong");
        assert_eq!(chat.finish_reason.as_deref(), Some("stop"));
        let seen = mock.seen.lock().unwrap();
        let body: Value = serde_json::from_str(&seen.last().unwrap().body).unwrap();
        assert_eq!(body["model"], "qwen3-32b");
        assert_eq!(body["max_tokens"], 8);
        assert_eq!(body["temperature"], 0.0);
        assert_eq!(body["messages"][0]["content"], "ping");
    }

    #[tokio::test]
    async fn llama_cpp_and_vllm_are_told_apart_by_their_health_answers() {
        let llama = serve(|r| match r.path.as_str() {
            "/health" => Resp::new(200, "{\"status\":\"ok\"}"),
            "/v1/models" => Resp::new(200, "{\"data\":[{\"id\":\"m\"}]}"),
            _ => Resp::new(404, ""),
        })
        .await;
        let report = health(&remote(&llama.base(), None), BackendType::Auto).await;
        assert_eq!(report.detected_backend, Some("llama.cpp"));
        assert!(report.ready, "{report:?}");

        let vllm = serve(|r| match r.path.as_str() {
            "/health" => Resp::new(200, ""),
            "/v1/models" => Resp::new(200, "{\"data\":[{\"id\":\"m\"}]}"),
            _ => Resp::new(404, ""),
        })
        .await;
        let report = health(&remote(&vllm.base(), None), BackendType::Auto).await;
        assert_eq!(report.detected_backend, Some("vllm"));
        assert!(report.ready, "{report:?}");
    }

    #[tokio::test]
    async fn ollama_is_detected_from_its_root() {
        let ollama = serve(|r| match r.path.as_str() {
            "/" => Resp::new(200, "Ollama is running"),
            "/api/version" => Resp::new(200, "{\"version\":\"0.9.0\"}"),
            "/v1/models" => Resp::new(200, "{\"data\":[{\"id\":\"llama3\"}]}"),
            _ => Resp::new(404, ""),
        })
        .await;
        let report = health(&remote(&ollama.base(), None), BackendType::Auto).await;
        assert_eq!(report.detected_backend, Some("ollama"));
        assert!(report.ready, "{report:?}");
    }

    #[tokio::test]
    async fn a_plain_openai_compatible_server_falls_back_to_models() {
        let mock = serve(|r| {
            if r.path == "/v1/models" {
                Resp::new(200, "{\"data\":[]}")
            } else {
                Resp::new(404, "")
            }
        })
        .await;
        let report = health(&remote(&mock.base(), None), BackendType::Auto).await;
        assert_eq!(report.detected_backend, Some("openai-compatible"));
        assert!(report.ready);
        assert_eq!(report.model_count, Some(0));
    }

    #[tokio::test]
    async fn llama_cpp_still_loading_is_reachable_but_not_ready() {
        let mock = serve(|r| match r.path.as_str() {
            "/health" => Resp::new(503, "{\"error\":{\"message\":\"Loading model\"}}"),
            _ => Resp::new(503, ""),
        })
        .await;
        let report = health(&remote(&mock.base(), None), BackendType::LlamaCpp).await;
        assert!(report.reachable);
        assert!(!report.ready);
        assert!(
            report.checks[0]
                .note
                .as_deref()
                .unwrap_or("")
                .contains("not ready")
        );
    }

    #[tokio::test]
    async fn nothing_listening_is_unreachable_with_a_container_hint_for_localhost() {
        // Bind and drop to get a port nothing listens on.
        let port = {
            std::net::TcpListener::bind("127.0.0.1:0")
                .unwrap()
                .local_addr()
                .unwrap()
                .port()
        };
        let report = health(
            &remote(&format!("http://localhost:{port}/v1"), None),
            BackendType::Auto,
        )
        .await;
        assert!(!report.reachable && !report.ready);
        assert_eq!(
            report.checks.len(),
            1,
            "detection stops at the first request when nothing answers"
        );
        assert!(
            report
                .hints
                .iter()
                .any(|h| h.contains("localhost is the container itself")),
            "{:?}",
            report.hints
        );
    }

    #[tokio::test]
    async fn redirects_are_not_followed() {
        let target = serve(|_| Resp::new(200, "{\"data\":[]}")).await;
        let target_url = format!("http://127.0.0.1:{}/v1/models", target.port);
        let mock = serve(move |_| Resp {
            status: 302,
            body: String::new(),
            headers: vec![("Location".into(), target_url.clone())],
        })
        .await;
        let failure = list_models(&remote(&mock.base(), None))
            .await
            .unwrap_err()
            .to_string();
        assert!(failure.contains("302"), "{failure}");
        assert!(
            target.paths().is_empty(),
            "the redirect target must not be called"
        );
    }

    #[tokio::test]
    async fn private_addresses_are_refused_when_not_allowed_and_metadata_always() {
        let mock = serve(|_| Resp::new(200, "{\"data\":[]}")).await;
        let mut strict = remote(&mock.base(), None);
        strict.allow_private = false;
        let failure = list_models(&strict).await.unwrap_err().to_string();
        assert!(failure.contains("allow_private_urls"), "{failure}");
        assert!(mock.paths().is_empty());
        // A name that resolves to the loopback is judged by what it resolves to.
        let named = remote(&format!("http://localhost:{}/v1", mock.port), None);
        let mut strict_named = named.clone();
        strict_named.allow_private = false;
        assert!(list_models(&strict_named).await.is_err());
        assert!(list_models(&named).await.is_ok());
    }

    #[tokio::test]
    async fn an_answer_that_is_not_a_model_list_says_so() {
        let mock = serve(|_| Resp::new(200, "{\"hello\":\"world\"}")).await;
        let failure = list_models(&remote(&mock.base(), None))
            .await
            .unwrap_err()
            .to_string();
        assert!(failure.contains("not an OpenAI-compatible"), "{failure}");
    }

    #[test]
    fn redact_only_replaces_real_keys() {
        assert_eq!(
            redact("abc sk-1234 def", Some("sk-1234")),
            "abc [redacted] def"
        );
        assert_eq!(redact("abc", None), "abc");
        assert_eq!(redact("abc ab", Some("ab")), "abc ab");
    }
}
