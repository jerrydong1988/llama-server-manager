//! Gufo's managed service launch contract. No llama.cpp argument projection applies here.
use crate::error::{AppError, AppResult};
use crate::models::InstanceConfig;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineKind {
    #[default]
    LlamaCpp,
    Gufo,
    Qwenox,
    #[serde(rename = "fastflowlm")]
    FastFlowLm,
}

impl EngineKind {
    pub fn for_executable(path: &str) -> Self {
        Path::new(path)
            .file_name()
            .and_then(|s| s.to_str())
            .map_or(Self::LlamaCpp, |name| Self::for_file_name(name, cfg!(windows)))
    }

    /// Only the exact FastFlowLM CLI name on Windows is recognised. Any other name,
    /// including a manually selected llama-server alias, remains llama.cpp.
    fn for_file_name(name: &str, windows: bool) -> Self {
        if name.eq_ignore_ascii_case("gufo.exe") || name == "gufo" {
            Self::Gufo
        } else if windows && name.eq_ignore_ascii_case("qwenox-engine-win.exe") {
            Self::Qwenox
        } else if windows && name.eq_ignore_ascii_case("flm.exe") {
            Self::FastFlowLm
        } else {
            Self::LlamaCpp
        }
    }

    /// Gufo and FastFlowLM bundles may share a directory with other engines, so
    /// their scan identity is the executable instead of the directory.
    pub fn identified_by_executable(self) -> bool {
        matches!(self, Self::Gufo | Self::FastFlowLm | Self::Qwenox)
    }
}

