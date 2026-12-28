use super::*;
use reqwest::blocking::Client;
use std::io::Read;

pub(crate) fn owned(c: &InstanceConfig) -> bool {
    let q = &c.qwenox;
    q.engine_pid != 0
        && q.api_pid != 0
        && c.host == "127.0.0.1"
        && crate::checkpoint_qualification::owns_listener(c.port, q.api_pid)
        && crate::checkpoint_qualification::owns_listener(internal_port(c), q.engine_pid)
}
pub fn get(client: &Client, c: &InstanceConfig, path: &str) -> Option<Value> {
    if !owned(c) {
        return None;
    }
    let mut r = client
        .get(format!("http://127.0.0.1:{}{path}", c.port))
        .timeout(Duration::from_secs(2));
    if !c.api_key.is_empty() {
        r = r.bearer_auth(&c.api_key);
    }
    let response = r.send().ok()?.error_for_status().ok()?;
    let mut buf = Vec::new();
    response.take(2_097_153).read_to_end(&mut buf).ok()?;
    if buf.len() > 2_097_152 {
        return None;
    }
    serde_json::from_slice(&buf).ok()
}
pub fn matches(c: &InstanceConfig, h: &Value, m: &Value, k: &Value) -> bool {
    h["status"] == "ok"
        && h["engine_info_ready"] == true
        && h["model"] == model(c)
        && h["api_key_required"] == !c.api_key.is_empty()
        && h["slot_ctx"] == c.ctx_size
        && h["slots"] == c.parallel
        && m["data"]
            .as_array()
            .is_some_and(|items| items.iter().any(|entry| entry["id"] == model(c)))
        && k["slot_ctx"] == c.ctx_size
        && k["nslots"] == c.parallel
        && k["pool_tokens"]
            .as_u64()
            .is_some_and(|v| v >= u64::from(c.ctx_size))
        && k["slots"]
            .as_array()
            .is_some_and(|v| v.len() == c.parallel as usize)
}
pub fn ready(client: &Client, c: &InstanceConfig) -> Option<Value> {
    let h = get(client, c, "/health")?;
    if h["engine_info_ready"] != true {
        return None;
    }
    let m = get(client, c, "/v1/models")?;
    let k = get(client, c, "/kv")?;
    matches(c, &h, &m, &k).then_some(k)
}
pub async fn check(c: InstanceConfig) -> Result<Value, String> {
    tokio::task::spawn_blocking(move || {
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| e.to_string())?;
        ready(&client, &c)
            .ok_or_else(|| "Qwenox 模型或 KV 尚未就绪 / model or KV unavailable".to_owned())
    })
    .await
    .map_err(|e| e.to_string())?
}
pub fn slots(k: &Value) -> Vec<Value> {
    k["slots"].as_array().into_iter().flatten().map(|v|json!({"id":v["slot"],"n_ctx":k["slot_ctx"],"is_processing":v["busy"],"n_past":v["tokens"],"n_prompt_tokens":v["prompt_tokens"],"state":v["stage"]})).collect()
}

#[derive(Default, Clone)]
struct Counts {
    session: String,
    ms: f64,
    prompt: u64,
    generated: u64,
}
// Keep independent baselines per API lifetime. Other readers must not reset the
// canonical sampling clock or project a cached prefix as newly processed tokens.
fn observed_prompt(c: &InstanceConfig, live: &Value, kv: &Value) -> Option<u64> {
    use std::sync::{LazyLock, Mutex};
    type Trackers = BTreeMap<(String, u32, String), super::throughput::Prefill>;
    static PROGRESS: LazyLock<Mutex<Trackers>> = LazyLock::new(Default::default);
    let key = (
        c.id.clone(),
        c.qwenox.api_pid,
        live["session"].as_str()?.to_owned(),
    );
    let mut trackers = PROGRESS.lock().ok()?;
    if trackers.len() > 512 {
        trackers.clear()
    }
    trackers.entry(key).or_default().observe(kv, live)
}
pub(crate) fn measure(
    c: &InstanceConfig,
    live: &Value,
    h: &Value,
    kv: &Value,
) -> Option<crate::commands::telemetry::LlamaMetricSample> {
    use std::sync::{LazyLock, Mutex};
    static LAST: LazyLock<Mutex<BTreeMap<String, Counts>>> =
        LazyLock::new(|| Mutex::new(BTreeMap::new()));
    let now = Counts {
        session: live["session"].to_string(),
        ms: live["sample_ms"].as_f64()?,
        prompt: observed_prompt(c, live, kv)?,
        generated: live["output_tokens_total"].as_u64()?,
    };
    let mut last = LAST.lock().ok()?;
    if last.len() > 1024 {
        last.clear()
    }
    let old = last.entry(c.id.clone()).or_default();
    let dt = (now.ms - old.ms) / 1000.;
    let valid = old.session == now.session
        && dt > 0.05
        && dt <= 15.
        && now.generated >= old.generated
        && now.prompt >= old.prompt;
    let decoded = if valid {
        (now.generated - old.generated) as f64 / dt
    } else {
        0.
    };
    let prefill = if valid {
        (now.prompt - old.prompt) as f64 / dt
    } else {
        0.
    };
    if old.session != now.session || dt >= 0.05 {
        *old = now.clone()
    }
    Some(crate::commands::telemetry::LlamaMetricSample {
        engine_counters: Default::default(),
        tokens_per_sec: decoded,
        prompt_tokens: now.prompt,
        gen_tokens: now.generated,
        decode_calls_total: None,
        max_tokens_observed: live["active"]
            .as_array()?
            .iter()
            .filter_map(|a| a["prompt_tokens"].as_u64())
            .max()
            .unwrap_or_default(),
        prompt_tokens_per_sec: prefill,
        prompt_seconds_total: None,
        requests_processing: h["in_flight"].as_u64().unwrap_or(0),
        requests_deferred: h["queued"].as_u64().unwrap_or(0),
        busy_slots_per_decode: None,
    })
}
pub fn sample(
    client: &Client,
    c: &InstanceConfig,
) -> Option<crate::commands::telemetry::LlamaMetricSample> {
    let h = get(client, c, "/health")?;
    let live = get(client, c, "/metrics/live")?;
    let kv = get(client, c, "/kv")?;
    measure(c, &live, &h, &kv)
}
pub async fn snapshot(c: InstanceConfig) -> Result<Value, String> {
    if !enabled(&c) {
        return Err("Select a running Qwenox instance".into());
    }
    tokio::task::spawn_blocking(move||{
 let client=Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build().map_err(|e|e.to_string())?;
 let kv=ready(&client,&c).ok_or("Qwenox is not ready")?;
 let mut live=get(&client,&c,"/metrics/live");
 if let Some(v)=live.as_mut(){
    v["observed_prefill_tokens_total"]=json!(observed_prompt(&c,v,&kv));
 }
 let totals=get(&client,&c,"/reqstat/summary");
 Ok(json!({"engine_pid":c.qwenox.engine_pid,"api_pid":c.qwenox.api_pid,"engine_port":internal_port(&c),"api_port":c.port,"model":model(&c),"kv":kv,"live":live,"totals":totals}))
 }).await.map_err(|e|e.to_string())?
}
#[tauri::command]
pub async fn qwenox_status(
    state: tauri::State<'_, AppState>,
    instance_id: String,
) -> crate::error::AppResult<Value> {
    let c = crate::commands::server::running_launch_config(&state, &instance_id)?;
    Ok(snapshot(c).await?)
}
