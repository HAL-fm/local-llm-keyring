//! The inference estate as wards: each lane's contract, its real state, and its leases.
//!
//! A ward is an inference lane with a `hospital.profile/v1` contract. The registry lives in this
//! tool's **template database**, not in the arguments and not in a vault: the contract stays
//! outside the capability gate, so an alteration here moves the leasability of ward access
//! without anything downstream of Bao changing.
//!
//! The board is one read surface: every ward's contract, whether it is really answering, and how
//! many slots of it are out. Because leases live in this same process now, `active_leases` is a
//! query rather than a call to a second container — the cross-tool gap the separate ports had.
//!
//! Ported from `wards.py`. `systemctl is-active` is gone deliberately: a container cannot see the
//! host's units, so a ward whose profile is still a unit name reports `unit_unreachable` rather
//! than claiming a state it cannot know. Local lanes name an HTTP endpoint and are checked at
//! `/v1/models`; an open port is not the same as a model served.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use diverge_sdk::container_proxy::inside::Client;
use serde_json::{Map, Value, json};

use crate::apothecary;
use crate::endpoint::{Endpoint, judge};
use crate::remote::{Remote, Unreached};
use crate::store::Store;

/// The contract a ward must carry to be schedulable.
pub const SCHEMA: &str = "hospital.profile/v1";

/// The keys such a contract must have. A contract missing one is not schedulable, and the errors
/// are returned rather than raised: one bad ward must not take the board down.
pub const REQUIRED: [&str; 5] = [
    "pool_id",
    "agent_allowlist",
    "concurrency",
    "accepted_model_classes",
    "fallback_policy",
];

/// How long a probe waits, and how long an address lookup takes before it is given up on.
const PROBE: Duration = Duration::from_secs(4);
const CONNECT: Duration = Duration::from_secs(5);

const WARDS: &str = "select name, doc::text from llk_wards order by name";
const WARD: &str = "select doc::text from llk_wards where name = $1";
const COUNTED: &str = "select count(*) from llk_wards";
const SEED: &str =
    "insert into llk_wards (name, doc) values ($1, $2::jsonb) on conflict (name) do nothing";
const SET_CONTRACT: &str = "insert into llk_wards (name, doc) values ($1, $2::jsonb)
     on conflict (name) do update set doc = excluded.doc, updated = now()";

/// A ward's contract errors, each naming the ward. Empty means schedulable.
pub fn validate(name: &str, ward: &Value) -> Vec<String> {
    let Some(contract) = ward.get("contract").and_then(Value::as_object) else {
        return vec![format!("{name}: missing contract")];
    };
    let mut errors = Vec::new();
    if contract.get("schema").and_then(Value::as_str) != Some(SCHEMA) {
        errors.push(format!("{name}: schema != {SCHEMA}"));
    }
    for key in REQUIRED {
        if !contract.contains_key(key) {
            errors.push(format!("{name}: missing {key}"));
        }
    }
    let some_list = |key: &str| {
        contract
            .get(key)
            .and_then(Value::as_array)
            .is_some_and(|list| !list.is_empty())
    };
    if !some_list("agent_allowlist") {
        errors.push(format!("{name}: agent_allowlist must be a non-empty list"));
    }
    if !contract
        .get("concurrency")
        .and_then(Value::as_i64)
        .is_some_and(|concurrency| concurrency >= 1)
    {
        errors.push(format!("{name}: concurrency must be a positive int"));
    }
    if !some_list("accepted_model_classes") {
        errors.push(format!(
            "{name}: accepted_model_classes must be a non-empty list"
        ));
    }
    if !matches!(
        contract.get("fallback_policy").and_then(Value::as_str),
        Some("deny" | "allow-declared")
    ) {
        errors.push(format!(
            "{name}: fallback_policy must be deny|allow-declared"
        ));
    }
    errors
}

/// Why a ward could not be reached at all, as opposed to reached and not serving.
enum Unprobeable {
    /// The address is one the policy always refuses: link-local (the cloud metadata service),
    /// unspecified, multicast.
    Refused,
    /// The name did not resolve, or the endpoint is not a URL.
    Unresolved,
}

/// A ward's endpoint, judged by the same policy the keyring applies to its own `base_url`.
///
/// This matters because a ward's document is not an argument: it arrives from the database, or
/// from a document a `config` reference names, so whoever can write either could otherwise point
/// a probe at `169.254.169.254`. Private networks are allowed — the estate's lanes are on the LAN
/// — and the always-refused ranges never are. `Remote` resolves the name, judges every address,
/// and then connects to the addresses it judged, so the name cannot change under it.
fn guarded(url: &str) -> Result<Remote, Unprobeable> {
    let endpoint = Endpoint::parse(url).map_err(|_| Unprobeable::Unresolved)?;
    Ok(Remote {
        endpoint,
        allow_private: true,
        timeout: PROBE,
        api_key: None,
    })
}

