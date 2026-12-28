//! Operations are bound to a captured, managed process. No client-supplied URL,
//! headers, prompt or launch command crosses the desktop boundary.
use super::{
    effective_api_key, effective_server_scheme, instance_operation_lock,
    running_instance_matches_live_process,
};
use crate::commands::proxy_runtime::{IdleLease, RouterRuntime};
use crate::error::{AppError, AppResult};
use crate::models::{AppState, InstanceConfig, RunningInstance};
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    io::Read,
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct IdleGuard {
    pid: u32,
    started: u64,
    session: Option<String>,
    prompt: String,
    generated: String,
}

#[derive(Debug, Serialize)]
pub(crate) struct Observation {
    pid: u32,
    started: u64,
    ready: bool,
    vision: Option<bool>,
    context: Option<u64>,
    slots: Option<u64>,
    guard: Option<IdleGuard>,
    busy: Option<bool>,
    engine: String,
    model: String,
    alias: String,
    // No application keys, environment or free-form command are returned.
    settings: Option<Value>,
    comparison: String,
}

fn client() -> Result<Client, String> {
    Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(3))
        .build()
        .map_err(|e| e.to_string())
}
fn url(c: &InstanceConfig, path: &str) -> Result<String, String> {
    let host = match c.host.as_str() {
        "127.0.0.1" | "0.0.0.0" | "localhost" => "127.0.0.1",
        "::" | "::1" => "::1",
        _ => return Err("This operation requires a local endpoint".into()),
    };
    Ok(crate::utils::service_url(
        effective_server_scheme(c),
        host,
        c.port,
        &c.api_prefix,
        path,
    ))
}
fn request(
    client: &Client,
    c: &InstanceConfig,
    path: &str,
    post: bool,
) -> Result<reqwest::blocking::RequestBuilder, String> {
    let target = url(c, path)?;
    let req = if post {
        client.post(target)
    } else {
        client.get(target)
    };
    let key = effective_api_key(c);
    Ok(if key.is_empty() {
        req
    } else {
        req.bearer_auth(key)
    })
}
fn fetch(client: &Client, c: &InstanceConfig, path: &str) -> Option<String> {
    let resp = request(client, c, path, false)
        .ok()?
        .send()
        .ok()?
        .error_for_status()
        .ok()?;
    let mut s = String::new();
    resp.take(2_097_153).read_to_string(&mut s).ok()?;
    (s.len() <= 2_097_152).then_some(s)
}
fn usage(slots: &Value, metrics: &str) -> (Option<bool>, Option<(u64, u64)>) {
    let Some(list) = slots.as_array().filter(|s| !s.is_empty()) else {
        return (None, None);
    };
    if list.iter().any(|s| s["is_processing"] == true) {
        return (Some(true), None);
    }
    if !list.iter().all(|s| s["is_processing"] == false) {
        return (None, None);
    }
    let count = |key| {
        super::metric_value(metrics, key)
            .filter(|n| n.is_finite() && *n >= 0. && n.fract() == 0. && *n < 9_007_199_254_740_992.)
            .map(|n| n as u64)
    };
    let (Some(current), Some(queue)) = (
        count("llamacpp:requests_processing"),
        count("llamacpp:requests_deferred"),
    ) else {
        return (None, None);
    };
    let totals =
        count("llamacpp:prompt_tokens_total").zip(count("llamacpp:tokens_predicted_total"));
    (Some(current > 0 || queue > 0), totals)
}
fn comparison_key(config: &InstanceConfig) -> String {
    // Ignore only identity and access fields, keep launch options and attachment identity.
    let mut c = config.clone();
    c.id.clear();
    c.name.clear();
    c.engine_id.clear();
    c.alias.clear();
    c.api_key.clear();
    c.api_key_file.clear();
    c.port = 0;
    c.auto_start = false;
    let mut parts = vec![super::telemetry_config_hash(&c)];
    for path in [
        &c.model_path,
        &c.mmproj_path,
        &c.gufo.mtp_model,
        &c.gufo.dflash_model,
        &c.gufo.dspark_model,
        &c.draft_model_path,
    ] {
        if path.is_empty() {
            continue;
        }
        let Ok(meta) = std::fs::metadata(path) else {
            return String::new();
        };
        let Ok(time) = meta.modified() else {
            return String::new();
        };
        parts.push(format!("{}-{time:?}", meta.len()));
    }
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(parts.join("|").as_bytes()))
}
fn observe(run: &RunningInstance) -> Result<Observation, String> {
    if !running_instance_matches_live_process(run) {
        return Err("Process changed".into());
    }
    let config = run
        .launch_config
        .as_ref()
        .ok_or("Missing launch identity")?;
    let client = client()?;
    let key = effective_api_key(config);
    let endpoint = url(config, "")?;
    let ready =
        super::probe_config_readiness(&client, endpoint.trim_end_matches('/'), &key, config);
    let json = |path: &str| {
        fetch(&client, config, path)
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .unwrap_or_default()
    };
    let can_poll = ready && !crate::fastflowlm::is_flm(config) && !crate::qwenox::enabled(config);
    let props = if can_poll {
        json("/props")
    } else {
        Value::Null
    };
    let slots = if can_poll {
        json("/slots")
    } else {
        Value::Null
    };
    let metrics = if can_poll {
        fetch(&client, config, "/metrics").unwrap_or_default()
    } else {
        String::new()
    };
    let (busy, counts) = usage(&slots, &metrics);
    let guard = counts
        .filter(|_| busy == Some(false) && config.launch_mode == "managed")
        .map(|(p, g)| IdleGuard {
            pid: run.pid,
            started: run.start_time,
            session: run.telemetry_session_id.clone(),
            prompt: p.to_string(),
            generated: g.to_string(),
        });
    if !running_instance_matches_live_process(run) {
        return Err("Process changed".into());
    }
    Ok(Observation {
        pid: run.pid,
        started: run.start_time,
        ready,
        busy,
        guard,
        model: config.model_path.clone(),
        alias: config.alias.clone(),
        settings: (ready && crate::gufo::is_gufo(config)).then(||json!({
            "gufo": config.gufo, "model_path": config.model_path, "mmproj_path": config.mmproj_path,
            "embedding": config.embedding, "reranking":config.reranking, "ctx_size":config.ctx_size,
            "n_predict":config.n_predict, "temp":config.temp, "top_p":config.top_p, "top_k":config.top_k,
            "min_p":config.min_p, "seed":config.seed, "repeat_penalty":config.repeat_penalty,
            "repeat_last_n":config.repeat_last_n,"presence_penalty":config.presence_penalty,
            "frequency_penalty":config.frequency_penalty,
        })),
        engine: config.engine_id.clone(),
        comparison: comparison_key(config),
        vision: props.pointer("/modalities/vision").and_then(Value::as_bool),
        context: props
            .pointer("/default_generation_settings/n_ctx")
            .and_then(Value::as_u64)
            .or_else(|| slots.get(0)?.get("n_ctx")?.as_u64()),
        slots: props["total_slots"]
            .as_u64()
            .or_else(|| slots.as_array().map(|a| a.len() as u64)),
    })
}

