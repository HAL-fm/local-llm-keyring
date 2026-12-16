//! The whole program, over HTTP as the proxy would call it: `/register`, the MCP tools, and the
//! API. Needs a Postgres: set `LLK_TEST_DATABASE_URL` (the test passes trivially without one, and
//! says so). One test, since the registration is the process's one.

use serde_json::{Value, json};

use crate::server::Server;
use crate::store::Store;
use crate::testing::{Resp, serve};

/// A Streamable-HTTP MCP client, enough for the tests: a session, and calls.
struct Mcp {
    http: reqwest::Client,
    url: String,
    session: Option<String>,
    next: u64,
}

impl Mcp {
    async fn post(&mut self, body: Value) -> Value {
        let mut request = self
            .http
            .post(&self.url)
            .header("Accept", "application/json, text/event-stream")
            .header("Content-Type", "application/json");
        if let Some(session) = &self.session {
            request = request.header("Mcp-Session-Id", session.clone());
        }
        let response = request.body(body.to_string()).send().await.unwrap();
        if let Some(id) = response.headers().get("mcp-session-id") {
            self.session = Some(id.to_str().unwrap().to_owned());
        }
        let text = response.text().await.unwrap();
        if text.trim().is_empty() {
            return Value::Null;
        }
        // JSON, or an event stream whose `data:` line is the answer.
        let json_text = text
            .lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .map(str::trim)
            .find(|d| d.starts_with('{'))
            .map(str::to_owned)
            .unwrap_or(text);
        serde_json::from_str(&json_text).unwrap_or_else(|e| panic!("not JSON ({e}): {json_text}"))
    }

    async fn start(url: String) -> Mcp {
        let mut mcp = Mcp {
            http: reqwest::Client::new(),
            url,
            session: None,
            next: 1,
        };
        let init = mcp.post(json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"0"}}})).await;
        assert_eq!(
            init["result"]["serverInfo"]["name"], "local-llm-keyring",
            "{init}"
        );
        mcp.post(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await;
        mcp
    }

    async fn call(&mut self, name: &str, arguments: Value) -> (bool, Value) {
        self.next += 1;
        let answer = self.post(json!({"jsonrpc":"2.0","id":self.next,"method":"tools/call","params":{"name":name,"arguments":arguments}})).await;
        let result = &answer["result"];
        assert!(result.is_object(), "{answer}");
        let is_error = result["isError"].as_bool().unwrap_or(false);
        let value = if is_error {
            result["content"][0]["text"].clone()
        } else {
            result["structuredContent"].clone()
        };
        (is_error, value)
    }
}

