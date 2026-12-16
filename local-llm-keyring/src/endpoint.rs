//! The server's address: parsing it, what it is allowed to point at,
//! and the URLs of the endpoints the tool probes.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use reqwest::Url;
use url::Host;

use crate::arguments::BackendType;

/// A parsed, normalised `base_url`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    /// The URL with no trailing `/`, as given (`http://host:4000/v1`).
    pub base: Url,
}

impl Endpoint {
    /// Parse `base_url`. The refusal is a clause that follows "`base_url`" in a message.
    pub fn parse(text: &str) -> Result<Endpoint, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("is required, and is not empty".to_owned());
        }
        let mut url = Url::parse(text).map_err(|error| {
            format!("is not a URL ({error}); write it like http://localhost:4000/v1")
        })?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err("must start with http:// or https://".to_owned());
        }
        let Some(host) = url.host() else {
            return Err("has no host".to_owned());
        };
        if !url.username().is_empty() || url.password().is_some() {
            return Err(
                "must not carry a user name or password: the API key is set with `set_api_key`"
                    .to_owned(),
            );
        }
        if url.query().is_some() || url.fragment().is_some() {
            return Err("must not have a query or a fragment".to_owned());
        }
        // A literal address can be judged now; a name only when it is resolved.
        match host {
            Host::Ipv4(ip) => always_refused(IpAddr::V4(ip))?,
            Host::Ipv6(ip) => always_refused(IpAddr::V6(ip))?,
            Host::Domain(_) => {}
        }
        let trimmed = url.path().trim_end_matches('/').to_owned();
        url.set_path(&trimmed);
        Ok(Endpoint { base: url })
    }

    /// `base`, as text, with no trailing `/`.
    pub fn base_str(&self) -> String {
        self.base.as_str().trim_end_matches('/').to_owned()
    }

    /// `base` with a final `/v1` taken off: where `/health` and the like live.
    pub fn root_str(&self) -> String {
        let base = self.base_str();
        base.strip_suffix("/v1").map(str::to_owned).unwrap_or(base)
    }

    /// Whether the base URL ends in `/v1`.
    pub fn ends_in_v1(&self) -> bool {
        self.base.path().ends_with("/v1")
    }

    /// `{base}/{tail}` (`tail` has no leading `/`).
    pub fn api(&self, tail: &str) -> String {
        format!("{}/{}", self.base_str(), tail)
    }

    /// `{root}/{tail}`.
    pub fn at_root(&self, tail: &str) -> String {
        if tail.is_empty() {
            format!("{}/", self.root_str())
        } else {
            format!("{}/{}", self.root_str(), tail)
        }
    }

    /// The host as written, for the host/port to resolve.
    pub fn host(&self) -> String {
        self.base
            .host_str()
            .unwrap_or_default()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_owned()
    }

    /// The port, explicit or the scheme's.
    pub fn port(&self) -> u16 {
        self.base.port_or_known_default().unwrap_or(80)
    }

    /// Whether the host is spelled as a loopback address, which, inside a container, is the container.
    pub fn is_loopback_host(&self) -> bool {
        let host = self.host();
        host.eq_ignore_ascii_case("localhost")
            || host
                .parse::<IpAddr>()
                .map(|ip| ip.is_loopback())
                .unwrap_or(false)
    }
}

/// What no setting allows: addresses that are never a model server and are the usual way into a
/// cloud's metadata service or a network's own plumbing.
pub fn always_refused(ip: IpAddr) -> Result<(), String> {
    let ip = unmap(ip);
    let refused = |why: &str| Err(format!("points at {why} ({ip}), which is never allowed"));
    match ip {
        IpAddr::V4(v4) => {
            if v4.is_unspecified() {
                return refused("the unspecified address");
            }
            if v4.is_link_local() {
                return refused("a link-local address (the cloud metadata range)");
            }
            if v4.is_multicast() || v4.is_broadcast() {
                return refused("a multicast or broadcast address");
            }
        }
        IpAddr::V6(v6) => {
            if v6.is_unspecified() {
                return refused("the unspecified address");
            }
            if (v6.segments()[0] & 0xffc0) == 0xfe80 {
                return refused("a link-local address");
            }
            if v6.is_multicast() {
                return refused("a multicast address");
            }
        }
    }
    Ok(())
}

/// What `allow_private_urls: false` adds: loopback and private networks.
pub fn private_range(ip: IpAddr) -> bool {
    match unmap(ip) {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || is_cgnat(v4),
        IpAddr::V6(v6) => v6.is_loopback() || (v6.segments()[0] & 0xfe00) == 0xfc00,
    }
}

