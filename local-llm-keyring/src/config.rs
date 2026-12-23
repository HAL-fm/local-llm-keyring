//! Where a tool's settings come from: a reference, not the settings themselves.
//!
//! The arguments are hashed into a tool template's id, so anything written there is part of the
//! tool's *identity*: change it and every agent holding the template holds a different one and
//! must be attached again. That is right for what a tool *is* and wrong for what it *connects to*.
//!
//! So a tool may be declared with a **reference** instead:
//!
//! ```json
//! {"config": "db:keyring/default", "version": 3}
//! ```
//!
//! The reference is opaque — a scheme and a path — and the settings live behind it. Changing a
//! base URL, a model or a ward registry is then a write to a row, not a new template:
//!
//! | scheme | resolves to | this build |
//! |---|---|---|
//! | `db:` | a row of `llk_config` in the tool's own `template` compartment | implemented |
//! | `file:` | a JSON document at an absolute path in the container, mounted read-only | implemented |
//! | `bao:` | an OpenBao kv-v2 path, its data and its metadata version | **refused, named** |
//!
//! `bao:` is deliberately unimplemented and deliberately *shaped in*: the resolver is a table of
//! schemes, so a vault becomes one more row here plus a check-and-set write, not a new interface
//! and not a new template. Nothing in the reference assumes a vault: no token, no auth flow, no
//! path grammar beyond `scheme:path`.
//!
//! `set` is check-and-set, which is what kv-v2 gives a caller: the write names the version it
//! expected and is refused if the row has moved. When the path moves into a vault the same call
//! becomes a kv-v2 CAS write with the same semantics.

use diverge_sdk::container_proxy::inside::Client;
use serde_json::Value;

use crate::store::Store;

/// The longest document a `file:` reference may hold, so a stray path cannot read a disk.
pub const FILE_LIMIT: usize = 1 << 20;

/// Where the settings are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reference {
    /// A row of `llk_config`, in the tool's `template` compartment.
    Db(String),
    /// A JSON document at an absolute path inside the container.
    File(String),
    /// A vault path. Parsed, so the shape is stable, and refused until it is implemented.
    Bao(String),
}

impl Reference {
    /// Parse `scheme:path`. The error is for a person to read as a start error.
    pub fn parse(text: &str) -> Result<Reference, String> {
        let (scheme, path) = text
            .split_once(':')
            .ok_or_else(|| format!("`config` {text:?} is not `scheme:path`"))?;
        if path.is_empty() {
            return Err(format!("`config` {text:?} names no path after `{scheme}:`"));
        }
        if path.split('/').any(|part| part == ".." || part == ".") {
            return Err(format!("`config` {text:?} has `.` or `..` in its path"));
        }
        match scheme {
            "db" => Ok(Reference::Db(path.to_owned())),
            "file" => {
                if !path.starts_with('/') {
                    return Err(format!(
                        "`config` {text:?}: a `file:` path is absolute, inside the container"
                    ));
                }
                Ok(Reference::File(path.to_owned()))
            }
            "bao" => Ok(Reference::Bao(path.to_owned())),
            other => Err(format!(
                "`config` {text:?}: `{other}:` is not a scheme this tool resolves: `db:` and `file:` are"
            )),
        }
    }

    /// The reference as it was written.
    pub fn as_str(&self) -> String {
        match self {
            Reference::Db(path) => format!("db:{path}"),
            Reference::File(path) => format!("file:{path}"),
            Reference::Bao(path) => format!("bao:{path}"),
        }
    }
}

/// What a reference resolved to: the document, and the version it was read at.
#[derive(Debug, Clone)]
pub struct Resolved {
    pub reference: Reference,
    /// The version the document was read at, where the scheme has versions.
    pub version: Option<i64>,
    pub document: Value,
}