#[tokio::test]
async fn the_program_over_http() {
    let Ok(database) = std::env::var("LLK_TEST_DATABASE_URL") else {
        eprintln!("LLK_TEST_DATABASE_URL is not set: skipping the end-to-end test");
        return;
    };
    // The database starts clean for this test.
    {
        let pool = sqlx::PgPool::connect(&database).await.unwrap();
        sqlx::query("drop table if exists llk_runs")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("drop table if exists llk_keys")
            .execute(&pool)
            .await
            .unwrap();
    }
    let model_server = serve(|request| {
        let authed = request.headers.get("authorization").map(String::as_str) == Some("Bearer sk-integration-test-key-0001");
        match request.path.as_str() {
            "/health/liveliness" => Resp::new(200, "\"I'm alive!\""),
            "/health/readiness" => Resp::new(200, "{\"status\":\"healthy\"}"),
            "/v1/models" if authed => Resp::new(200, "{\"data\":[{\"id\":\"tiny\"}]}"),
            "/v1/models" => Resp::new(401, "{}"),
            "/v1/chat/completions" if authed => Resp::new(200, "{\"choices\":[{\"message\":{\"content\":\"hi there\"},\"finish_reason\":\"stop\"}]}"),
            _ => Resp::new(404, ""),
        }
    })
    .await;

    let app = crate::router(Server::with_store(Store::on(database)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let http = reqwest::Client::new();
    let register = |arguments: Value| {
        let http = http.clone();
        async move {
            let body = json!({"arguments": arguments, "template": "0".repeat(64), "index": 0, "image": {"digest": format!("sha256:{}", "0".repeat(64))}, "kind": "dependency_tool", "owner": "template"});
            let response = http
                .post(format!("http://127.0.0.1:{port}/register"))
                .json(&body)
                .send()
                .await
                .unwrap();
            (response.status().as_u16(), response.text().await.unwrap())
        }
    };

    // Registration refuses what is wrong, naming the member.
    let (status, text) = register(json!({})).await;
    assert_eq!(status, 400);
    assert!(text.contains("base_url"), "{text}");
    let (status, text) = register(json!({"base_url": "http://169.254.169.254/v1"})).await;
    assert_eq!(status, 400, "{text}");
    assert!(text.contains("base_url"), "{text}");
    let (status, text) =
        register(json!({"base_url": "http://localhost:4000/v1", "api_key": "sk-x"})).await;
    assert_eq!(status, 400, "an api_key is not an argument: {text}");
    assert!(!text.contains("sk-x"), "{text}");
    let (status, text) =
        register(json!({"base_url": "http://localhost:4000/v1", "timeout_seconds": 0})).await;
    assert_eq!(status, 400, "{text}");

    // Nothing is served before registration.
    let early = http
        .post(format!("http://127.0.0.1:{port}/api/status"))
        .header(
            "diverge.network",
            json!({"kind":"client","identity":{"issuer":"i","subject":"s"},"scope":"x"})
                .to_string(),
        )
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(early.status().as_u16(), 409);

    // A good registration, once.
    let (status, text) = register(json!({"base_url": model_server.base(), "backend_type": "auto", "default_model": "tiny", "name": "test-keyring", "timeout_seconds": 5})).await;
    assert_eq!(status, 200, "{text}");
    let (status, _) = register(json!({"base_url": model_server.base()})).await;
    assert_eq!(status, 409);

    // The MCP tools.
    let mut mcp = Mcp::start(format!("http://127.0.0.1:{port}/mcp")).await;
    let listed = mcp
        .post(json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}))
        .await;
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "get_connection",
            "health_check",
            "list_models",
            "chat_completion",
            "set_api_key",
            "clear_api_key",
            "list_runs"
        ]
    );

    let (error, connection) = mcp.call("get_connection", json!({})).await;
    assert!(!error, "{connection}");
    assert_eq!(connection["api_key_set"], false);
    assert_eq!(connection["name"], "test-keyring");
    assert_eq!(connection["default_model"], "tiny");

    // Without a key the server says 401, and the tool says why.
    let (error, why) = mcp.call("list_models", json!({})).await;
    assert!(
        error && why.as_str().unwrap().contains("set_api_key"),
        "{why}"
    );

    let (error, _) = mcp
        .call("set_api_key", json!({"api_key": "has a space"}))
        .await;
    assert!(error);
    let (error, _) = mcp
        .call(
            "set_api_key",
            json!({"api_key": "sk-integration-test-key-0001"}),
        )
        .await;
    assert!(!error);
    let (_, connection) = mcp.call("get_connection", json!({})).await;
    assert_eq!(connection["api_key_set"], true);
    assert_eq!(connection["api_key_ending"], "0001");
    assert!(
        !connection.to_string().contains("sk-integration"),
        "no tool returns the key: {connection}"
    );

    let (error, models) = mcp.call("list_models", json!({})).await;
    assert!(!error, "{models}");
    assert_eq!(models["models"][0]["id"], "tiny");

    let (error, health) = mcp.call("health_check", json!({})).await;
    assert!(!error, "{health}");
    assert_eq!(health["ready"], true, "{health}");
    assert_eq!(health["detected_backend"], "litellm");

    let (error, chat) = mcp
        .call(
            "chat_completion",
            json!({"messages":[{"role":"user","content":"hello"}]}),
        )
        .await;
    assert!(!error, "{chat}");
    assert_eq!(chat["content"], "hi there");
    let (error, why) = mcp
        .call(
            "chat_completion",
            json!({"messages":[{"role":"robot","content":"hello"}]}),
        )
        .await;
    assert!(error && why.as_str().unwrap().contains("role"));

    // The API.
    let agent = json!({"kind":"agent","image":{"digest": format!("sha256:{}", "1".repeat(64))},"template":"2".repeat(64),"index":0,"name":"some-agent"}).to_string();
    let client = json!({"kind":"client","identity":{"issuer":"https://issuer.example","subject":"someone"},"scope":"3".repeat(8)}).to_string();
    let post = |path: &'static str, stamp: Option<String>, body: Value| {
        let http = http.clone();
        async move {
            let mut request = http
                .post(format!("http://127.0.0.1:{port}{path}"))
                .json(&body);
            if let Some(stamp) = stamp {
                request = request.header("diverge.network", stamp);
            }
            let response = request.send().await.unwrap();
            let status = response.status().as_u16();
            (status, response.text().await.unwrap())
        }
    };
    // The key leaves the tool only to an agent.
    assert_eq!(post("/api/connection", None, json!({})).await.0, 403);
    let (status, text) = post("/api/connection", Some(client.clone()), json!({})).await;
    assert_eq!(status, 403, "{text}");
    assert!(!text.contains("sk-integration"));
    let (status, text) = post("/api/connection", Some(agent.clone()), json!({})).await;
    assert_eq!(status, 200, "{text}");
    let value: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        value["connection"]["api_key"],
        "sk-integration-test-key-0001"
    );
    assert_eq!(value["connection"]["base_url"], model_server.base());
    assert_eq!(
        post(
            "/api/connection",
            Some(agent.clone()),
            json!({"surprise": 1})
        )
        .await
        .0,
        400
    );
    // Status is the connection without the key, for a client too.
    let (status, text) = post("/api/status", Some(client.clone()), json!({})).await;
    assert_eq!(status, 200, "{text}");
    assert!(
        !text.contains("sk-integration") && text.contains("\"api_key_set\":true"),
        "{text}"
    );
    // Reports.
    assert_eq!(
        post(
            "/api/reports",
            Some(agent.clone()),
            json!({"status":"success","model":"tiny"})
        )
        .await
        .0,
        204
    );
    assert_eq!(
        post(
            "/api/reports",
            Some(agent.clone()),
            json!({"status":"authorization_failure"})
        )
        .await
        .0,
        204
    );
    assert_eq!(
        post(
            "/api/reports",
            Some(agent.clone()),
            json!({"status":"made-up"})
        )
        .await
        .0,
        400
    );
    assert_eq!(
        post(
            "/api/reports",
            Some(client.clone()),
            json!({"status":"success"})
        )
        .await
        .0,
        403
    );
    let (error, runs) = mcp.call("list_runs", json!({"limit": 10})).await;
    assert!(!error, "{runs}");
    assert_eq!(runs["runs"].as_array().unwrap().len(), 2);
    assert_eq!(runs["runs"][0]["status"], "authorization_failure");
    assert_eq!(runs["runs"][1]["model"], "tiny");
    let oldest = runs["runs"][1]["index"].as_i64().unwrap();
    let (_, older) = mcp
        .call("list_runs", json!({"limit": 10, "before_index": oldest}))
        .await;
    assert_eq!(older["runs"].as_array().unwrap().len(), 0);

    // Clearing the key.
    let (_, cleared) = mcp.call("clear_api_key", json!({})).await;
    assert_eq!(cleared["was_set"], true);
    let (_, text) = post("/api/connection", Some(agent), json!({})).await;
    assert!(!text.contains("api_key\""), "{text}");
    assert!(!text.contains("sk-integration"));
}