pub(crate) fn final_idle_check(
    run: &RunningInstance,
    guard: &IdleGuard,
    router: Option<Arc<RouterRuntime>>,
) -> Result<Option<IdleLease>, String> {
    if run.pid != guard.pid
        || run.start_time != guard.started
        || run.telemetry_session_id != guard.session
    {
        return Err("Process changed while waiting".into());
    }
    let lease = router
        .map(|r| r.try_idle_lease(&run.instance_id))
        .transpose()?;
    if observe(run)?.guard.as_ref() != Some(guard) {
        return Err("New activity or missing counters; kept running".into());
    }
    Ok(lease)
}

fn running(state: &AppState, id: &str) -> Result<RunningInstance, String> {
    state
        .running
        .lock()
        .unwrap()
        .get(id)
        .cloned()
        .ok_or_else(|| "Instance is no longer running".to_string())
}
#[tauri::command]
pub(crate) async fn inspect_gufo_model(
    path: String,
) -> AppResult<crate::models::GgufMetadataSummary> {
    let file = crate::security::require_authorized_model_path(std::path::Path::new(&path))?;
    Ok(
        tokio::task::spawn_blocking(move || crate::utils::inspect_gufo_model(&file))
            .await
            .map_err(|e| e.to_string())??,
    )
}

#[tauri::command]
pub(crate) async fn service_observation(
    instance_id: String,
    state: tauri::State<'_, AppState>,
) -> AppResult<Observation> {
    let run = running(&state, &instance_id)?;
    let read = tokio::task::spawn_blocking(move || observe(&run))
        .await
        .map_err(|e| e.to_string())??;
    let current = running(&state, &instance_id)?;
    if read.pid != current.pid || read.started != current.start_time {
        return Err(AppError::from("Process changed".to_string()));
    }
    Ok(read)
}
#[tauri::command]
pub(crate) async fn stop_idle_service(
    instance_id: String,
    guard: IdleGuard,
    state: tauri::State<'_, AppState>,
    app: tauri::AppHandle,
) -> AppResult<()> {
    let op = instance_operation_lock(state.inner(), &instance_id);
    let _lock = op.lock().await;
    super::stop_owned_server(instance_id, state, app, Some(guard))
        .await
        .map_err(Into::into)
}

