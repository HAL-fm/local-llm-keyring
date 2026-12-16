//! Talking to the model server: one HTTP request at a time, with the address policy applied to
//! what the name resolves to, no redirects followed, no proxy, and bodies read up to a cap.

use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use reqwest::header::{AUTHORIZATION, CONTENT_TYPE};

use crate::endpoint::{Endpoint, judge};

/// How much of an answer is read. The rest is dropped and the answer says it was cut.
pub const MOST_BYTES: usize = 4 * 1024 * 1024;

/// Where the model server is and how to reach it.
#[derive(Clone)]
pub struct Remote {
    pub endpoint: Endpoint,
    pub allow_private: bool,
    pub timeout: Duration,
    /// The API key, where one is set. Only ever put in an `Authorization` header.
    pub api_key: Option<String>,
}

impl std::fmt::Debug for Remote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Remote")
            .field("endpoint", &self.endpoint)
            .field("api_key", &self.api_key.as_ref().map(|_| "<set>"))
            .finish()
    }
}

/// What came back.
#[derive(Debug, Clone)]
pub struct Answer {
    pub status: u16,
    pub body: Vec<u8>,
    pub truncated: bool,
    pub millis: u128,
}

impl Answer {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn json(&self) -> Option<serde_json::Value> {
        serde_json::from_slice(&self.body).ok()
    }
}

/// Why there is no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unreached {
    /// The address is not allowed, or the host does not resolve.
    NotAllowed(String),
    /// Nothing accepted the connection (or it dropped).
    Connect(String),
    /// It took longer than the timeout.
    Timeout,
    /// Anything else.
    Other(String),
}

impl std::fmt::Display for Unreached {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Unreached::NotAllowed(why) => write!(f, "not allowed: {why}"),
            Unreached::Connect(why) => write!(f, "could not connect: {why}"),
            Unreached::Timeout => write!(f, "timed out"),
            Unreached::Other(why) => write!(f, "{why}"),
        }
    }
}

impl Remote {
    /// The addresses of the host, judged by the policy. A literal address is judged as it stands.
    async fn addresses(&self) -> Result<Vec<SocketAddr>, Unreached> {
        let host = self.endpoint.host();
        let port = self.endpoint.port();
        let found: Vec<SocketAddr> = if let Ok(ip) = host.parse::<IpAddr>() {
            vec![SocketAddr::new(ip, port)]
        } else {
            match tokio::time::timeout(self.timeout, tokio::net::lookup_host((host.as_str(), port)))
                .await
            {
                Ok(Ok(found)) => found.collect(),
                Ok(Err(error)) => {
                    return Err(Unreached::NotAllowed(format!(
                        "the host {host} did not resolve ({error})"
                    )));
                }
                Err(_) => return Err(Unreached::Timeout),
            }
        };
        judge(&found, self.allow_private).map_err(Unreached::NotAllowed)?;
        Ok(found)
    }

    async fn client(&self, timeout: Duration) -> Result<reqwest::Client, Unreached> {
        let addresses = self.addresses().await?;
        let mut builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .connect_timeout(timeout.min(Duration::from_secs(30)))
            .timeout(timeout)
            .user_agent(concat!("local-llm-keyring/", env!("CARGO_PKG_VERSION")));
        let host = self.endpoint.host();
        if host.parse::<IpAddr>().is_err() {
            // Connect to the addresses that were judged, not to whatever the name says a moment later.
            builder = builder.resolve_to_addrs(&host, &addresses);
        }
        builder
            .build()
            .map_err(|error| Unreached::Other(error.to_string()))
    }

    fn auth(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.api_key {
            Some(key) => request.header(AUTHORIZATION, format!("Bearer {key}")),
            None => request,
        }
    }

    /// `GET url`.
    pub async fn get(&self, url: &str) -> Result<Answer, Unreached> {
        let client = self.client(self.timeout).await?;
        self.send(self.auth(client.get(url))).await
    }

    /// `POST url` with a JSON body, waiting up to `timeout`.
    pub async fn post_json(
        &self,
        url: &str,
        body: &serde_json::Value,
        timeout: Duration,
    ) -> Result<Answer, Unreached> {
        let client = self.client(timeout).await?;
        self.send(
            self.auth(
                client
                    .post(url)
                    .header(CONTENT_TYPE, "application/json")
                    .body(body.to_string()),
            ),
        )
        .await
    }

    async fn send(&self, request: reqwest::RequestBuilder) -> Result<Answer, Unreached> {
        let started = Instant::now();
        let mut response = request.send().await.map_err(classify)?;
        let status = response.status().as_u16();
        let mut body = Vec::new();
        let mut truncated = false;
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) => {
                    if body.len() + chunk.len() > MOST_BYTES {
                        body.extend_from_slice(&chunk[..MOST_BYTES - body.len()]);
                        truncated = true;
                        break;
                    }
                    body.extend_from_slice(&chunk);
                }
                Ok(None) => break,
                Err(error) => return Err(classify(error)),
            }
        }
        Ok(Answer {
            status,
            body,
            truncated,
            millis: started.elapsed().as_millis(),
        })
    }
}

fn classify(error: reqwest::Error) -> Unreached {
    if error.is_timeout() {
        Unreached::Timeout
    } else if error.is_connect() {
        Unreached::Connect(root_cause(&error))
    } else {
        Unreached::Other(root_cause(&error))
    }
}

/// The innermost message of an error chain: `Connection refused`, not the URL that was dialled.
fn root_cause(error: &(dyn std::error::Error + 'static)) -> String {
    let mut last = error.to_string();
    let mut source = error.source();
    while let Some(next) = source {
        last = next.to_string();
        source = next.source();
    }
    last
}
