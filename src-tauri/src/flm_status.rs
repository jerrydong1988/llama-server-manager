//! FastFlowLM status probing: readiness decisions and bounded loopback reads.

use crate::models::InstanceConfig;
use serde_json::{json, Value};
use std::io::Read;
use std::time::Duration;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_BODY_BYTES: u64 = 1024 * 1024;
const PLACEHOLDER_MODEL: &str = "model-faker";

fn norm(value: &str) -> String {
    value.trim().to_ascii_lowercase()
}

fn is_real_tag(tag: &str) -> bool {
    let tag = norm(tag);
    !tag.is_empty() && tag != PLACEHOLDER_MODEL
}

fn slot<'a>(ps: &'a Value, name: &str) -> &'a str {
    ps.pointer(&format!("/slots/{name}"))
        .and_then(Value::as_str)
        .unwrap_or("")
}

fn flag(ps: &Value, name: &str) -> bool {
    ps.pointer(&format!("/slots/{name}"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// Real tags reported by `/api/ps` models and `/health` model.
fn loaded_tags(health: &Value, ps: &Value) -> Vec<String> {
    let from_ps = ps
        .get("models")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|m| m.get("name").and_then(Value::as_str));
    let from_health = health.get("model").and_then(Value::as_str);
    from_ps
        .chain(from_health)
        .filter(|t| is_real_tag(t))
        .map(norm)
        .collect()
}

fn same(a: &str, b: &str) -> bool {
    is_real_tag(a) && norm(a) == norm(b)
}

/// Tag a role was asked to serve, `None` when nothing was requested.
fn requested(config: &InstanceConfig, role: &str) -> Option<String> {
    let f = &config.fastflowlm;
    let (own, primary_role) = match role {
        "asr" => (f.asr.as_str(), ""),
        "decision" => (f.decision.as_str(), ""),
        "embed" => (f.embed.as_str(), "embedding"),
        "rerank" => ("", "rerank"),
        _ => return None,
    };
    let tag = if !own.trim().is_empty() {
        own
    } else if !primary_role.is_empty() && f.primary_role == primary_role {
        f.primary_tag.as_str()
    } else {
        ""
    };
    is_real_tag(tag).then(|| tag.trim().to_string())
}

/// Exact per-role readiness; unknown roles and unknown identities fail.
pub fn role_ready(ps: &Value, config: &InstanceConfig, role: &str) -> bool {
    let Some(want) = requested(config, role) else {
        return false;
    };
    match role {
        "asr" => same(slot(ps, "asr"), &want),
        "decision" => same(slot(ps, "decision"), &want),
        "embed" => flag(ps, "embeddingEnabled") && same(slot(ps, "embed"), &want),
        "rerank" => flag(ps, "rerankEnabled") && same(slot(ps, "rerank"), &want),
        _ => false,
    }
}

/// Global readiness of the primary model; companion slots never fail it.
pub fn ready(health: &Value, ps: &Value, config: &InstanceConfig) -> bool {
    if health.get("status").and_then(Value::as_str) != Some("ok") {
        return false;
    }
    let f = &config.fastflowlm;
    let loaded = loaded_tags(health, ps);
    let primary = norm(&f.primary_tag);
    let has_primary = is_real_tag(&primary) && loaded.contains(&primary);
    match f.primary_role.as_str() {
        "on_demand" => true,
        "local" => {
            loaded.iter().any(|t| t.ends_with(":local")) && (primary.is_empty() || has_primary)
        }
        role @ ("embedding" | "rerank") => {
            let (key, enabled) = if role == "embedding" {
                ("embed", "embeddingEnabled")
            } else {
                ("rerank", "rerankEnabled")
            };
            // Slot may be briefly empty while the NPU is busy; exact check is role_ready.
            has_primary
                || (is_real_tag(&primary)
                    && flag(ps, enabled)
                    && (same(slot(ps, key), &primary) || slot(ps, key).trim().is_empty()))
        }
        _ => {
            has_primary
                || (f.auto_model
                    && loaded
                        .iter()
                        .any(|t| f.auto_models.iter().any(|a| norm(a) == *t)))
        }
    }
}

fn loopback_base(endpoint: &str) -> Result<reqwest::Url, String> {
    let url = reqwest::Url::parse(endpoint.trim_end_matches('/'))
        .map_err(|e| format!("invalid FastFlowLM endpoint: {e}"))?;
    let loopback = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    if url.scheme() != "http" || !loopback {
        return Err("FastFlowLM endpoint must be http loopback".into());
    }
    Ok(url)
}

fn get_json(
    client: &reqwest::blocking::Client,
    base: &reqwest::Url,
    path: &str,
) -> Result<Value, String> {
    let mut url = base.clone();
    url.set_path(path);
    let response = client
        .get(url.clone())
        .timeout(REQUEST_TIMEOUT)
        .send()
        .map_err(|e| format!("{path}: {e}"))?;
    if response.url().host_str() != url.host_str() || response.url().port() != url.port() {
        return Err(format!("{path}: redirected away from endpoint"));
    }
    if !response.status().is_success() {
        return Err(format!("{path}: HTTP {}", response.status()));
    }
    let mut body = Vec::new();
    response
        .take(MAX_BODY_BYTES + 1)
        .read_to_end(&mut body)
        .map_err(|e| format!("{path}: {e}"))?;
    if body.len() as u64 > MAX_BODY_BYTES {
        return Err(format!("{path}: response too large"));
    }
    serde_json::from_slice(&body).map_err(|e| format!("{path}: invalid JSON: {e}"))
}

/// Probe `/health` and `/api/ps` and decide global readiness.
pub fn probe(client: &reqwest::blocking::Client, endpoint: &str, config: &InstanceConfig) -> bool {
    let Ok(base) = loopback_base(endpoint) else {
        return false;
    };
    match (
        get_json(client, &base, "/health"),
        get_json(client, &base, "/api/ps"),
    ) {
        (Ok(health), Ok(ps)) => ready(&health, &ps, config),
        _ => false,
    }
}

/// Raw status bundle; `health`/`ps` are required, `devices`/`decision` null on failure.
pub fn read_status(client: &reqwest::blocking::Client, endpoint: &str) -> Result<Value, String> {
    let base = loopback_base(endpoint)?;
    let health = get_json(client, &base, "/health")?;
    let ps = get_json(client, &base, "/api/ps")?;
    let devices = get_json(client, &base, "/v1/flm/devices").unwrap_or(Value::Null);
    let decision = get_json(client, &base, "/v1/systemone/models").unwrap_or(Value::Null);
    Ok(json!({ "health": health, "ps": ps, "devices": devices, "decision": decision }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(role: &str, primary: &str) -> InstanceConfig {
        let mut c = InstanceConfig::default();
        c.fastflowlm.primary_role = role.into();
        c.fastflowlm.primary_tag = primary.into();
        c
    }

    fn health(model: Option<&str>) -> Value {
        json!({"status": "ok", "model": model})
    }

    fn ps(models: &[&str], slots: Value) -> Value {
        json!({"models": models.iter().map(|n| json!({"name": n})).collect::<Vec<_>>(), "slots": slots})
    }

    #[test]
    fn chat_requires_primary_tag_and_ok_health() {
        let c = cfg("chat", "qwen3:4b");
        assert!(ready(&health(None), &ps(&["qwen3:4b"], json!({})), &c));
        assert!(ready(&health(Some("QWEN3:4b")), &ps(&[], json!({})), &c));
        assert!(!ready(&health(None), &ps(&["other:1b"], json!({})), &c));
        assert!(!ready(
            &json!({"status": "loading"}),
            &ps(&["qwen3:4b"], json!({})),
            &c
        ));
    }

    #[test]
    fn placeholder_model_is_never_ready() {
        let c = cfg("chat", "model-faker");
        assert!(!ready(
            &health(Some("model-faker")),
            &ps(&["model-faker"], json!({})),
            &c
        ));
        assert!(!ready(
            &health(Some("model-faker")),
            &ps(&[], json!({})),
            &cfg("local", "model-faker")
        ));
    }

    #[test]
    fn on_demand_allows_empty_primary_but_local_needs_local_tag() {
        assert!(ready(
            &health(None),
            &ps(&[], json!({})),
            &cfg("on_demand", "")
        ));
        assert!(!ready(
            &health(None),
            &ps(&["m:4b"], json!({})),
            &cfg("local", "m:4b")
        ));
        assert!(ready(
            &health(None),
            &ps(&["m:local"], json!({})),
            &cfg("local", "m:local")
        ));
        assert!(!ready(
            &health(None),
            &ps(&[], json!({})),
            &cfg("local", "m:local")
        ));
    }

    #[test]
    fn auto_routing_accepts_permitted_tags_only() {
        let mut c = cfg("chat", "a:1b");
        c.fastflowlm.auto_model = true;
        c.fastflowlm.auto_models = vec!["a:1b".into(), "b:2b".into()];
        assert!(ready(&health(Some("b:2b")), &ps(&[], json!({})), &c));
        assert!(!ready(&health(Some("c:3b")), &ps(&[], json!({})), &c));
        c.fastflowlm.auto_model = false;
        assert!(!ready(&health(Some("b:2b")), &ps(&[], json!({})), &c));
    }

    #[test]
    fn companion_failure_does_not_break_chat() {
        let mut c = cfg("chat", "m:4b");
        c.fastflowlm.embed = "emb:1".into();
        let snapshot = ps(&["m:4b"], json!({"embed": "", "embeddingEnabled": true}));
        assert!(ready(&health(None), &snapshot, &c));
        assert!(!role_ready(&snapshot, &c, "embed"));
    }

    #[test]
    fn embed_role_requires_enabled_and_exact_identity() {
        let mut c = cfg("chat", "m:4b");
        c.fastflowlm.embed = "emb:1".into();
        let ok = ps(&[], json!({"embed": "emb:1", "embeddingEnabled": true}));
        assert!(role_ready(&ok, &c, "embed"));
        let off = ps(&[], json!({"embed": "emb:1", "embeddingEnabled": false}));
        assert!(!role_ready(&off, &c, "embed"));
        let wrong = ps(&[], json!({"embed": "other", "embeddingEnabled": true}));
        assert!(!role_ready(&wrong, &c, "embed"));
        assert!(!role_ready(&ok, &c, "bogus"));
    }

    #[test]
    fn rerank_primary_tolerates_busy_empty_slot_globally_but_not_per_role() {
        let c = cfg("rerank", "rr:1");
        let busy = ps(&[], json!({"rerank": "", "rerankEnabled": true}));
        assert!(ready(&health(None), &busy, &c));
        assert!(!role_ready(&busy, &c, "rerank"));
        let disabled = ps(&[], json!({"rerank": "", "rerankEnabled": false}));
        assert!(!ready(&health(None), &disabled, &c));
        let loaded = ps(&[], json!({"rerank": "rr:1", "rerankEnabled": true}));
        assert!(role_ready(&loaded, &c, "rerank"));
    }

    #[test]
    fn asr_and_decision_roles_match_configured_tags() {
        let mut c = cfg("chat", "m:4b");
        c.fastflowlm.asr = "whisper:v3".into();
        let snapshot = ps(&[], json!({"asr": "whisper:v3", "decision": "d:1"}));
        assert!(role_ready(&snapshot, &c, "asr"));
        assert!(!role_ready(&snapshot, &c, "decision"));
    }

    #[test]
    fn endpoint_must_be_http_loopback() {
        assert!(loopback_base("http://127.0.0.1:52625").is_ok());
        assert!(loopback_base("http://localhost:1/").is_ok());
        assert!(loopback_base("http://[::1]:1").is_ok());
        assert!(loopback_base("https://127.0.0.1:1").is_err());
        assert!(loopback_base("http://192.168.1.2:1").is_err());
        assert!(loopback_base("nonsense").is_err());
    }
}