fn is_cgnat(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 100 && (64..=127).contains(&b)
}

/// An IPv4 address written as an IPv4-mapped IPv6 one, as the IPv4 address.
fn unmap(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
        other => other,
    }
}

/// Judge every address a name resolved to. One bad address refuses the lot: a name that points
/// anywhere it should not is not trusted for the addresses it points at that are fine.
pub fn judge(addresses: &[SocketAddr], allow_private: bool) -> Result<(), String> {
    if addresses.is_empty() {
        return Err("the host did not resolve to any address".to_owned());
    }
    for address in addresses {
        always_refused(address.ip()).map_err(|why| format!("the host {why}"))?;
        if !allow_private && private_range(address.ip()) {
            return Err(format!(
                "the host points at a loopback or private-network address ({}), and `allow_private_urls` is false",
                address.ip()
            ));
        }
    }
    Ok(())
}

/// One thing the health check asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    /// A short name, for the answer.
    pub name: &'static str,
    /// Whether the path is under the root (`/health`) or under the base URL (`/v1/models`).
    pub under_root: bool,
    /// The path, with no leading `/`.
    pub path: &'static str,
    /// Whether a failure of this probe means the server is not ready (as opposed to being only informative).
    pub required: bool,
}

/// The probes for a backend, in order. `Auto` has none: it is resolved by detection first.
pub fn plan(backend: BackendType) -> Vec<Probe> {
    let models = Probe {
        name: "models",
        under_root: false,
        path: "models",
        required: true,
    };
    match backend {
        BackendType::Litellm => vec![
            Probe {
                name: "liveliness",
                under_root: true,
                path: "health/liveliness",
                required: true,
            },
            Probe {
                name: "readiness",
                under_root: true,
                path: "health/readiness",
                required: false,
            },
            models,
        ],
        BackendType::Vllm | BackendType::LlamaCpp => vec![
            Probe {
                name: "health",
                under_root: true,
                path: "health",
                required: true,
            },
            models,
        ],
        BackendType::Ollama => vec![
            Probe {
                name: "root",
                under_root: true,
                path: "",
                required: false,
            },
            Probe {
                name: "version",
                under_root: true,
                path: "api/version",
                required: false,
            },
            models,
        ],
        BackendType::Lmstudio | BackendType::OpenaiCompatible | BackendType::Auto => vec![models],
    }
}