/// A serving lane answers `/v1/models`; an open port is not the same as a model served.
async fn http_ready(url: &str) -> (bool, Option<String>) {
    let base = url.trim_end_matches('/');
    let remote = match guarded(base) {
        Ok(remote) => remote,
        Err(_) => return (false, Some("not_a_url".to_owned())),
    };
    let mut refused = false;
    for tail in ["/v1/models", "/models"] {
        match remote.get(&format!("{base}{tail}")).await {
            Ok(answer) if (200..300).contains(&answer.status) => return (true, None),
            Ok(_) => {}
            Err(Unreached::NotAllowed(_)) => refused = true,
            Err(_) => {}
        }
    }
    if refused {
        return (false, Some("address_not_allowed".to_owned()));
    }
    (false, Some("no_models_endpoint".to_owned()))
}

/// Whether an external pool's host accepts a connection, judged before it is made.
async fn reachable(host_port: &str) -> Result<bool, Unprobeable> {
    let (host, port) = host_port.rsplit_once(':').ok_or(Unprobeable::Unresolved)?;
    let port: u16 = port.parse().map_err(|_| Unprobeable::Unresolved)?;
    let addresses: Vec<SocketAddr> = match host.parse::<IpAddr>() {
        Ok(ip) => vec![SocketAddr::new(ip, port)],
        Err(_) => tokio::time::timeout(CONNECT, tokio::net::lookup_host((host, port)))
            .await
            .map_err(|_| Unprobeable::Unresolved)?
            .map_err(|_| Unprobeable::Unresolved)?
            .collect(),
    };
    if addresses.is_empty() {
        return Err(Unprobeable::Unresolved);
    }
    judge(&addresses, true).map_err(|_| Unprobeable::Refused)?;
    for address in addresses {
        let connected =
            tokio::time::timeout(CONNECT, tokio::net::TcpStream::connect(address)).await;
        if matches!(connected, Ok(Ok(_))) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether a gateway serves a route. TCP health says nothing about whether a deployment exists
/// for an external pool, so both are asked; and the gateway is judged like any other endpoint.
async fn route_served(gateway: &str, route: &str) -> bool {
    let Ok(remote) = guarded(gateway) else {
        return false;
    };
    let endpoint = format!("{}/routes", gateway.trim_end_matches('/'));
    match remote.get(&endpoint).await {
        Ok(answer) => answer
            .json()
            .and_then(|body| body.get("routes").cloned())
            .and_then(|routes| {
                routes
                    .as_array()
                    .map(|routes| routes.iter().any(|served| served.as_str() == Some(route)))
            })
            .unwrap_or(false),
        Err(_) => false,
    }
}

/// What a probe can see, and said plainly when it cannot see.
pub async fn probe(ward: &Value, gateway: Option<&str>) -> (bool, Option<String>) {
    let profile = ward
        .get("profile")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if profile.starts_with("http://") || profile.starts_with("https://") {
        return http_ready(profile).await;
    }
    if profile == "external" {
        let host = ward
            .get("profile_host")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let reached = match reachable(host).await {
            Ok(reached) => reached,
            Err(Unprobeable::Refused) => {
                return (false, Some("address_not_allowed".to_owned()));
            }
            Err(Unprobeable::Unresolved) => return (false, Some("unreachable".to_owned())),
        };
        if !reached {
            return (false, Some("unreachable".to_owned()));
        }
        let route = ward
            .get("contract")
            .and_then(|contract| contract.get("model_route"))
            .and_then(Value::as_str);
        if let (Some(gateway), Some(route)) = (gateway, route)
            && !route_served(gateway, route).await
        {
            return (false, Some("pool_not_routed".to_owned()));
        }
        return (true, None);
    }
    (false, Some("unit_unreachable".to_owned()))
}

/// Every ward, as it stands: contract, state, drain, capacity, and the slots that are out.
///
/// Probes run at once, so the board costs the slowest ward rather than the sum of them. The lease
/// side is one query, in this process, against the same compartment.
pub async fn board(store: &Store, client: &Client, gateway: Option<&str>) -> Value {
    let wards = match load(store, client).await {
        Ok(wards) => wards,
        Err(why) => return json!({"error": why}),
    };
    let leases = match apothecary::board(store, client).await {
        Value::Object(mut board) => board.remove("profiles").unwrap_or(Value::Null),
        _ => Value::Null,
    };

    let mut probes = tokio::task::JoinSet::new();
    for (name, ward) in &wards {
        probes.spawn({
            let name = name.clone();
            let ward = ward.clone();
            let gateway = gateway.map(str::to_owned);
            async move { (name, probe(&ward, gateway.as_deref()).await) }
        });
    }
    let mut seen = Map::new();
    while let Some(joined) = probes.join_next().await {
        if let Ok((name, (active, reason))) = joined {
            seen.insert(name, json!({"active": active, "reason": reason}));
        }
    }

    let mut out = Map::new();
    let mut any_active = false;
    let mut any_local_active = false;
    for (name, ward) in wards {
        let (active, reason) = seen
            .get(&name)
            .map(|seen| {
                (
                    seen["active"].as_bool().unwrap_or(false),
                    seen["reason"].as_str().map(str::to_owned),
                )
            })
            .unwrap_or((false, Some("not_probed".to_owned())));
        let contract = ward.get("contract").cloned().unwrap_or(Value::Null);
        let here = ward.get("local").and_then(Value::as_bool).unwrap_or(false);
        let held = leases.get(&name).cloned().unwrap_or(Value::Null);
        let draining = contract
            .get("draining")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || held
                .get("draining")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let errors = {
            let errors = validate(&name, &ward);
            if errors.is_empty() {
                Value::Null
            } else {
                json!(errors)
            }
        };
        let state = if draining {
            "draining"
        } else if active {
            "active"
        } else {
            "idle"
        };
        let capacity = match held.get("capacity") {
            Some(capacity) if !capacity.is_null() => capacity.clone(),
            _ => contract.get("concurrency").cloned().unwrap_or(Value::Null),
        };
        any_active |= active;
        any_local_active |= active && here;
        out.insert(
            name,
            json!({
                "profile": ward.get("profile"),
                "local": here,
                "draining": draining,
                "active": active,
                "reason": reason,
                "state": state,
                "capacity": capacity,
                "active_leases": held.get("active_leases").cloned().unwrap_or(Value::Null),
                "contract": contract,
                "contract_error": errors,
            }),
        );
    }
    json!({"wards": out, "local": any_local_active, "active": any_active})
}

/// One ward, by name.
pub async fn get(store: &Store, client: &Client, name: &str) -> Value {
    let pool = match store.pool(client).await {
        Ok(pool) => pool,
        Err(failure) => {
            return json!({"refused": "store_unreachable", "detail": failure.to_string()});
        }
    };
    let row: Result<Option<(String,)>, _> =
        sqlx::query_as(WARD).bind(name).fetch_optional(pool).await;
    match row {
        Ok(Some((text,))) => match serde_json::from_str::<Value>(&text) {
            Ok(ward) => json!({"name": name, "ward": ward}),
            Err(error) => json!({"refused": "store_unreadable", "detail": error.to_string()}),
        },
        Ok(None) => json!({"refused": "unknown_ward", "name": name}),
        Err(error) => json!({"refused": "store_unreachable", "detail": error.to_string()}),
    }
}

/// Replace a ward's contract, refused if it does not pass `hospital.profile/v1`.
pub async fn set_contract(store: &Store, client: &Client, name: &str, contract: &Value) -> Value {
    let candidate = json!({"contract": contract});
    let errors = validate(name, &candidate);
    if !errors.is_empty() {
        return json!({"refused": "invalid_contract", "name": name, "errors": errors});
    }
    let pool = match store.pool(client).await {
        Ok(pool) => pool,
        Err(failure) => {
            return json!({"refused": "store_unreachable", "detail": failure.to_string()});
        }
    };
    let existing = sqlx::query_as::<_, (String,)>(WARD)
        .bind(name)
        .fetch_optional(pool)
        .await;
    let mut ward = match existing {
        Ok(Some((text,))) => serde_json::from_str::<Value>(&text).unwrap_or_else(|_| json!({})),
        Ok(None) => {
            return json!({
                "refused": "unknown_ward",
                "name": name,
                "detail": "`set_contract` replaces the contract of a ward that is there. A ward is \
                           made by the arguments that declare this tool; a name that is not one is \
                           a typo, not a new lane",
            });
        }
        Err(error) => return json!({"refused": "store_unreachable", "detail": error.to_string()}),
    };
    if let Some(ward) = ward.as_object_mut() {
        ward.insert("contract".to_owned(), contract.clone());
    }
    match sqlx::query(SET_CONTRACT)
        .bind(name)
        .bind(ward.to_string())
        .execute(pool)
        .await
    {
        Ok(_) => json!({"name": name, "contract": contract}),
        Err(error) => json!({"refused": "store_unreachable", "detail": error.to_string()}),
    }
}

/// Seed the registry from the tool's arguments, once: a ward that is already there keeps the
/// contract the store holds, so the database is the authority after the first run.
pub async fn seed(store: &Store, client: &Client, wards: &Value) -> Result<usize, String> {
    let Some(wards) = wards.as_object() else {
        return Ok(0);
    };
    let pool = store
        .pool(client)
        .await
        .map_err(|failure| failure.to_string())?;
    // Used once: the arguments are the registry only while the database holds none.
    let (existing,): (i64,) = sqlx::query_as(COUNTED)
        .fetch_one(pool)
        .await
        .map_err(|error| error.to_string())?;
    if existing > 0 {
        return Ok(0);
    }
    let mut seeded = 0;
    for (name, ward) in wards {
        let done = sqlx::query(SEED)
            .bind(name)
            .bind(ward.to_string())
            .execute(pool)
            .await
            .map_err(|error| error.to_string())?;
        seeded += done.rows_affected() as usize;
    }
    Ok(seeded)
}

async fn load(store: &Store, client: &Client) -> Result<Vec<(String, Value)>, String> {
    let pool = store
        .pool(client)
        .await
        .map_err(|failure| failure.to_string())?;
    let rows: Vec<(String, String)> = sqlx::query_as(WARDS)
        .fetch_all(pool)
        .await
        .map_err(|error| error.to_string())?;
    Ok(rows
        .into_iter()
        .map(|(name, text)| {
            let ward = serde_json::from_str(&text).unwrap_or_else(|_| json!({}));
            (name, ward)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contract() -> Value {
        json!({
            "schema": SCHEMA,
            "pool_id": "ollama",
            "agent_allowlist": ["tars"],
            "concurrency": 2,
            "accepted_model_classes": ["local"],
            "fallback_policy": "deny",
        })
    }

    #[test]
    fn a_contract_that_passes_says_nothing() {
        assert!(validate("ollama", &json!({"contract": contract()})).is_empty());
    }

    #[test]
    fn every_way_a_contract_fails_names_the_ward_and_the_term() {
        let cases = [
            (json!({}), "missing contract"),
            (json!({"contract": {}}), "schema != hospital.profile/v1"),
            (json!({"contract": {"schema": SCHEMA}}), "missing pool_id"),
            (
                json!({"contract": {"schema": SCHEMA, "pool_id": "p"}}),
                "agent_allowlist must be a non-empty list",
            ),
            (
                json!({"contract": {"schema": SCHEMA, "pool_id": "p", "agent_allowlist": ["a"],
                    "concurrency": 0}}),
                "concurrency must be a positive int",
            ),
            (
                json!({"contract": {"schema": SCHEMA, "pool_id": "p", "agent_allowlist": ["a"],
                    "concurrency": 1, "accepted_model_classes": []}}),
                "accepted_model_classes must be a non-empty list",
            ),
            (
                json!({"contract": {"schema": SCHEMA, "pool_id": "p", "agent_allowlist": ["a"],
                    "concurrency": 1, "accepted_model_classes": ["local"],
                    "fallback_policy": "maybe"}}),
                "fallback_policy must be deny|allow-declared",
            ),
        ];
        for (ward, wanted) in cases {
            let errors = validate("w1", &ward);
            assert!(
                errors.iter().any(|error| error.contains(wanted)),
                "{wanted}: {errors:?}"
            );
            assert!(
                errors.iter().all(|error| error.starts_with("w1: ")),
                "{errors:?}"
            );
        }
    }

    /// A ward whose profile is a unit name cannot be probed from a container, and says so rather
    /// than reporting a state it cannot know.
    #[tokio::test]
    async fn a_unit_named_ward_is_unreachable_rather_than_invented() {
        let (active, reason) =
            probe(&json!({"profile": "hal-fm-ward@thinker.service"}), None).await;
        assert!(!active);
        assert_eq!(reason.as_deref(), Some("unit_unreachable"));
    }

    /// Nothing listening is `no_models_endpoint`, not "unreachable": the lane may be up without a
    /// model behind it, and the difference is what a person acts on.
    #[tokio::test]
    async fn a_closed_port_reads_as_no_models_endpoint() {
        let (active, reason) = probe(&json!({"profile": "http://127.0.0.1:9"}), None).await;
        assert!(!active);
        assert_eq!(reason.as_deref(), Some("no_models_endpoint"));
    }
}