#[derive(Debug, Serialize)]
pub(crate) struct Measure {
    pub elapsed_ms: u64,
    pub accepted: Option<u64>,
    pub proposed: Option<u64>,
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cached: Option<u64>,
    pub decode: Option<f64>,
    pub prefill: Option<f64>,
    pub ttft_ms: Option<f64>,
}
fn sample(client: &Client, config: &InstanceConfig, prompt: &str) -> Result<Measure, String> {
    let body = json!({"model":config.alias,"messages":[{"role":"user","content":prompt}],"max_tokens":128,"temperature":0,"stream":false});
    let start = Instant::now();
    let resp = request(client, config, "/v1/chat/completions", true)?
        .timeout(Duration::from_secs(120))
        .json(&body)
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| e.to_string())?;
    let json: Value = serde_json::from_reader(resp.take(2_097_152)).map_err(|e| e.to_string())?;
    if json["choices"].as_array().is_none_or(Vec::is_empty) {
        return Err("Missing completion result".into());
    }
    let n = |p: &str| json.pointer(p)?.as_u64();
    let rate = |p: &str| {
        json.pointer(p)?
            .as_f64()
            .filter(|n| n.is_finite() && *n > 0.)
    };
    Ok(Measure {
        elapsed_ms: start.elapsed().as_millis() as u64,
        accepted: n("/usage/gufo/draft_accepted").or_else(|| n("/timings/draft_n_accepted")),
        proposed: n("/usage/gufo/draft_proposed").or_else(|| n("/timings/draft_n")),
        input: n("/usage/prompt_tokens"),
        output: n("/usage/completion_tokens"),
        cached: n("/usage/prompt_tokens_details/cached_tokens"),
        decode: rate("/timings/predicted_per_second")
            .or_else(|| rate("/usage/completion_tokens_per_second")),
        prefill: rate("/timings/prompt_per_second")
            .or_else(|| rate("/usage/prompt_tokens_per_second")),
        ttft_ms: rate("/usage/gufo/ttft_ms"),
    })
}
#[tauri::command]
pub(crate) async fn service_benchmark(
    instance_id: String,
    pid: u32,
    started: u64,
    scenario: String,
    state: tauri::State<'_, AppState>,
) -> AppResult<Vec<Measure>> {
    let run = running(&state, &instance_id)?;
    let rows = tokio::task::spawn_blocking(move || -> Result<Vec<Measure>, String> {
        if run.pid != pid
            || run.start_time != started
            || !running_instance_matches_live_process(&run)
        {
            return Err("Process changed".into());
        }
        let c = run.launch_config.as_ref().ok_or("Missing launch info")?;
        if c.embedding || c.reranking || c.launch_mode != "managed" || crate::fastflowlm::is_flm(c)
        {
            return Err("A managed local text model is required".into());
        }
        let client = client()?;
        let endpoint = url(c, "")?;
        if !super::probe_config_readiness(&client, &endpoint, &effective_api_key(c), c) {
            return Err("Model is not ready".into());
        }
        let prompt = match scenario.as_str() {
            "warm" => "List the first twenty primes.".to_string(),
            "short" | "pair" => {
                "Explain how to implement a stable merge sort in 100 words.".to_string()
            }
            "long" => format!(
                "{}\nSummarize the passage in 100 words.",
                "A stable sort preserves the order of equal elements. ".repeat(160)
            ),
            _ => return Err("Unknown workload".into()),
        };
        if scenario == "pair" {
            std::thread::scope(|scope| {
                let first = scope.spawn(|| sample(&client, c, &prompt));
                let other = sample(
                    &client,
                    c,
                    "Explain how to implement a binary search in 100 words.",
                );
                Ok(vec![first.join().map_err(|_| "Worker exited")??, other?])
            })
        } else {
            Ok(vec![sample(&client, c, &prompt)?])
        }
    })
    .await
    .map_err(|e| e.to_string())??;
    let now = running(&state, &instance_id)?;
    if now.pid != pid || now.start_time != started {
        return Err(AppError::from("Process changed".to_string()));
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn idle_needs_fresh_slots_queue_and_monotonic_counts() {
        let free = json!([{"is_processing":false}]);
        let metrics="llamacpp:requests_processing 0\nllamacpp:requests_deferred 0\nllamacpp:tokens_predicted_total 9\nllamacpp:prompt_tokens_total 12\n";
        assert_eq!(usage(&free, metrics), (Some(false), Some((12, 9))));
        assert_eq!(
            usage(&free, &metrics.replace("deferred 0", "deferred 1")).0,
            Some(true)
        );
        assert_eq!(usage(&json!([{}]), metrics), (None, None));
        assert_eq!(usage(&free, ""), (None, None));
        assert_eq!(
            usage(&free, &metrics.replace("total 9", "total NaN")).1,
            None
        );
    }
}
