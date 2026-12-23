//! The floor: the estate, as the page reads it.
//!
//! Atrium holds no data of its own. It reads the keyring's two doors over the daemon the container
//! is served by — `/api/wards` and `/api/profiles` — and hands the page one object. That is the
//! whole of the split: the keyring is the estate's authority, atrium is its face. Nothing here can
//! change a ward or a lease; every change is the keyring's, made by whoever holds it.

use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde_json::{Value, json};

/// The keyring's api, as one request's answer.
const HOW_LONG: Duration = Duration::from_secs(5);

/// The floor: what the estate is, as one object the page renders, and when it was read.
pub async fn floor(estate: Option<&str>) -> Value {
    let at = Instant::now();
    let Some(template) = estate else {
        return json!({
            "estate": null,
            "reason": "this atrium names no `estate`: its arguments give the tool template id of the \
                       keyring whose wards and leases it shows",
            "millis": at.elapsed().as_millis(),
        });
    };
    match read(template, "/api/wards").await {
        Ok(wards) => {
            let profiles = read(template, "/api/profiles").await;
            json!({
                "estate": {
                    "wards": wards,
                    "profiles": profiles.unwrap_or(Value::Null),
                },
                "millis": at.elapsed().as_millis(),
            })
        }
        Err(why) => json!({
            "estate": null,
            "reason": why,
            "millis": at.elapsed().as_millis(),
        }),
    }
}

/// One GET of the keyring's api door, as JSON.
///
/// The request goes over the daemon connection the proxy gives the container, under the `api`
/// grant this tool's program declares. The frame is built as JSON rather than through the SDK's
/// builders so the wire shape is the one the daemon documents: `tool` names the keyring by its
/// template, since a `scope: template` tool is nobody's in particular.
async fn read(template: &str, path: &str) -> Result<Value, String> {
    use diverge_sdk::container_proxy::inside::Client;
    use diverge_sdk::daemon::endpoints::tools::api::client::execute::execute;
    use diverge_sdk::daemon::endpoints::tools::api::client::request::Frame;

    let client = Client::new();
    let handle = client
        .daemon()
        .await
        .map_err(|error| format!("the daemon could not be reached: {error}"))?;

    let frame: Frame = serde_json::from_value(json!({
        "tool": {"template": template, "owner": "template"},
        "method": "GET",
        "path": path,
        "headers": [],
    }))
    .map_err(|error| format!("the request is not one the daemon takes: {error}"))?;

    let (mut stream, _api) = tokio::time::timeout(HOW_LONG, execute(&handle, &frame))
        .await
        .map_err(|_| format!("the keyring {template} did not answer in time"))?
        .map_err(|error| format!("the keyring {template} could not be reached: {error:?}"))?;

    let mut head: Option<Value> = None;
    let mut body: Vec<u8> = Vec::new();
    while let Some(frame) = stream.next().await {
        match frame {
            Ok(frame) => {
                let text = serde_json::to_value(&frame).unwrap_or(Value::Null);
                match text.get("head") {
                    Some(value) => head = Some(value.clone()),
                    None => match text.get("body") {
                        Some(value) => {
                            if let Some(bytes) = value.as_str()
                                && let Ok(decoded) = base64(bytes)
                            {
                                body.extend_from_slice(&decoded);
                            }
                        }
                        None => {
                            // `not_found`, `forbidden`, `no_api` or `error`: the daemon's own words.
                            return Err(format!("{path} on {template}: {text}"));
                        }
                    },
                }
            }
            Err(error) => return Err(format!("{path} on {template}: {error:?}")),
        }
    }
    let status = head
        .as_ref()
        .and_then(|head| head.get("status"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if !(200..300).contains(&status) {
        return Err(format!(
            "{path} on {template} answered {status}: {}",
            String::from_utf8_lossy(&body).trim()
        ));
    }
    serde_json::from_slice(&body)
        .map_err(|error| format!("{path} on {template} did not answer JSON: {error}"))
}

/// Standard base64, as the wire sends a body's bytes. Small enough to keep here rather than take a
/// dependency for: the page reads a few kilobytes of JSON.
fn base64(text: &str) -> Result<Vec<u8>, ()> {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let mut held: u32 = 0;
    let mut bits = 0;
    for byte in text.bytes() {
        let value = match byte {
            b'=' => break,
            b'\n' | b'\r' | b' ' => continue,
            byte => ALPHABET.iter().position(|known| *known == byte).ok_or(())? as u32,
        };
        held = (held << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((held >> bits) as u8);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_body_decodes_from_standard_base64() {
        assert_eq!(base64("eyJhIjoxfQ==").unwrap(), b"{\"a\":1}");
        assert_eq!(base64("").unwrap(), b"");
        assert!(base64("not base64!").is_err());
    }
}