/// Read the document a reference names.
///
/// `version` pins: with it the read must be of that version, and answers what a person reads as
/// a start error when the reference has moved on. Absent, the newest is read and a following tool
/// picks up a change at its next start.
pub async fn resolve(
    store: &Store,
    client: &Client,
    reference: &Reference,
    version: Option<i64>,
) -> Result<Resolved, String> {
    match reference {
        Reference::Db(path) => {
            let found = store
                .config(client, path, version)
                .await
                .map_err(|failure| format!("`config` db:{path}: {failure}"))?;
            match found {
                Some((at, document)) => Ok(Resolved {
                    reference: reference.clone(),
                    version: Some(at),
                    document,
                }),
                None if version.is_some() => Err(format!(
                    "`config` db:{path} has no version {}: it is not that version now",
                    version.unwrap_or_default()
                )),
                None => Err(format!("`config` db:{path} holds no settings yet")),
            }
        }
        Reference::File(path) => {
            let text = tokio::fs::read_to_string(path)
                .await
                .map_err(|error| format!("`config` file:{path}: {error}"))?;
            if text.len() > FILE_LIMIT {
                return Err(format!(
                    "`config` file:{path} is larger than {FILE_LIMIT} bytes"
                ));
            }
            let document: Value = serde_json::from_str(&text)
                .map_err(|error| format!("`config` file:{path} is not one JSON document: {error}"))?;
            Ok(Resolved {
                reference: reference.clone(),
                version: None,
                document,
            })
        }
        Reference::Bao(path) => Err(format!(
            "`config` bao:{path}: the `bao:` scheme is not implemented in this build: `db:` and \
             `file:` are"
        )),
    }
}

/// Replace the document a reference names, check-and-set.
///
/// Returns the version written. `expected` names the version the caller read; a write whose
/// expectation has moved on is refused, and the refusal carries the version that is there, so a
/// caller can read again and retry. A `file:` reference is read-only, and `bao:` is unimplemented:
/// both are refused, named.
pub async fn set(
    store: &Store,
    client: &Client,
    reference: &Reference,
    expected: Option<i64>,
    document: &Value,
) -> Result<i64, String> {
    match reference {
        Reference::Db(path) => match store.set_config(client, path, expected, document).await {
            Ok(Some(version)) => Ok(version),
            Ok(None) => {
                let now = store
                    .config(client, path, None)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|(version, _)| Some(version));
                Err(format!(
                    "`config` db:{path} is at version {}: the write expected {}",
                    now.map_or_else(|| "an unknown".to_owned(), |v| v.to_string()),
                    expected.map_or_else(|| "a new row".to_owned(), |v| v.to_string())
                ))
            }
            Err(failure) => Err(format!("`config` db:{path}: {failure}")),
        },
        Reference::File(path) => Err(format!(
            "`config` file:{path} is read-only: a mounted document is not written by the tool"
        )),
        Reference::Bao(path) => Err(format!(
            "`config` bao:{path}: the `bao:` scheme is not implemented in this build: `db:` and \
             `file:` are"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reference_is_a_scheme_and_a_path() {
        assert_eq!(
            Reference::parse("db:keyring/default").unwrap(),
            Reference::Db("keyring/default".to_owned())
        );
        assert_eq!(
            Reference::parse("file:/config/keyring.json").unwrap(),
            Reference::File("/config/keyring.json".to_owned())
        );
        assert_eq!(
            Reference::parse("bao:kv/platform/keyring").unwrap(),
            Reference::Bao("kv/platform/keyring".to_owned())
        );
    }

    #[test]
    fn a_bad_reference_is_refused_naming_the_scheme() {
        for (bad, wanted) in [
            ("keyring/default", "scheme:path"),
            ("db:", "names no path"),
            ("db:../../etc/passwd", "`.` or `..`"),
            ("file:relative/path.json", "absolute"),
            ("etcd:keyring/default", "not a scheme"),
        ] {
            let why = Reference::parse(bad).unwrap_err();
            assert!(why.contains(wanted), "{bad}: {why}");
        }
    }

    #[test]
    fn a_reference_survives_a_round_trip() {
        for text in ["db:keyring/default", "file:/config/x.json", "bao:kv/platform/keyring"] {
            assert_eq!(Reference::parse(text).unwrap().as_str(), text);
        }
    }

    /// The scheme is present from the start so the interface does not change when a vault backs
    /// it; it is refused with the schemes that do work, never with "unknown".
    #[tokio::test]
    async fn bao_is_refused_by_name_and_not_by_being_unknown() {
        let why = resolve(&Store::default(), &Client::default(), &Reference::Bao("kv/x".into()), None)
            .await
            .unwrap_err();
        assert!(why.contains("not implemented"), "{why}");
        assert!(why.contains("`db:` and `file:`"), "{why}");
    }
}