/// Which backend an answer shows, from the first probe of detection that told.
pub fn detect(
    liveliness: Option<(u16, &str)>,
    health: Option<(u16, &str)>,
    root: Option<(u16, &str)>,
) -> Option<BackendType> {
    if let Some((200, body)) = liveliness {
        // LiteLLM answers "I'm alive!" (as a JSON string).
        if body.to_ascii_lowercase().contains("alive") {
            return Some(BackendType::Litellm);
        }
    }
    if let Some((200, body)) = health {
        // llama-server: {"status":"ok"}. vLLM: 200 with an empty body.
        let body = body.trim();
        if body.contains("\"status\"") {
            return Some(BackendType::LlamaCpp);
        }
        if body.is_empty() {
            return Some(BackendType::Vllm);
        }
    }
    if let Some((200, body)) = root
        && body.contains("Ollama is running")
    {
        return Some(BackendType::Ollama);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_documented_examples() {
        for (given, base, root) in [
            (
                "http://localhost:4000/v1",
                "http://localhost:4000/v1",
                "http://localhost:4000",
            ),
            (
                "http://localhost:8000/v1/",
                "http://localhost:8000/v1",
                "http://localhost:8000",
            ),
            (
                "http://127.0.0.1:11434/v1",
                "http://127.0.0.1:11434/v1",
                "http://127.0.0.1:11434",
            ),
            (
                "https://llm.example.net/api/v1",
                "https://llm.example.net/api/v1",
                "https://llm.example.net/api",
            ),
            (
                "http://[::1]:8080",
                "http://[::1]:8080",
                "http://[::1]:8080",
            ),
        ] {
            let endpoint = Endpoint::parse(given).unwrap_or_else(|why| panic!("{given}: {why}"));
            assert_eq!(endpoint.base_str(), base, "{given}");
            assert_eq!(endpoint.root_str(), root, "{given}");
        }
    }

    #[test]
    fn refuses_what_is_not_an_http_url() {
        for bad in [
            "",
            "   ",
            "localhost:4000",
            "ftp://host/v1",
            "file:///etc/passwd",
            "http://",
            "http://user:pw@host/v1",
            "http://host/v1?x=1",
            "http://host/v1#f",
        ] {
            assert!(Endpoint::parse(bad).is_err(), "{bad:?} should be refused");
        }
    }

    #[test]
    fn refuses_metadata_and_unspecified_literals_always() {
        for bad in [
            "http://169.254.169.254/v1",
            "http://0.0.0.0:4000/v1",
            "http://[fe80::1]/v1",
            "http://[::ffff:169.254.169.254]/v1",
            "http://224.0.0.1/v1",
        ] {
            assert!(Endpoint::parse(bad).is_err(), "{bad} should be refused");
        }
    }

    #[test]
    fn keeps_private_literals_for_the_runtime_policy() {
        for ok in [
            "http://10.1.2.3:4000/v1",
            "http://192.168.1.20:8000/v1",
            "http://172.16.0.5/v1",
            "http://127.0.0.1:4000/v1",
        ] {
            assert!(Endpoint::parse(ok).is_ok(), "{ok}");
        }
        assert!(private_range("10.1.2.3".parse().unwrap()));
        assert!(private_range("172.31.255.255".parse().unwrap()));
        assert!(!private_range("172.32.0.1".parse().unwrap()));
        assert!(private_range("100.64.0.1".parse().unwrap()));
        assert!(!private_range("100.128.0.1".parse().unwrap()));
        assert!(private_range("fd12::1".parse().unwrap()));
        assert!(private_range("::ffff:192.168.0.1".parse().unwrap()));
        assert!(!private_range("93.184.216.34".parse().unwrap()));
    }

    #[test]
    fn judge_applies_the_policy_to_every_address() {
        let public: SocketAddr = "93.184.216.34:80".parse().unwrap();
        let private: SocketAddr = "192.168.1.5:80".parse().unwrap();
        let metadata: SocketAddr = "169.254.169.254:80".parse().unwrap();
        assert!(judge(&[public], false).is_ok());
        assert!(judge(&[private], true).is_ok());
        assert!(judge(&[private], false).is_err());
        assert!(judge(&[public, private], false).is_err());
        assert!(judge(&[metadata], true).is_err());
        assert!(judge(&[], true).is_err());
    }

    #[test]
    fn urls_for_probes() {
        let endpoint = Endpoint::parse("http://localhost:4000/v1").unwrap();
        assert_eq!(
            endpoint.at_root("health/liveliness"),
            "http://localhost:4000/health/liveliness"
        );
        assert_eq!(endpoint.at_root(""), "http://localhost:4000/");
        assert_eq!(endpoint.api("models"), "http://localhost:4000/v1/models");
        assert!(endpoint.is_loopback_host());
        assert!(endpoint.ends_in_v1());
        let lan = Endpoint::parse("http://host.containers.internal:4000").unwrap();
        assert!(!lan.is_loopback_host());
        assert!(!lan.ends_in_v1());
        assert_eq!(
            lan.api("models"),
            "http://host.containers.internal:4000/models"
        );
    }

    #[test]
    fn plans_probe_the_right_endpoints() {
        let litellm: Vec<_> = plan(BackendType::Litellm).iter().map(|p| p.path).collect();
        assert_eq!(litellm, ["health/liveliness", "health/readiness", "models"]);
        // LiteLLM's deep `/health` calls every configured model: it is never probed.
        assert!(
            !plan(BackendType::Litellm)
                .iter()
                .any(|p| p.path == "health")
        );
        assert_eq!(plan(BackendType::Vllm)[0].path, "health");
        assert_eq!(plan(BackendType::LlamaCpp)[0].path, "health");
        assert_eq!(plan(BackendType::Ollama)[1].path, "api/version");
        assert_eq!(plan(BackendType::Lmstudio).len(), 1);
    }

    #[test]
    fn detects_backends_from_their_answers() {
        assert_eq!(
            detect(Some((200, "\"I'm alive!\"")), None, None),
            Some(BackendType::Litellm)
        );
        assert_eq!(
            detect(Some((404, "")), Some((200, "{\"status\":\"ok\"}")), None),
            Some(BackendType::LlamaCpp)
        );
        assert_eq!(
            detect(Some((404, "")), Some((200, "")), None),
            Some(BackendType::Vllm)
        );
        assert_eq!(
            detect(
                Some((404, "")),
                Some((404, "")),
                Some((200, "Ollama is running"))
            ),
            Some(BackendType::Ollama)
        );
        assert_eq!(
            detect(Some((404, "")), Some((404, "")), Some((200, "<html>"))),
            None
        );
        assert_eq!(detect(None, None, None), None);
    }
}
