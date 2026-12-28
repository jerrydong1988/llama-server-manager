//! Native Qwenox adapter. Only a verified, versioned Windows installation is runnable.
//! The desktop and the background host reconstruct the same two commands from typed data.
use crate::{
    gufo::EngineKind,
    models::{AppState, InstanceConfig},
    security,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};
mod installation;
pub use installation::{discover, fingerprint, Installation};
#[cfg(windows)]
pub(crate) mod process;
pub(crate) mod throughput;
pub mod status;
pub const SEPARATOR: &str = "--lsm-qwenox-api";
pub fn enabled(c: &InstanceConfig) -> bool {
    c.engine_kind == EngineKind::Qwenox
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct QwenoxConfig {
    pub family: String,
    pub api_model: String,
    pub engine_port: u16,
    pub ngram_path: String,
    pub tokenizer_path: String,
    pub mtp_path: String,
    pub overlay_path: String,
    pub kv_pool_mode: String,
    pub kv_pool_tokens: u32,
    pub prefill_chunk: u32,
    pub mtp_gamma: u8,
    pub drafter: String,
    pub gguf_native: String,
    pub router_q8: bool,
    pub rope_factor: u32,
    pub max_images: u32,
    pub ram_checkpoints: u32,
    pub disk_cache_gib: u32,
    pub token_cache: bool,
    pub startup_timeout_seconds: u32,
    pub allow_over_budget: bool,
    // Snapshot identity is assigned by LSM at launch, never taken from a user-provided command.
    pub manifest_sha256: String,
    pub engine_pid: u32,
    pub api_pid: u32,
    pub retried: bool,
}
impl Default for QwenoxConfig {
    fn default() -> Self {
        Self {
            family: "35b".into(),
            api_model: String::new(),
            engine_port: 0,
            ngram_path: String::new(),
            tokenizer_path: String::new(),
            mtp_path: String::new(),
            overlay_path: String::new(),
            kv_pool_mode: "auto".into(),
            kv_pool_tokens: 0,
            prefill_chunk: 2048,
            mtp_gamma: 0,
            drafter: "auto".into(),
            gguf_native: "bf16".into(),
            router_q8: false,
            rope_factor: 1,
            max_images: 8,
            ram_checkpoints: 8,
            disk_cache_gib: 0,
            token_cache: false,
            startup_timeout_seconds: 600,
            allow_over_budget: false,
            manifest_sha256: String::new(),
            engine_pid: 0,
            api_pid: 0,
            retried: false,
        }
    }
}
pub fn directory(c: &InstanceConfig) -> PathBuf {
    crate::utils::get_data_dir().join("qwenox").join(&c.id)
}
pub fn internal_port(c: &InstanceConfig) -> u16 {
    if c.qwenox.engine_port > 0 {
        c.qwenox.engine_port
    } else if c.port > 1 {
        c.port - 1
    } else {
        2
    }
}
pub fn pool(c: &InstanceConfig) -> u32 {
    if c.qwenox.kv_pool_mode == "auto" {
        c.ctx_size.saturating_mul(c.parallel.max(1) as u32)
    } else {
        c.qwenox.kv_pool_tokens
    }
}
pub fn is_gguf(c: &InstanceConfig) -> bool {
    c.model_path.to_ascii_lowercase().ends_with(".gguf")
}
fn validate_file(path: &str, primary: bool) -> Result<(), String> {
    if path.is_empty() && !primary {
        return Ok(());
    }
    if !Path::new(path).is_absolute() || !Path::new(path).is_file() {
        return Err(format!("Qwenox 模型文件不可用 / file unavailable: {path}"));
    }
    if path.to_ascii_lowercase().ends_with(".gguf") {
        if primary {
            crate::gufo::check_gguf(path, "Qwenox", true).map_err(|e| e.to_string())?;
        }
    } else if !path.to_ascii_lowercase().ends_with(".hgn") {
        return Err("Qwenox requires HGN or GGUF weights".into());
    }
    Ok(())
}
pub fn model(c: &InstanceConfig) -> &str {
    if c.qwenox.api_model.trim().is_empty() {
        c.alias.trim()
    } else {
        c.qwenox.api_model.trim()
    }
}
fn validate(c: &InstanceConfig) -> Result<(), String> {
    let q = &c.qwenox;
    if !cfg!(windows) || !enabled(c) {
        return Err("Qwenox requires Windows x64".into());
    }
    if !cfg!(target_arch = "x86_64") {
        return Err("Qwenox requires Windows x64".into());
    }
    if c.host != "127.0.0.1"
        || c.port == 0
        || c.port == internal_port(c)
        || !c.ssl_key_file.is_empty()
        || !c.ssl_cert_file.is_empty()
        || !c.api_prefix.is_empty()
        || !c.api_key_file.is_empty()
        || !c.path_prefix.is_empty()
    {
        return Err("Qwenox 仅支持回环地址、独立端口和单个 API 密钥 / use two distinct loopback ports and an inline key".into());
    }
    if c.api_key.len() > 256
        || !c
            .api_key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~+/=".contains(&b))
    {
        return Err("Qwenox API key format is invalid".into());
    }
    if c.embedding
        || c.reranking
        || c.kv_checkpoint.enabled
        || c.launch_mode.eq_ignore_ascii_case("manual")
        || !c.custom_args.is_empty()
        || !c.engine_options.is_empty()
        || !c.model_extra_files.is_empty()
        || c.hip_no_pinned
        || !c.lora_path.is_empty()
        || !c.draft_model_path.is_empty()
    {
        return Err("Qwenox 仅支持原生生成参数 / unsupported launch options".into());
    }
    if !matches!(q.family.as_str(), "flash" | "35b")
        || !matches!(q.kv_pool_mode.as_str(), "auto" | "shared")
        || !matches!(q.drafter.as_str(), "auto" | "chain" | "mtp")
        || !matches!(q.gguf_native.as_str(), "bf16" | "1" | "0")
        || !(1024..=1048576).contains(&c.ctx_size)
        || !(1..=8).contains(&c.parallel)
        || pool(c) < c.ctx_size
        || pool(c) > 16777216
        || q.mtp_gamma > 8
        || !(1..=64).contains(&q.max_images)
        || q.prefill_chunk > 1048576
        || !(1..=16).contains(&q.rope_factor)
        || q.ram_checkpoints > 65536
        || q.disk_cache_gib > 65536
        || !(30..=86400).contains(&q.startup_timeout_seconds)
        || (q.family == "35b" && q.rope_factor != 1)
        || (q.family == "flash" && c.ctx_size > 262144 * q.rope_factor)
    {
        return Err("Qwenox 上下文、扩展倍率、槽位、KV 池或采样配置无效 / invalid capacity or model settings".into());
    }
    if model(c).is_empty()
        || model(c).len() > 256
        || model(c).chars().any(char::is_control)
        || model(c).starts_with('-')
    {
        return Err("Qwenox 需要 API 模型名 / specify the API model ID".into());
    }
    validate_file(&c.model_path, true)?;
    for p in [&q.mtp_path, &q.ngram_path, &q.overlay_path, &c.mmproj_path] {
        validate_file(p, false)?;
    }
    if is_gguf(c) {
        if !q.ngram_path.is_empty() || !q.overlay_path.is_empty() {
            return Err("Separate PLE and overlay are only supported with HGN".into());
        }
    } else {
        let t = Path::new(&q.tokenizer_path);
        if !t.is_absolute()
            || !(t.join("tokenizer.json").is_file()
                && (q.family != "35b" || t.join("chat_template.jinja").is_file())
                || t.is_file() && q.tokenizer_path.to_ascii_lowercase().ends_with(".gguf"))
        {
            return Err("HGN 缺少词表或聊天模板 / missing tokenizer or chat template".into());
        }
    }
    Ok(())
}
pub fn prepare(mut c: InstanceConfig, exe: &str) -> Result<(InstanceConfig, Vec<String>), String> {
    validate(&c)?;
    let bundle = Installation::from_exe(exe)?;
    c.qwenox.manifest_sha256 = bundle.digest.clone();
    c.qwenox.engine_pid = 0;
    c.qwenox.api_pid = 0;
    c.qwenox.retried = false;
    c.ctx_size_auto = false;
    if c.alias.trim().is_empty() {
        c.alias = model(&c).to_owned()
    }
    let q = &c.qwenox;
    let port = internal_port(&c);
    let mut cmd = vec![exe.to_owned(), c.model_path.clone()];
    if !is_gguf(&c) {
        for path in [&q.overlay_path, &q.ngram_path, &q.mtp_path] {
            if !path.is_empty() && path != &c.model_path {
                cmd.push(path.clone())
            }
        }
    }
    cmd.extend([
        "--serve".into(),
        "--host".into(),
        "127.0.0.1".into(),
        "--port".into(),
        port.to_string(),
        "--maxctx".into(),
        c.ctx_size.to_string(),
    ]);
    if !c.mmproj_path.is_empty() {
        cmd.extend(["--vision-tower".to_string(), c.mmproj_path.clone()]);
    }
    cmd.extend([
        SEPARATOR.to_string(),
        bundle.api(&q.family),
        "--tokenizer".into(),
        if is_gguf(&c) {
            c.model_path.clone()
        } else {
            q.tokenizer_path.clone()
        },
        "--engine".into(),
        format!("127.0.0.1:{port}"),
        "--host".into(),
        "127.0.0.1".into(),
        "--port".into(),
        c.port.to_string(),
        "--context".into(),
        c.ctx_size.to_string(),
        "--model".into(),
        model(&c).into(),
        "--overrides".into(),
        "data/api-overrides.json".into(),
        "--presets".into(),
        "data/api-presets.json".into(),
    ]);
    if c.mmproj_path.is_empty() {
        cmd.push("--text-only".into())
    }
    Ok((c, cmd))
}
pub fn validate_spec(c: &InstanceConfig, args: &[String], id: &str) -> Result<(), String> {
    crate::commands::server::validate_instance_id(id).map_err(|e| e.to_string())?;
    let exe = args.first().ok_or("Missing Qwenox executable")?;
    let (expected, cmd) = prepare(c.clone(), exe)?;
    if c.id != id
        || id.trim() != id
        || args != cmd
        || expected.qwenox.manifest_sha256 != c.qwenox.manifest_sha256
    {
        return Err("Qwenox runtime or command changed. Probe and restart the instance.".into());
    }
    Ok(())
}
pub fn estimate(c: &InstanceConfig, exe: &str) -> Result<Value, String> {
    validate(c)?;
    let b = Installation::from_exe(exe)?;
    b.estimate(c)
}
pub async fn profiles(state: &AppState, id: &str) -> Result<Value, String> {
    let engine =
        crate::engine_selection::with_instance_engine(state, EngineKind::Qwenox, id, Clone::clone)
            .map_err(|_| "Select a registered Qwenox engine".to_string())?;
    tokio::task::spawn_blocking(move || Installation::from_exe(&engine.exe)?.profiles())
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
pub async fn qwenox_profiles(
    state: tauri::State<'_, AppState>,
    engine_id: String,
) -> crate::error::AppResult<Value> {
    Ok(profiles(&state, &engine_id).await?)
}
#[tauri::command]
pub async fn qwenox_estimate(
    state: tauri::State<'_, AppState>,
    config: InstanceConfig,
) -> crate::error::AppResult<Value> {
    let exe = crate::engine_selection::with_instance_engine(
        &state,
        EngineKind::Qwenox,
        &config.engine_id,
        |v| v.exe.clone(),
    )?;
    Ok(tokio::task::spawn_blocking(move || estimate(&config, &exe))
        .await
        .map_err(|e| e.to_string())??)
}

#[cfg(test)]
mod tests;