/// Gufo's Windows socket reuse can otherwise bind an already occupied endpoint.
/// Check immediately before spawning, under the runtime's lifecycle lock.
pub fn ensure_port_available(config: &InstanceConfig) -> AppResult<()> {
    let address = std::net::SocketAddr::from(([127, 0, 0, 1], config.port));
    if std::net::TcpStream::connect_timeout(&address, std::time::Duration::from_millis(300)).is_ok()
        || std::net::TcpListener::bind(address).is_err()
    {
        return Err(AppError::new(
            "GUFO_PORT_IN_USE",
            format!("Gufo 端口 {} 已被占用。请选择其他端口；不会停止占用该端口的程序。", config.port),
            false,
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GufoConfig {
    pub model_family: String,
    pub enable_yarn: bool,
    pub speculative: String,
    pub mtp_model: String,
    pub dflash_model: String,
    pub draft_tokens: u32,
    pub sessions: u32,
    pub think: String,
    pub reasoning_effort: String,
    pub reasoning_budget: i64,
    pub preserve_thinking: bool,
    pub cache_ram_mode: String,
    pub cache_ram_gib: u32,
    pub cache_disk: bool,
    pub cache_disk_gib: u32,
    pub dspark_model: String,
    pub preserve_thinking_auto: bool,
    pub inherit_sampling: bool,
    pub stream_experts: Option<bool>,
    pub min_keep: Option<u32>,
    pub max_connections: Option<u64>,
    pub max_request_bytes: Option<u64>,
    pub max_output_bytes: Option<u64>,
    pub max_buffered_output_bytes: Option<u64>,
    pub max_buffered_output_total: Option<u64>,
    pub log_level: Option<String>,
    pub log_progress: bool,
    pub trace_requests: bool,
    pub max_pending: Option<u32>,
    pub max_pending_per_client: Option<u32>,
    pub request_timeout_ms: Option<u32>,
    pub stall_timeout_ms: Option<u32>,
    pub cache_ram_reserve_mib: Option<u32>,
    pub cache_disk_staging_mib: Option<u32>,
    pub expert_cache_mib: Option<u32>,
    pub startup_timeout_seconds: u32,
}

impl Default for GufoConfig {
    fn default() -> Self {
        Self {
            model_family: "qwen38_flash_next".into(),
            enable_yarn: false,
            speculative: "off".into(),
            mtp_model: String::new(),
            dflash_model: String::new(),
            draft_tokens: 7,
            sessions: 1,
            think: "on".into(),
            reasoning_effort: "auto".into(),
            reasoning_budget: -1,
            preserve_thinking: true,
            cache_ram_mode: "auto".into(),
            cache_ram_gib: 4,
            cache_disk: false,
            cache_disk_gib: 10,
            dspark_model: String::new(),
            preserve_thinking_auto: false,
            inherit_sampling: false,
            stream_experts: None,
            min_keep: None,
            max_connections: None,
            max_request_bytes: None,
            max_output_bytes: None,
            max_buffered_output_bytes: None,
            max_buffered_output_total: None,
            log_level: None,
            log_progress: false,
            trace_requests: false,
            max_pending: None,
            max_pending_per_client: None,
            request_timeout_ms: None,
            stall_timeout_ms: None,
            cache_ram_reserve_mib: None,
            cache_disk_staging_mib: None,
            expert_cache_mib: None,
            startup_timeout_seconds: 600,
        }
    }
}

fn invalid(message: impl Into<String>) -> AppError {
    AppError::new("GUFO_CONFIG_INVALID", message, false)
}

pub fn is_gufo(config: &InstanceConfig) -> bool {
    config.engine_kind == EngineKind::Gufo
}

pub(crate) fn ready_model(body: &serde_json::Value, alias: &str) -> bool {
    body["status"] == "ready" && body["model"].as_str() == Some(alias)
}

/// Gufo decides when to scale from the loaded model's native context. When
/// the GGUF is in the inventory, catch inconsistent settings before loading it.
pub(crate) fn validate_yarn_context(config: &InstanceConfig, models: &[crate::models::ModelInfo]) -> AppResult<()> {
    if config.gufo.model_family != "qwen38_flash_next" {
        return Ok(());
    }
    let native = models.iter()
        .find(|model| crate::path_utils::paths_equal(Path::new(&model.path), Path::new(&config.model_path)))
        .and_then(|model| model.context_length)
        .filter(|&size| size > 0);
    if let Some(native) = native {
        if config.gufo.enable_yarn != (config.ctx_size > native) {
            return Err(invalid(format!("Flash-Next 的原生上下文为 {native} Token。超过该长度时请开启 YaRN，使用原生长度或更短上下文时请关闭 YaRN。")));
        }
    }
    Ok(())
}

/// Gufo option declarations start a line. References in descriptions do not
/// establish support (in particular for an optional native API key).
pub(crate) fn help_flags(help: &str) -> Vec<String> {
    crate::commands::engine_capabilities::extract_supported_flags(help)
}

/// Read only this option's help block; neither the version string nor a nearby
/// deprecated option establishes that --draft-tokens is ignored.
pub fn draft_tokens_ignored(help: &str) -> bool {
    let mut found = false;
    let mut description = String::new();
    for line in help.lines() {
        let line = line.trim();
        if line.starts_with('-') {
            if found { break; }
            found = line.split_whitespace().take_while(|token| token.starts_with('-'))
                .any(|token| token.trim_end_matches(',') == "--draft-tokens");
        } else if found && line.is_empty() {
            break;
        }
        if found {
            description.push(' ');
            description.push_str(line);
        }
    }
    description.to_ascii_lowercase().contains("deprecated and ignored")
}

// Skip option values even when a key or model alias looks like another switch.
fn takes_value(arg: &str) -> bool {
    arg.starts_with("--") && !matches!(arg, "--enable-yarn" | "--log-progress" | "--no-download") && !arg.contains('=')
}

pub(crate) fn apply_launch_capabilities(
    command: &[String],
    caps: &crate::models::EngineCapabilities,
) -> AppResult<Vec<String>> {
    let command = command_for_draft_policy(command, caps.gufo_draft_tokens_ignored == Some(true));
    let mut unsupported = Vec::new();
    let mut args = command.iter().skip(1);
    while let Some(arg) = args.next() {
        if arg.starts_with("--") {
            let flag = arg.split_once('=').map_or(arg.as_str(), |(name, _)| name);
            if !caps.supported_flags.iter().any(|supported| supported == flag) {
                if arg == "--api-key" {
                    return Err(AppError::new("GUFO_PARAMETER_UNSUPPORTED",
                        "This Gufo build has no native --api-key. Clear the instance key to serve on loopback and configure client keys in the unified router.", false));
                }
                unsupported.push(arg);
            }
            if takes_value(arg) {
                args.next();
            }
        }
    }
    if !unsupported.is_empty() {
        return Err(AppError::new("GUFO_PARAMETER_UNSUPPORTED", format!("Gufo does not advertise: {unsupported:?}"), false));
    }
    Ok(command)
}

/// Preserve the saved legacy value; suppress only the ignored launch argument.
pub fn command_for_draft_policy(command: &[String], ignored: bool) -> Vec<String> {
    let mut command = command.to_vec();
    if !ignored { return command; }
    let mut index = 1;
    while index < command.len() {
        if command[index] == "--draft-tokens" {
            let end = (index + 2).min(command.len());
            command.drain(index..end);
            break;
        }
        index += if takes_value(&command[index]) { 2 } else { 1 };
    }
    command
}

pub fn instance_directory(id: &str) -> PathBuf {
    crate::utils::get_data_dir().join("gufo").join(id)
}

pub(crate) fn check_gguf(value: &str, label: &str, shards: bool) -> AppResult<()> {
    use std::io::Read;
    let path = Path::new(value);
    if !path.is_absolute() {
        return Err(invalid(format!("{label}: select an absolute GGUF path")));
    }
    let mut file = std::fs::File::open(path).map_err(|e| invalid(format!("{label}: {e}")))?;
    let mut magic = [0; 4];
    file.read_exact(&mut magic)
        .map_err(|e| invalid(format!("{label}: {e}")))?;
    if magic != *b"GGUF" {
        return Err(invalid(format!("{label}: not a GGUF file")));
    }
    if shards {
        let name = path.file_name().unwrap().to_string_lossy();
        if let Some((stem, total)) = name
            .strip_suffix(".gguf")
            .and_then(|s| s.rsplit_once("-of-"))
        {
            let (prefix, index) = stem
                .rsplit_once('-')
                .ok_or_else(|| invalid("Invalid shard name"))?;
            let total: u32 = total.parse().map_err(|_| invalid("Invalid shard count"))?;
            if index != "00001" || !(1..=1024).contains(&total) {
                return Err(invalid("Select the first model shard"));
            }
            for part in 1..=total {
                let shard = path.with_file_name(format!("{prefix}-{part:05}-of-{total:05}.gguf"));
                check_gguf(&shard.to_string_lossy(), "Model shard", false)?;
            }
        }
    }
    Ok(())
}

pub(crate) const VECTOR_ROLES: [(&str, &str); 2] =
    [("embedding", "embeddinggemma-2"), ("rerank", "qwen3-reranker")];

pub(crate) fn available_providers(json: Option<&serde_json::Value>, legacy: &str) -> Vec<String> {
    if let Some(list) = json.and_then(|j| j.get("providers")).and_then(|p| p.as_array()) {
        list.iter().filter(|p| p["available"] == true)
            .filter_map(|p| p["id"].as_str().map(str::to_owned)).collect()
    } else {
        legacy.lines().filter_map(|line| line.trim().strip_prefix("provider ")?
            .strip_suffix(": available").map(str::to_owned)).collect()
    }
}

pub(crate) fn vector_role(config: &InstanceConfig) -> Option<(&'static str, &'static str)> {
    if config.reranking { Some(VECTOR_ROLES[1]) }
    else if config.embedding { Some(VECTOR_ROLES[0]) }
    else { None }
}

fn vector_command(config: &InstanceConfig, executable: &str, role: &str) -> AppResult<Vec<String>> {
    let dir = Path::new(&config.model_path);
    if !dir.is_absolute() || !dir.is_dir() {
        return Err(invalid("Gufo vector services require an existing local model directory"));
    }
    if config.host != "127.0.0.1" || config.port == 0 || !config.api_key.is_empty()
        || !config.mmproj_path.is_empty() || config.gufo.speculative != "off"
        || !(60..=3600).contains(&config.gufo.startup_timeout_seconds) {
        return Err(invalid("Use loopback, a valid port and no LLM attachments or native key for Gufo vector services"));
    }
    Ok(vec![executable.into(), "serve".into(), role.into(), "--model".into(),
        config.model_path.clone(), "--host".into(), config.host.clone(), "--port".into(),
        config.port.to_string(), "--served-model-name".into(), config.alias.clone(), "--no-download".into()])
}

pub fn prepare(
    mut config: InstanceConfig,
    executable: &str,
) -> AppResult<(InstanceConfig, Vec<String>)> {
    crate::commands::server::validate_instance_id(&config.id)?;
    if EngineKind::for_executable(executable) != config.engine_kind {
        return Err(invalid(
            "Engine kind does not match the selected executable",
        ));
    }
    if !cfg!(windows) {
        return Err(invalid(
            "Gufo managed instances are currently qualified on Windows only",
        ));
    }
    if config.launch_mode != "managed"
        || !config.custom_args.is_empty()
        || config.kv_checkpoint.enabled
        || !config.rpc_servers.is_empty()
        || !config.slot_save_path.is_empty()
        || !config.api_key_file.is_empty()
        || !config.ssl_key_file.is_empty()
        || !config.ssl_cert_file.is_empty()
        || !config.path_prefix.is_empty()
        || !config.api_prefix.is_empty()
        || !config.lora_path.is_empty()
        || !config.lookup_cache_dynamic.is_empty()
        || !config.lookup_cache_static.is_empty()
    {
        return Err(invalid(
            "Gufo supports managed local services without llama.cpp extensions",
        ));
    }
    const FIELDS: &[&str] = &[
        "embedding",
        "reranking",
        "engine_kind",
        "gufo",
        "engine_id",
        "id",
        "name",
        "model_path",
        "alias",
        "mmproj_path",
        "host",
        "port",
        "api_key",
        "ctx_size",
        "ctx_size_auto",
        "n_predict",
        "temp",
        "top_k",
        "top_p",
        "min_p",
        "seed",
        "repeat_penalty",
        "repeat_last_n",
        "frequency_penalty",
        "presence_penalty",
    ];
    if config
        .explicit_overrides
        .as_ref()
        .is_some_and(|keys| keys.iter().any(|k| !FIELDS.contains(&k.as_str())))
    {
        return Err(invalid(
            "Remove llama.cpp parameter overrides before selecting Gufo",
        ));
    }
    if let Some((role, _)) = vector_role(&config) {
        if config.alias.trim().is_empty() { config.alias = config.id.clone(); }
        let command = vector_command(&config, executable, role)?;
        return Ok((config, command));
    }
    let g = &config.gufo;
    if g.enable_yarn && g.model_family != "qwen38_flash_next" {
        return Err(invalid("Gufo YaRN context extension requires Qwen3.8-Flash-Next"));
    }
    // Keep JSON numbers lossless through the JavaScript configuration editor.
    if !(-1..=9_007_199_254_740_991).contains(&g.reasoning_budget) {
        return Err(invalid(
            "Gufo reasoning budget must be an integer from -1 to 9007199254740991",
        ));
    }
    if g.log_level.as_deref().is_some_and(|level| !matches!(level, "error" | "warn" | "info" | "debug"))
        || (g.log_progress && matches!(g.log_level.as_deref(), Some("error" | "warn")))
    {
        return Err(invalid("Progress logging requires info or debug verbosity"));
    }
    let valid_mode = match g.model_family.as_str() {
        "qwen38_flash_next" | "qwen4_35b_a3b" => matches!(g.speculative.as_str(), "off" | "mtp" | "dflash2"),
        "qwen38_27b" | "inkling2" => matches!(g.speculative.as_str(), "off" | "dflash2"),
        "deepseek41" => matches!(g.speculative.as_str(), "off" | "dspark"),
        "nemochonk_nano" => matches!(g.speculative.as_str(), "off" | "mtp"),
        _ => false,
    };
    if !valid_mode
    {
        return Err(invalid(
            "Select a supported model family and matching speculative mode",
        ));
    }
    if !(1..=7).contains(&g.draft_tokens)
        || !(1..=2).contains(&g.sessions)
        || (g.sessions == 2 && !matches!(g.model_family.as_str(), "qwen38_flash_next" | "qwen4_35b_a3b" | "qwen38_27b" | "inkling2"))
        || g.max_pending_per_client.zip(g.max_pending).is_some_and(|(client, total)| client > total)
        || g.stall_timeout_ms.is_some_and(|ms| ms != 0 && ms < 60000)
        || (!matches!(g.model_family.as_str(), "deepseek41" | "nemochonk_nano") && (g.stream_experts.is_some() || g.expert_cache_mib.is_some()))
        || (g.stream_experts == Some(false) && g.expert_cache_mib.is_some())
        || !(60..=3600).contains(&g.startup_timeout_seconds)
        || !(1..=65536).contains(&g.cache_disk_gib)
        || !matches!(g.cache_ram_mode.as_str(), "auto" | "off" | "limit")
        || (g.cache_ram_mode == "limit" && !(1..=65536).contains(&g.cache_ram_gib))
        || !matches!(g.think.as_str(), "auto" | "on" | "off")
        || !matches!(
            g.reasoning_effort.as_str(),
            "auto" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
        )
    {
        return Err(invalid(
            "Invalid Gufo session, cache, thinking or startup settings",
        ));
    }
    if config.host != "127.0.0.1"
        || config.port == 0
        || config.ctx_size_auto
        || config.n_predict == 0
        || config.n_predict < -1
        || !config.temp.is_finite()
        || !(0.0..=2.0).contains(&config.temp)
        || !config.top_p.is_finite()
        || !(0.0..=1.0).contains(&config.top_p)
        || !config.min_p.is_finite()
        || !(0.0..=1.0).contains(&config.min_p)
        || !config.repeat_penalty.is_finite()
        || config.repeat_penalty <= 0.0
        || !config.frequency_penalty.is_finite()
        || !(-2.0..=2.0).contains(&config.frequency_penalty)
        || !config.presence_penalty.is_finite()
        || !(-2.0..=2.0).contains(&config.presence_penalty)
        || config.repeat_last_n < 0
        || config.seed < -1
    {
        return Err(invalid(
            "Gufo requires loopback,  valid sampling limits",
        ));
    }
    if config.alias.trim().is_empty() {
        config.alias = config.id.clone();
    }
    check_gguf(&config.model_path, "Model", true)?;
    if !config.mmproj_path.is_empty() {
        check_gguf(&config.mmproj_path, "Projector", false)?;
    }
    if g.speculative == "dspark" { check_gguf(&g.dspark_model, "DSpark draft", true)?; }
    if g.speculative == "mtp" && (g.model_family != "qwen4_35b_a3b" || !g.mtp_model.is_empty()) {
        check_gguf(&g.mtp_model, "MTP sidecar", false)?;
    }
    if g.speculative == "dflash2" {
        check_gguf(&g.dflash_model, "DFlash2 draft", false)?;
    }
    let mut command = vec![
        executable.into(),
        "serve".into(),
        "--host".into(),
        config.host.clone(),
        "--port".into(),
        config.port.to_string(),
        "--sessions".into(),
        g.sessions.to_string(),
    ];
    if !config.api_key.is_empty() {
        command.extend(["--api-key".into(), config.api_key.clone()]);
    }
    command.extend([
        "llm".into(), "--model".into(), config.model_path.clone(),
        "--context".into(), config.ctx_size.to_string(),
    ]);
    if g.enable_yarn {
        command.push("--enable-yarn".into());
    }
    for (flag, value) in [
        ("--max-tokens", config.n_predict.to_string()),
        ("--served-model-name", config.alias.clone()),
        ("--think", g.think.clone()),
        (
            "--preserve-thinking",
            if g.preserve_thinking_auto { "auto" } else if g.preserve_thinking { "on" } else { "off" }.into(),
        ),
    ] { command.extend([flag.into(), value]); }
    if !g.inherit_sampling {
        for (flag, value) in [
            ("--temperature", config.temp.to_string()),
            ("--top-k", config.top_k.to_string()),
            ("--top-p", config.top_p.to_string()),
            ("--min-p", config.min_p.to_string()),
            ("--seed", config.seed.to_string()),
            ("--repeat-penalty", config.repeat_penalty.to_string()),
            ("--repeat-last-n", config.repeat_last_n.to_string()),
            ("--frequency-penalty", config.frequency_penalty.to_string()),
            ("--presence-penalty", config.presence_penalty.to_string()),
        ] {
            command.extend([flag.into(), value]);
        }
    }
    command.extend(["--speculative".into(), g.speculative.clone()]);
    for (flag, value) in [
        ("--max-connections", g.max_connections),
        ("--max-request-bytes", g.max_request_bytes),
        ("--max-output-bytes", g.max_output_bytes),
        ("--max-buffered-output-bytes", g.max_buffered_output_bytes),
        ("--max-buffered-output-total", g.max_buffered_output_total),
        ("--min-keep", g.min_keep.map(u64::from)),
        ("--max-pending", g.max_pending.map(u64::from)),
        ("--max-pending-per-client", g.max_pending_per_client.map(u64::from)),
        ("--request-timeout-ms", g.request_timeout_ms.map(u64::from)),
        ("--stall-timeout-ms", g.stall_timeout_ms.map(u64::from)),
        ("--cache-ram-reserve-bytes", g.cache_ram_reserve_mib.filter(|_| g.cache_ram_mode != "off").map(|x| u64::from(x) << 20)),
        ("--cache-disk-staging-bytes", g.cache_disk_staging_mib.filter(|_| g.cache_disk).map(|x| u64::from(x) << 20)),
        ("--expert-cache-bytes", g.expert_cache_mib.map(|x| u64::from(x) << 20)),
    ] {
        if let Some(value) = value {
            if value > 9_007_199_254_740_991 { return Err(invalid(format!("{flag}: value exceeds the maximum safe integer"))); }
            command.extend([flag.into(), value.to_string()]);
        }
    }
    if g.think != "off" && g.reasoning_effort != "auto" {
        command.extend(["--reasoning-effort".into(), g.reasoning_effort.clone()]);
    }
    if g.reasoning_budget >= 0 {
        command.extend(["--reasoning-budget".into(), g.reasoning_budget.to_string()]);
    }
    if !config.mmproj_path.is_empty() {
        command.extend(["--mmproj".into(), config.mmproj_path.clone()]);
    }
    if let Some(level) = &g.log_level { command.extend(["--log-level".into(), level.clone()]); }
    if g.log_progress { command.push("--log-progress".into()); }
    if g.trace_requests {
        let trace = instance_directory(&config.id).join("requests.jsonl");
        command.extend(["--trace".into(), trace.to_string_lossy().into_owned()]);
    }
    if let Some(stream) = g.stream_experts { command.push(format!("--stream-experts={stream}")); }
    match g.speculative.as_str() {
        "mtp" if !g.mtp_model.is_empty() => command.extend(["--mtp-model".into(), g.mtp_model.clone()]),
        "dflash2" => command.extend(["--dflash-model".into(), g.dflash_model.clone()]),
        "dspark" => command.extend(["--dspark-model".into(), g.dspark_model.clone()]),
        _ => {}
    }
    if g.speculative != "off" {
        command.extend(["--draft-tokens".into(), g.draft_tokens.to_string()]);
    }
    let ram = match g.cache_ram_mode.as_str() {
        "off" => "off".into(),
        "limit" => (u64::from(g.cache_ram_gib) << 30).to_string(),
        _ => "0".into(),
    };
    command.extend(["--cache-ram-bytes".into(), ram]);
    if g.cache_disk {
        command.extend([
            "--cache-disk".into(),
            instance_directory(&config.id)
                .join("snapshots")
                .to_string_lossy()
                .into_owned(),
            "--cache-disk-bytes".into(),
            (u64::from(g.cache_disk_gib) << 30).to_string(),
        ]);
    }
    command.extend(crate::engine_options::arguments(&config)?);
    config.parallel = g.sessions as i32;
    Ok((config, command))
}

/// Isolate identity/GPU caches as well as snapshot files, without changing parent environment.
pub fn environment(config: &InstanceConfig) -> std::io::Result<Vec<(String, String)>> {
    if !is_gufo(config) {
        return Ok(Vec::new());
    }
    let root = instance_directory(&config.id);
    let local = root.join("local");
    let temp = root.join("temp");
    std::fs::create_dir_all(&local)?;
    std::fs::create_dir_all(&temp)?;
    Ok(vec![
        ("LOCALAPPDATA".into(), local.to_string_lossy().into_owned()),
        (
            "XDG_CACHE_HOME".into(),
            local.to_string_lossy().into_owned(),
        ),
        ("TEMP".into(), temp.to_string_lossy().into_owned()),
        ("TMP".into(), temp.to_string_lossy().into_owned()),
    ])
}

pub fn startup_grace(config: &InstanceConfig) -> std::time::Duration {
    if crate::qwenox::enabled(config) {
        return std::time::Duration::from_secs(config.qwenox.startup_timeout_seconds.into());
    }
    if crate::fastflowlm::is_flm(config) {
        std::time::Duration::from_secs(600)
    } else if is_gufo(config) {
        std::time::Duration::from_secs(u64::from(
            config.gufo.startup_timeout_seconds.clamp(60, 3600),
        ))
    } else {
        crate::commands::server::INITIAL_HEALTH_GRACE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_declared_gufo_options_can_enable_a_native_key() {
        let llm = "  -m, --model <PATH>  Model\n  --port <PORT> see --api-key on compatible builds";
        let command = ["gufo", "serve", "--api-key", "secret", "llm", "--model", "file"]
            .map(str::to_owned);
        let mut caps = crate::models::EngineCapabilities { supported_flags: help_flags(llm), ..Default::default() };
        let error = apply_launch_capabilities(&command, &caps).unwrap_err();
        assert_eq!(error.code, "GUFO_PARAMETER_UNSUPPORTED");
        assert!(!error.message.contains("secret"));
        caps.supported_flags = help_flags(&format!("{llm}\n  --api-key <KEY>  Require a bearer token"));
        assert_eq!(apply_launch_capabilities(&command, &caps).unwrap(), command);
    }

    #[test]
    fn draft_policy_uses_the_option_help_not_version_or_nearby_deprecations() {
        for help in [
            "  -d, --draft-tokens <N> Deprecated and ignored: each model sets its draft length\n",
            "gufo version development (unknown)\n  -d, --draft-tokens <N>\n      Deprecated and ignored: each model sets its draft length\n  --model <PATH> Model\n",
        ] {
            assert!(draft_tokens_ignored(help));
        }
        for help in [
            "", "gufo version 0.34.0",
            "--draft-tokens <N> Maximum draft tokens (default: 7)\n--draft-policy <P> Deprecated and ignored\n",
            "--draft-policy <P> Deprecated and ignored; use --draft-tokens\n",
            "--draft-tokens <N> Deprecated; still controls draft length\n",
            "--draft-tokens <N> Deprecated but not ignored\n",
            "--draft-tokens <N> Maximum draft tokens\n\nOther deprecated and ignored options\n",
        ] {
            assert!(!draft_tokens_ignored(help), "{help}");
        }
    }

    #[test]
    fn removing_ignored_draft_option_preserves_literal_argument_values() {
        let mut command: Vec<String> = [
            "gufo.exe", "serve", "--api-key", "--draft-tokens", "llm",
            "--model", "model.gguf", "--served-model-name", "--draft-tokens",
            "--speculative", "mtp",
        ].into_iter().map(str::to_string).collect();
        let expected = command.clone();
        assert_eq!(command_for_draft_policy(&command, true), expected);
        command.extend(["--draft-tokens".into(), "3".into()]);
        assert_eq!(command_for_draft_policy(&command, true), expected);
        assert_eq!(command_for_draft_policy(&command, false), command);
        let caps = crate::models::EngineCapabilities {
            gufo_draft_tokens_ignored: Some(true),
            supported_flags: ["--api-key", "--model", "--served-model-name", "--speculative"]
                .into_iter().map(str::to_owned).collect(),
            ..Default::default()
        };
        assert_eq!(apply_launch_capabilities(&command, &caps).unwrap(), expected);
    }

    #[cfg(windows)]
    #[test]
    fn flash_next_yarn_emits_one_switch_and_keeps_the_output_limit_independent() {
        let root = std::env::temp_dir().join(format!("lsm-gufo-yarn-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let model = root.join("flash-next.gguf");
        std::fs::write(&model, b"GGUF").unwrap();
        let mut config = InstanceConfig {
            id: "yarn-test".into(), engine_kind: EngineKind::Gufo,
            model_path: model.to_string_lossy().into_owned(), ctx_size: 262_144, n_predict: 127,
            ..Default::default()
        };
        let inventory = [serde_json::from_value(serde_json::json!({
            "id": "flash", "name": "flash", "path": config.model_path, "size": 4,
            "context_length": 262144, "has_mtp_head": true, "file_type": "gguf"
        })).unwrap()];
        let legacy: GufoConfig = serde_json::from_str("{}").unwrap();
        assert!(!legacy.enable_yarn);
        assert_eq!(serde_json::to_value(legacy).unwrap()["enable_yarn"], false);
        assert!(validate_yarn_context(&config, &inventory).is_ok());
        assert!(!prepare(config.clone(), "gufo.exe").unwrap().1.iter().any(|arg| arg == "--enable-yarn"));
        config.gufo.enable_yarn = true;
        assert!(validate_yarn_context(&config, &inventory).is_err());
        for size in [393_216, 524_288] {
            config.ctx_size = size;
            assert!(validate_yarn_context(&config, &inventory).is_ok());
            let (_, command) = prepare(config.clone(), "gufo.exe").unwrap();
            assert!(command.windows(3).any(|v| v[0] == "--context" && v[1] == size.to_string() && v[2] == "--enable-yarn"));
            assert_eq!(command.iter().filter(|s| *s == "--enable-yarn").count(), 1);
            assert!(command.windows(2).any(|v| v == ["--max-tokens", "127"]));
        }
        config.gufo.enable_yarn = false;
        assert!(validate_yarn_context(&config, &inventory).is_err());
        config.gufo.model_family = "qwen38_27b".into();
        assert!(validate_yarn_context(&config, &inventory).is_ok());
        config.gufo.enable_yarn = true;
        assert!(prepare(config, "gufo.exe").is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn yarn_does_not_consume_the_next_option_or_misinterpret_literal_values() {
        let command = ["gufo", "serve", "--api-key", "--enable-yarn", "llm", "--context", "393216",
            "--enable-yarn", "--draft-tokens", "4", "--served-model-name", "--draft-tokens", "--max-tokens", "32"]
            .map(str::to_owned);
        let mut caps = crate::models::EngineCapabilities {
            gufo_draft_tokens_ignored: Some(true),
            supported_flags: ["--api-key", "--context", "--enable-yarn", "--served-model-name", "--max-tokens"].map(str::to_owned).to_vec(),
            ..Default::default()
        };
        let validated = apply_launch_capabilities(&command, &caps).unwrap();
        assert_eq!(validated, [&command[..8], &command[10..]].concat());
        caps.supported_flags.retain(|flag| flag != "--served-model-name");
        assert!(apply_launch_capabilities(&command, &caps).unwrap_err().message.contains("--served-model-name"));
        caps.supported_flags.retain(|flag| flag != "--enable-yarn");
        assert!(apply_launch_capabilities(&command, &caps).unwrap_err().message.contains("--enable-yarn"));
        assert!(apply_launch_capabilities(&command[..4], &caps).is_ok());
    }

    #[cfg(windows)]
    #[test]
    fn model_owned_drafts_omit_only_the_argument_and_preserve_legacy_settings() {
        let root = std::env::temp_dir().join(format!("lsm-gufo-draft-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let model = root.join("model.gguf");
        std::fs::write(&model, b"GGUF").unwrap();
        for (family, mode, flag) in [
            ("qwen38_flash_next", "mtp", "--mtp-model"),
            ("qwen38_27b", "dflash2", "--dflash-model"),
        ] {
            let config = InstanceConfig {
                id: "gufo-draft".into(), engine_kind: EngineKind::Gufo,
                model_path: model.to_string_lossy().into_owned(), ctx_size: 32768,
                gufo: GufoConfig {
                    model_family: family.into(), speculative: mode.into(), draft_tokens: 3,
                    mtp_model: model.to_string_lossy().into_owned(),
                    dflash_model: model.to_string_lossy().into_owned(), ..Default::default()
                }, ..Default::default()
            };
            let (normalized, legacy) = prepare(config, "gufo.exe").unwrap();
            let current = command_for_draft_policy(&legacy, true);
            assert_eq!(normalized.gufo.draft_tokens, 3);
            assert!(!current.iter().any(|arg| arg == "--draft-tokens"));
            assert!(current.windows(2).any(|pair| pair == [flag, model.to_str().unwrap()]));
            assert!(current.windows(2).any(|pair| pair == ["--speculative", mode]));
            assert_eq!(legacy.len(), current.len() + 2);
            assert_eq!(command_for_draft_policy(&legacy, false), legacy);
            assert!(legacy.windows(2).any(|pair| pair == ["--draft-tokens", "3"]));
            assert_eq!(command_for_draft_policy(&current, true), current);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn structured_provider_list_overrides_legacy_and_honors_unavailable() {
        let data=serde_json::json!({"providers":[{"id":"qwen3-reranker","available":true},
            {"id":"inkling2","available":false},{"id":"bad"}]});
        let old="provider inkling2: available";
        assert_eq!(available_providers(Some(&data),old), ["qwen3-reranker"]);
        assert_eq!(available_providers(None,old), ["inkling2"]);
    }

    #[cfg(windows)]
    #[test]
    fn vector_commands_are_local_only_and_separate_from_llm_settings() {
        let temp=std::env::temp_dir();
        for (role, _) in VECTOR_ROLES {
            let mut c=InstanceConfig {id:"local-vector".into(),engine_kind:EngineKind::Gufo,
                model_path:temp.to_string_lossy().into_owned(), embedding:true,reranking:role=="rerank",
                ..Default::default()};
            let (_,args)=prepare(c.clone(),"gufo.exe").unwrap();
            assert_eq!(args[2],role);
            assert!(args.iter().any(|a|a=="--no-download"));
            assert!(!args.iter().any(|a|a=="--speculative" || a=="--sessions" || a=="--cache-disk"));
            c.host="0.0.0.0".into();
            assert!(prepare(c,"gufo.exe").is_err());
        }
    }

    #[cfg(windows)]
    #[test]
    fn dual_session_and_nemo_options_use_only_matching_families() {
        let path=std::env::temp_dir().join(format!("lsm-{}.gguf",uuid::Uuid::new_v4()));
        std::fs::write(&path,b"GGUF").unwrap();
        let mut c=InstanceConfig {id:"dual".into(),engine_kind:EngineKind::Gufo,ctx_size:32768,
            model_path:path.to_string_lossy().into_owned(),..Default::default()};
        c.gufo.sessions=2;
        for family in ["inkling2","qwen38_27b"] {
            c.gufo.model_family=family.into();
            let (_,args)=prepare(c.clone(),"gufo.exe").unwrap();
            assert!(args.windows(2).any(|w|w==["--sessions","2"]));
        }
        c.gufo.model_family="nemochonk_nano".into();
        assert!(prepare(c.clone(),"gufo.exe").is_err());
        c.gufo.sessions=1;
        c.mmproj_path=c.model_path.clone();
        c.gufo.stream_experts=Some(true);
        c.gufo.expert_cache_mib=Some(256);
        let (_,args)=prepare(c,"gufo.exe").unwrap();
        assert!(args.iter().any(|a|a=="--mmproj"));
        assert!(args.windows(2).any(|w|w==["--expert-cache-bytes","268435456"]));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn gufo_rejects_occupied_port_without_touching_its_owner() {
        let owner = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let config = InstanceConfig { port: owner.local_addr().unwrap().port(), ..InstanceConfig::default() };
        assert!(ensure_port_available(&config).is_err());
        assert!(owner.local_addr().is_ok());
        drop(owner);
        assert!(ensure_port_available(&config).is_ok());
    }

    #[test]
    fn legacy_configs_keep_llama_defaults_and_gufo_is_distinct_from_backend() {
        let legacy: InstanceConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy.engine_kind, EngineKind::LlamaCpp);
        assert_eq!(startup_grace(&legacy).as_secs(), 120);
        assert_eq!(EngineKind::for_executable("gufo.exe"), EngineKind::Gufo);
        assert_eq!(
            EngineKind::for_executable("llama-server.exe"),
            EngineKind::LlamaCpp
        );
        assert!(serde_json::from_str::<GufoConfig>("{\"unknown\":true}").is_err());
    }

    #[test]
    fn fastflowlm_is_recognised_only_by_its_exact_windows_cli_name() {
        assert_eq!(serde_json::to_string(&EngineKind::FastFlowLm).unwrap(), "\"fastflowlm\"");
        assert_eq!(serde_json::from_str::<EngineKind>("\"fastflowlm\"").unwrap(), EngineKind::FastFlowLm);
        assert!(EngineKind::FastFlowLm.identified_by_executable() && EngineKind::Gufo.identified_by_executable());
        assert!(!EngineKind::LlamaCpp.identified_by_executable());
        for name in ["flm.exe", "FLM.EXE"] {
            assert_eq!(EngineKind::for_file_name(name, true), EngineKind::FastFlowLm);
            assert_eq!(EngineKind::for_file_name(name, false), EngineKind::LlamaCpp);
        }
        for name in ["FastFlowLM.exe", "flm", "flm-server.exe", "flm.exe.bak", "llama-server.exe", "custom-server"] {
            assert_eq!(EngineKind::for_file_name(name, true), EngineKind::LlamaCpp, "{name}");
        }
        assert_eq!(EngineKind::for_file_name("gufo.exe", true), EngineKind::Gufo);
        assert_eq!(EngineKind::for_executable(""), EngineKind::LlamaCpp);
    }

    #[test]
    fn reasoning_budget_migrates_old_configs_and_requires_an_integer() {
        let old: GufoConfig =
            serde_json::from_str(r#"{"think":"on","reasoning_effort":"high"}"#).unwrap();
        assert_eq!(old.reasoning_budget, -1);
        for value in [-1, 0, 4096] {
            let config = GufoConfig {
                reasoning_budget: value,
                ..Default::default()
            };
            let restored: GufoConfig =
                serde_json::from_value(serde_json::to_value(&config).unwrap()).unwrap();
            assert_eq!(restored, config);
        }
        for value in ["null", "1.5", "\"1024\""] {
            assert!(serde_json::from_str::<GufoConfig>(&format!(
                r#"{{"reasoning_budget":{value}}}"#
            ))
            .is_err());
        }
    }

    #[cfg(windows)]
    #[test]
    fn reasoning_budget_launch_handles_unlimited_zero_and_limits_independently_of_llama() {
        let root = std::env::temp_dir().join(format!("lsm-gufo-budget-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let model = root.join("model.gguf");
        std::fs::write(&model, b"GGUF").unwrap();
        let mut config = InstanceConfig {
            id: "gufo-budget".into(),
            engine_kind: EngineKind::Gufo,
            model_path: model.to_string_lossy().into_owned(),
            ctx_size: 32768,
            reasoning_budget: "777".into(), // llama.cpp's separate field must not leak.
            ..Default::default()
        };
        for thinking in ["on", "off", "auto"] {
            config.gufo.think = thinking.into();
            for budget in [-1, 0, 1, 4096, 9_007_199_254_740_991] {
                config.gufo.reasoning_budget = budget;
                let (normalized, command) = prepare(config.clone(), "gufo.exe").unwrap();
                assert_eq!(normalized.gufo.reasoning_budget, budget);
                let values: Vec<_> = command
                    .windows(2)
                    .filter(|p| p[0] == "--reasoning-budget")
                    .map(|p| p[1].as_str())
                    .collect();
                if budget == -1 {
                    assert!(values.is_empty(), "legacy defaults must not add a flag");
                } else {
                    assert_eq!(values, vec![budget.to_string()]);
                }
            }
        }
        for budget in [-2, 9_007_199_254_740_992, i64::MAX] {
            config.gufo.reasoning_budget = budget;
            assert!(prepare(config.clone(), "gufo.exe")
                .unwrap_err()
                .to_string()
                .contains("reasoning budget"));
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn startup_timeout_is_bounded_without_changing_llama() {
        let mut config = InstanceConfig {
            engine_kind: EngineKind::Gufo,
            ..Default::default()
        };
        assert_eq!(startup_grace(&config).as_secs(), 600);
        config.gufo.startup_timeout_seconds = u32::MAX;
        assert_eq!(startup_grace(&config).as_secs(), 3600);
    }

    #[cfg(windows)]
    #[test]
    fn managed_command_preserves_paths_and_rejects_cross_engine_options() {
        let root = std::env::temp_dir().join(format!("lsm-gufo-contract-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let model = root.join("模型 with spaces-00001-of-00002.gguf");
        std::fs::write(&model, b"GGUF").unwrap();
        let mut config = InstanceConfig {
            id: "gufo-contract".into(),
            engine_kind: EngineKind::Gufo,
            model_path: model.to_string_lossy().into_owned(),
            ctx_size: 32768,
            explicit_overrides: Some(Vec::new()),
            ..Default::default()
        };
        assert!(
            prepare(config.clone(), "gufo.exe").is_err(),
            "missing shard must fail before spawn"
        );
        std::fs::write(root.join("模型 with spaces-00002-of-00002.gguf"), b"GGUF").unwrap();
        let (_, command) = prepare(config.clone(), "gufo.exe").unwrap();
        assert!(command
            .windows(2)
            .any(|p| p[0] == "--model" && p[1] == config.model_path));
        assert_eq!(&command[1..3], &["serve", "--host"]);
        assert!(!command
            .iter()
            .any(|p| ["--parallel", "-ngl", "--slot-save-path"].contains(&p.as_str())));
        config.gufo.speculative = "mtp".into();
        assert!(
            prepare(config.clone(), "gufo.exe").is_err(),
            "missing MTP must fail"
        );
        config.gufo.mtp_model = model.to_string_lossy().into_owned();
        assert!(prepare(config.clone(), "gufo.exe")
            .unwrap()
            .1
            .contains(&"--mtp-model".into()));
        let mut qwen4 = config.clone();
        qwen4.gufo.model_family = "qwen4_35b_a3b".into();
        qwen4.gufo.sessions = 2;
        qwen4.gufo.mtp_model.clear();
        qwen4.gufo.inherit_sampling = true;
        qwen4.gufo.max_connections = Some(12);
        qwen4.gufo.log_progress = true;
        qwen4.gufo.cache_ram_reserve_mib = Some(8192);
        qwen4.ctx_size = 0;
        let (normalized, args) = prepare(qwen4, "gufo.exe").unwrap();
        assert_eq!(normalized.parallel, 2);
        assert!(args.windows(2).any(|p| p == ["--max-connections", "12"]));
        assert!(args.iter().any(|arg| arg == "--log-progress"));
        assert!(args.windows(2).any(|p| p == ["--sessions", "2"]));
        assert!(args.windows(2).any(|p| p == ["--context", "0"]));
        assert!(args.windows(2).any(|p| p == ["--cache-ram-reserve-bytes", "8589934592"]));
        assert!(!args.iter().any(|s| s == "--mtp-model" || s == "--temperature"));

        let mut flash = config.clone();
        flash.gufo.speculative = "dflash2".into();
        flash.gufo.dflash_model = model.to_string_lossy().into_owned();
        assert!(prepare(flash, "gufo.exe").unwrap().1.contains(&"--dflash-model".into()));
        config.gufo.model_family = "qwen38_27b".into();
        assert!(
            prepare(config.clone(), "gufo.exe").is_err(),
            "wrong family must fail"
        );
        config.gufo.speculative = "dflash2".into();
        config.gufo.dflash_model = model.to_string_lossy().into_owned();
        assert!(prepare(config.clone(), "gufo.exe")
            .unwrap()
            .1
            .contains(&"--dflash-model".into()));
        config
            .custom_args
            .push("--slot-save-path C:/existing".into());
        assert!(prepare(config, "gufo.exe").is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
