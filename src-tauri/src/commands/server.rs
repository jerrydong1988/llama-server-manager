mod launch_plan;

use launch_plan::{LaunchPlan, LaunchPurpose};
pub(crate) mod service_ops;
use crate::checkpoint::{
    evaluate_checkpoint_eligibility, CheckpointEligibility,
    CheckpointEligibilityContext, CheckpointFingerprint, CheckpointReasonCode,
    EngineCheckpointCapabilities, LlamaSlotClient, SlotBackend,
    CHECKPOINT_SLOT_OPERATION_TIMEOUT,
};
use crate::commands::adlx;
use crate::commands::engine_capabilities::{
    blocked_security_flags, capabilities_match_executable, command_for_capabilities,
    unsupported_command_flags,
};
use crate::commands::nvml;
use crate::error::{AppError, AppResult};
use crate::models::{
    ensure_managed_public_model_alias, migrate_legacy_load_mode, AppState, EngineCapabilities,
    InstanceConfig, InstanceProcess, RunningInstance, SystemMetrics,
};
use crate::path_utils::{path_identity_key, paths_equal};
use crate::vector_policy::{normalize_for_launch, ModelWorkload};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::{Read, Seek, SeekFrom, Write};
#[cfg(any(windows, test))]
use std::process::Command;
use std::sync::{Arc, LazyLock, Mutex};
use sysinfo::{Pid, ProcessesToUpdate, System};
use tauri::{Emitter, Manager};

pub(crate) const MAX_SERVER_LOG_BYTES: u64 = 32 * 1024 * 1024;
pub(crate) const RETAINED_SERVER_LOG_BYTES: u64 = 8 * 1024 * 1024;
const MAX_TRACKED_PERF_TASKS: usize = 1_024;
const LOG_REPLAY_LINES: usize = 2_000;
const LOG_REPLAY_MAX_BYTES: u64 = 4 * 1024 * 1024;
const LOG_EVENT_BATCH_SIZE: usize = 200;
static SERVER_HTTP_CLIENT: LazyLock<reqwest::Client> = LazyLock::new(reqwest::Client::new);
const ENGINE_PREVIEW_MATCH_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(2);
const MAX_ENGINE_PREVIEW_MATCH_CACHE_ENTRIES: usize = 32;
const CHECKPOINT_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
const CHECKPOINT_DRAIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
const CHECKPOINT_DRAIN_POLL: std::time::Duration = std::time::Duration::from_millis(100);
const LAZY_MODE_SHORT_FLAG: &str = "-lzm";
const LEGACY_TENSOR_READ_LAZY_FLAG: &str = "--tensor-read-lazy";

static ENGINE_PREVIEW_MATCH_CACHE: LazyLock<
    Mutex<std::collections::HashMap<String, std::time::Instant>>,
> = LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

struct CappedLogState {
    file: std::fs::File,
    size: u64,
    max_bytes: u64,
    retained_bytes: u64,
    generation: u64,
    rotation_boundary: u64,
}

pub(crate) struct CappedLogWriter {
    state: Mutex<CappedLogState>,
}

struct LogReadChunk {
    bytes: Vec<u8>,
    end_offset: u64,
    generation: u64,
    rotated: bool,
}

const MAX_PENDING_LOG_BYTES: usize = 256 * 1024;
pub(crate) const INITIAL_HEALTH_GRACE: std::time::Duration = std::time::Duration::from_secs(120);
const HEALTH_FAILURE_THRESHOLD: u32 = 3;

impl CappedLogWriter {
    pub(crate) fn new(
        path: std::path::PathBuf,
        max_bytes: u64,
        retained_bytes: u64,
    ) -> std::io::Result<Self> {
        if retained_bytes >= max_bytes {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "retained log size must be smaller than maximum log size",
            ));
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(true)
            .open(path)?;
        Ok(Self {
            state: Mutex::new(CappedLogState {
                file,
                size: 0,
                max_bytes,
                retained_bytes,
                generation: 0,
                rotation_boundary: 0,
            }),
        })
    }

    fn append(&self, bytes: &[u8]) -> std::io::Result<()> {
        let mut state = self.state.lock().unwrap();
        if state.size.saturating_add(bytes.len() as u64) > state.max_bytes {
            let keep = state.size.min(state.retained_bytes);
            let mut tail = vec![0_u8; keep as usize];
            let tail_start = state.size.saturating_sub(keep);
            state.file.flush()?;
            state.file.seek(SeekFrom::Start(tail_start))?;
            state.file.read_exact(&mut tail)?;
            state.file.set_len(0)?;
            state.file.seek(SeekFrom::Start(0))?;
            state.file.write_all(&tail)?;
            state.size = keep;
            state.generation = state.generation.saturating_add(1);
            state.rotation_boundary = keep;
        }
        state.file.seek(SeekFrom::End(0))?;
        state.file.write_all(bytes)?;
        state.size = state.size.saturating_add(bytes.len() as u64);
        Ok(())
    }

    fn read_since(&self, offset: u64, generation: u64) -> std::io::Result<LogReadChunk> {
        let mut state = self.state.lock().unwrap();
        let rotated = state.generation != generation;
        let start = if rotated {
            state.rotation_boundary.min(state.size)
        } else {
            offset.min(state.size)
        };
        let available = state.size.saturating_sub(start);
        let mut bytes = Vec::with_capacity(usize::try_from(available).unwrap_or(0));
        state.file.flush()?;
        state.file.seek(SeekFrom::Start(start))?;
        Read::take(&mut state.file, available).read_to_end(&mut bytes)?;
        state.file.seek(SeekFrom::End(0))?;
        Ok(LogReadChunk {
            bytes,
            end_offset: state.size,
            generation: state.generation,
            rotated,
        })
    }

    fn read_tail(&self, max_lines: usize) -> std::io::Result<(Vec<String>, u64, u64)> {
        let mut state = self.state.lock().unwrap();
        let file_len = state.size;
        let generation = state.generation;
        state.file.flush()?;
        let result = read_log_tail_from_file(&mut state.file, file_len, max_lines);
        state.file.seek(SeekFrom::End(0))?;
        result.map(|(lines, offset)| (lines, offset, generation))
    }
}

fn take_complete_log_lines(pending: &mut Vec<u8>, bytes: &[u8]) -> Vec<String> {
    pending.extend_from_slice(bytes);
    let truncated = pending.len() > MAX_PENDING_LOG_BYTES;
    if truncated {
        let overflow = pending.len() - MAX_PENDING_LOG_BYTES;
        pending.drain(..overflow);
    }
    let Some(last_newline) = pending.iter().rposition(|byte| *byte == b'\n') else {
        return if truncated {
            vec!["[log line truncated after 256 KiB without a terminator]".to_string()]
        } else {
            Vec::new()
        };
    };
    let complete = pending.drain(..=last_newline).collect::<Vec<_>>();
    let mut lines = complete
        .split(|byte| *byte == b'\n')
        .filter_map(|line| {
            if line.is_empty() {
                return None;
            }
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            Some(redact_command_secrets(&String::from_utf8_lossy(line)))
        })
        .collect::<Vec<_>>();
    if truncated {
        lines.insert(
            0,
            "[log line truncated after 256 KiB without a terminator]".to_string(),
        );
    }
    lines
}

pub(crate) fn spawn_log_pump<R>(
    mut source: R,
    writer: Arc<CappedLogWriter>,
) -> std::thread::JoinHandle<()>
where
    R: Read + Send + 'static,
{
    std::thread::spawn(move || {
        let mut buffer = [0_u8; 8192];
        let mut log_write_failed = false;
        loop {
            match source.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    if !log_write_failed {
                        if let Err(error) = writer.append(&buffer[..read]) {
                            eprintln!("Server log persistence failed; continuing to drain output: {error}");
                            log_write_failed = true;
                        }
                    }
                }
            }
        }
    })
}

pub(crate) fn spawn_runtime_log_pump<R>(
    mut source: R,
    writer: Arc<CappedLogWriter>,
    tracker: Arc<Mutex<RuntimePerfTracker>>,
) -> std::thread::JoinHandle<()>
where
    R: Read + Send + 'static,
{
    std::thread::spawn(move || {
        let mut buffer = [0_u8; 8192];
        let mut pending = Vec::new();
        let mut log_write_failed = false;
        loop {
            match source.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    if !log_write_failed {
                        if let Err(error) = writer.append(&buffer[..read]) {
                            eprintln!("Runtime log persistence failed; continuing to supervise output: {error}");
                            log_write_failed = true;
                        }
                    }
                    for line in take_complete_log_lines(&mut pending, &buffer[..read]) {
                        tracker.lock().unwrap().process_line(&line);
                    }
                }
            }
        }
        if !pending.is_empty() {
            let line = String::from_utf8_lossy(&pending).trim().to_string();
            if !line.is_empty() {
                tracker.lock().unwrap().process_line(&line);
            }
        }
    })
}

fn terminate_spawned_child(child: &mut crate::engine_process::Child) -> Result<(), String> {
    let result = match child.kill() {
        Ok(()) => child
            .wait()
            .map(|_| ())
            .map_err(|error| format!("Failed to reap the terminated server process: {error}")),
        Err(kill_error) => match child.try_wait() {
            Ok(Some(_)) => Ok(()),
            Ok(None) => Err(format!(
                "Failed to terminate the spawned server process: {kill_error}"
            )),
            Err(wait_error) => Err(format!(
                "Failed to terminate the spawned server process: {kill_error}; failed to query its state: {wait_error}"
            )),
        },
    };
    if result.is_ok() { crate::lookup_cache_store::finish(child.id(), false); }
    result
}

// Generate CLI command.

pub(crate) fn format_command_for_display(command: &[String]) -> String {
    let mut masked = Vec::with_capacity(command.len());
    let mut hide_next = false;
    for argument in command {
        let value = if hide_next {
            hide_next = false;
            "********".to_string()
        } else if matches!(
            argument.as_str(),
            "--api-key" | "--hf-token" | "-hft" | "--connect-code"
        ) {
            hide_next = true;
            argument.clone()
        } else if let Some(flag) = ["--api-key=", "--hf-token=", "-hft=", "--connect-code="]
            .into_iter()
            .find(|flag| argument.starts_with(flag))
        {
            format!("{flag}********")
        } else {
            argument.clone()
        };
        if value.chars().any(char::is_whitespace) {
            masked.push(format!("\"{}\"", value.replace('"', "\\\"")));
        } else {
            masked.push(value);
        }
    }
    masked.join(" ")
}

pub(crate) fn redact_command_secrets(text: &str) -> String {
    static SECRET: std::sync::LazyLock<regex_lite::Regex> = std::sync::LazyLock::new(|| {
        regex_lite::Regex::new(
            r#"((?:--api-key|--hf-token|-hft|--connect-code)(?:\s+|=))(?:"(?:\\.|[^"\\])*"|'[^']*'|[^\s]+)"#,
        )
        .unwrap()
    });
    SECRET.replace_all(text, "${1}********").into_owned()
}

pub(crate) fn effective_api_key(config: &InstanceConfig) -> String {
    let inline = config.api_key.trim();
    if !inline.is_empty() {
        return inline
            .split(',')
            .map(str::trim)
            .find(|key| !key.is_empty())
            .unwrap_or_default()
            .to_string();
    }

    if config.api_key_file.trim().is_empty() {
        return String::new();
    }

    std::fs::read_to_string(config.api_key_file.trim())
        .ok()
        .and_then(|content| {
            content.lines().find_map(|line| {
                let key = line.trim().trim_start_matches('\u{feff}');
                if key.is_empty() || key.starts_with('#') {
                    None
                } else {
                    Some(key.to_string())
                }
            })
        })
        .unwrap_or_default()
}

pub(crate) fn effective_server_scheme(config: &InstanceConfig) -> &'static str {
    if !config.ssl_key_file.trim().is_empty() && !config.ssl_cert_file.trim().is_empty() {
        "https"
    } else {
        "http"
    }
}

fn validate_tls_configuration(config: &InstanceConfig) -> AppResult<()> {
    let has_key = !config.ssl_key_file.trim().is_empty();
    let has_cert = !config.ssl_cert_file.trim().is_empty();
    if has_key != has_cert {
        return Err(AppError::new(
            "TLS_KEY_CERT_PAIR_REQUIRED",
            "TLS 私钥和证书必须同时配置，不能只填写其中一个。",
            false,
        ));
    }
    Ok(())
}

pub(crate) fn telemetry_config_hash(config: &InstanceConfig) -> String {
    let mut hasher = DefaultHasher::new();
    serde_json::to_string(config)
        .unwrap_or_default()
        .hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

#[cfg(test)]
pub fn generate_command(config: &InstanceConfig, engine_path: &str) -> Vec<String> {
    prepare_launch(config.clone(), engine_path).2
}

fn uses_manual_command(config: &InstanceConfig) -> bool {
    config.launch_mode.eq_ignore_ascii_case("manual")
}

fn should_emit(config: &InstanceConfig, field: &str, legacy_condition: bool) -> bool {
    config
        .explicit_overrides
        .as_ref()
        .map_or(legacy_condition, |fields| {
            fields.iter().any(|candidate| candidate == field)
        })
}

fn should_emit_any(config: &InstanceConfig, fields: &[&str], legacy_condition: bool) -> bool {
    config
        .explicit_overrides
        .as_ref()
        .map_or(legacy_condition, |configured| {
            fields
                .iter()
                .any(|field| configured.iter().any(|candidate| candidate == field))
        })
}

fn append_basic_flags(config: &InstanceConfig, is_emb: bool, cmd: &mut Vec<String>) {
    // Basic.
    if should_emit(config, "alias", !config.alias.is_empty()) && !config.alias.is_empty() {
        cmd.extend_from_slice(&["-a".into(), config.alias.clone()]);
    }
    if !is_emb {
        if should_emit(config, "lora_path", !config.lora_path.is_empty())
            && !config.lora_path.is_empty()
        {
            cmd.extend_from_slice(&["--lora".into(), config.lora_path.clone()]);
        }
        if should_emit(
            config,
            "lora_init_without_apply",
            config.lora_init_without_apply,
        ) && config.lora_init_without_apply
        {
            cmd.push("--lora-init-without-apply".into());
        }
        if should_emit(config, "lora_scaled", !config.lora_scaled.is_empty())
            && !config.lora_scaled.is_empty()
        {
            cmd.extend_from_slice(&["--lora-scaled".into(), config.lora_scaled.clone()]);
        }
        let mmproj_mode = if !config.mmproj_mode.is_empty() {
            config.mmproj_mode.as_str()
        } else if config.no_mmproj {
            "off"
        } else if config.mmproj_auto {
            "on"
        } else {
            ""
        };
        let projector_sources_enabled = mmproj_mode != "off";
        let emit_mmproj_path = projector_sources_enabled
            && should_emit(config, "mmproj_path", !config.mmproj_path.is_empty())
            && !config.mmproj_path.is_empty();
        if emit_mmproj_path {
            cmd.extend_from_slice(&["--mmproj".into(), config.mmproj_path.clone()]);
        }
        let emit_mmproj_url = projector_sources_enabled
            && should_emit(config, "mmproj_url", !config.mmproj_url.is_empty())
            && !config.mmproj_url.is_empty();
        if emit_mmproj_url {
            cmd.extend_from_slice(&["--mmproj-url".into(), config.mmproj_url.clone()]);
        }
        let emit_mmproj_mode = should_emit_any(
            config,
            &["mmproj_mode", "mmproj_auto", "no_mmproj"],
            !mmproj_mode.is_empty(),
        );
        if emit_mmproj_mode {
            match mmproj_mode {
                "on" => cmd.push("--mmproj-auto".into()),
                "off" => cmd.push("--no-mmproj".into()),
                _ => {}
            }
        }
        let projector_active = projector_sources_enabled
            && (emit_mmproj_path || emit_mmproj_url || (emit_mmproj_mode && mmproj_mode == "on"));
        if projector_active && should_emit(config, "no_mmproj_offload", config.no_mmproj_offload) {
            cmd.push(
                if config.no_mmproj_offload {
                    "--no-mmproj-offload"
                } else {
                    "--mmproj-offload"
                }
                .into(),
            );
        }
        if should_emit(config, "chat_template", !config.chat_template.is_empty())
            && !config.chat_template.is_empty()
        {
            cmd.extend_from_slice(&["--chat-template".into(), config.chat_template.clone()]);
        }
        if should_emit(
            config,
            "chat_template_file",
            !config.chat_template_file.is_empty(),
        ) && !config.chat_template_file.is_empty()
        {
            cmd.extend_from_slice(&[
                "--chat-template-file".into(),
                config.chat_template_file.clone(),
            ]);
        }
        if should_emit(config, "skip_chat_parsing", config.skip_chat_parsing)
            && config.skip_chat_parsing
        {
            cmd.push("--skip-chat-parsing".into());
        }
        if should_emit(
            config,
            "reasoning_format",
            !config.reasoning_format.is_empty(),
        ) && !config.reasoning_format.is_empty()
        {
            cmd.extend_from_slice(&["--reasoning-format".into(), config.reasoning_format.clone()]);
        }
        if should_emit(config, "reasoning", !config.reasoning.is_empty())
            && !config.reasoning.is_empty()
        {
            cmd.extend_from_slice(&["--reasoning".into(), config.reasoning.clone()]);
        }
        if should_emit(
            config,
            "reasoning_preserve",
            !config.reasoning_preserve.is_empty(),
        ) {
            match config.reasoning_preserve.as_str() {
                "on" => cmd.push("--reasoning-preserve".into()),
                "off" => cmd.push("--no-reasoning-preserve".into()),
                _ => {}
            }
        }
        if should_emit(
            config,
            "reasoning_budget",
            !config.reasoning_budget.is_empty(),
        ) && !config.reasoning_budget.is_empty()
        {
            cmd.extend_from_slice(&["--reasoning-budget".into(), config.reasoning_budget.clone()]);
        }
        if should_emit(
            config,
            "reasoning_budget_message",
            !config.reasoning_budget_message.is_empty(),
        ) && !config.reasoning_budget_message.is_empty()
        {
            cmd.extend_from_slice(&[
                "--reasoning-budget-message".into(),
                config.reasoning_budget_message.clone(),
            ]);
        }
        if should_emit(
            config,
            "reasoning_effort",
            !config.reasoning_effort.is_empty(),
        ) && !config.reasoning_effort.is_empty()
        {
            let re = serde_json::json!({ "reasoning_effort": config.reasoning_effort }).to_string();
            cmd.extend_from_slice(&["--chat-template-kwargs".into(), re]);
        }
        if should_emit(config, "jinja", true) {
            cmd.push(if config.jinja {
                "--jinja".into()
            } else {
                "--no-jinja".into()
            });
        }
        if should_emit(config, "grammar_file", !config.grammar_file.is_empty())
            && !config.grammar_file.is_empty()
        {
            cmd.extend_from_slice(&["--grammar-file".into(), config.grammar_file.clone()]);
        }
        if should_emit(config, "grammar", !config.grammar.is_empty()) && !config.grammar.is_empty()
        {
            cmd.extend_from_slice(&["--grammar".into(), config.grammar.clone()]);
        }
    }
}

fn append_context_flags(config: &InstanceConfig, is_emb: bool, cmd: &mut Vec<String>) {
    // Performance and context.
    if !config.ctx_size_auto
        && should_emit_any(
            config,
            &["ctx_size", "ctx_size_auto"],
            !config.ctx_size_auto,
        )
    {
        cmd.extend_from_slice(&["-c".into(), config.ctx_size.to_string()]);
    }
    if !config.gpu_layers_auto
        && should_emit_any(
            config,
            &["gpu_layers", "gpu_layers_auto"],
            !config.gpu_layers_auto,
        )
    {
        cmd.extend_from_slice(&["-ngl".into(), config.gpu_layers.to_string()]);
    }
    if should_emit(config, "threads", config.threads > 0) && config.threads > 0 {
        cmd.extend_from_slice(&["-t".into(), config.threads.to_string()]);
    }
    if should_emit(config, "batch_size", config.batch_size > 0) && config.batch_size > 0 {
        cmd.extend_from_slice(&["-b".into(), config.batch_size.to_string()]);
    }
    if should_emit(config, "ubatch_size", config.ubatch_size > 0) && config.ubatch_size > 0 {
        cmd.extend_from_slice(&["-ub".into(), config.ubatch_size.to_string()]);
    }
    if should_emit(
        config,
        "parallel",
        config.parallel > 0 || config.parallel == -1,
    ) && (config.parallel > 0 || config.parallel == -1)
    {
        cmd.extend_from_slice(&["-np".into(), config.parallel.to_string()]);
    }
    if should_emit(config, "cont_batching", true) {
        cmd.push(if config.cont_batching {
            "-cb".into()
        } else {
            "--no-cont-batching".into()
        });
    }
    if !is_emb && should_emit(config, "cache_prompt", true) {
        cmd.push(if config.cache_prompt {
            "--cache-prompt".into()
        } else {
            "--no-cache-prompt".into()
        });
    }
    if should_emit(config, "threads_batch", config.threads_batch > 0) && config.threads_batch > 0 {
        cmd.extend_from_slice(&["--threads-batch".into(), config.threads_batch.to_string()]);
    }
    if should_emit(config, "threads_http", config.threads_http >= 0) && config.threads_http >= 0 {
        cmd.extend_from_slice(&["--threads-http".into(), config.threads_http.to_string()]);
    }
    if !is_emb {
        if should_emit(config, "keep", true) {
            cmd.extend_from_slice(&["--keep".into(), config.keep.to_string()]);
        }
        if should_emit(config, "cache_reuse", true) {
            cmd.extend_from_slice(&["--cache-reuse".into(), config.cache_reuse.to_string()]);
        }
        if should_emit(config, "cache_ram", true) {
            cmd.extend_from_slice(&["-cram".into(), config.cache_ram.to_string()]);
        }
    }
    if should_emit(config, "warmup", true) {
        cmd.push(if config.warmup {
            "--warmup".into()
        } else {
            "--no-warmup".into()
        });
    }
    if !is_emb {
        if should_emit(config, "ctx_checkpoints", true) {
            cmd.extend_from_slice(&["-ctxcp".into(), config.ctx_checkpoints.to_string()]);
        }
        if should_emit(config, "checkpoint_min_step", true) {
            cmd.extend_from_slice(&["-cms".into(), config.checkpoint_min_step.to_string()]);
        }
        if should_emit(config, "swa_full", config.swa_full) && config.swa_full {
            cmd.push("--swa-full".into());
        }
    }
}

fn append_rope_flags(config: &InstanceConfig, cmd: &mut Vec<String>) {
    // RoPE / YaRN.
    if should_emit(config, "rope_scaling", !config.rope_scaling.is_empty())
        && !config.rope_scaling.is_empty()
    {
        cmd.extend_from_slice(&["--rope-scaling".into(), config.rope_scaling.clone()]);
    }
    if should_emit(config, "rope_scale", config.rope_scale > 0.0) {
        cmd.extend_from_slice(&["--rope-scale".into(), config.rope_scale.to_string()]);
    }
    if should_emit(config, "rope_freq_base", config.rope_freq_base > 0.0) {
        cmd.extend_from_slice(&["--rope-freq-base".into(), config.rope_freq_base.to_string()]);
    }
    if should_emit(config, "rope_freq_scale", config.rope_freq_scale > 0.0) {
        cmd.extend_from_slice(&[
            "--rope-freq-scale".into(),
            config.rope_freq_scale.to_string(),
        ]);
    }
    if should_emit(config, "yarn_ext_factor", config.yarn_ext_factor >= 0.0)
        && config.yarn_ext_factor >= 0.0
    {
        cmd.extend_from_slice(&[
            "--yarn-ext-factor".into(),
            config.yarn_ext_factor.to_string(),
        ]);
    }
    if should_emit(config, "yarn_attn_factor", config.yarn_attn_factor != -1.0) {
        cmd.extend_from_slice(&[
            "--yarn-attn-factor".into(),
            config.yarn_attn_factor.to_string(),
        ]);
    }
    if should_emit(config, "yarn_beta_slow", config.yarn_beta_slow > 0.0) {
        cmd.extend_from_slice(&["--yarn-beta-slow".into(), config.yarn_beta_slow.to_string()]);
    }
    if should_emit(config, "yarn_beta_fast", config.yarn_beta_fast != -1.0) {
        cmd.extend_from_slice(&["--yarn-beta-fast".into(), config.yarn_beta_fast.to_string()]);
    }
    if should_emit(config, "yarn_orig_ctx", config.yarn_orig_ctx > 0) {
        cmd.extend_from_slice(&["--yarn-orig-ctx".into(), config.yarn_orig_ctx.to_string()]);
    }
}

fn append_flash_attention_flags(config: &InstanceConfig, cmd: &mut Vec<String>) {
    // Flash Attention.
    let fa = config.flash_attn.as_str();
    if should_emit(config, "flash_attn", fa != "auto" && !fa.is_empty()) && !fa.is_empty() {
        cmd.extend_from_slice(&["-fa".into(), fa.to_string()]);
    }
}

fn append_memory_flags(config: &InstanceConfig, cmd: &mut Vec<String>) {
    // Memory and loading.
    if should_emit(config, "moe_cpu_layers", config.moe_cpu_layers > 0) && config.moe_cpu_layers > 0
    {
        cmd.extend_from_slice(&["--n-cpu-moe".into(), config.moe_cpu_layers.to_string()]);
    }
    if should_emit(config, "cpu_moe", config.cpu_moe) && config.cpu_moe {
        cmd.push("--cpu-moe".into());
    }
    if should_emit(config, "moe_cache_mib", config.moe_cache_mib > 0) {
        cmd.extend_from_slice(&["--moe-cache-mib".into(), config.moe_cache_mib.to_string()]);
    }
    let load_mode = config.load_mode.trim().to_ascii_lowercase();
    if should_emit(config, "load_mode", !load_mode.is_empty())
        && matches!(
            load_mode.as_str(),
            "auto" | "none" | "mmap" | "mlock" | "mmap+mlock" | "dio"
        )
    {
        cmd.extend_from_slice(&["--load-mode".into(), load_mode]);
    }
    let lazy_mode = config.lazy_mode.trim().to_ascii_lowercase();
    if should_emit(config, "lazy_mode", !lazy_mode.is_empty())
        && matches!(lazy_mode.as_str(), "auto" | "on" | "off")
    {
        cmd.extend_from_slice(&["--lazy-mode".into(), lazy_mode]);
    }
    if should_emit(config, "no_repack", config.no_repack) {
        cmd.push(
            if config.no_repack {
                "--no-repack"
            } else {
                "--repack"
            }
            .into(),
        );
    }
    let numa_mode = if config.numa_mode.is_empty() && config.numa {
        "distribute"
    } else {
        config.numa_mode.as_str()
    };
    if should_emit_any(config, &["numa_mode", "numa"], !numa_mode.is_empty())
        && !numa_mode.is_empty()
    {
        cmd.extend_from_slice(&["--numa".into(), numa_mode.into()]);
    }
    if should_emit(config, "check_tensors", config.check_tensors) && config.check_tensors {
        cmd.push("--check-tensors".into());
    }
    if should_emit(config, "perf", config.perf) {
        cmd.push(if config.perf { "--perf" } else { "--no-perf" }.into());
    }
    let fit_mode = if config.fit_mode.is_empty() && config.fit {
        "on"
    } else {
        config.fit_mode.as_str()
    };
    if should_emit_any(
        config,
        &["fit_mode", "fit"],
        matches!(fit_mode, "on" | "off"),
    ) && matches!(fit_mode, "on" | "off")
    {
        cmd.extend_from_slice(&["--fit".into(), fit_mode.into()]);
    }
    // Inherited --fit follows the engine (currently on); explicit child values
    // must still reach the engine without pinning its parent mode.
    if fit_mode != "off" {
        if should_emit(config, "fit_target", !config.fit_target.is_empty())
            && !config.fit_target.is_empty()
        {
            cmd.extend_from_slice(&["-fitt".into(), config.fit_target.clone()]);
        }
        if should_emit(
            config,
            "fit_ctx",
            fit_mode == "on" || config.fit_ctx != 4096,
        ) {
            cmd.extend_from_slice(&["-fitc".into(), config.fit_ctx.to_string()]);
        }
    }
}

fn append_kv_cache_flags(config: &InstanceConfig, is_emb: bool, cmd: &mut Vec<String>) {
    // KV cache.
    if should_emit(config, "cache_type_k", !config.cache_type_k.is_empty())
        && !config.cache_type_k.is_empty()
    {
        cmd.extend_from_slice(&["-ctk".into(), config.cache_type_k.clone()]);
    }
    if should_emit(config, "cache_type_v", !config.cache_type_v.is_empty())
        && !config.cache_type_v.is_empty()
    {
        cmd.extend_from_slice(&["-ctv".into(), config.cache_type_v.clone()]);
    }
    if !is_emb {
        if should_emit(
            config,
            "cache_type_draft_k",
            !config.cache_type_draft_k.is_empty(),
        ) && !config.cache_type_draft_k.is_empty()
        {
            cmd.extend_from_slice(&["-ctkd".into(), config.cache_type_draft_k.clone()]);
        }
        if should_emit(
            config,
            "cache_type_draft_v",
            !config.cache_type_draft_v.is_empty(),
        ) && !config.cache_type_draft_v.is_empty()
        {
            cmd.extend_from_slice(&["-ctvd".into(), config.cache_type_draft_v.clone()]);
        }
    }
    let kv_unified_mode = if config.kv_unified_mode.is_empty() && config.kv_unified {
        "on"
    } else {
        config.kv_unified_mode.as_str()
    };
    if should_emit_any(
        config,
        &["kv_unified_mode", "kv_unified"],
        !kv_unified_mode.is_empty(),
    ) {
        match kv_unified_mode {
            "on" => cmd.push("--kv-unified".into()),
            "off" => cmd.push("--no-kv-unified".into()),
            _ => {}
        }
    }
    if should_emit(config, "no_kv_offload", config.no_kv_offload) {
        cmd.push(
            if config.no_kv_offload {
                "--no-kv-offload"
            } else {
                "--kv-offload"
            }
            .into(),
        );
    }
    if should_emit(config, "cache_idle_slots", true) {
        cmd.push(if config.cache_idle_slots {
            "--cache-idle-slots".into()
        } else {
            "--no-cache-idle-slots".into()
        });
    }
}

fn append_device_flags(config: &InstanceConfig, cmd: &mut Vec<String>) {
    // GPU and device.
    if should_emit(config, "device", !config.device.is_empty()) && !config.device.is_empty() {
        cmd.extend_from_slice(&["-dev".into(), config.device.clone()]);
    }
    if should_emit(config, "split_mode", !config.split_mode.is_empty())
        && !config.split_mode.is_empty()
    {
        cmd.extend_from_slice(&["-sm".into(), config.split_mode.clone()]);
    }
    if should_emit(config, "tensor_split", !config.tensor_split.is_empty())
        && !config.tensor_split.is_empty()
    {
        cmd.extend_from_slice(&["-ts".into(), config.tensor_split.clone()]);
    }
    if should_emit(config, "main_gpu", config.main_gpu > 0) {
        cmd.extend_from_slice(&["-mg".into(), config.main_gpu.to_string()]);
    }
    if should_emit(config, "override_kv", !config.override_kv.is_empty())
        && !config.override_kv.is_empty()
    {
        cmd.extend_from_slice(&["--override-kv".into(), config.override_kv.clone()]);
    }
}

fn append_speculative_flags(config: &InstanceConfig, is_emb: bool, cmd: &mut Vec<String>) {
    // Speculative decoding.
    let spec_type = crate::speculative::normalize_speculative_types(&config.spec_type);
    let spec_active = !is_emb
        && !spec_type.is_empty()
        && spec_type != "none"
        && should_emit(config, "spec_type", true);
    if spec_active {
        if crate::speculative::uses_draft_context(&spec_type) {
            if should_emit(
                config,
                "spec_draft_n_ubatch",
                config.spec_draft_n_ubatch > 0,
            ) {
                cmd.extend_from_slice(&[
                    "--spec-draft-n-ubatch".into(),
                    config.spec_draft_n_ubatch.to_string(),
                ]);
            }
            if should_emit(
                config,
                "spec_draft_sampling",
                !config.spec_draft_sampling.is_empty(),
            ) && !config.spec_draft_sampling.is_empty()
                && crate::speculative::uses_draft_sampling(&spec_type)
            {
                cmd.extend_from_slice(&[
                    "--spec-draft-sampling".into(),
                    config.spec_draft_sampling.clone(),
                ]);
            }
        }
        if should_emit(
            config,
            "draft_model_path",
            !config.draft_model_path.is_empty(),
        ) && !config.draft_model_path.is_empty()
        {
            cmd.extend_from_slice(&["-md".into(), config.draft_model_path.clone()]);
        }
        if should_emit(config, "draft_gpu_layers", true) {
            cmd.extend_from_slice(&["-ngld".into(), config.draft_gpu_layers.to_string()]);
        }
        if should_emit(config, "draft_tokens", true) {
            cmd.extend_from_slice(&["--spec-draft-n-max".into(), config.draft_tokens.to_string()]);
        }
        if should_emit(config, "spec_draft_n_min", true) {
            cmd.extend_from_slice(&[
                "--spec-draft-n-min".into(),
                config.spec_draft_n_min.to_string(),
            ]);
        }
        cmd.extend_from_slice(&["--spec-type".into(), spec_type]);
        if should_emit(config, "spec_draft_p_min", true) {
            cmd.extend_from_slice(&[
                "--spec-draft-p-min".into(),
                config.spec_draft_p_min.to_string(),
            ]);
        }
        if should_emit(config, "spec_draft_p_split", true) {
            cmd.extend_from_slice(&[
                "--spec-draft-p-split".into(),
                config.spec_draft_p_split.to_string(),
            ]);
        }
        if should_emit(
            config,
            "spec_draft_device",
            !config.spec_draft_device.is_empty(),
        ) && !config.spec_draft_device.is_empty()
        {
            cmd.extend_from_slice(&[
                "--spec-draft-device".into(),
                config.spec_draft_device.clone(),
            ]);
        }
        if should_emit(
            config,
            "lookup_cache_static",
            !config.lookup_cache_static.is_empty(),
        ) && !config.lookup_cache_static.is_empty()
        {
            cmd.extend_from_slice(&["-lcs".into(), config.lookup_cache_static.clone()]);
        }
        if should_emit(
            config,
            "lookup_cache_dynamic",
            !config.lookup_cache_dynamic.is_empty(),
        ) && !config.lookup_cache_dynamic.is_empty()
        {
            cmd.extend_from_slice(&["-lcd".into(), config.lookup_cache_dynamic.clone()]);
        }
        if should_emit(config, "spec_default", config.spec_default) && config.spec_default {
            cmd.push("--spec-default".into());
        }
        if should_emit(
            config,
            "spec_draft_backend_sampling",
            !config.spec_draft_backend_sampling,
        ) {
            cmd.push(
                if config.spec_draft_backend_sampling {
                    "--spec-draft-backend-sampling"
                } else {
                    "--no-spec-draft-backend-sampling"
                }
                .into(),
            );
        }
        if should_emit(config, "spec_draft_threads", config.spec_draft_threads > 0)
            && config.spec_draft_threads > 0
        {
            cmd.extend_from_slice(&["-td".into(), config.spec_draft_threads.to_string()]);
        }
        if should_emit(
            config,
            "spec_draft_threads_batch",
            config.spec_draft_threads_batch > 0,
        ) && config.spec_draft_threads_batch > 0
        {
            cmd.extend_from_slice(&["-tbd".into(), config.spec_draft_threads_batch.to_string()]);
        }
    }
}

fn append_network_flags(config: &InstanceConfig, is_emb: bool, cmd: &mut Vec<String>) {
    // Network.
    cmd.extend_from_slice(&[
        "--host".into(),
        config.host.clone(),
        "--port".into(),
        config.port.to_string(),
    ]);
    if !config.api_key.is_empty() {
        cmd.extend_from_slice(&["--api-key".into(), config.api_key.clone()]);
    }
    if !config.api_key_file.is_empty() {
        cmd.extend_from_slice(&["--api-key-file".into(), config.api_key_file.clone()]);
    }
    if !config.ssl_key_file.is_empty() {
        cmd.extend_from_slice(&["--ssl-key-file".into(), config.ssl_key_file.clone()]);
    }
    if !config.ssl_cert_file.is_empty() {
        cmd.extend_from_slice(&["--ssl-cert-file".into(), config.ssl_cert_file.clone()]);
    }
    let emit_ui = should_emit(config, "no_ui", config.no_ui);
    if emit_ui {
        cmd.push(if config.no_ui { "--no-ui" } else { "--ui" }.into());
    }
    if should_emit(config, "offline", config.offline) && config.offline {
        cmd.push("--offline".into());
    }
    if should_emit(config, "path_prefix", !config.path_prefix.is_empty())
        && !config.path_prefix.is_empty()
    {
        cmd.extend_from_slice(&["--path".into(), config.path_prefix.clone()]);
    }
    if should_emit(config, "api_prefix", !config.api_prefix.is_empty())
        && !config.api_prefix.is_empty()
    {
        cmd.extend_from_slice(&["--api-prefix".into(), config.api_prefix.clone()]);
    }
    if should_emit(config, "cors_origins", !config.cors_origins.is_empty())
        && !config.cors_origins.is_empty()
    {
        cmd.extend_from_slice(&["--cors-origins".into(), config.cors_origins.clone()]);
    }
    if should_emit(config, "cors_methods", !config.cors_methods.is_empty())
        && !config.cors_methods.is_empty()
    {
        cmd.extend_from_slice(&["--cors-methods".into(), config.cors_methods.clone()]);
    }
    if should_emit(config, "cors_headers", !config.cors_headers.is_empty())
        && !config.cors_headers.is_empty()
    {
        cmd.extend_from_slice(&["--cors-headers".into(), config.cors_headers.clone()]);
    }
    if should_emit(
        config,
        "cors_credentials",
        !config.cors_credentials.is_empty(),
    ) {
        match config.cors_credentials.as_str() {
            "on" => cmd.push("--cors-credentials".into()),
            "off" => cmd.push("--no-cors-credentials".into()),
            _ => {}
        }
    }
    if !is_emb {
        if should_emit(config, "ui_config_file", !config.ui_config_file.is_empty())
            && !config.ui_config_file.is_empty()
        {
            cmd.extend_from_slice(&["--ui-config-file".into(), config.ui_config_file.clone()]);
        }
        if should_emit(config, "ui_config", !config.ui_config.is_empty())
            && !config.ui_config.is_empty()
        {
            cmd.extend_from_slice(&["--ui-config".into(), config.ui_config.clone()]);
        }
        if !(emit_ui && config.no_ui) && config.ui_agent && should_emit(config, "ui_agent", true) {
            cmd.push("--ui-agent".into());
        }
        if should_emit(config, "ui_mcp_proxy", config.ui_mcp_proxy) && config.ui_mcp_proxy {
            cmd.push("--ui-mcp-proxy".into());
        }
        if should_emit(config, "agent", config.agent) && config.agent {
            cmd.push("--agent".into());
        }
        if should_emit(config, "tools_runtime", !config.tools_runtime.is_empty())
            && !config.tools_runtime.is_empty()
        {
            cmd.extend_from_slice(&["--tools-runtime".into(), config.tools_runtime.clone()]);
        }
        if should_emit(
            config,
            "mcp_servers_config",
            !config.mcp_servers_config.is_empty(),
        ) && !config.mcp_servers_config.is_empty()
        {
            cmd.extend_from_slice(&[
                "--mcp-servers-config".into(),
                config.mcp_servers_config.clone(),
            ]);
        }
        if should_emit(
            config,
            "mcp_servers_json",
            !config.mcp_servers_json.is_empty(),
        ) && !config.mcp_servers_json.is_empty()
        {
            cmd.extend_from_slice(&["--mcp-servers-json".into(), config.mcp_servers_json.clone()]);
        }
    }
}

fn append_workload_flags(config: &InstanceConfig, cmd: &mut Vec<String>) {
    // Embedding / generation.
    if config.embedding {
        cmd.push("--embedding".into());
        if !config.pooling.is_empty() {
            cmd.extend_from_slice(&["--pooling".into(), config.pooling.clone()]);
        }
        if should_emit(config, "embd_normalize", true) {
            cmd.extend_from_slice(&["--embd-normalize".into(), config.embd_normalize.to_string()]);
        }
        if config.reranking {
            cmd.push("--reranking".into());
        }
    } else {
        if should_emit(config, "n_predict", config.n_predict != -1) {
            cmd.extend_from_slice(&["-n".into(), config.n_predict.to_string()]);
        }
        if should_emit(config, "ignore_eos", config.ignore_eos) && config.ignore_eos {
            cmd.push("--ignore-eos".into());
        }
        if should_emit(config, "json_schema", !config.json_schema.is_empty())
            && !config.json_schema.is_empty()
        {
            cmd.extend_from_slice(&["--json-schema".into(), config.json_schema.clone()]);
        }
        if should_emit(
            config,
            "json_schema_file",
            !config.json_schema_file.is_empty(),
        ) && !config.json_schema_file.is_empty()
        {
            cmd.extend_from_slice(&["-jf".into(), config.json_schema_file.clone()]);
        }
        if should_emit(config, "temp", (config.temp - 0.8).abs() > f32::EPSILON) {
            cmd.extend_from_slice(&["--temp".into(), config.temp.to_string()]);
        }
        if should_emit(config, "top_k", config.top_k != 40) {
            cmd.extend_from_slice(&["--top-k".into(), config.top_k.to_string()]);
        }
        if should_emit(config, "top_p", (config.top_p - 0.95).abs() > f32::EPSILON) {
            cmd.extend_from_slice(&["--top-p".into(), config.top_p.to_string()]);
        }
        if should_emit(
            config,
            "repeat_penalty",
            (config.repeat_penalty - 1.0).abs() > f32::EPSILON,
        ) {
            cmd.extend_from_slice(&["--repeat-penalty".into(), config.repeat_penalty.to_string()]);
        }
        if should_emit(config, "seed", config.seed != -1) {
            cmd.extend_from_slice(&["--seed".into(), config.seed.to_string()]);
        }
        if should_emit(config, "min_p", (config.min_p - 0.05).abs() > f32::EPSILON) {
            cmd.extend_from_slice(&["--min-p".into(), config.min_p.to_string()]);
        }
        if should_emit(
            config,
            "presence_penalty",
            config.presence_penalty.abs() > f32::EPSILON,
        ) {
            cmd.extend_from_slice(&[
                "--presence-penalty".into(),
                config.presence_penalty.to_string(),
            ]);
        }
        if should_emit(
            config,
            "frequency_penalty",
            config.frequency_penalty.abs() > f32::EPSILON,
        ) {
            cmd.extend_from_slice(&[
                "--frequency-penalty".into(),
                config.frequency_penalty.to_string(),
            ]);
        }
        if should_emit(config, "repeat_last_n", config.repeat_last_n != 64) {
            cmd.extend_from_slice(&["--repeat-last-n".into(), config.repeat_last_n.to_string()]);
        }
        if should_emit(config, "reverse_prompt", !config.reverse_prompt.is_empty())
            && !config.reverse_prompt.is_empty()
        {
            cmd.extend_from_slice(&["-r".into(), config.reverse_prompt.clone()]);
        }
        if should_emit(config, "special", config.special) && config.special {
            cmd.push("-sp".into());
        }
        if should_emit(config, "spm_infill", config.spm_infill) && config.spm_infill {
            cmd.push("--spm-infill".into());
        }
        if should_emit(config, "backend_sampling", config.backend_sampling)
            && config.backend_sampling
        {
            cmd.push("-bs".into());
        }

        // Advanced sampling
        if should_emit(config, "mirostat", config.mirostat > 0) && config.mirostat > 0 {
            cmd.extend_from_slice(&["--mirostat".into(), config.mirostat.to_string()]);
            if should_emit(config, "mirostat_lr", true) {
                cmd.extend_from_slice(&["--mirostat-lr".into(), config.mirostat_lr.to_string()]);
            }
            if should_emit(config, "mirostat_ent", true) {
                cmd.extend_from_slice(&["--mirostat-ent".into(), config.mirostat_ent.to_string()]);
            }
        }
        if should_emit(config, "xtc_probability", config.xtc_probability > 0.0)
            && config.xtc_probability > 0.0
        {
            cmd.extend_from_slice(&[
                "--xtc-probability".into(),
                config.xtc_probability.to_string(),
            ]);
            if should_emit(config, "xtc_threshold", true) {
                cmd.extend_from_slice(&[
                    "--xtc-threshold".into(),
                    config.xtc_threshold.to_string(),
                ]);
            }
        }
        if should_emit(config, "dynatemp_range", config.dynatemp_range > 0.0)
            && config.dynatemp_range > 0.0
        {
            cmd.extend_from_slice(&["--dynatemp-range".into(), config.dynatemp_range.to_string()]);
            if should_emit(config, "dynatemp_exp", true) {
                cmd.extend_from_slice(&["--dynatemp-exp".into(), config.dynatemp_exp.to_string()]);
            }
        }
        if should_emit(
            config,
            "typical_p",
            (config.typical_p - 1.0).abs() > f32::EPSILON,
        ) {
            cmd.extend_from_slice(&["--typical-p".into(), config.typical_p.to_string()]);
        }
        if should_emit(config, "dry_multiplier", config.dry_multiplier > 0.0)
            && config.dry_multiplier > 0.0
        {
            cmd.extend_from_slice(&["--dry-multiplier".into(), config.dry_multiplier.to_string()]);
            if should_emit(config, "dry_base", true) {
                cmd.extend_from_slice(&["--dry-base".into(), config.dry_base.to_string()]);
            }
            if should_emit(config, "dry_allowed_length", true) {
                cmd.extend_from_slice(&[
                    "--dry-allowed-length".into(),
                    config.dry_allowed_length.to_string(),
                ]);
            }
            if should_emit(config, "dry_penalty_last_n", true) {
                cmd.extend_from_slice(&[
                    "--dry-penalty-last-n".into(),
                    config.dry_penalty_last_n.to_string(),
                ]);
            }
        }
        if config.dry_multiplier > 0.0
            && should_emit(
                config,
                "dry_sequence_breaker",
                !config.dry_sequence_breaker.is_empty(),
            )
            && !config.dry_sequence_breaker.is_empty()
        {
            cmd.extend_from_slice(&[
                "--dry-sequence-breaker".into(),
                config.dry_sequence_breaker.clone(),
            ]);
        }
        if should_emit(config, "adaptive_target", config.adaptive_target >= 0.0)
            && config.adaptive_target >= 0.0
        {
            cmd.extend_from_slice(&[
                "--adaptive-target".into(),
                config.adaptive_target.to_string(),
            ]);
            if should_emit(config, "adaptive_decay", true) {
                cmd.extend_from_slice(&[
                    "--adaptive-decay".into(),
                    config.adaptive_decay.to_string(),
                ]);
            }
        }
        if should_emit(config, "top_n_sigma", config.top_n_sigma >= 0.0)
            && config.top_n_sigma >= 0.0
        {
            cmd.extend_from_slice(&["--top-n-sigma".into(), config.top_n_sigma.to_string()]);
        }
        if should_emit(config, "logit_bias", !config.logit_bias.is_empty())
            && !config.logit_bias.is_empty()
        {
            cmd.extend_from_slice(&["-l".into(), config.logit_bias.clone()]);
        }
        if should_emit(config, "samplers", !config.samplers.is_empty())
            && !config.samplers.is_empty()
        {
            cmd.extend_from_slice(&["--samplers".into(), config.samplers.clone()]);
        }
        if should_emit(config, "sampler_seq", !config.sampler_seq.is_empty())
            && !config.sampler_seq.is_empty()
        {
            cmd.extend_from_slice(&["--sampler-seq".into(), config.sampler_seq.clone()]);
        }
    }
}

fn append_server_flags(config: &InstanceConfig, is_emb: bool, cmd: &mut Vec<String>) {
    // Server features.
    if should_emit(config, "timeout", config.timeout > 0) && config.timeout > 0 {
        cmd.extend_from_slice(&["-to".into(), config.timeout.to_string()]);
    }
    if should_emit(config, "sleep_idle", config.sleep_idle >= 0) && config.sleep_idle >= 0 {
        cmd.extend_from_slice(&["--sleep-idle-seconds".into(), config.sleep_idle.to_string()]);
    }
    if !is_emb && should_emit(config, "context_shift", true) {
        cmd.push(if config.context_shift {
            "--context-shift".into()
        } else {
            "--no-context-shift".into()
        });
    }
    if should_emit(config, "verbose", config.verbose) && config.verbose {
        cmd.push("-v".into());
    }
    if config.metrics {
        cmd.push("--metrics".into());
    }
    if config.props {
        cmd.push("--props".into());
    }
    cmd.push(if config.slots_enabled {
        "--slots".into()
    } else {
        "--no-slots".into()
    });
    if !is_emb {
        if should_emit(config, "slot_save_path", !config.slot_save_path.is_empty())
            && !config.slot_save_path.is_empty()
        {
            cmd.extend_from_slice(&["--slot-save-path".into(), config.slot_save_path.clone()]);
        }
        if should_emit(
            config,
            "log_prompts_dir",
            !config.log_prompts_dir.is_empty(),
        ) && !config.log_prompts_dir.is_empty()
        {
            cmd.extend_from_slice(&["--log-prompts-dir".into(), config.log_prompts_dir.clone()]);
        }
        if should_emit(config, "slot_prompt_similarity", true) {
            cmd.extend_from_slice(&["-sps".into(), config.slot_prompt_similarity.to_string()]);
        }
        if should_emit(config, "prefill_assistant", true) {
            cmd.push(if config.prefill_assistant {
                "--prefill-assistant".into()
            } else {
                "--no-prefill-assistant".into()
            });
        }
    }
}

fn append_extended_server_flags(config: &InstanceConfig, is_emb: bool, cmd: &mut Vec<String>) {
    // New server features aligned with llama.cpp master.
    if should_emit(config, "rpc_servers", !config.rpc_servers.is_empty())
        && !config.rpc_servers.is_empty()
    {
        cmd.extend_from_slice(&["--rpc".into(), config.rpc_servers.clone()]);
    }
    if should_emit(config, "sse_ping_interval", config.sse_ping_interval != 30) {
        cmd.extend_from_slice(&[
            "--sse-ping-interval".into(),
            config.sse_ping_interval.to_string(),
        ]);
    }
    if should_emit(config, "reuse_port", config.reuse_port) && config.reuse_port {
        cmd.push("--reuse-port".into());
    }

    if !is_emb {
        // Multi-model and media.
        if should_emit(config, "models_dir", !config.models_dir.is_empty())
            && !config.models_dir.is_empty()
        {
            cmd.extend_from_slice(&["--models-dir".into(), config.models_dir.clone()]);
        }
        if should_emit(config, "models_preset", !config.models_preset.is_empty())
            && !config.models_preset.is_empty()
        {
            cmd.extend_from_slice(&["--models-preset".into(), config.models_preset.clone()]);
        }
        if should_emit(config, "models_max", true) {
            cmd.extend_from_slice(&["--models-max".into(), config.models_max.to_string()]);
        }
        if should_emit(config, "models_autoload", true) {
            cmd.push(if config.models_autoload {
                "--models-autoload".into()
            } else {
                "--no-models-autoload".into()
            });
        }
        if should_emit(config, "image_min_tokens", config.image_min_tokens > 0) {
            cmd.extend_from_slice(&[
                "--image-min-tokens".into(),
                config.image_min_tokens.to_string(),
            ]);
        }
        if should_emit(config, "image_max_tokens", config.image_max_tokens > 0) {
            cmd.extend_from_slice(&[
                "--image-max-tokens".into(),
                config.image_max_tokens.to_string(),
            ]);
        }
        if should_emit(
            config,
            "mtmd_batch_max_tokens",
            config.mtmd_batch_max_tokens != 1024,
        ) {
            cmd.extend_from_slice(&[
                "--mtmd-batch-max-tokens".into(),
                config.mtmd_batch_max_tokens.to_string(),
            ]);
        }
        if should_emit(config, "tags", !config.tags.is_empty()) && !config.tags.is_empty() {
            cmd.extend_from_slice(&["--tags".into(), config.tags.clone()]);
        }
        if should_emit(config, "media_path", !config.media_path.is_empty())
            && !config.media_path.is_empty()
        {
            cmd.extend_from_slice(&["--media-path".into(), config.media_path.clone()]);
        }
        if should_emit(config, "tools", !config.tools.is_empty()) && !config.tools.is_empty() {
            cmd.extend_from_slice(&["--tools".into(), config.tools.clone()]);
        }
    }

    if !is_emb {
        if let Ok(extra) = crate::engine_options::arguments(config) {
            cmd.extend(extra);
        }
    }

    // User-defined arguments are the final managed-mode escape hatch for every workload.
    if should_emit(config, "custom_args", !config.custom_args.is_empty()) {
        for arg in &config.custom_args {
            if !arg.is_empty() {
                cmd.extend(split_args(arg));
            }
        }
    }
}

pub(crate) fn generate_normalized_command(config: &InstanceConfig, engine_path: &str) -> Vec<String> {
    let exe = if engine_path.is_empty() {
        "llama-server".to_string()
    } else {
        engine_path.to_string()
    };
    let mut cmd = vec![exe, "-m".into(), config.model_path.clone()];
    for path in &config.model_extra_files {
        cmd.extend(["--ple".into(), crate::model_attachments::csv_field(path)]);
    }
    let is_emb = config.embedding;

    append_basic_flags(config, is_emb, &mut cmd);
    append_context_flags(config, is_emb, &mut cmd);
    append_rope_flags(config, &mut cmd);
    append_flash_attention_flags(config, &mut cmd);
    append_memory_flags(config, &mut cmd);
    append_kv_cache_flags(config, is_emb, &mut cmd);
    append_device_flags(config, &mut cmd);
    append_speculative_flags(config, is_emb, &mut cmd);
    append_network_flags(config, is_emb, &mut cmd);
    append_workload_flags(config, &mut cmd);
    append_server_flags(config, is_emb, &mut cmd);
    append_extended_server_flags(config, is_emb, &mut cmd);

    cmd
}

fn canonical_override_key(key: &str) -> &str {
    match key {
        "gpu_layers_auto" => "gpu_layers",
        "ctx_size_auto" => "ctx_size",
        "mmproj_auto" | "no_mmproj" => "mmproj_mode",
        "numa" => "numa_mode",
        "fit" => "fit_mode",
        "kv_unified" => "kv_unified_mode",
        "mlock" | "no_mmap" | "direct_io" => "load_mode",
        _ => key,
    }
}

fn engine_build_from_capabilities(capabilities: &EngineCapabilities) -> Option<u32> {
    if capabilities.version_status != "detected" {
        return None;
    }
    let detail = capabilities.version_probe_detail.as_deref()?;
    let lowercase = detail.to_ascii_lowercase();
    let payload = lowercase
        .split_once("version:")
        .or_else(|| lowercase.split_once("llama-server version"))?
        .1
        .trim_start()
        .trim_start_matches('b');
    let digits = payload
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>();
    (digits.len() >= 4).then(|| digits.parse().ok()).flatten()
}

fn adapt_load_mode_for_capabilities(
    command: &[String],
    capabilities: Option<&EngineCapabilities>,
) -> Vec<String> {
    let Some(capabilities) = capabilities else {
        return command.to_vec();
    };
    let native_flag = capabilities
        .supported_flags
        .iter()
        .find(|flag| matches!(flag.as_str(), "--load-mode" | "-lm"))
        .map(String::as_str);
    if let Some(native_flag) = native_flag {
        let legacy_auto =
            engine_build_from_capabilities(capabilities).is_some_and(|build| build < 10423);
        let mut adapted = Vec::with_capacity(command.len());
        let mut index = 0;
        while index < command.len() {
            if command[index] == "--load-mode" {
                adapted.push(native_flag.to_string());
                if let Some(mode) = command.get(index + 1) {
                    adapted.push(if legacy_auto && mode == "auto" {
                        "mmap".to_string()
                    } else {
                        mode.clone()
                    });
                    index += 2;
                    continue;
                }
                index += 1;
                continue;
            }
            adapted.push(command[index].clone());
            index += 1;
        }
        return adapted;
    }

    let supported = capabilities
        .supported_flags
        .iter()
        .map(String::as_str)
        .collect::<std::collections::HashSet<_>>();
    let mut adapted = Vec::with_capacity(command.len());
    let mut index = 0;
    while index < command.len() {
        if command[index] == "--load-mode" {
            let Some(mode) = command.get(index + 1) else {
                adapted.push(command[index].clone());
                index += 1;
                continue;
            };
            if mode == "mmap+mlock" && supported.contains("--mmap") && supported.contains("--mlock")
            {
                adapted.push("--mmap".to_string());
                adapted.push("--mlock".to_string());
                index += 2;
                continue;
            }
            let legacy = match mode.as_str() {
                "auto" => "--mmap",
                "none" => "--no-mmap",
                "mmap" => "--mmap",
                "mlock" => "--mlock",
                "dio" => "--direct-io",
                _ => "",
            };
            if !legacy.is_empty() && supported.contains(legacy) {
                adapted.push(legacy.to_string());
            } else {
                adapted.push(command[index].clone());
                adapted.push(mode.clone());
            }
            index += 2;
            continue;
        }
        adapted.push(command[index].clone());
        index += 1;
    }
    adapted
}

fn adapt_reasoning_effort_for_capabilities(
    command: &[String],
    capabilities: Option<&EngineCapabilities>,
) -> Vec<String> {
    let supports_native = capabilities.is_some_and(|value| {
        value
            .supported_flags
            .iter()
            .any(|flag| flag == "--reasoning-effort")
    });
    if !supports_native {
        return command.to_vec();
    }

    let mut adapted = Vec::with_capacity(command.len());
    let mut index = 0;
    while index < command.len() {
        if command[index] == "--chat-template-kwargs" {
            if let Some(payload) = command.get(index + 1) {
                let effort = serde_json::from_str::<serde_json::Value>(payload)
                    .ok()
                    .and_then(|value| {
                        let object = value.as_object()?;
                        (object.len() == 1)
                            .then(|| object.get("reasoning_effort")?.as_str().map(str::to_string))
                            .flatten()
                    });
                if let Some(effort) = effort {
                    adapted.push("--reasoning-effort".to_string());
                    adapted.push(effort);
                    index += 2;
                    continue;
                }
            }
        }
        adapted.push(command[index].clone());
        index += 1;
    }
    adapted
}

fn adapt_lazy_mode_for_capabilities(
    command: &[String],
    capabilities: Option<&EngineCapabilities>,
) -> Vec<String> {
    let Some(capabilities) = capabilities else {
        return command.to_vec();
    };
    let supported = capabilities
        .supported_flags
        .iter()
        .map(String::as_str)
        .collect::<std::collections::HashSet<_>>();
    let native_flag = [
        "--lazy-mode",
        LAZY_MODE_SHORT_FLAG,
        LEGACY_TENSOR_READ_LAZY_FLAG,
    ]
    .into_iter()
    .find(|flag| supported.contains(flag));
    let Some(native_flag) = native_flag else {
        return command.to_vec();
    };

    let mut adapted = Vec::with_capacity(command.len());
    let mut index = 0;
    while index < command.len() {
        if command[index] == "--lazy-mode" {
            adapted.push(native_flag.to_string());
            if let Some(mode) = command.get(index + 1) {
                adapted.push(mode.clone());
                index += 2;
                continue;
            }
        } else {
            adapted.push(command[index].clone());
        }
        index += 1;
    }
    adapted
}

fn adapt_managed_arguments_for_capabilities(
    command: &[String],
    capabilities: Option<&EngineCapabilities>,
) -> Vec<String> {
    let adapted = adapt_load_mode_for_capabilities(command, capabilities);
    let mut adapted = adapt_lazy_mode_for_capabilities(&adapted, capabilities);
    if capabilities.is_some_and(|caps| !caps.supported_flags.iter().any(|f| f == "--ple")
        && caps.supported_flags.iter().any(|f| f == "--shard")) {
        for arg in &mut adapted {
            if arg == "--ple" { *arg = "--shard".into(); }
        }
    }
    if capabilities.is_some_and(|c| c.ui_agent_ignored) { super::engine_capabilities::omit_ui_agent(&mut adapted); }
    adapt_reasoning_effort_for_capabilities(&adapted, capabilities)
}

fn command_for_engine_capabilities(
    command: &[String],
    capabilities: Option<&EngineCapabilities>,
) -> Vec<String> {
    let adapted = adapt_managed_arguments_for_capabilities(command, capabilities);
    command_for_capabilities(&adapted, capabilities)
}

fn emitted_override_keys(
    config: &InstanceConfig,
    engine_path: &str,
    capabilities: Option<&EngineCapabilities>,
    projected_command: &[String],
) -> Vec<String> {
    let Some(overrides) = config.explicit_overrides.as_ref() else {
        return Vec::new();
    };
    let mut seen = std::collections::HashSet::new();
    overrides
        .iter()
        .map(|key| canonical_override_key(key).to_string())
        .filter(|key| seen.insert(key.clone()))
        .filter(|key| {
            let mut reduced = config.clone();
            reduced.explicit_overrides = Some(
                overrides
                    .iter()
                    .filter(|candidate| canonical_override_key(candidate) != key.as_str())
                    .cloned()
                    .collect(),
            );
            let reduced_command = generate_normalized_command(&reduced, engine_path);
            command_for_engine_capabilities(&reduced_command, capabilities) != projected_command
        })
        .collect()
}

fn prepare_launch(
    mut config: InstanceConfig,
    engine_path: &str,
) -> (InstanceConfig, ModelWorkload, Vec<String>) {
    migrate_legacy_load_mode(&mut config);
    ensure_managed_public_model_alias(&mut config);
    let normalized = normalize_for_launch(config);
    let workload = normalized.workload;
    let config = normalized.into_config();
    let command = generate_normalized_command(&config, engine_path);
    (config, workload, command)
}

fn manual_option_value(arguments: &[String], names: &[&str]) -> AppResult<Option<String>> {
    let mut value = None;
    let mut index = 0;
    while index < arguments.len() {
        let argument = &arguments[index];
        if names.iter().any(|name| argument == name) {
            let Some(next) = arguments.get(index + 1) else {
                return Err(AppError::new(
                    "MANUAL_COMMAND_VALUE_MISSING",
                    format!("手动命令中的参数 {argument} 缺少取值。"),
                    false,
                ));
            };
            value = Some(next.clone());
            index += 2;
            continue;
        }
        for name in names {
            if let Some(inline) = argument.strip_prefix(&format!("{name}=")) {
                value = Some(inline.to_string());
            }
        }
        index += 1;
    }
    Ok(value)
}

fn same_executable(left: &str, right: &str) -> bool {
    let left_path = normalized_engine_path(left);
    let right_path = normalized_engine_path(right);
    if paths_equal(&left_path, &right_path) {
        return true;
    }
    left_path
        .file_name()
        .and_then(|value| value.to_str())
        .zip(right_path.file_name().and_then(|value| value.to_str()))
        .map(|(left, right)| left.eq_ignore_ascii_case(right))
        .unwrap_or(false)
}

fn prepare_manual_launch(
    mut config: InstanceConfig,
    engine_path: &str,
) -> AppResult<(InstanceConfig, ModelWorkload, Vec<String>)> {
    let mut arguments = split_args_checked(config.manual_command.trim())
        .map_err(|message| AppError::new("MANUAL_COMMAND_PARSE_FAILED", message, false))?;
    if arguments.is_empty() {
        return Err(AppError::new(
            "MANUAL_COMMAND_EMPTY",
            "手动启动命令不能为空。",
            false,
        ));
    }

    if !arguments[0].starts_with('-') {
        let supplied_executable = arguments.remove(0);
        if !same_executable(&supplied_executable, engine_path) {
            return Err(AppError::new(
                "MANUAL_COMMAND_ENGINE_MISMATCH",
                "手动命令中的可执行文件与当前选中的引擎不一致。请删除命令开头的可执行文件，或改为当前引擎。",
                false,
            ));
        }
    }
    if arguments.is_empty() {
        return Err(AppError::new(
            "MANUAL_COMMAND_ARGUMENTS_EMPTY",
            "手动命令至少需要一个 llama-server 参数。",
            false,
        ));
    }

    config.host =
        manual_option_value(&arguments, &["--host"])?.unwrap_or_else(|| "127.0.0.1".to_string());
    if config.host.trim().is_empty() {
        return Err(AppError::new(
            "MANUAL_COMMAND_HOST_INVALID",
            "手动命令中的监听地址不能为空。",
            false,
        ));
    }
    // Pin an omitted port to the instance setting: upstream changed its default
    // from 8080 to 9931 in v0.7.0. Monitoring and argv must use the same port.
    let supplied_port = manual_option_value(&arguments, &["--port"])?;
    let port = supplied_port
        .clone()
        .unwrap_or_else(|| config.port.to_string());
    config.port = port.parse::<u16>().map_err(|_| {
        AppError::new(
            "MANUAL_COMMAND_PORT_INVALID",
            format!("手动命令中的端口 {port} 无效，必须为 1 到 65535。"),
            false,
        )
    })?;
    if config.port == 0 {
        return Err(AppError::new(
            "MANUAL_COMMAND_PORT_INVALID",
            "手动命令中的端口必须为 1 到 65535。",
            false,
        ));
    }
    if supplied_port.is_none() {
        arguments.extend(["--port".into(), config.port.to_string()]);
    }
    if let Some(model_path) = manual_option_value(&arguments, &["-m", "--model"])? {
        config.model_path = model_path;
    }
    if let Some(alias) = manual_option_value(&arguments, &["-a", "--alias"])? {
        config.alias = alias;
    }
    config.api_key = manual_option_value(&arguments, &["--api-key"])?.unwrap_or_default();
    config.api_key_file = manual_option_value(&arguments, &["--api-key-file"])?.unwrap_or_default();
    config.ssl_key_file = manual_option_value(&arguments, &["--ssl-key-file"])?.unwrap_or_default();
    config.ssl_cert_file =
        manual_option_value(&arguments, &["--ssl-cert-file"])?.unwrap_or_default();
    config.path_prefix = manual_option_value(&arguments, &["--path"])?.unwrap_or_default();
    config.api_prefix = manual_option_value(&arguments, &["--api-prefix"])?.unwrap_or_default();

    let reranking = arguments.iter().any(|argument| argument == "--reranking");
    let embedding = reranking || arguments.iter().any(|argument| argument == "--embedding");
    config.embedding = embedding;
    config.reranking = reranking;
    let workload = if reranking {
        ModelWorkload::Reranker
    } else if embedding {
        ModelWorkload::Embedding
    } else {
        ModelWorkload::Inference
    };

    let executable = if engine_path.trim().is_empty() {
        "llama-server".to_string()
    } else {
        engine_path.to_string()
    };
    let mut command = Vec::with_capacity(arguments.len() + 1);
    command.push(executable);
    command.extend(arguments);
    Ok((config, workload, command))
}

fn prepare_launch_checked(
    config: InstanceConfig,
    engine_path: &str,
) -> AppResult<(InstanceConfig, ModelWorkload, Vec<String>)> {
    if crate::qwenox::enabled(&config) {
        let (config,cmd)=crate::qwenox::prepare(config,engine_path)?;
        return Ok((config,ModelWorkload::Inference,cmd))
    }
    if crate::fastflowlm::is_flm(&config) {
        if !cfg!(windows) || !config.engine_options.is_empty() || config.hip_no_pinned || !config.model_extra_files.is_empty() || !config.api_prefix.is_empty() {
            return Err(AppError::new("FLM_INCOMPATIBLE","Windows FLM managed instances require native FLM settings.", false));
        }
        return crate::fastflowlm::prepare(config, engine_path);
    }
    if !uses_manual_command(&config) {
        crate::engine_options::arguments(&config)?;
    }
    if crate::gufo::is_gufo(&config) {
        if !config.model_extra_files.is_empty() || config.hip_no_pinned {
            return Err(AppError::new("LLAMA_ENGINE_REQUIRED", "附加 GGUF 和 HIP 兼容开关需要 llama.cpp 引擎。", false));
        }
        let workload = if config.reranking { ModelWorkload::Reranker } else if config.embedding {
            ModelWorkload::Embedding
        } else { ModelWorkload::Inference };
        return crate::gufo::prepare(config, engine_path).map(|(config, command)| (config, workload, command));
    }
    if uses_manual_command(&config) {
        prepare_manual_launch(config, engine_path)
    } else {
        validate_managed_custom_argument_security(&config)?;
        let prepared = prepare_launch(config, engine_path);
        validate_cache_and_draft_parameters(&prepared.0, &prepared.2)?;
        Ok(prepared)
    }
}

fn validate_cache_and_draft_parameters(
    config: &InstanceConfig,
    command: &[String],
) -> AppResult<()> {
    for (flag, value) in [
        ("--moe-cache-mib", config.moe_cache_mib),
        ("--spec-draft-n-ubatch", config.spec_draft_n_ubatch),
    ] {
        if command.iter().any(|arg| arg == flag) && value > i32::MAX as u32 {
            return Err(AppError::new(
                "INVALID_PARAMETER_VALUE",
                format!("{flag} must be between 0 and {}", i32::MAX),
                false,
            ));
        }
    }
    if command.iter().any(|arg| arg == "--spec-draft-sampling")
        && !matches!(
            config.spec_draft_sampling.as_str(),
            "" | "greedy" | "probabilistic"
        )
    {
        return Err(AppError::new(
            "INVALID_PARAMETER_VALUE",
            "spec_draft_sampling must be greedy or probabilistic",
            false,
        ));
    }
    Ok(())
}

const SECURITY_SENSITIVE_CUSTOM_FLAGS: &[&str] = &[
    // Attachments are authorized and fingerprinted only through model_extra_files.
    "--ple",
    "--shard",
    "--allow-unauthenticated-tools",
    "--media-allow-private-urls",
    "--ui-mcp-proxy-allow-private-urls",
    "--connect",
    "--connect-code",
    "--service-sock",
    "--host",
    "--port",
    "--api-key",
    "--api-key-file",
    "--ssl-key-file",
    "--ssl-cert-file",
    "--path",
    "--api-prefix",
    "--cors-origins",
    "--cors-methods",
    "--cors-headers",
    "--cors-credentials",
    "--no-cors-credentials",
];

fn validate_managed_custom_argument_security(config: &InstanceConfig) -> AppResult<()> {
    for row in &config.custom_args {
        let arguments = split_args_checked(row.trim()).map_err(|message| {
            AppError::new(
                "INVALID_CUSTOM_ARGUMENTS",
                format!("用户自定义参数无法解析：{message}"),
                false,
            )
        })?;
        for argument in arguments {
            let flag = argument
                .split_once('=')
                .map_or(argument.as_str(), |(flag, _)| flag);
            if SECURITY_SENSITIVE_CUSTOM_FLAGS.contains(&flag) {
                return Err(AppError::new(
                    "CUSTOM_ARGUMENT_SECURITY_FLAG_RESERVED",
                    format!(
                        "托管启动模式不允许在用户自定义参数中覆盖安全相关参数 {flag}。请使用对应的配置项；如需完全控制命令，请改用手动命令模式。"
                    ),
                    false,
                ));
            }
        }
    }
    Ok(())
}

pub(crate) fn validate_effective_launch_security(
    config: &InstanceConfig,
    command: &[String],
) -> AppResult<()> {
    if crate::qwenox::enabled(config) {
        return crate::qwenox::validate_spec(config,command,&config.id).map_err(Into::into)
    }
    crate::model_attachments::validate_command(config, command)
        .map_err(|message| AppError::new("MODEL_ATTACHMENT_INVALID", message, false))?;
    let mut effective = config.clone();
    if let Some(host) = manual_option_value(command, &["--host"])? {
        effective.host = host;
    }
    if let Some(port) = manual_option_value(command, &["--port"])? {
        effective.port = port.parse::<u16>().map_err(|_| {
            AppError::new(
                "INVALID_EFFECTIVE_SERVER_PORT",
                "最终启动命令中的端口必须为 1 到 65535。",
                false,
            )
        })?;
        if effective.port == 0 {
            return Err(AppError::new(
                "INVALID_EFFECTIVE_SERVER_PORT",
                "最终启动命令中的端口必须为 1 到 65535。",
                false,
            ));
        }
    }
    effective.api_key = manual_option_value(command, &["--api-key"])?.unwrap_or_default();
    effective.api_key_file = manual_option_value(command, &["--api-key-file"])?.unwrap_or_default();
    effective.ssl_key_file = manual_option_value(command, &["--ssl-key-file"])?.unwrap_or_default();
    effective.ssl_cert_file =
        manual_option_value(command, &["--ssl-cert-file"])?.unwrap_or_default();
    validate_tls_configuration(&effective)?;
    validate_public_bind_auth(&effective)
}

enum EngineCapabilityResolution {
    Available(Box<EngineCapabilities>),
    Missing,
    Stale,
}

fn normalized_engine_path(path: &str) -> std::path::PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| std::path::PathBuf::from(path))
}

pub(crate) fn validate_instance_id(instance_id: &str) -> AppResult<()> {
    let instance_id = instance_id.trim();
    if instance_id.is_empty()
        || instance_id.len() > 128
        || !instance_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err(AppError::new(
            "INVALID_INSTANCE_ID",
            "实例 ID 只能包含字母、数字、连字符和下划线，且长度不能超过 128 个字符。",
            false,
        ));
    }
    Ok(())
}

#[tauri::command]
pub async fn delete_instance_log(
    instance_id: String,
    state: tauri::State<'_, AppState>,
) -> AppResult<u64> {
    validate_instance_id(&instance_id)?;
    if state.running.lock().unwrap().contains_key(&instance_id)
        || state.starting.lock().unwrap().contains(&instance_id)
    {
        return Err(AppError::new(
            "INSTANCE_LOG_ACTIVE",
            "Stop the instance before deleting its persisted log.",
            true,
        ));
    }
    let config_dir = state.config_dir.lock().unwrap().clone();
    crate::artifact_maintenance::remove_instance_log(&config_dir, &instance_id)
        .map_err(|error| AppError::new("INSTANCE_LOG_CLEANUP_FAILED", error, true))
}

fn is_loopback_bind_host(host: &str) -> bool {
    let trimmed = host.trim();
    let host = trimmed
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(trimmed);
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

pub(crate) fn validate_public_bind_auth(config: &InstanceConfig) -> AppResult<()> {
    if !is_loopback_bind_host(&config.host) && effective_api_key(config).is_empty() {
        return Err(AppError::new(
            "PUBLIC_SERVER_REQUIRES_API_KEY",
            "llama-server 监听非本机地址时必须配置 --api-key 或 --api-key-file。",
            false,
        ));
    }
    Ok(())
}

async fn trusted_engine_capabilities(
    state: &AppState,
    config: &InstanceConfig,
    engine_exe: &str,
    allow_preview_cache: bool,
) -> EngineCapabilityResolution {
    let requested_path = normalized_engine_path(engine_exe);
    let (engine_id, stored_executable, capabilities) = {
        let engines = state.engines.lock().unwrap();
        let Some(engine) = engines.iter().find(|engine| {
            paths_equal(
                std::path::Path::new(&engine.id),
                std::path::Path::new(&config.engine_id),
            )
        }) else {
            return EngineCapabilityResolution::Missing;
        };
        if config.engine_kind != engine.kind {
            return EngineCapabilityResolution::Missing;
        }
        if !paths_equal(&normalized_engine_path(&engine.exe), &requested_path) {
            return EngineCapabilityResolution::Stale;
        }
        if engine.capabilities.executable_fingerprint.is_empty() {
            return EngineCapabilityResolution::Missing;
        }
        (
            engine.id.clone(),
            engine.exe.clone(),
            engine.capabilities.clone(),
        )
    };
    let cache_key = format!(
        "{}|{}",
        path_identity_key(std::path::Path::new(engine_exe)),
        capabilities.executable_fingerprint
    );
    let cached_match = allow_preview_cache
        && ENGINE_PREVIEW_MATCH_CACHE
            .lock()
            .unwrap()
            .get(&cache_key)
            .is_some_and(|checked_at| checked_at.elapsed() <= ENGINE_PREVIEW_MATCH_CACHE_TTL);
    let matches = if cached_match {
        true
    } else {
        let executable = engine_exe.to_string();
        let capabilities_for_check = capabilities.clone();
        let matches = tokio::task::spawn_blocking(move || {
            capabilities_match_executable(&executable, &capabilities_for_check)
        })
        .await
        .unwrap_or(false);
        if allow_preview_cache && matches {
            let mut cache = ENGINE_PREVIEW_MATCH_CACHE.lock().unwrap();
            if cache.len() >= MAX_ENGINE_PREVIEW_MATCH_CACHE_ENTRIES {
                if let Some(oldest) = cache
                    .iter()
                    .min_by_key(|(_, checked_at)| **checked_at)
                    .map(|(key, _)| key.clone())
                {
                    cache.remove(&oldest);
                }
            }
            cache.insert(cache_key, std::time::Instant::now());
        }
        matches
    };
    if matches {
        return EngineCapabilityResolution::Available(Box::new(capabilities));
    }

    let invalidated = {
        let mut engines = state.engines.lock().unwrap();
        let Some(engine) = engines.iter_mut().find(|engine| {
            engine.id == engine_id
                && engine.exe == stored_executable
                && engine.capabilities.executable_fingerprint == capabilities.executable_fingerprint
        }) else {
            return EngineCapabilityResolution::Stale;
        };
        engine.version.clear();
        engine.capabilities = EngineCapabilities {
            error: Some("engine executable changed; compatibility probe required".to_string()),
            ..EngineCapabilities::default()
        };
        engine.clone()
    };
    let _ = tokio::task::spawn_blocking(move || {
        crate::commands::model_inventory::update_engine_probe(&invalidated)
    })
    .await;
    EngineCapabilityResolution::Stale
}

fn bind_launch_engine(
    state: &AppState,
    config: &mut InstanceConfig,
    expected_executable: Option<&str>,
) -> AppResult<(String, String)> {
    let (id, directory, executable, backend) = crate::engine_selection::with_instance_engine(
        state, config.engine_kind, &config.engine_id,
        |engine| (engine.id.clone(), engine.dir.clone(), engine.exe.clone(), engine.backend.clone()),
    )?;
    if let Some(expected) = expected_executable {
        if !paths_equal(&normalized_engine_path(expected), &normalized_engine_path(&executable)) {
            return Err(AppError::new("CONFIGURED_ENGINE_MISMATCH",
                "请求启动的引擎与实例配置引用的引擎不一致。", false));
        }
    }
    let root = crate::security::require_authorized_engine_root(std::path::Path::new(&directory))
        .map_err(|message| AppError::new("CONFIGURED_ENGINE_UNAUTHORIZED", message, false))?;
    crate::security::require_path_within_root(std::path::Path::new(&executable), &root)
        .map_err(|message| AppError::new("CONFIGURED_ENGINE_UNAUTHORIZED", message, false))?;
    config.engine_id = id;
    Ok((executable, backend))
}

fn stale_engine_error() -> AppError {
    AppError::new(
        "ENGINE_CAPABILITIES_STALE",
        "llama-server 引擎文件已发生变化，必须重新探测版本与参数能力后才能继续。",
        true,
    )
}

fn validate_custom_argument_capabilities(
    config: &InstanceConfig,
    capabilities: Option<&EngineCapabilities>,
) -> AppResult<()> {
    if config.custom_args.is_empty() || capabilities.is_some_and(|value| value.status == "detected")
    {
        return Ok(());
    }
    Err(AppError::new(
        "ENGINE_CUSTOM_ARGUMENTS_REQUIRE_FULL_CAPABILITY_PROBE",
        "用户自定义参数不会被静默过滤。请先完成引擎参数能力探测；旧引擎请改用手动命令模式。",
        false,
    ))
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GeneratedServerCommand {
    #[serde(skip_serializing_if = "Option::is_none")]
    unavailable_model: Option<String>,
    command: Vec<String>,
    unsupported_flags: Vec<String>,
    emitted_override_keys: Vec<String>,
}

fn reserve_start_slot(
    running: &std::collections::HashMap<String, RunningInstance>,
    starting: &mut std::collections::HashSet<String>,
    instance_id: &str,
) -> Result<(), String> {
    if running.contains_key(instance_id) || !starting.insert(instance_id.to_string()) {
        return Err("Instance is already running or starting".to_string());
    }
    Ok(())
}

struct StartReservation<'a> {
    instance_id: String,
    starting: &'a Mutex<std::collections::HashSet<String>>,
}

impl Drop for StartReservation<'_> {
    fn drop(&mut self) {
        self.starting.lock().unwrap().remove(&self.instance_id);
    }
}

fn reserve_instance_start<'a>(
    state: &'a AppState,
    instance_id: &str,
) -> Result<StartReservation<'a>, String> {
    let running = state.running.lock().unwrap();
    let mut starting = state.starting.lock().unwrap();
    reserve_start_slot(&running, &mut starting, instance_id)?;
    Ok(StartReservation {
        instance_id: instance_id.to_string(),
        starting: &state.starting,
    })
}

#[derive(Debug, Clone)]
struct CheckpointLaunchPlan {
    eligibility: CheckpointEligibility,
    fingerprint: Option<CheckpointFingerprint>,
    scratch_path: Option<std::path::PathBuf>,
}

impl CheckpointLaunchPlan {
    fn ineligible(reason_code: CheckpointReasonCode) -> Self {
        Self {
            eligibility: CheckpointEligibility::ineligible(reason_code),
            fingerprint: None,
            scratch_path: None,
        }
    }
}

async fn assess_checkpoint_eligibility(
    state: &AppState,
    config: &InstanceConfig,
    workload: ModelWorkload,
    engine_capabilities: Option<&EngineCapabilities>,
    final_fingerprint: Option<&CheckpointFingerprint>,
    engine_exe: &str,
) -> CheckpointEligibility {
    if config.engine_kind != crate::gufo::EngineKind::LlamaCpp { return CheckpointEligibility::ineligible(CheckpointReasonCode::EngineCapabilityMissing); }
    let (model_architecture, main_model_artifacts_complete, model_has_swa) = {
        let models = state.models.lock().unwrap();
        models
            .iter()
            .find(|model| {
                paths_equal(
                    std::path::Path::new(&model.path),
                    std::path::Path::new(&config.model_path),
                )
            })
            .map(|model| {
                (
                    model.architecture.clone(),
                    if config.model_extra_files.is_empty() {
                        crate::model_artifacts::resolve_model_artifacts(std::path::Path::new(&model.path)).is_ok()
                    } else {
                        crate::model_attachments::resolve(std::path::Path::new(&model.path), &config.model_extra_files).is_ok()
                    },
                    model.capabilities.has_swa,
                )
            })
            .unwrap_or((None, false, None))
    };
    let draft_model_artifacts_complete = config.draft_model_path.trim().is_empty()
        || crate::model_artifacts::resolve_model_artifacts(std::path::Path::new(
            &config.draft_model_path,
        ))
        .is_ok();
    let model_artifacts_complete = main_model_artifacts_complete && draft_model_artifacts_complete;
    if config.kv_checkpoint.unverified() {
        let flags = engine_capabilities.map(|caps| {
            EngineCheckpointCapabilities::from_supported_flags(&caps.supported_flags)
        }).unwrap_or_default();
        return evaluate_checkpoint_eligibility(CheckpointEligibilityContext {
            config,
            workload,
            managed_local_engine: true,
            engine_capabilities: flags,
            engine_speculative_types: engine_capabilities.map_or(&[], |caps| caps.speculative_types.as_slice()),
            model_architecture: model_architecture.as_deref(),
            model_artifacts_complete,
            model_has_swa,
        });
    }
    let model_identities = if let Some(fingerprint) = final_fingerprint {
        Some((fingerprint.model_sha256.clone(), fingerprint.draft_model_sha256.clone().unwrap_or_default()))
    } else if engine_capabilities.is_some_and(|caps| {
        crate::commands::engine_capabilities::needs_checkpoint_model_identity(config, caps)
    }) {
        let store = state.checkpoint_coordinator.store().clone();
        let extras = config.model_extra_files.clone();
        let model = std::path::PathBuf::from(&config.model_path);
        let draft = (!config.draft_model_path.trim().is_empty())
            .then(|| std::path::PathBuf::from(&config.draft_model_path));
        tokio::task::spawn_blocking(move || {
            Some((
                store.effective_model_sha256(&model, &extras).ok()?,
                match draft { None => String::new(), Some(path) => store.model_artifact_sha256(&path).ok()? },
            ))
        })
        .await
        .ok()
        .flatten()
    } else {
        None
    };
    let model_digests = model_identities
        .as_ref()
        .map(|(model, draft)| (model.as_str(), draft.as_str()));
    let reviewed_swa = engine_capabilities.is_some_and(|caps| {
        crate::commands::engine_capabilities::reviewed_windowed_swa(config, caps, model_digests)
    });
    let reviewed_multi = engine_capabilities.is_some_and(|caps| {
        crate::commands::engine_capabilities::reviewed_multi_slot(config, caps, model_digests)
    });
    let engine_checkpoint_capabilities = engine_capabilities
        .map(|capabilities| {
            EngineCheckpointCapabilities::from_supported_flags(&capabilities.supported_flags)
                .with_context_checkpoint_persistence(crate::commands::engine_capabilities::reviewed_context_checkpoint_persistence(capabilities))
                .with_reviewed_swa_checkpoint_reuse(reviewed_swa)
                .with_reviewed_multi_slot(reviewed_multi)
        })
        .unwrap_or_default();
    let checkpoint_types = engine_capabilities
        .map(|caps| {
            crate::commands::engine_capabilities::checkpoint_types_with_models(
                config,
                caps,
                model_digests,
            )
        })
        .unwrap_or_default();
    let mut reviewed = evaluate_checkpoint_eligibility(CheckpointEligibilityContext {
        config,
        workload,
        managed_local_engine: true,
        engine_capabilities: engine_checkpoint_capabilities,
        engine_speculative_types: &checkpoint_types,
        model_architecture: model_architecture.as_deref(),
        model_artifacts_complete,
        model_has_swa,
    });
    if reviewed.eligible && !config.model_extra_files.is_empty() {
        reviewed = CheckpointEligibility::ineligible(CheckpointReasonCode::LocalValidationRequired);
    }
    reviewed.qualification = Some(
        if reviewed.eligible {
            "reviewed"
        } else {
            "unsupported"
        }
        .into(),
    );
    let is_rocm = state
        .engines
        .lock()
        .unwrap()
        .iter()
        .find(|engine| {
            paths_equal(
                std::path::Path::new(&engine.exe),
                std::path::Path::new(engine_exe),
            )
        })
        .is_some_and(|engine| {
            engine.backend.eq_ignore_ascii_case("ROCm")
                || engine.backend.eq_ignore_ascii_case("HIP")
        });
    let Some(caps) = engine_capabilities
        .filter(|caps| is_rocm && crate::checkpoint_qualification::candidate(config, caps)
            && crate::commands::engine_capabilities::allows_local_checkpoint_validation(config, caps, model_digests))
    else {
        return reviewed;
    };
    // Unknown ROCm bundles require the complete external kernel/data layout;
    // an executable hash plus a successful help probe is not a runtime identity.
    if caps.persistence_profile.is_none()
        && crate::model_artifacts::resolve_engine_auxiliary_artifacts(std::path::Path::new(
            engine_exe,
        ))
        .is_none()
    {
        if reviewed.eligible {
            return reviewed;
        }
        let mut incomplete =
            CheckpointEligibility::ineligible(CheckpointReasonCode::FingerprintUnavailable);
        incomplete.qualification = Some("unsupported".into());
        return incomplete;
    }
    let mut local = evaluate_checkpoint_eligibility(CheckpointEligibilityContext {
        config,
        workload,
        managed_local_engine: true,
        engine_capabilities: engine_checkpoint_capabilities
            .with_context_checkpoint_persistence(caps.context_checkpoint_persistence)
            .with_reviewed_swa_checkpoint_reuse(true)
            .with_reviewed_multi_slot(true)
            .with_scoped_qwen35moe_candidate(crate::commands::engine_capabilities::scoped_embedded_mtp_candidate(config, caps, model_digests)),
        engine_speculative_types: &caps.speculative_types,
        model_architecture: model_architecture.as_deref(),
        model_artifacts_complete,
        model_has_swa,
    });
    if !local.eligible {
        local.qualification = Some("unsupported".into());
        return if reviewed.eligible { reviewed } else { local };
    }
    reviewed.can_validate = true;
    if reviewed.eligible {
        return reviewed;
    }
    let fingerprint = if config.kv_checkpoint.allow_local_validation {
        match final_fingerprint {
            Some(fingerprint) => Some(fingerprint.clone()),
            None => checkpoint_admission_fingerprint(state, config, engine_exe)
                .await
                .ok(),
        }
    } else {
        None
    };
    let qualified = if let Some(fingerprint) = fingerprint {
        let store = state.checkpoint_coordinator.store().clone();
        let slots = config.parallel as u32;
        tokio::task::spawn_blocking(move || {
            crate::checkpoint_qualification::qualified(&store, &fingerprint, slots)
        })
        .await
        .unwrap_or(false)
    } else {
        false
    };
    if qualified {
        local.qualification = Some("local_validated".into());
        local.can_validate = true;
        local
    } else {
        let mut required =
            CheckpointEligibility::ineligible(CheckpointReasonCode::LocalValidationRequired);
        required.qualification = Some("needs_validation".into());
        required.can_validate = true;
        required.slot_count = config.parallel as u32;
        required
    }
}

async fn checkpoint_admission_fingerprint(
    state: &AppState,
    config: &InstanceConfig,
    engine_exe: &str,
) -> Result<CheckpointFingerprint, String> {
    let (version, backend) = state
        .engines
        .lock()
        .unwrap()
        .iter()
        .find(|engine| {
            paths_equal(
                std::path::Path::new(&engine.exe),
                std::path::Path::new(engine_exe),
            )
        })
        .map(|engine| (engine.version.clone(), engine.backend.clone()))
        .ok_or("selected engine is not registered")?;
    let store = state.checkpoint_coordinator.store().clone();
    let config = config.clone();
    let engine = engine_exe.to_string();
    tokio::task::spawn_blocking(move || {
        store
            .build_fingerprint(
                &config,
                std::path::Path::new(&config.model_path),
                std::path::Path::new(&engine),
                &version,
                &backend,
            )
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn validate_checkpoint_locally(
    config: InstanceConfig,
    engine_exe: String,
    validation_id: String,
    state: tauri::State<'_, AppState>,
) -> AppResult<serde_json::Value> {
    if !config.kv_checkpoint.allow_local_validation {
        return Err(AppError::new(
            "LOCAL_VALIDATION_DISABLED",
            "Enable local checkpoint validation first",
            false,
        ));
    }
    if validation_id.len() > 80 || validation_id.is_empty() {
        return Err(AppError::new(
            "INVALID_VALIDATION_ID",
            "A bounded validation identifier is required",
            false,
        ));
    }
    let lease = crate::checkpoint_qualification::reserve(&validation_id)
        .map_err(|error| AppError::new("CHECKPOINT_VALIDATION_BUSY", error, true))?;
    let (config, _, _) = prepare_launch_checked(config, &engine_exe)?;
    let eligibility =
        get_checkpoint_eligibility(config.clone(), engine_exe.clone(), state.clone()).await?;
    if !eligibility.can_validate {
        return Err(AppError::new(
            "CHECKPOINT_VALIDATION_UNSUPPORTED",
            format!("Unsupported configuration: {:?}", eligibility.reasons),
            false,
        ));
    }
    let fingerprint = checkpoint_admission_fingerprint(state.inner(), &config, &engine_exe)
        .await
        .map_err(|error| AppError::new("CHECKPOINT_FINGERPRINT", error, false))?;
    let store = state.checkpoint_coordinator.store().clone();
    let require_checkpoints = state
        .models
        .lock()
        .unwrap()
        .iter()
        .find(|model| {
            paths_equal(
                std::path::Path::new(&model.path),
                std::path::Path::new(&config.model_path),
            )
        })
        .is_some_and(|model| {
            matches!(model.architecture.as_deref(), Some("qwen35" | "qwen35moe"))
                || (model.capabilities.has_swa == Some(true) && !config.swa_full)
        });
    let receipt = tokio::task::spawn_blocking(move || {
        crate::checkpoint_qualification::run(
            store,
            config,
            engine_exe,
            fingerprint,
            require_checkpoints,
            lease,
        )
    })
    .await
    .map_err(|error| AppError::new("CHECKPOINT_VALIDATION_FAILED", error.to_string(), false))?
    .map_err(|error| {
        AppError::new(
            if error == "checkpoint validation cancelled" {
                "CANCELLED"
            } else {
                "CHECKPOINT_VALIDATION_FAILED"
            },
            error,
            false,
        )
    })?;
    serde_json::to_value(receipt)
        .map_err(|error| AppError::new("CHECKPOINT_VALIDATION_FAILED", error.to_string(), false))
}

#[tauri::command]
pub fn cancel_checkpoint_validation(validation_id: String) -> AppResult<()> {
    if crate::checkpoint_qualification::cancel(&validation_id) {
        Ok(())
    } else {
        Err(AppError::new("VALIDATION_NOT_RUNNING", "This validation is preparing or has already finished; query its status before retrying cancellation", true))
    }
}

async fn prepare_checkpoint_launch_plan(
    state: &AppState,
    instance_id: &str,
    config: &InstanceConfig,
    workload: ModelWorkload,
    engine_exe: &str,
    engine_backend: &str,
    engine_capabilities: Option<&EngineCapabilities>,
) -> CheckpointLaunchPlan {
    let eligibility = assess_checkpoint_eligibility(state, config, workload, engine_capabilities, None, engine_exe).await;
    if !eligibility.eligible {
        return CheckpointLaunchPlan {
            eligibility,
            fingerprint: None,
            scratch_path: None,
        };
    }

    let (engine_version, stored_backend) = {
        let engines = state.engines.lock().unwrap();
        engines
            .iter()
            .find(|engine| {
                paths_equal(
                    std::path::Path::new(&engine.exe),
                    std::path::Path::new(engine_exe),
                )
            })
            .map(|engine| (engine.version.clone(), engine.backend.clone()))
            .unwrap_or_default()
    };
    let backend = if engine_backend.trim().is_empty() {
        stored_backend
    } else {
        engine_backend.to_string()
    };
    let store = state.checkpoint_coordinator.store().clone();
    let fingerprint_config = config.clone();
    let model_path = std::path::PathBuf::from(&config.model_path);
    let engine_path = std::path::PathBuf::from(engine_exe);
    let fingerprint = tokio::task::spawn_blocking(move || {
        store.build_fingerprint(&fingerprint_config, &model_path, &engine_path, &engine_version, &backend)
    })
    .await;
    let fingerprint = match fingerprint {
        Ok(Ok(fingerprint)) => fingerprint,
        Ok(Err(error)) => return CheckpointLaunchPlan::ineligible(error.reason_code),
        Err(_) => {
            return CheckpointLaunchPlan::ineligible(CheckpointReasonCode::FingerprintUnavailable)
        }
    };
    if engine_capabilities.is_some_and(|caps|
        !crate::commands::engine_capabilities::persistence_runtime_matches(caps, &fingerprint.engine_sha256)) {
        return CheckpointLaunchPlan::ineligible(CheckpointReasonCode::FingerprintUnavailable);
    }
    let eligibility = assess_checkpoint_eligibility(state, config, workload, engine_capabilities, Some(&fingerprint), engine_exe).await;
    if !eligibility.eligible {
        return CheckpointLaunchPlan { eligibility, fingerprint: None, scratch_path: None };
    }
    let store = state.checkpoint_coordinator.store();
    let scratch_path = match store.cleanup_scratch(instance_id) {
        Ok(_) => match store.prepare_instance(instance_id) {
            Ok(path) => path,
            Err(error) => return CheckpointLaunchPlan::ineligible(error.reason_code),
        },
        Err(error) => return CheckpointLaunchPlan::ineligible(error.reason_code),
    };
    CheckpointLaunchPlan {
        eligibility,
        fingerprint: Some(fingerprint),
        scratch_path: Some(scratch_path),
    }
}

fn apply_managed_checkpoint_arguments(command: &mut Vec<String>, plan: &mut CheckpointLaunchPlan) {
    if !plan.eligibility.eligible {
        return;
    }
    if command
        .iter()
        .any(|argument| argument == "--slot-save-path")
    {
        *plan = CheckpointLaunchPlan::ineligible(CheckpointReasonCode::ConflictingSlotSavePath);
        return;
    }
    let Some(scratch_path) = plan.scratch_path.as_ref() else {
        *plan = CheckpointLaunchPlan::ineligible(CheckpointReasonCode::IoError);
        return;
    };
    command.push("--slot-save-path".into());
    command.push(scratch_path.to_string_lossy().to_string());
}

fn emit_checkpoint_status(app: &tauri::AppHandle, status: &crate::checkpoint::CheckpointStatus) {
    let _ = app.emit("checkpoint-status", status);
}

fn mark_checkpoint_unexpected_exit(
    state: &AppState,
    app: &tauri::AppHandle,
    instance_id: &str,
    expected_pid: u32,
) {
    if let Ok(status) = state
        .checkpoint_coordinator
        .mark_unexpected_exit(instance_id, expected_pid)
    {
        if let Err(error) = state
            .checkpoint_coordinator
            .store()
            .cleanup_scratch(instance_id)
        {
            eprintln!("Checkpoint scratch cleanup failed for {instance_id}: {error}");
        }
        emit_checkpoint_status(app, &status);
    }
}

fn resolve_checkpoint_startup(
    app: &tauri::AppHandle,
    instance_id: &str,
    expected_pid: u32,
    config: &InstanceConfig,
) -> bool {
    let state = app.state::<AppState>();
    let coordinator = &state.checkpoint_coordinator;
    if !coordinator.gate_active(instance_id) {
        return true;
    }
    if coordinator.restore_restart_required(instance_id, expected_pid) {
        return false;
    }
    let healthy = match coordinator.on_engine_healthy(instance_id, expected_pid) {
        Ok(status) => status,
        Err(error) => {
            eprintln!("Checkpoint health transition failed for {instance_id}: {error}");
            return coordinator.gate_allows_routing(instance_id);
        }
    };
    emit_checkpoint_status(app, &healthy);
    let registered = match coordinator.registered_checkpoint(instance_id, expected_pid) {
        Ok(Some(registered)) => registered,
        Ok(None) => {
            let error = crate::checkpoint::CheckpointStoreError::new(
                CheckpointReasonCode::FingerprintUnavailable,
                "checkpoint fingerprint was not registered",
            );
            if let Ok(status) = coordinator.fail_restore_setup(instance_id, expected_pid, error) {
                emit_checkpoint_status(app, &status);
            }
            return coordinator.gate_allows_routing(instance_id);
        }
        Err(error) => {
            eprintln!("Checkpoint registration lookup failed for {instance_id}: {error}");
            return coordinator.gate_allows_routing(instance_id);
        }
    };
    let (fingerprint, policy) = registered;
    let status = match LlamaSlotClient::new(config, CHECKPOINT_SLOT_OPERATION_TIMEOUT) {
        Ok(client) => coordinator.restore_or_cold(
            instance_id,
            expected_pid,
            &fingerprint,
            policy.auto_restore,
            &client,
        ),
        Err(error) => coordinator.fail_restore_setup(instance_id, expected_pid, error),
    };
    match status {
        Ok(status) => emit_checkpoint_status(app, &status),
        Err(error) => eprintln!("Checkpoint restore failed for {instance_id}: {error}"),
    }
    coordinator.gate_allows_routing(instance_id)
}

pub(crate) fn probe_config_readiness(
    client: &reqwest::blocking::Client,
    endpoint: &str,
    key: &str,
    config: &InstanceConfig,
) -> bool {
    if crate::qwenox::enabled(config) {
        return crate::qwenox::status::ready(client,config).is_some()
    }
    if crate::fastflowlm::is_flm(config) {
        return crate::flm_status::probe(client,endpoint,config);
    }
    if !crate::gufo::is_gufo(config) {
        return probe_instance_readiness(client, endpoint, key);
    }
    let mut request = client.get(format!("{endpoint}/ready")).timeout(std::time::Duration::from_secs(2));
    if !key.is_empty() { request = request.bearer_auth(key); }
    request.send().ok().filter(|r| r.status().is_success()).and_then(|r| r.json::<serde_json::Value>().ok())
        .is_some_and(|v| crate::gufo::ready_model(&v, &config.alias))
}

pub async fn generate_server_command(
    config: InstanceConfig,
    engine_exe: String,
    state: tauri::State<'_, AppState>,
) -> AppResult<GeneratedServerCommand> {
    generate_server_command_with_probe_policy(config, engine_exe, state, false).await
}

async fn generate_server_command_with_probe_policy(
    mut config: InstanceConfig,
    engine_exe: String,
    state: tauri::State<'_, AppState>,
    require_complete_probe: bool,
) -> AppResult<GeneratedServerCommand> {
    let mut timing = crate::operation_timing::OperationTiming::new("generate_server_command");
    let (engine_exe, _) = bind_launch_engine(state.inner(), &mut config, Some(&engine_exe))?;
    let purpose = if require_complete_probe { LaunchPurpose::CompletePreview } else { LaunchPurpose::Preview };
    let plan = LaunchPlan::resolve(state.inner(), config, &engine_exe, purpose, &mut timing).await?;
    let preview = plan.into_preview(&engine_exe);
    timing.finish("success");
    Ok(preview)
}

#[tauri::command]
pub async fn get_checkpoint_eligibility(
    config: InstanceConfig,
    engine_exe: String,
    state: tauri::State<'_, AppState>,
) -> AppResult<CheckpointEligibility> {
    let manual = uses_manual_command(&config);
    let (config, workload, _) = prepare_launch_checked(config, &engine_exe)?;
    let capabilities = if manual {
        None
    } else {
        match trusted_engine_capabilities(state.inner(), &config, &engine_exe, true).await {
            EngineCapabilityResolution::Available(capabilities) => Some(capabilities),
            EngineCapabilityResolution::Missing | EngineCapabilityResolution::Stale => None,
        }
    };
    Ok(assess_checkpoint_eligibility(
        state.inner(),
        &config,
        workload,
        capabilities.as_deref(),
        None,
        &engine_exe,
    ).await)
}

#[tauri::command]
pub async fn start_server(
    instance_id: String,
    config: InstanceConfig,
    engine_exe: Option<String>,
    state: tauri::State<'_, AppState>,
    app: tauri::AppHandle,
) -> AppResult<()> {
    let operation = instance_operation_lock(state.inner(), &instance_id);
    let _operation = operation.lock().await;
    // A runtime exit may precede the next GUI bridge heartbeat. Reconcile the
    // authoritative snapshot before reserving a start, so immediate recovery
    // does not reject a dead process as still running. Keep this under the
    // instance operation lock; the daemon retains its own duplicate-start guard.
    if crate::runtime_service::manages_instances() {
        let observation = crate::runtime_service::begin_status_observation();
        let status = crate::runtime_service::runtime_status().await?;
        crate::runtime_service::reconcile_app_runtime(&app, &status, observation);
    }
    start_server_impl(
        instance_id,
        config,
        engine_exe,
        state,
        app,
        false,
    )
    .await
}

fn instance_operation_lock(state: &AppState, instance_id: &str) -> Arc<tokio::sync::Mutex<()>> {
    state
        .server_operation_locks
        .lock()
        .unwrap()
        .entry(instance_id.to_string())
        .or_default()
        .clone()
}

fn recover_gui_checkpoint_process(
    app: tauri::AppHandle,
    instance_id: String,
    process: Arc<InstanceProcess>,
    config: InstanceConfig,
) {
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        let operation = instance_operation_lock(state.inner(), &instance_id);
        let _operation = operation.lock().await;
        if state
            .running
            .lock()
            .unwrap()
            .get(&instance_id).is_none_or(|running| !process.matches(running))
            || !state
                .checkpoint_coordinator
                .restore_restart_required(&instance_id, process.pid)
        {
            return;
        }
        let engine = state
            .engines
            .lock()
            .unwrap()
            .iter()
            .find(|engine| engine.id == config.engine_id)
            .cloned();
        let result = async {
            let engine = engine.ok_or_else(|| {
                AppError::new(
                    "CHECKPOINT_RECOVERY",
                    "恢复失败，实例保持隔离：原引擎配置已不可用",
                    true,
                )
            })?;
            stop_server_impl(instance_id.clone(), state.clone(), app.clone()).await?;
            start_server_impl(
                instance_id.clone(),
                config,
                Some(engine.exe),
                state.clone(),
                app.clone(),
                true,
            )
            .await
        }
        .await;
        if let Err(error) = result {
            eprintln!("Checkpoint cold recovery failed for {instance_id}: {error}");
            let _ = app.emit(
                "health-status",
                serde_json::json!({"instanceId": instance_id, "status": "fail"}),
            );
        }
    });
}

fn emit_server_started(
    app: &tauri::AppHandle, instance_id: &str, pid: u32, cmd_display: &str,
    config: &InstanceConfig, config_saved: bool,
) {
    app.emit(
        "server-started",
        serde_json::json!({
            "instanceId": instance_id,
            "pid": pid,
            "port": config.port,
            "host": config.host,
            "command": cmd_display,
            "effectiveConfig": config_saved.then(|| serde_json::json!({
                "model_path": config.model_path,
                "alias": config.alias,
                "host": config.host,
                "port": config.port,
                "api_key": config.api_key,
                "api_key_file": config.api_key_file,
                "ssl_key_file": config.ssl_key_file,
                "ssl_cert_file": config.ssl_cert_file,
                "path_prefix": config.path_prefix,
                "api_prefix": config.api_prefix,
                "embedding": config.embedding,
                "reranking": config.reranking,
            })),
        }),
    )
    .ok();
}

struct RuntimeServiceStartParams<'a> {
    state: &'a AppState,
    app: &'a tauri::AppHandle,
    instance_id: &'a str,
    config: &'a InstanceConfig,
    saved_at_start: Option<&'a InstanceConfig>,
    engine_backend: &'a str,
    engine_capabilities: Option<&'a EngineCapabilities>,
    cmd: &'a [String],
    cmd_display: &'a str,
    workload: ModelWorkload,
    checkpoint_plan: &'a CheckpointLaunchPlan,
    timing: &'a mut crate::operation_timing::OperationTiming,
}

async fn start_via_runtime_service(params: RuntimeServiceStartParams<'_>) -> AppResult<()> {
    let working_directory = if crate::qwenox::enabled(params.config) {
        Some(crate::qwenox::directory(params.config).to_string_lossy().into_owned())
    } else if crate::fastflowlm::is_flm(params.config) {
        std::path::Path::new(&params.cmd[0]).parent().map(|p|p.to_string_lossy().into_owned())
    } else if crate::gufo::is_gufo(params.config) {
        Some(
            crate::gufo::instance_directory(&params.config.id)
                .to_string_lossy()
                .into_owned(),
        )
    } else {
        std::env::current_dir()
            .ok()
            .map(|path| path.to_string_lossy().to_string())
    };
    let running =
        crate::runtime_service::start_instance(crate::runtime_service::RuntimeLaunchSpec {
            instance_id: params.instance_id.to_string(),
            config: params.config.clone(),
            engine_backend: params.engine_backend.to_string(),
            gufo_draft_tokens_ignored: params
                .engine_capabilities
                .is_some_and(|caps| caps.gufo_draft_tokens_ignored == Some(true)),
            command: params.cmd.to_vec(),
            command_display: params.cmd_display.to_string(),
            executable_sha256: crate::security::executable_sha256(std::path::Path::new(
                &params.cmd[0],
            ))?,
            workload: params.workload.as_str().to_string(),
            working_directory,
            checkpoint: Some(crate::runtime_service::RuntimeCheckpointLaunchSpec {
                eligibility_revision: crate::checkpoint::CHECKPOINT_ELIGIBILITY_REVISION,
                eligibility: params.checkpoint_plan.eligibility.clone(),
                fingerprint: params.checkpoint_plan.fingerprint.clone(),
            }),
        })
        .await
        .map_err(AppError::from)?;
    params.timing.mark("runtime-start");

    crate::runtime_service::instance_ownership_changed();
    {
        let mut records = params.state.running.lock().unwrap();
        let mut owners = params.state.runtime_managed_instances.lock().unwrap();
        records.insert(params.instance_id.to_string(), running.clone());
        owners.insert(params.instance_id.to_string(), running.process());
    }
    let publish_config = crate::commands::config::persist_started_instance(
        params.state,
        params.instance_id,
        params.saved_at_start,
        Some(params.config),
    );
    let config_saved = match publish_config {
        Ok(saved) => saved,
        Err(error) => {
            let _ = crate::runtime_service::stop_instance(params.instance_id.to_string()).await;
            crate::runtime_service::instance_ownership_changed();
            params.state.running.lock().unwrap().remove(params.instance_id);
            params
                .state
                .runtime_managed_instances
                .lock()
                .unwrap()
                .remove(params.instance_id);
            return Err(AppError::new(
                "RUNTIME_STATE_PERSIST_FAILED",
                format!("后台运行时已回滚实例启动，因为配置持久化失败: {error}"),
                true,
            ));
        }
    };
    params.timing.mark("persist-main");

    emit_server_started(
        params.app,
        params.instance_id,
        running.pid,
        params.cmd_display,
        params.config,
        config_saved,
    );

    let config_dir = params.state.config_dir.lock().unwrap().clone();
    if let Some(attachment) =
        register_restored_runtime_instance(params.app, &running.instance_id, &running)
    {
        reconnect_runtime_instance_logs(
            &running.instance_id,
            attachment,
            &config_dir,
            params.app.clone(),
        );
    }
    params.timing.finish("success");
    Ok(())
}

// Both the live map and its persisted copy may already contain a replacement.
fn take_exited_instance(
    running: &mut HashMap<String, RunningInstance>,
    instance_id: &str,
    process: &InstanceProcess,
) -> Option<RunningInstance> {
    match running.get(instance_id) {
        Some(current) if process.matches(current) => running.remove(instance_id),
        _ => None,
    }
}

fn cleanup_exited_process(
    app: &tauri::AppHandle,
    instance_id: &str,
    pid: u32,
    launched_process: &InstanceProcess,
    telemetry_session_id: Option<&str>,
    exit_code: Option<i32>,
    reason: &str,
) -> bool {
    let state = app.state::<AppState>();
    if take_exited_instance(&mut state.running.lock().unwrap(), instance_id, launched_process)
        .is_none()
    {
        return false;
    }

    forget_log_attachment(state.inner(), instance_id, launched_process);
    mark_checkpoint_unexpected_exit(state.inner(), app, instance_id, pid);
    let _ = crate::commands::telemetry::finish_run_session(
        telemetry_session_id,
        exit_code,
        reason,
    );
    if let Err(error) = crate::commands::config::update_and_persist(&state, |global| {
        take_exited_instance(&mut global.running, instance_id, launched_process);
    }) {
        eprintln!("Failed to persist {reason} for {instance_id}: {error}");
    }
    true
}

struct ProcessExitSupervisorParams {
    child: crate::engine_process::Child,
    pid: u32,
    stdout_pump: std::thread::JoinHandle<()>,
    stderr_pump: std::thread::JoinHandle<()>,
    instance_id: String,
    app: tauri::AppHandle,
    log_path: std::path::PathBuf,
    telemetry_session_id: Option<String>,
    launched_process: Arc<InstanceProcess>,
}

fn startup_failure_status(
    child: &mut crate::engine_process::Child,
) -> Option<std::process::ExitStatus> {
    child
        .try_wait()
        .ok()
        .flatten()
        .filter(|status| !status.success())
}

fn spawn_process_exit_supervisor(mut params: ProcessExitSupervisorParams) {
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(1));
        if let Some(status) = startup_failure_status(&mut params.child) {
            crate::lookup_cache_store::finish(params.pid, false);
            let _ = params.stdout_pump.join();
            let _ = params.stderr_pump.join();
            if !cleanup_exited_process(
                &params.app,
                &params.instance_id,
                params.pid,
                &params.launched_process,
                params.telemetry_session_id.as_deref(),
                status.code(),
                "startup-failed",
            ) {
                return;
            }
            // Emit captured stderr/log content so errors are never lost on quick exit.
            if let Ok(log_content) = std::fs::read_to_string(&params.log_path) {
                if !log_content.trim().is_empty() {
                    let _ = params.app.emit(
                        "server-log",
                        serde_json::json!({
                            "instanceId": params.instance_id,
                            "text": log_content,
                        }),
                    );
                }
            }
            let _ = params.app.emit(
                "server-error",
                serde_json::json!({
                    "instanceId": params.instance_id,
                    "error": format!("进程启动后立即退出 (exit code: {:?})", status.code()),
                }),
            );
            return;
        }

        let exit_code = params.child.wait().ok().and_then(|status| status.code());
        crate::lookup_cache_store::finish(params.pid, exit_code == Some(0));
        let _ = params.stdout_pump.join();
        let _ = params.stderr_pump.join();
        if cleanup_exited_process(
            &params.app,
            &params.instance_id,
            params.pid,
            &params.launched_process,
            params.telemetry_session_id.as_deref(),
            exit_code,
            "process-exited",
        ) {
            let _ = params.app.emit(
                "server-stopped",
                serde_json::json!({
                    "instanceId": params.instance_id,
                    "expected": false,
                    "reason": "process-exited",
                    "exitCode": exit_code,
                }),
            );
        }
    });
}

fn spawn_instance_monitor_thread(
    instance_id: String,
    monitor_process: Arc<InstanceProcess>,
    config: &InstanceConfig,
    workload: ModelWorkload,
    telemetry_session_id: Option<String>,
    app: tauri::AppHandle,
) {
    let host_metrics = if config.host == "0.0.0.0" {
        "localhost".to_string()
    } else {
        config.host.clone()
    };
    let endpoint_base_metrics = crate::utils::service_url(
        effective_server_scheme(config),
        &host_metrics,
        config.port,
        &config.api_prefix,
        "",
    );
    let api_key_metrics = effective_api_key(config);
    let launch_config_metrics = config.clone();
    std::thread::spawn(move || {
        monitor_loop(
            &instance_id,
            monitor_process,
            MonitorLoopConfig {
                endpoint_base: endpoint_base_metrics,
                api_key: api_key_metrics,
                telemetry_session_id,
                workload,
                launch_config: launch_config_metrics,
            },
            app,
        );
    });
}

async fn start_server_impl(
    instance_id: String,
    mut config: InstanceConfig,
    engine_exe: Option<String>,
    state: tauri::State<'_, AppState>,
    app: tauri::AppHandle,
    cold_recovery: bool,
) -> AppResult<()> {
    let mut timing = crate::operation_timing::OperationTiming::new("start_server");
    let saved_at_start = state.instances.lock().unwrap().get(&instance_id).cloned();
    let (engine_exe, engine_backend) =
        bind_launch_engine(state.inner(), &mut config, engine_exe.as_deref())?;
    validate_instance_id(&instance_id)?;
    let _reservation = reserve_instance_start(state.inner(), &instance_id)?;
    let LaunchPlan { config, workload, command: mut cmd, capabilities: engine_capabilities, .. } =
        LaunchPlan::resolve(state.inner(), config, &engine_exe, LaunchPurpose::Start, &mut timing).await?;
    let mut checkpoint_plan = prepare_checkpoint_launch_plan(
        state.inner(),
        &instance_id,
        &config,
        workload,
        &engine_exe,
        &engine_backend,
        engine_capabilities.as_deref(),
    )
    .await;
    apply_managed_checkpoint_arguments(&mut cmd, &mut checkpoint_plan);
    validate_effective_launch_security(&config, &cmd)?;
    let cmd_display = format_command_for_display(&cmd);
    timing.mark("preflight");

    // A GUI-owned recovery must keep the same owner so its one-launch
    // restore suppression cannot be lost when delegating to the daemon.
    if crate::runtime_service::manages_instances() && !cold_recovery {
        return start_via_runtime_service(RuntimeServiceStartParams {
            state: state.inner(),
            app: &app,
            instance_id: &instance_id,
            config: &config,
            saved_at_start: saved_at_start.as_ref(),
            engine_backend: &engine_backend,
            engine_capabilities: engine_capabilities.as_deref(),
            cmd: &cmd,
            cmd_display: &cmd_display,
            workload,
            checkpoint_plan: &checkpoint_plan,
            timing: &mut timing,
        })
        .await;
    }

    // Create a log file; llama-server writes here directly without pipe forwarding.
    let config_dir = state.config_dir.lock().unwrap().clone();
    let log_dir = config_dir.join("logs");
    let _ = std::fs::create_dir_all(&log_dir);
    let log_path = log_dir.join(format!("{}.log", instance_id));
    let log_writer = Arc::new(
        CappedLogWriter::new(
            log_path.clone(),
            MAX_SERVER_LOG_BYTES,
            RETAINED_SERVER_LOG_BYTES,
        )
        .map_err(|e| format!("无法创建日志文件: {}", e))?,
    );

    let lookup_run = crate::lookup_cache_store::prepare(&instance_id, &config, &mut cmd)?;
    let graceful_exit_safe = crate::engine_process::safe_to_flush(&cmd, lookup_run.is_some());
    let spawned = if crate::fastflowlm::is_flm(&config) {
        crate::flm_control::ensure_port(config.port).map_err(AppError::from)?;
        crate::engine_process::spawn(&cmd, None, &config)
    } else if crate::gufo::is_gufo(&config) {
        crate::gufo::ensure_port_available(&config)?;
        let cwd = crate::gufo::instance_directory(&instance_id);
        crate::engine_process::spawn(&cmd, Some(&cwd.to_string_lossy()), &config)
    } else {
        crate::engine_process::spawn(&cmd, None, &config)
    };
    let mut child =
        spawned.map_err(|e| format!("启动服务器失败: {}\n命令: {}", e, cmd_display))?;

    let pid = child.id();
    let lookup_registration = crate::lookup_cache_store::register(pid, lookup_run);
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Unable to capture server stdout".to_string())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "Unable to capture server stderr".to_string())?;
    let stdout_pump = spawn_log_pump(stdout, log_writer.clone());
    let stderr_pump = spawn_log_pump(stderr, log_writer.clone());

    let (start_time, executable_path) = match read_process_identity(pid) {
        Some(identity) => identity,
        None => {
            let message = "Unable to verify the started server process identity";
            let message = match terminate_spawned_child(&mut child) {
                Ok(()) => message.to_string(),
                Err(cleanup_error) => format!("{message}; {cleanup_error}"),
            };
            return Err(AppError::new("PROCESS_IDENTITY", message, false)
                .with_context("instanceId", instance_id));
        }
    };
    let checkpoint_status = match state.checkpoint_coordinator.register_start_with_context(
        &instance_id,
        pid,
        &checkpoint_plan.eligibility,
        checkpoint_plan.fingerprint.clone(),
        config.kv_checkpoint.clone(),
    ) {
        Ok(status) => status,
        Err(error) => {
            let message = match terminate_spawned_child(&mut child) {
                Ok(()) => format!("checkpoint lifecycle registration failed: {error}"),
                Err(cleanup_error) => {
                    format!("checkpoint lifecycle registration failed: {error}; {cleanup_error}")
                }
            };
            return Err(AppError::new("CHECKPOINT_REGISTRATION", message, true)
                .with_context("instanceId", instance_id));
        }
    };
    emit_checkpoint_status(&app, &checkpoint_status);
    if cold_recovery && checkpoint_plan.eligibility.eligible {
        if let Err(error) = state
            .checkpoint_coordinator
            .prepare_cold_recovery(&instance_id, pid)
        {
            let _ = terminate_spawned_child(&mut child);
            return Err(AppError::new(
                "CHECKPOINT_RECOVERY",
                error.to_string(),
                true,
            ));
        }
    }
    let telemetry_session_id = crate::commands::telemetry::begin_run_session(
        &instance_id,
        &config,
        &engine_backend,
        &telemetry_config_hash(&config),
        &cmd_display,
        workload,
    )
    .ok();

    // Atomic check-and-insert prevents starting the same instance twice.
    let launch_record = RunningInstance {
        private_console: cfg!(windows),
        graceful_exit_safe,
        instance_id: instance_id.clone(),
        pid,
        port: config.port,
        host: config.host.clone(),
        start_time,
        executable_path: executable_path.to_string_lossy().to_string(),
        telemetry_session_id: telemetry_session_id.clone(),
        workload: workload.as_str().to_string(),
        launch_config: Some(crate::engine_process::runtime_snapshot(&config,&child)),
    };
    let launched_process = Arc::new(launch_record.process());
    crate::runtime_service::instance_ownership_changed();
    let duplicate_start = {
        let mut running = state.running.lock().unwrap();
        if running.contains_key(&instance_id) {
            true
        } else {
            running.insert(instance_id.clone(), launch_record);
            false
        }
    };
    if duplicate_start {
        let cleanup_result = terminate_spawned_child(&mut child);
        mark_checkpoint_unexpected_exit(state.inner(), &app, &instance_id, pid);
        let _ = crate::commands::telemetry::finish_run_session(
            telemetry_session_id.as_deref(),
            None,
            "duplicate-start",
        );
        let message = match cleanup_result {
            Ok(()) => "该实例已在运行中".to_string(),
            Err(cleanup_error) => format!("该实例已在运行中；{cleanup_error}"),
        };
        return Err(AppError::new("INSTANCE_ALREADY_RUNNING", message, false)
            .with_context("instanceId", instance_id));
    }

    // Persist running state to disk immediately via unified atomic writes to avoid races.
    let publish_config = crate::commands::config::persist_started_instance(
        state.inner(),
        &instance_id,
        saved_at_start.as_ref(),
        (!cold_recovery).then_some(&config),
    );
    let config_saved = match publish_config {
        Ok(saved) => saved,
        Err(persist_error) => {
            {
                let mut running = state.running.lock().unwrap();
                if running
                    .get(&instance_id)
                    .map(|current| launched_process.matches(current))
                    .unwrap_or(false)
                {
                    running.remove(&instance_id);
                }
            }
            let _ = crate::commands::telemetry::finish_run_session(
                telemetry_session_id.as_deref(),
                None,
                "persistence-failed",
            );
            let message = match terminate_spawned_child(&mut child) {
                Ok(()) => format!(
                    "Server start was rolled back because runtime state could not be persisted: {persist_error}"
                ),
                Err(cleanup_error) => format!(
                    "Runtime state persistence failed: {persist_error}; {cleanup_error}"
                ),
            };
            mark_checkpoint_unexpected_exit(state.inner(), &app, &instance_id, pid);
            return Err(AppError::new("RUNTIME_STATE_PERSIST_FAILED", message, true)
                .with_context("instanceId", instance_id));
        }
    };

    emit_server_started(&app, &instance_id, pid, &cmd_display, &config, config_saved);

    // Log tail thread: read the log file written directly by llama-server.
    let app_tail = app.clone();
    let id_tail = instance_id.clone();
    let log_path_tail = log_path.clone();
    let tail_engine = config.engine_kind;
    let telemetry_session_tail = telemetry_session_id.clone();
    let tail_process = Arc::clone(&launched_process);
    std::thread::spawn(move || {
        tail_log_file(
            &log_path_tail,
            &id_tail,
            tail_process,
            telemetry_session_tail,
            PerfParser::new(workload, tail_engine),
            Some(log_writer),
            app_tail,
        );
    });

    let monitor_config=crate::engine_process::runtime_snapshot(&config,&child);
    spawn_process_exit_supervisor(ProcessExitSupervisorParams {
        child,
        pid,
        stdout_pump,
        stderr_pump,
        instance_id: instance_id.clone(),
        app: app.clone(),
        log_path,
        telemetry_session_id: telemetry_session_id.clone(),
        launched_process: Arc::clone(&launched_process),
    });
    spawn_instance_monitor_thread(
        instance_id,
        launched_process,
        &monitor_config,
        workload,
        telemetry_session_id,
        app,
    );

    lookup_registration.handoff();
    Ok(())
}

/// Background metrics loop that samples every 5 seconds, pushes to the frontend, and records history.
struct MonitorLoopConfig {
    endpoint_base: String,
    api_key: String,
    telemetry_session_id: Option<String>,
    workload: ModelWorkload,
    launch_config: InstanceConfig,
}

pub(crate) struct InstanceMonitorSample {
    pub prefill_counters: Option<super::prefill::CounterTotals>,
    pub qwenox_slots: Option<Vec<super::inference_metrics::SlotObservation>>,
    pub metrics_clock: std::time::Instant,
    pub metrics_ts: i64,
    pub system: SystemMetrics,
    pub llama: Option<crate::commands::telemetry::LlamaMetricSample>,
    pub slots: Option<Vec<crate::commands::telemetry::SlotSnapshotRecord>>,
}

pub(crate) fn probe_instance_readiness(
    client: &reqwest::blocking::Client,
    endpoint_base: &str,
    api_key: &str,
) -> bool {
    let authenticated_get = |url: &str| {
        let request = client.get(url).timeout(std::time::Duration::from_secs(2));
        if api_key.is_empty() {
            request
        } else {
            request.header("Authorization", format!("Bearer {api_key}"))
        }
    };
    let probe = |path: &str| {
        authenticated_get(&format!("{endpoint_base}{path}"))
            .send()
            .map(|response| response.status())
    };
    probe_status_is_success(&probe("/health").map_err(|error| error.to_string()))
        || probe_status_is_success(&probe("/v1/models").map_err(|error| error.to_string()))
}

fn fetch_engine_metrics(
    client: &reqwest::blocking::Client,
    endpoint: &str,
    api_key: &str,
    timeout: std::time::Duration,
) -> Option<String> {
    let request = client.get(format!("{endpoint}/metrics")).timeout(timeout);
    let request = if api_key.is_empty() {
        request
    } else {
        request.bearer_auth(api_key)
    };
    request.send().ok()?.error_for_status().ok()?.text().ok()
}

fn metric_value(body: &str, key: &str) -> Option<f64> {
    let line = body
        .lines()
        .find(|line| line.split_whitespace().next() == Some(key))?;
    line.split_whitespace()
        .nth(1)?
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
}

fn prefill_counters(body: &str) -> Option<super::prefill::CounterTotals> {
    // Older Gufo builds lack queue counters and include cached input in totals.
    // Only the modern live API supplies the comparable per-poll token deltas.
    let counter = |key| {
        let n = metric_value(body, key)?;
        (n.fract() == 0.0 && n < (1u64 << 53) as f64).then_some(n as u64)
    };
    counter("llamacpp:requests_processing")?;
    counter("llamacpp:requests_deferred")?;
    Some(super::prefill::CounterTotals {
        prompt: counter("llamacpp:prompt_tokens_total")?,
        generated: counter("llamacpp:tokens_predicted_total")?,
        seconds: metric_value(body, "llamacpp:prompt_seconds_total"),
    })
}

/// Keep inference phase sampling independent from the five-second GPU/SQLite
/// cycle. One bounded request at a time; never publish for a replaced process.
#[allow(clippy::too_many_arguments)]
pub(crate) fn wait_with_inference_sampling(
    client: &reqwest::blocking::Client,
    endpoint_base: &str,
    api_key: &str,
    instance_id: &str,
    session_id: Option<&str>,
    workload: ModelWorkload,
    config: &InstanceConfig,
    iteration_started: std::time::Instant,
    owns_process: impl Fn() -> bool,
) {
    let engine_kind=config.engine_kind;
    let interval = std::time::Duration::from_secs(5);
    if workload != ModelWorkload::Inference {
        std::thread::sleep(interval.saturating_sub(iteration_started.elapsed()));
        return;
    }
    if engine_kind == crate::gufo::EngineKind::Qwenox {
        crate::qwenox::throughput::between(client,config,session_id,iteration_started,owns_process);
        return
    }
    if engine_kind == crate::gufo::EngineKind::FastFlowLm {
        std::thread::sleep(interval.saturating_sub(iteration_started.elapsed()));
        return;
    }
    let gufo = engine_kind == crate::gufo::EngineKind::Gufo;
    let mut first = true;
    loop {
        let poll_start = std::time::Instant::now();
        if !owns_process() {
            return;
        }
        let mut poll_slots = true;
        // The enclosing five-second system poll already supplied the first reading.
        if gufo && !first {
            let body = fetch_engine_metrics(
                client,
                endpoint_base,
                api_key,
                std::time::Duration::from_millis(750),
            );
            let clock = std::time::Instant::now();
            let ts = crate::commands::telemetry::current_time_ms();
            if !owns_process() {
                return;
            }
            // Idle Gufo still reports cumulative work, while expensive slot
            // payloads are only needed during activity or the normal slow poll.
            poll_slots = body
                .as_deref()
                .and_then(|b| metric_value(b, "llamacpp:requests_processing"))
                .is_none_or(|n| n > 0.0);
            crate::commands::monitoring::observe_prefill_counters(
                instance_id,
                session_id,
                engine_kind,
                clock,
                ts,
                body.as_deref().and_then(prefill_counters),
            );
        }
        first = false;
        let sampled_at = crate::commands::telemetry::current_time_ms();
        let request = client
            .get(format!("{endpoint_base}/slots"))
            .timeout(std::time::Duration::from_secs(2));
        let request = if api_key.is_empty() {
            request
        } else {
            request.bearer_auth(api_key)
        };
        let response = if poll_slots {
            request.send().ok()
        } else {
            None
        };
        // llama.cpp queues this request behind decode work. The response
        // header arrives just after the slot snapshot, before JSON decoding.
        let llama = engine_kind == crate::gufo::EngineKind::LlamaCpp;
        let observed_at = if llama { super::telemetry::current_time_ms() } else { sampled_at };
        let slots = response
            .filter(|response| response.status().is_success())
            .and_then(|response| response.bytes().ok())
            .and_then(|data| super::live_rates::regular_samples(&data));
        let mut active = false;
        let mut gufo_timed = false;
        if let Some(slots) = slots.filter(|_| owns_process()) {
            active = slots.iter().any(|slot| slot.processing);
            gufo_timed = gufo && slots.iter().any(|s| {
                s.processing && s.task.is_some() && (s.predicted_ms.is_some() || s.prompt_ms.is_some())
            });
            crate::commands::monitoring::observe_inference_slots(
                instance_id, session_id, &slots, observed_at,
            );
        }
        let remaining = interval.saturating_sub(iteration_started.elapsed());
        if remaining.is_zero() {
            break;
        }
        let delay = if active || gufo {
            remaining.min(std::time::Duration::from_secs(1).saturating_sub(poll_start.elapsed()))
        } else {
            remaining
        };
        super::live_rates::between_polls(
            client, endpoint_base, api_key, instance_id, session_id,
            poll_start, delay, gufo_timed, llama, &owns_process,
        );
        if iteration_started.elapsed() >= interval {
            break;
        }
    }
}

pub(crate) fn collect_instance_monitor_sample(
    client: &reqwest::blocking::Client,
    endpoint_base: &str,
    api_key: &str,
    process_system: &mut System,
    pid: u32,
    uptime_secs: u64,
    config:&InstanceConfig,
) -> InstanceMonitorSample {
    let authenticated_get = |url: &str| {
        let request = client.get(url).timeout(std::time::Duration::from_secs(2));
        if api_key.is_empty() {
            request
        } else {
            request.header("Authorization", format!("Bearer {api_key}"))
        }
    };

    let gpu_system = collect_gpu_and_system();
    let (mut process_cpu, mut process_memory) = get_process_metrics(process_system, pid);
    if crate::qwenox::enabled(config) && crate::qwenox::status::owned(config) {
        let (cpu,memory)=get_process_metrics(process_system,config.qwenox.api_pid);
        process_cpu+=cpu;process_memory+=memory;
    }
    let cpu_percent = gpu_system.cpu_percent.unwrap_or(process_cpu);
    let memory_mb = if gpu_system.cpu_percent.is_some() {
        gpu_system.memory_mb.unwrap_or(process_memory)
    } else {
        (process_memory * 10.0).round() / 10.0
    };
    let system = SystemMetrics {
        cpu_percent,
        memory_mb,
        uptime_secs,
        gpu_percent: gpu_system.gpu_percent,
        gpu_temperature_c: gpu_system.gpu_temperature_c,
        gpu_power_w: gpu_system.gpu_power_w,
        gpu_board_power_w: gpu_system.gpu_board_power_w,
        vram_used_mb: gpu_system.vram_used_mb,
        vram_total_mb: gpu_system.vram_total_mb,
        system_cpu_percent: gpu_system.system_cpu_percent,
        system_memory_total_mb: gpu_system.system_memory_total_mb,
        system_memory_used_mb: gpu_system.system_memory_used_mb,
        gpu_vendor: gpu_system.gpu_vendor,
        gpu_name: gpu_system.gpu_name,
    };

    if crate::qwenox::enabled(config) {
        use crate::qwenox::{status,throughput};
        let metrics_ts = crate::commands::telemetry::current_time_ms();
        let health=status::get(client,config,"/health");
        let kv=status::get(client,config,"/kv");
        let live=status::get(client,config,"/metrics/live");
        let pair=kv.as_ref().zip(live.as_ref());
        let qwenox_slots=pair.and_then(|(kv,live)|throughput::observations(kv,live));
        let sample=pair.zip(health.as_ref()).and_then(|((kv,live),health)|status::measure(config,live,health,kv));
        let slots=kv.as_ref().map(|kv|{
            status::slots(kv).iter().map(|v| {
                let slot_id = v["id"].as_u64().unwrap_or(0) as u32;
                let observation=qwenox_slots.as_ref().and_then(|all|all.iter().find(|s|s.slot==slot_id));
                crate::commands::telemetry::SlotSnapshotRecord {
                    slot_id,is_processing:v["is_processing"]==true,
                    n_ctx:config.ctx_size,n_past:v["n_past"].as_u64().map(|n|n as u32),
                    task_id:observation.and_then(|s|s.task),
                    cached_tokens:observation.and_then(|s|s.cached),
                    processed_tokens:observation.and_then(|s|s.processed)
                }
            }).collect()
        });
        return InstanceMonitorSample {
            prefill_counters:sample.as_ref().map(|v|super::prefill::CounterTotals{prompt:v.prompt_tokens,generated:v.gen_tokens,seconds:None}),
            metrics_clock:std::time::Instant::now(),metrics_ts,system,llama:sample,slots,qwenox_slots
        }
    }

    let body = fetch_engine_metrics(client, endpoint_base, api_key, std::time::Duration::from_secs(2));
    let metrics_clock = std::time::Instant::now();
    let metrics_ts = crate::commands::telemetry::current_time_ms();
    let counters = body.as_deref().and_then(prefill_counters);
    let llama = body.as_deref().and_then(|body| parse_llama_metric_sample(body).ok());
    let slots = authenticated_get(&format!("{endpoint_base}/slots"))
        .send()
        .ok()
        .filter(|response| response.status().is_success())
        .and_then(|response| response.json::<Vec<serde_json::Value>>().ok())
        .map(|values| {
            values
                .iter()
                .enumerate()
                .map(
                    |(index, value)| crate::commands::telemetry::SlotSnapshotRecord {
                        slot_id: value
                            .get("id")
                            .and_then(|item| item.as_u64())
                            .unwrap_or(index as u64) as u32,
                        is_processing: value
                            .get("is_processing")
                            .and_then(|item| item.as_bool())
                            .unwrap_or(false),
                        n_ctx: value
                            .get("n_ctx")
                            .and_then(|item| item.as_u64())
                            .unwrap_or(0) as u32,
                        n_past: value
                            .get("n_past")
                            .and_then(|item| item.as_u64())
                            .map(|item| item as u32),
                        task_id: value.get("id_task").and_then(|item| item.as_u64()),
                        cached_tokens: value
                            .get("n_prompt_tokens_cache")
                            .and_then(|item| item.as_u64()),
                        processed_tokens: value
                            .get("n_prompt_tokens_processed")
                            .and_then(|item| item.as_u64()),
                    },
                )
                .collect()
        });

    InstanceMonitorSample {
        prefill_counters: counters, metrics_clock, metrics_ts, qwenox_slots:None,
        system,
        llama,
        slots,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HealthTransition {
    None,
    Ready,
    Failed,
}

pub(crate) fn advance_health_state(
    ready: bool,
    initial_grace_expired: bool,
    health_failures: &mut u32,
    last_health_ready: &mut Option<bool>,
) -> HealthTransition {
    if ready {
        *health_failures = 0;
        if *last_health_ready != Some(true) {
            *last_health_ready = Some(true);
            return HealthTransition::Ready;
        }
        return HealthTransition::None;
    }

    *health_failures = health_failures.saturating_add(1);
    let recovered_service_failed = *last_health_ready == Some(true);
    if *health_failures >= HEALTH_FAILURE_THRESHOLD
        && (recovered_service_failed || (*last_health_ready).is_none() && initial_grace_expired)
    {
        *last_health_ready = Some(false);
        *health_failures = 0;
        return HealthTransition::Failed;
    }
    HealthTransition::None
}

fn monitor_loop(
    instance_id: &str,
    process: Arc<InstanceProcess>,
    config: MonitorLoopConfig,
    app: tauri::AppHandle,
) {
    let expected_pid = process.pid;
    let MonitorLoopConfig {
        endpoint_base,
        api_key,
        telemetry_session_id,
        workload,
        launch_config,
    } = config;
    crate::commands::monitoring::start_frame_loop(
        instance_id.to_string(),
        Arc::clone(&process),
        telemetry_session_id.clone(),
        workload,
        app.clone(),
    );
    // Wait for llama-server startup, giving it 3 seconds.
    std::thread::sleep(std::time::Duration::from_secs(3));

    let is_my_instance = || {
        let st = app.state::<AppState>();
        let guard = st.running.lock().unwrap();
        guard
            .get(instance_id)
            .map(|r| process.matches(r))
            .unwrap_or(false)
    };

    let client = reqwest::blocking::Client::new();

    // Startup timestamp used to compute uptime.
    let start_instant = std::time::Instant::now();

    // Dedicated System for process metrics; system/GPU metrics reuse the SYSINFO_CACHE singleton.
    let mut proc_sys = System::new_all();
    let mut health_failures = 0_u32;
    let mut last_health_ready: Option<bool> = None;
    let mut checkpoint_startup_resolved = !app
        .state::<AppState>()
        .checkpoint_coordinator
        .gate_active(instance_id);

    loop {
        let iteration_started = std::time::Instant::now();
        if !is_my_instance() {
            break;
        }
        if !is_recorded_process_alive(expected_pid) {
            cleanup_running_instance(&app, instance_id, &process, "process-exited");
            break;
        }

        let ready = probe_config_readiness(&client, &endpoint_base, &api_key, &launch_config);
        if !is_my_instance() {
            break;
        }
        let health_transition = advance_health_state(
            ready,
            start_instant.elapsed() >= crate::gufo::startup_grace(&launch_config),
            &mut health_failures,
            &mut last_health_ready,
        );
        if ready && !checkpoint_startup_resolved {
            checkpoint_startup_resolved =
                resolve_checkpoint_startup(&app, instance_id, expected_pid, &launch_config);
        }
        if app
            .state::<AppState>()
            .checkpoint_coordinator
            .restore_restart_required(instance_id, expected_pid)
        {
            recover_gui_checkpoint_process(
                app.clone(),
                instance_id.to_string(),
                Arc::clone(&process),
                launch_config.clone(),
            );
            break;
        }
        match health_transition {
            HealthTransition::Ready => {
                if checkpoint_startup_resolved {
                    let _ = app.emit(
                        "health-status",
                        serde_json::json!({ "instanceId": instance_id, "status": "ok" }),
                    );
                }
            }
            HealthTransition::Failed => {
                let _ = app.emit(
                    "health-status",
                    serde_json::json!({ "instanceId": instance_id, "status": "fail" }),
                );
            }
            HealthTransition::None => {}
        }

        let sample = collect_instance_monitor_sample(
            &client,
            &endpoint_base,
            &api_key,
            &mut proc_sys,
            expected_pid,
            start_instant.elapsed().as_secs(),
            &launch_config,
        );
        if !is_my_instance() {
            break;
        }
        if let Some(slots) = &sample.slots {
            let state = app.state::<AppState>();
            let running = state.running.lock().unwrap().get(instance_id).cloned();
            let router = state.proxy_router_runtime.lock().unwrap().clone();
            if let Some(running) = running.filter(|run| process.matches(run)) {
                crate::checkpoint_idle::poll(&state.checkpoint_coordinator, &running, slots, || {
                    router.as_ref().map(|r| r.target_snapshot(instance_id).active_requests).unwrap_or(0)
                });
            }
            for slot in slots {
                state.checkpoint_coordinator.observe_restored_request(
                    instance_id,
                    expected_pid,
                    slot,
                );
            }
        }
        // Proxy counters can arrive even when a slot poll is unavailable.
        if let Some(status) = app.state::<AppState>().checkpoint_coordinator.status(instance_id)
            .filter(|status| status.expected_pid == Some(expected_pid)
                && (sample.slots.is_some() || status.restore_reuse.is_some()))
        {
            emit_checkpoint_status(&app, &status);
        }

        crate::commands::monitoring::update_metrics(
            instance_id,
            telemetry_session_id.as_deref(),
            workload,
            sample.system.clone(),
            sample.llama.clone(),
        );
        if let Some(slots) = sample.qwenox_slots.as_deref() {
            crate::commands::monitoring::observe_qwenox_slots(instance_id,telemetry_session_id.as_deref(),slots,sample.metrics_ts,false);
        }
        crate::commands::monitoring::observe_prefill_counters(
            instance_id, telemetry_session_id.as_deref(), launch_config.engine_kind,
            sample.metrics_clock, sample.metrics_ts, sample.prefill_counters,
        );
        let _ = crate::commands::telemetry::record_metric_sample(
            telemetry_session_id.as_deref(),
            instance_id,
            &sample.system,
            sample.llama.as_ref(),
        );

        if let Some(slots) = sample.slots {
            crate::commands::monitoring::update_slots(
                instance_id,
                telemetry_session_id.as_deref(),
                workload,
                slots.len() as u64,
                slots.iter().filter(|slot| slot.is_processing).count() as u64,
            );
            let _ = crate::commands::telemetry::record_slot_snapshots(
                telemetry_session_id.as_deref(),
                instance_id,
                &slots,
            );
        }

        wait_with_inference_sampling(
            &client,
            &endpoint_base,
            &api_key,
            instance_id,
            telemetry_session_id.as_deref(),
            workload,
            &launch_config,
            iteration_started,
            is_my_instance,
        );
    }
}

fn wait_for_recorded_process_exit(ri: &RunningInstance, timeout: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        if !running_instance_matches_live_process(ri) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    !running_instance_matches_live_process(ri)
}

#[cfg(unix)]
fn terminate_unix_process(ri: &RunningInstance) -> bool {
    let pid = ri.pid.to_string();
    let term_sent = crate::process_environment::external_command("kill")
        .args(["-TERM", &pid])
        .status()
        .map(|status| status.success())
        .unwrap_or(false);
    if term_sent && wait_for_recorded_process_exit(ri, std::time::Duration::from_secs(3)) {
        return true;
    }
    if !running_instance_matches_live_process(ri) {
        return true;
    }
    let kill_sent = crate::process_environment::external_command("kill")
        .args(["-KILL", &pid])
        .status()
        .map(|status| status.success())
        .unwrap_or(false);
    kill_sent && wait_for_recorded_process_exit(ri, std::time::Duration::from_secs(2))
}

pub(crate) fn terminate_running_instance(ri: &RunningInstance) -> bool {
    // Two concurrent exit paths must not deliver a second Ctrl+C (llama.cpp
    // treats that as an immediate abort, bypassing normal cache cleanup).
    let termination_lock = crate::engine_process::termination_lock(ri.pid);
    let _termination = termination_lock.lock().unwrap();
    if !running_instance_matches_live_process(ri) {
        crate::lookup_cache_store::finish(ri.pid, false);
        return true;
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        // Legacy external files are not safe to overwrite on exit. Only opt-in
        // managed n-gram copies may be flushed until the native writer is fixed.
        if ri.graceful_exit_safe && crate::engine_process::request_exit(ri)
            && wait_for_recorded_process_exit(ri, std::time::Duration::from_secs(30)) {
            // The child monitor owns the actual exit code. Do not claim a clean
            // exit just because the process disappeared after a signal.
            crate::lookup_cache_store::await_finish(ri.pid);
            return true;
        }
        if !running_instance_matches_live_process(ri) { crate::lookup_cache_store::await_finish(ri.pid); return true; }
        let stopped = CommandExt::creation_flags(&mut Command::new("taskkill"), 0x08000000)
            .args(["/F", "/T", "/PID", &ri.pid.to_string()])
            .output()
            .map(|output| {
                (output.status.success()
                    && wait_for_recorded_process_exit(ri, std::time::Duration::from_secs(3)))
                    || !running_instance_matches_live_process(ri)
            })
            .unwrap_or_else(|_| !running_instance_matches_live_process(ri));
        if stopped { crate::lookup_cache_store::finish(ri.pid, false); }
        stopped
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        terminate_unix_process(ri)
    }
}

pub(crate) fn terminate_all_servers_for_exit(app: &tauri::AppHandle) -> Vec<String> {
    let state = app.state::<AppState>();
    let running = state.running.lock().unwrap().clone();
    let mut failures = Vec::new();

    for (instance_id, recorded) in running {
        let checkpoint_resume_phase =
            checkpoint_before_termination_blocking(app, &instance_id, &recorded);
        if !terminate_running_instance(&recorded) {
            state.checkpoint_coordinator.request_stop(&instance_id, recorded.pid, false);
            if let Some(ready_phase) = checkpoint_resume_phase {
                if let Ok(status) = state.checkpoint_coordinator.resume_after_stop_failure(
                    &instance_id,
                    recorded.pid,
                    ready_phase,
                ) {
                    emit_checkpoint_status(app, &status);
                }
            }
            failures.push(format!("{instance_id} (PID {})", recorded.pid));
            continue;
        }
        if let Ok(status) = state
            .checkpoint_coordinator
            .mark_stopped(&instance_id, recorded.pid)
        {
            emit_checkpoint_status(app, &status);
        }

        let removed = {
            let mut current = state.running.lock().unwrap();
            if current
                .get(&instance_id)
                .is_some_and(|candidate| candidate.pid == recorded.pid)
            {
                current.remove(&instance_id)
            } else {
                None
            }
        };
        if let Some(removed) = removed {
            let _ = crate::commands::telemetry::finish_run_session(
                removed.telemetry_session_id.as_deref(),
                None,
                "app-exit",
            );
        }
    }

    let remaining_ids = state
        .running
        .lock()
        .unwrap()
        .keys()
        .cloned()
        .collect::<std::collections::HashSet<_>>();
    state
        .restored_runtime_instances
        .lock()
        .unwrap()
        .retain(|id, _| remaining_ids.contains(id));
    failures
}

fn checkpoint_before_termination_blocking(
    app: &tauri::AppHandle,
    instance_id: &str,
    running: &RunningInstance,
) -> Option<crate::checkpoint::CheckpointPhase> {
    let operation = crate::engine_process::termination_lock(running.pid);
    let _operation = operation.lock().unwrap();
    let state = app.state::<AppState>();
    let coordinator = state.checkpoint_coordinator.clone();
    coordinator.request_stop(instance_id, running.pid, true);
    if !coordinator.gate_active(instance_id) {
        let router = state.proxy_router_runtime.lock().unwrap().clone();
        crate::lookup_cache_store::drain(running, || router.as_ref().map(|r| r.target_snapshot(instance_id).active_requests as u32).unwrap_or(0));
        return None;
    }
    let current_phase = coordinator.status(instance_id).map(|status| status.phase);
    let resume_phase = match current_phase {
        Some(
            phase @ (crate::checkpoint::CheckpointPhase::Ready
            | crate::checkpoint::CheckpointPhase::ReadyCold),
        ) => phase,
        Some(
            crate::checkpoint::CheckpointPhase::Starting
            | crate::checkpoint::CheckpointPhase::EngineHealthy
            | crate::checkpoint::CheckpointPhase::Restoring
            | crate::checkpoint::CheckpointPhase::RestartRequired,
        ) => {
            if let Ok(status) = coordinator.skip_save_not_ready(instance_id, running.pid) {
                emit_checkpoint_status(app, &status);
            }
            return None;
        }
        _ => return None,
    };
    let draining = match coordinator.begin_draining(instance_id, running.pid) {
        Ok(status) => status,
        Err(error) => {
            eprintln!("Checkpoint drain transition failed for {instance_id}: {error}");
            return None;
        }
    };
    emit_checkpoint_status(app, &draining);

    let registered = match coordinator.registered_checkpoint(instance_id, running.pid) {
        Ok(Some(registered)) => registered,
        Ok(None) => {
            let error = crate::checkpoint::CheckpointStoreError::new(
                CheckpointReasonCode::FingerprintUnavailable,
                "checkpoint fingerprint was not registered",
            );
            if let Ok(status) = coordinator.fail_save_setup(instance_id, running.pid, error, 0) {
                emit_checkpoint_status(app, &status);
            }
            return Some(resume_phase);
        }
        Err(error) => {
            eprintln!("Checkpoint registration lookup failed for {instance_id}: {error}");
            return Some(resume_phase);
        }
    };
    let Some(config) = running.launch_config.clone() else {
        let error = crate::checkpoint::CheckpointStoreError::new(
            CheckpointReasonCode::UnsupportedConfiguration,
            "checkpoint launch configuration was unavailable",
        );
        if let Ok(status) = coordinator.fail_save_setup(instance_id, running.pid, error, 0) {
            emit_checkpoint_status(app, &status);
        }
        return Some(resume_phase);
    };
    let proxy_runtime = state.proxy_router_runtime.lock().unwrap().clone();
    let pid = running.pid;
    let started = std::time::Instant::now();
    let probe_client = match LlamaSlotClient::new(&config, CHECKPOINT_PROBE_TIMEOUT) {
        Ok(client) => client,
        Err(error) => {
            if let Ok(status) = coordinator.fail_save_setup(
                instance_id,
                pid,
                error,
                started.elapsed().as_millis() as u64,
            ) {
                emit_checkpoint_status(app, &status);
            }
            return Some(resume_phase);
        }
    };
    let result = loop {
        let active_requests = proxy_runtime
            .as_ref()
            .map(|runtime| runtime.target_snapshot(instance_id).active_requests)
            .unwrap_or(0);
        let slots = match probe_client.slots() {
            Ok(slots) => slots,
            Err(error) => {
                break coordinator.fail_save_setup(
                    instance_id,
                    pid,
                    error,
                    started.elapsed().as_millis() as u64,
                )
            }
        };
        if active_requests == 0 && slots.iter().all(|slot| !slot.is_processing) {
            let (fingerprint, policy) = &registered;
            let save_client = match LlamaSlotClient::new(&config, CHECKPOINT_SLOT_OPERATION_TIMEOUT)
            {
                Ok(client) => client,
                Err(error) => {
                    break coordinator.fail_save_setup(
                        instance_id,
                        pid,
                        error,
                        started.elapsed().as_millis() as u64,
                    )
                }
            };
            break coordinator.save_before_stop(
                instance_id,
                pid,
                fingerprint,
                policy,
                &save_client,
            );
        }
        if started.elapsed() >= CHECKPOINT_DRAIN_TIMEOUT {
            break coordinator.skip_save_busy(
                instance_id,
                pid,
                started.elapsed().as_millis() as u64,
            );
        }
        std::thread::sleep(CHECKPOINT_DRAIN_POLL);
    };
    match result {
        Ok(status) => emit_checkpoint_status(app, &status),
        Err(error) => eprintln!("Checkpoint save failed for {instance_id}: {error}"),
    }
    Some(resume_phase)
}

async fn checkpoint_before_termination(
    app: &tauri::AppHandle,
    instance_id: &str,
    running: &RunningInstance,
) -> Option<crate::checkpoint::CheckpointPhase> {
    let app = app.clone();
    let instance_id = instance_id.to_string();
    let instance_id_for_error = instance_id.clone();
    let running = running.clone();
    match tokio::task::spawn_blocking(move || {
        checkpoint_before_termination_blocking(&app, &instance_id, &running)
    })
    .await
    {
        Ok(resume_phase) => resume_phase,
        Err(error) => {
            eprintln!("Checkpoint stop task failed for {instance_id_for_error}: {error}");
            None
        }
    }
}

pub async fn stop_server(
    instance_id: String,
    state: tauri::State<'_, AppState>,
    app: tauri::AppHandle,
) -> Result<(), String> {
    let operation = instance_operation_lock(state.inner(), &instance_id);
    let _operation = operation.lock().await;
    stop_server_impl(instance_id, state, app).await
}

async fn stop_server_impl(
    instance_id: String,
    state: tauri::State<'_, AppState>,
    app: tauri::AppHandle,
) -> Result<(), String> {
    stop_owned_server(instance_id, state, app, None).await
}

async fn stop_owned_server(
    instance_id: String,
    state: tauri::State<'_, AppState>,
    app: tauri::AppHandle,
    guard: Option<service_ops::IdleGuard>,
) -> Result<(), String> {
    let ri = if guard.is_some() {
        state.running.lock().unwrap().get(&instance_id).cloned().ok_or("Instance already stopped")?
    } else {
        // Manual stop also synchronizes deletion of an already stopped instance.
        let Some(ri) = state.running.lock().unwrap().get(&instance_id).cloned() else {
            return Ok(());
        };
        ri
    };
    let process = ri.process();
    let runtime_managed = state
        .runtime_managed_instances
        .lock()
        .unwrap()
        .get(&instance_id)
        == Some(&process);
    // Keep the router lease through the existing stop/checkpoint path. The independent
    // runtime acquires a second lease on its own router under its lifecycle lock.
    let _lease = if let Some(expected) = guard.clone() {
        let router = state.proxy_router_runtime.lock().unwrap().clone();
        let run = ri.clone();
        tokio::task::spawn_blocking(move || service_ops::final_idle_check(&run, &expected, router))
            .await.map_err(|e| e.to_string())??
    } else { None };
    if crate::runtime_service::manages_instances() && runtime_managed {
        if let Some(expected) = guard {
            crate::runtime_service::stop_idle_instance(instance_id.clone(), expected).await?;
        } else {
            crate::runtime_service::stop_instance(instance_id.clone()).await?;
        }
        crate::runtime_service::instance_ownership_changed();
        let removed = {
            let mut running = state.running.lock().unwrap();
            if running.get(&instance_id).is_some_and(|current| !process.matches(current)) {
                return Ok(());
            }
            running.remove(&instance_id)
        };
        // Keep the last daemon owner so a late subscriber can observe this stop.
        if removed.is_some() {
            forget_log_attachment(state.inner(), &instance_id, &process);
            crate::commands::config::update_and_persist(&state, |global| {
                if global
                    .running
                    .get(&instance_id)
                    .is_some_and(|current| process.matches(current))
                {
                    global.running.remove(&instance_id);
                }
            })?;
        }
        app.emit(
            "server-stopped",
            serde_json::json!({
                "instanceId": instance_id,
                "expected": true,
                "reason": "manual-stop",
                "exitCode": null,
            }),
        )
        .ok();
        return Ok(());
    }
    state
        .runtime_managed_instances
        .lock()
        .unwrap()
        .remove(&instance_id);
    if !running_instance_matches_live_process(&ri) {
        cleanup_running_instance(&app, &instance_id, &process, "identity-mismatch");
        return Ok(());
    }
    let checkpoint_resume_phase = checkpoint_before_termination(&app, &instance_id, &ri).await;
    if terminate_running_instance(&ri) {
        if let Ok(status) = state.checkpoint_coordinator.mark_stopped(&instance_id, ri.pid) {
            emit_checkpoint_status(&app, &status);
        }
        let removed = {
            let mut running = state.running.lock().unwrap();
            if running
                .get(&instance_id)
                .is_some_and(|current| process.matches(current))
            {
                running.remove(&instance_id)
            } else {
                None
            }
        };
        let Some(removed) = removed else {
            return Ok(());
        };
        forget_log_attachment(state.inner(), &instance_id, &process);
        let _ = crate::commands::telemetry::finish_run_session(
            removed.telemetry_session_id.as_deref(),
            None,
            "manual-stop",
        );
        let persist_result = crate::commands::config::update_and_persist(&state, |global| {
            if global.running.get(&instance_id).is_some_and(|current| process.matches(current)) {
                global.running.remove(&instance_id);
            }
        });
        app.emit(
            "server-stopped",
            serde_json::json!({
                "instanceId": instance_id,
                "expected": true,
                "reason": "manual-stop",
                "exitCode": null,
            }),
        )
        .ok();
        persist_result.map_err(|error| {
            format!("Server stopped, but its runtime state could not be persisted: {error}")
        })
    } else {
        if let Some(ready_phase) = checkpoint_resume_phase {
            if let Ok(status) = state.checkpoint_coordinator.resume_after_stop_failure(
                &instance_id,
                ri.pid,
                ready_phase,
            ) {
                emit_checkpoint_status(&app, &status);
            }
        }
        state.checkpoint_coordinator.request_stop(&instance_id, ri.pid, false);
        // Process is still running; do not emit server-stopped so the frontend stays running.
        // The monitor thread cleans up when the process actually exits.
        Err("无法终止进程".into())
    }
}

fn is_recorded_process_alive(pid: u32) -> bool {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return false;
            }
            CloseHandle(handle);
            true
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        unsafe { libc::kill(pid as i32, 0) == 0 }
    }
}

pub(crate) fn read_process_identity(pid: u32) -> Option<(u64, std::path::PathBuf)> {
    #[cfg(target_os = "windows")]
    {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;
        use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
        use windows_sys::Win32::System::Threading::{
            GetProcessTimes, OpenProcess, QueryFullProcessImageNameW,
            PROCESS_QUERY_LIMITED_INFORMATION,
        };

        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return None;
            }

            let mut creation_time = FILETIME::default();
            let mut exit_time = FILETIME::default();
            let mut kernel_time = FILETIME::default();
            let mut user_time = FILETIME::default();
            let times_ok = GetProcessTimes(
                handle,
                &mut creation_time,
                &mut exit_time,
                &mut kernel_time,
                &mut user_time,
            ) != 0;
            let mut path_buffer = vec![0_u16; 32_768];
            let mut path_len = path_buffer.len() as u32;
            let path_ok =
                QueryFullProcessImageNameW(handle, 0, path_buffer.as_mut_ptr(), &mut path_len) != 0;
            CloseHandle(handle);
            if !times_ok || !path_ok || path_len == 0 {
                return None;
            }

            let windows_ticks =
                ((creation_time.dwHighDateTime as u64) << 32) | creation_time.dwLowDateTime as u64;
            const WINDOWS_TO_UNIX_EPOCH_TICKS: u64 = 116_444_736_000_000_000;
            let start_time = windows_ticks.saturating_sub(WINDOWS_TO_UNIX_EPOCH_TICKS) / 10_000_000;
            let executable =
                std::path::PathBuf::from(OsString::from_wide(&path_buffer[..path_len as usize]));
            Some((start_time, executable))
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        let pid = Pid::from_u32(pid);
        let mut system = System::new();
        system.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
        let process = system.process(pid)?;
        Some((process.start_time(), process.exe()?.to_path_buf()))
    }
}

fn normalized_executable_path(path: &std::path::Path) -> String {
    let normalized = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    path_identity_key(&normalized)
}

fn process_identity_matches(
    running: &RunningInstance,
    actual_start_time: u64,
    actual_executable: &std::path::Path,
) -> bool {
    !running.executable_path.trim().is_empty()
        && running.start_time == actual_start_time
        && normalized_executable_path(std::path::Path::new(&running.executable_path))
            == normalized_executable_path(actual_executable)
}

pub(crate) fn running_instance_matches_live_process(running: &RunningInstance) -> bool {
    read_process_identity(running.pid)
        .map(|(start_time, executable)| process_identity_matches(running, start_time, &executable))
        .unwrap_or(false)
}

fn cleanup_running_instance(
    app: &tauri::AppHandle,
    instance_id: &str,
    process: &InstanceProcess,
    reason: &str,
) -> bool {
    let state = app.state::<AppState>();
    let removed = take_exited_instance(&mut state.running.lock().unwrap(), instance_id, process);
    let Some(ri) = removed else {
        return false;
    };
    mark_checkpoint_unexpected_exit(state.inner(), app, instance_id, process.pid);
    forget_log_attachment(state.inner(), instance_id, process);
    let _ = crate::commands::telemetry::finish_run_session(
        ri.telemetry_session_id.as_deref(),
        None,
        reason,
    );
    if let Err(error) = crate::commands::config::update_and_persist(&state, |global| {
        take_exited_instance(&mut global.running, instance_id, process);
    }) {
        eprintln!("Failed to persist cleanup for {instance_id}: {error}");
    }
    let _ = app.emit(
        "server-stopped",
        serde_json::json!({
            "instanceId": instance_id,
            "reason": reason,
            "expected": false,
            "exitCode": null,
        }),
    );
    true
}

fn browser_url_for_host(
    host: &str,
    port: u16,
    use_tls: bool,
    api_prefix: &str,
) -> Result<String, String> {
    let normalized = if host == "0.0.0.0" || host == "::" {
        "localhost".to_string()
    } else {
        host.trim().to_string()
    };
    if normalized.is_empty() {
        return Err("Invalid host: empty".into());
    }
    if normalized.parse::<std::net::IpAddr>().is_ok() {
        return Ok(crate::utils::service_url(
            if use_tls { "https" } else { "http" },
            &normalized,
            port,
            api_prefix,
            "",
        ));
    }
    let valid_hostname = normalized
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '.'))
        && normalized
            .split('.')
            .all(|label| !label.is_empty() && !label.starts_with('-') && !label.ends_with('-'));
    if !valid_hostname {
        return Err(format!("Invalid host: {}", host));
    }
    Ok(crate::utils::service_url(
        if use_tls { "https" } else { "http" },
        &normalized,
        port,
        api_prefix,
        "",
    ))
}

pub async fn open_browser(
    host: String,
    port: u16,
    use_tls: Option<bool>,
    api_prefix: Option<String>,
    instance_id: Option<String>,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let launch_config = instance_id.as_deref().and_then(|instance_id| {
        state
            .running
            .lock()
            .unwrap()
            .get(instance_id)
            .and_then(|running| running.launch_config.clone())
    });
    let url = browser_url_for_host(
        launch_config
            .as_ref()
            .map(|config| config.host.as_str())
            .unwrap_or(&host),
        launch_config
            .as_ref()
            .map(|config| config.port)
            .unwrap_or(port),
        launch_config
            .as_ref()
            .map(|config| effective_server_scheme(config) == "https")
            .unwrap_or_else(|| use_tls.unwrap_or(false)),
        launch_config
            .as_ref()
            .map(|config| config.api_prefix.as_str())
            .unwrap_or_else(|| api_prefix.as_deref().unwrap_or("")),
    )?;
    #[cfg(target_os = "windows")]
    {
        std::os::windows::process::CommandExt::creation_flags(
            &mut std::process::Command::new("explorer.exe"),
            0x08000000,
        )
        .arg(&url)
        .spawn()
        .map_err(|e| format!("{}", e))?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(&url)
            .spawn()
            .map_err(|e| format!("{}", e))?;
    }
    #[cfg(target_os = "linux")]
    {
        crate::process_environment::external_command("xdg-open")
            .arg(&url)
            .spawn()
            .map_err(|e| format!("{}", e))?;
    }
    Ok(())
}

pub async fn test_connection(
    instance_id: String,
    state: tauri::State<'_, AppState>,
) -> Result<String, String> {
    let launch_config = running_launch_config(state.inner(), &instance_id)?;
    let api_key = effective_api_key(&launch_config);
    let endpoint_host = launch_config.host.as_str();
    let endpoint_port = launch_config.port;
    let connect_host = if endpoint_host == "0.0.0.0" || endpoint_host == "::" {
        "localhost"
    } else {
        endpoint_host
    };
    let scheme = effective_server_scheme(&launch_config);
    let prefix = launch_config.api_prefix.as_str();
    if crate::qwenox::enabled(&launch_config) {
        crate::qwenox::status::check(launch_config).await?;
        return Ok("Qwenox ready".into())
    }
    if crate::fastflowlm::is_flm(&launch_config) {
        let status=crate::flm_control::status(launch_config).await?;
        return if status["ready"]==true {Ok("FastFlowLM ready".into())} else {Err("FastFlowLM: model identity not confirmed".into())}
    }
    if crate::gufo::is_gufo(&launch_config) {
        let url = crate::utils::service_url(scheme, connect_host, endpoint_port, prefix, "/ready");
        let body = http_get(&url, (!api_key.is_empty()).then_some(api_key.as_str()))
            .timeout(std::time::Duration::from_secs(3)).send().await
            .and_then(|response| response.error_for_status()).map_err(|e| e.to_string())?
            .json::<serde_json::Value>().await.map_err(|e| e.to_string())?;
        return if crate::gufo::ready_model(&body, &launch_config.alias) {
            Ok("✓ Gufo 模型已就绪".into())
        } else {
            Err("Gufo 尚未就绪或服务模型与实例配置不匹配".into())
        };
    }
    let health_url =
        crate::utils::service_url(scheme, connect_host, endpoint_port, prefix, "/health");
    let health_status = match http_get(
        &health_url,
        (!api_key.is_empty()).then_some(api_key.as_str()),
    )
    .timeout(std::time::Duration::from_secs(3))
    .send()
    .await
    {
        Ok(resp) if resp.status().is_success() => Ok(resp.status()),
        Ok(resp) => Err(format!("HTTP {}", resp.status())),
        Err(e) => Err(e.to_string()),
    };

    if health_status.is_ok() {
        return classify_test_connection_result(health_status, Err("not checked".to_string()));
    }

    let models_url =
        crate::utils::service_url(scheme, connect_host, endpoint_port, prefix, "/v1/models");
    let models_status = match http_get(
        &models_url,
        (!api_key.is_empty()).then_some(api_key.as_str()),
    )
    .timeout(std::time::Duration::from_secs(3))
    .send()
    .await
    {
        Ok(resp) if resp.status().is_success() => Ok(resp.status()),
        Ok(resp) => Err(format!("HTTP {}", resp.status())),
        Err(e) => Err(e.to_string()),
    };

    classify_test_connection_result(health_status, models_status)
}

fn classify_test_connection_result(
    health: Result<reqwest::StatusCode, String>,
    models: Result<reqwest::StatusCode, String>,
) -> Result<String, String> {
    if health.is_ok() {
        return Ok("✓ 连接成功，服务正常".into());
    }

    if models.is_ok() {
        return Ok(format!(
            "连接成功，OpenAI API 可访问（/health 返回：{}）",
            health.unwrap_err()
        ));
    }

    Err(format!(
        "服务健康检查失败：{}；/v1/models 也失败：{}",
        health.unwrap_err(),
        models.unwrap_err()
    ))
}

pub async fn check_port(port: u16, host: Option<String>) -> Result<bool, String> {
    let bind_host = host
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("127.0.0.1");
    match tokio::net::TcpListener::bind((bind_host, port)).await {
        Ok(_) => Ok(true),
        Err(_) => Ok(false),
    }
}

// System performance metrics via sysinfo.

struct SystemSampler {
    system: System,
    snapshot: Option<(std::time::Instant, GpuSystemSnapshot)>,
}

static SYSINFO_CACHE: LazyLock<Mutex<SystemSampler>> = LazyLock::new(|| {
    Mutex::new(SystemSampler {
        system: System::new_all(),
        snapshot: None,
    })
});
#[derive(Clone)]
struct GpuSystemSnapshot {
    cpu_percent: Option<f32>,
    gpu_temperature_c: Option<f64>,
    gpu_power_w: Option<f64>,
    gpu_board_power_w: Option<f64>,
    gpu_percent: Option<f32>,
    vram_used_mb: Option<f64>,
    vram_total_mb: Option<f64>,
    memory_mb: Option<f64>,
    gpu_vendor: Option<String>,
    gpu_name: Option<String>,
    system_cpu_percent: Option<f32>,
    system_memory_total_mb: Option<f64>,
    system_memory_used_mb: Option<f64>,
}

/// Collect GPU + system-level metrics. Uses cached System instance, no sleep.
fn collect_gpu_and_system() -> GpuSystemSnapshot {
    let mut guard = SYSINFO_CACHE.lock().unwrap();
    if let Some((sampled_at, snapshot)) = &guard.snapshot {
        if sampled_at.elapsed() < std::time::Duration::from_secs(1) {
            return snapshot.clone();
        }
    }
    guard.system.refresh_cpu_all();
    guard.system.refresh_memory();
    let (sys_cpu, sys_mem_total, sys_mem_used) = get_system_level_metrics(&guard.system);

    let snapshot = if let Some(m) = adlx::collect_metrics() {
        GpuSystemSnapshot {
            cpu_percent: m.cpu_percent,
            gpu_power_w: m.gpu_power_w,
            gpu_percent: m.gpu_percent,
            gpu_temperature_c: m.gpu_temperature_c,
            gpu_board_power_w: m.gpu_board_power_w,
            vram_used_mb: m.vram_used_mb,
            vram_total_mb: m.vram_total_mb,
            memory_mb: m.memory_mb,
            gpu_vendor: Some("AMD".into()),
            gpu_name: m.gpu_name,
            system_cpu_percent: sys_cpu,
            system_memory_total_mb: sys_mem_total,
            system_memory_used_mb: sys_mem_used,
        }
    } else if let Some(m) = nvml::collect_metrics() {
        GpuSystemSnapshot {
            cpu_percent: None,
            gpu_power_w: m.gpu_power_w,
            gpu_percent: m.gpu_percent,
            gpu_temperature_c: m.gpu_temperature_c,
            gpu_board_power_w: None,
            vram_used_mb: m.vram_used_mb,
            vram_total_mb: m.vram_total_mb,
            memory_mb: None,
            gpu_vendor: Some("NVIDIA".into()),
            gpu_name: m.gpu_name,
            system_cpu_percent: sys_cpu,
            system_memory_total_mb: sys_mem_total,
            system_memory_used_mb: sys_mem_used,
        }
    } else {
        GpuSystemSnapshot {
            cpu_percent: None,
            gpu_power_w: None,
            gpu_percent: None,
            gpu_temperature_c: None,
            gpu_board_power_w: None,
            vram_used_mb: None,
            vram_total_mb: None,
            memory_mb: None,
            gpu_vendor: None,
            gpu_name: None,
            system_cpu_percent: sys_cpu,
            system_memory_total_mb: sys_mem_total,
            system_memory_used_mb: sys_mem_used,
        }
    };
    guard.snapshot = Some((std::time::Instant::now(), snapshot.clone()));
    snapshot
}

/// #6: Reuse the System instance to avoid repeated new -> refresh -> sleep -> refresh 300ms stalls.
fn get_process_metrics(sys: &mut System, pid: u32) -> (f32, f64) {
    let pid = Pid::from_u32(pid);
    sys.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
    sys.refresh_cpu_all();
    if let Some(p) = sys.process(pid) {
        let raw = p.cpu_usage();
        // Always normalize by CPU count because sysinfo reports total across all cores.
        let cpu = if sys.cpus().is_empty() {
            0.0
        } else {
            raw / sys.cpus().len() as f32
        };
        (cpu, p.memory() as f64 / (1024.0 * 1024.0))
    } else {
        (0.0, 0.0)
    }
}

fn get_system_level_metrics(sys: &System) -> (Option<f32>, Option<f64>, Option<f64>) {
    let cpu = Some(sys.global_cpu_usage().clamp(0.0, 100.0));
    let total_mb = Some(sys.total_memory() as f64 / (1024.0 * 1024.0));
    let used_mb = Some(sys.used_memory() as f64 / (1024.0 * 1024.0));
    (cpu, total_mb, used_mb)
}

pub async fn get_system_metrics(
    instance_id: String,
    state: tauri::State<'_, AppState>,
) -> Result<SystemMetrics, String> {
    let (pid, start_time) = {
        let running = state.running.lock().unwrap();
        let ri = running.get(&instance_id).ok_or("实例未运行")?;
        (ri.pid, ri.start_time)
    };
    let uptime = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
        - start_time;

    let result = tokio::task::spawn_blocking(move || {
        let gpu_system = collect_gpu_and_system();
        let mut proc_sys = System::new_all();
        let (cpu, mem) = get_process_metrics(&mut proc_sys, pid);
        SystemMetrics {
            cpu_percent: cpu,
            memory_mb: (mem * 10.0).round() / 10.0,
            uptime_secs: uptime,
            gpu_percent: gpu_system.gpu_percent,
            gpu_temperature_c: gpu_system.gpu_temperature_c,
            gpu_power_w: gpu_system.gpu_power_w,
            gpu_board_power_w: gpu_system.gpu_board_power_w,
            vram_used_mb: gpu_system.vram_used_mb,
            vram_total_mb: gpu_system.vram_total_mb,
            system_cpu_percent: gpu_system.system_cpu_percent,
            system_memory_total_mb: gpu_system.system_memory_total_mb,
            system_memory_used_mb: gpu_system.system_memory_used_mb,
            gpu_vendor: gpu_system.gpu_vendor,
            gpu_name: gpu_system.gpu_name,
        }
    })
    .await
    .map_err(|e| format!("系统指标采集失败: {}", e))?;
    Ok(result)
}

/// Global system health without requiring an instance. Shared by Dashboard,
/// Performance Monitoring, and Big Screen resource cards.
pub async fn get_system_health() -> Result<SystemMetrics, String> {
    let result = tokio::task::spawn_blocking(|| {
        let gpu_system = collect_gpu_and_system();
        SystemMetrics {
            cpu_percent: gpu_system
                .cpu_percent
                .unwrap_or(gpu_system.system_cpu_percent.unwrap_or(0.0)),
            memory_mb: gpu_system
                .memory_mb
                .unwrap_or(gpu_system.system_memory_used_mb.unwrap_or(0.0)),
            uptime_secs: 0,
            gpu_percent: gpu_system.gpu_percent,
            gpu_temperature_c: gpu_system.gpu_temperature_c,
            gpu_power_w: gpu_system.gpu_power_w,
            gpu_board_power_w: gpu_system.gpu_board_power_w,
            vram_used_mb: gpu_system.vram_used_mb,
            vram_total_mb: gpu_system.vram_total_mb,
            system_cpu_percent: gpu_system.system_cpu_percent,
            system_memory_total_mb: gpu_system.system_memory_total_mb,
            system_memory_used_mb: gpu_system.system_memory_used_mb,
            gpu_vendor: gpu_system.gpu_vendor,
            gpu_name: gpu_system.gpu_name,
        }
    })
    .await
    .map_err(|e| format!("系统指标采集失败: {}", e))?;
    Ok(result)
}

#[derive(serde::Serialize)]
pub struct SlotInfo {
    id: u32,
    is_processing: bool,
    n_ctx: u32,
}

fn http_get(url: &str, api_key: Option<&str>) -> reqwest::RequestBuilder {
    let req = SERVER_HTTP_CLIENT.get(url);
    if let Some(key) = api_key {
        req.header("Authorization", format!("Bearer {}", key))
    } else {
        req
    }
}

pub(crate) fn running_launch_config(state: &AppState, instance_id: &str) -> Result<InstanceConfig, String> {
    validate_instance_id(instance_id).map_err(|error| error.to_string())?;
    state
        .running
        .lock()
        .unwrap()
        .get(instance_id)
        .and_then(|running| running.launch_config.clone())
        .ok_or_else(|| "只能诊断由本应用启动且当前正在运行的实例".to_string())
}

fn probe_status_is_success(status: &Result<reqwest::StatusCode, String>) -> bool {
    status
        .as_ref()
        .map(|status| status.is_success())
        .unwrap_or(false)
}

pub async fn get_slots(
    instance_id: String,
    state: tauri::State<'_, AppState>,
) -> Result<Vec<SlotInfo>, String> {
    let config = running_launch_config(state.inner(), &instance_id)?;
    if crate::qwenox::enabled(&config) {
        let kv=crate::qwenox::status::check(config).await?;
        return Ok(crate::qwenox::status::slots(&kv).iter().map(|v|SlotInfo {
            id:v["id"].as_u64().unwrap_or(0) as u32,
            is_processing:v["is_processing"]==true,n_ctx:v["n_ctx"].as_u64().unwrap_or(0) as u32
        }).collect())
    }
    let h = if config.host == "0.0.0.0" || config.host == "::" {
        "localhost"
    } else {
        &config.host
    };
    let url = crate::utils::service_url(
        effective_server_scheme(&config),
        h,
        config.port,
        &config.api_prefix,
        "/slots",
    );
    let api_key = effective_api_key(&config);
    let resp = http_get(&url, (!api_key.is_empty()).then_some(api_key.as_str()))
        .send()
        .await
        .map_err(|e| format!("请求失败: {}", e))?;
    let arr: Vec<serde_json::Value> = resp.json().await.unwrap_or_default();
    Ok(arr
        .iter()
        .enumerate()
        .map(|(i, v)| SlotInfo {
            id: v.get("id").and_then(|s| s.as_u64()).unwrap_or(i as u64) as u32,
            is_processing: v
                .get("is_processing")
                .and_then(|s| s.as_bool())
                .unwrap_or(false),
            n_ctx: v.get("n_ctx").and_then(|s| s.as_u64()).unwrap_or(0) as u32,
        })
        .collect())
}

#[derive(serde::Serialize)]
pub struct MetricsInfo {
    pub tokens_per_sec: f64,
    pub prompt_tokens: u64,
    pub gen_tokens: u64,
    pub decode_calls_total: Option<u64>,
    pub max_tokens_observed: u64,
    pub prompt_tokens_per_sec: f64,
    pub requests_processing: u64,
    pub requests_deferred: u64,
    pub busy_slots_per_decode: Option<f64>,
    #[serde(flatten)]
    pub engine_counters: crate::commands::telemetry::EngineCounters,
}

pub async fn get_metrics(
    instance_id: String,
    state: tauri::State<'_, AppState>,
) -> Result<Option<MetricsInfo>, String> {
    let config = running_launch_config(state.inner(), &instance_id)?;
    if crate::qwenox::enabled(&config) {
        return tokio::task::spawn_blocking(move||{
            let client=reqwest::blocking::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build().ok()?;
            crate::qwenox::status::sample(&client,&config).map(|m|MetricsInfo{engine_counters:m.engine_counters,tokens_per_sec:m.tokens_per_sec,prompt_tokens:m.prompt_tokens,gen_tokens:m.gen_tokens,decode_calls_total:None,max_tokens_observed:m.max_tokens_observed,prompt_tokens_per_sec:m.prompt_tokens_per_sec,requests_processing:m.requests_processing,requests_deferred:m.requests_deferred,busy_slots_per_decode:None})
        }).await.map_err(|e|e.to_string())
    }
    let h = if config.host == "0.0.0.0" || config.host == "::" {
        "localhost"
    } else {
        &config.host
    };
    let url = crate::utils::service_url(
        effective_server_scheme(&config),
        h,
        config.port,
        &config.api_prefix,
        "/metrics",
    );
    let api_key = effective_api_key(&config);
    let resp = match http_get(&url, (!api_key.is_empty()).then_some(api_key.as_str()))
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => r,
        Ok(r) if r.status().as_u16() == 404 => return Ok(None),
        _ => return Ok(None),
    };
    let body = resp.text().await.map_err(|e| format!("读取失败: {}", e))?;
    let sample = parse_llama_metric_sample(&body)?;
    Ok(Some(MetricsInfo {
        engine_counters: sample.engine_counters,
        tokens_per_sec: sample.tokens_per_sec,
        prompt_tokens: sample.prompt_tokens,
        gen_tokens: sample.gen_tokens,
        decode_calls_total: sample.decode_calls_total,
        max_tokens_observed: sample.max_tokens_observed,
        prompt_tokens_per_sec: sample.prompt_tokens_per_sec,
        requests_processing: sample.requests_processing,
        requests_deferred: sample.requests_deferred,
        busy_slots_per_decode: sample.busy_slots_per_decode,
    }))
}

fn parse_llama_metric_sample(
    body: &str,
) -> Result<crate::commands::telemetry::LlamaMetricSample, String> {
    let extract = |key: &str| metric_value(body, key)
        .ok_or_else(|| format!("Missing or invalid llama metric: {key}"));
    Ok(crate::commands::telemetry::LlamaMetricSample {
        engine_counters: crate::commands::telemetry::EngineCounters {
            draft_proposed_total: metric_value(body, "llamacpp:spec_decode_num_draft_tokens_total").map(|n| n as u64),
            draft_accepted_total: metric_value(body, "llamacpp:spec_decode_num_accepted_tokens_total").map(|n| n as u64),
            draft_rounds_total: metric_value(body, "llamacpp:spec_decode_num_drafts_total").map(|n| n as u64),
            device_lost_total: metric_value(body, "gufo_device_lost_total").map(|n| n as u64),
            engine_queue_seconds_total: metric_value(body, "gufo_request_queue_seconds_sum"),
            engine_queue_count: metric_value(body, "gufo_request_queue_seconds_count").map(|n| n as u64),
        },
        tokens_per_sec: extract("llamacpp:predicted_tokens_seconds")?,
        prompt_tokens: extract("llamacpp:prompt_tokens_total")? as u64,
        gen_tokens: extract("llamacpp:tokens_predicted_total")? as u64,
        decode_calls_total: extract("llamacpp:n_decode_total").ok().map(|n| n as u64),
        max_tokens_observed: extract("llamacpp:n_tokens_max")? as u64,
        prompt_tokens_per_sec: extract("llamacpp:prompt_tokens_seconds")?,
        prompt_seconds_total: metric_value(body, "llamacpp:prompt_seconds_total"),
        requests_processing: extract("llamacpp:requests_processing")? as u64,
        requests_deferred: extract("llamacpp:requests_deferred")? as u64,
        busy_slots_per_decode: extract("llamacpp:n_busy_slots_per_decode").ok(),
    })
}

// Restore logs and monitoring after app restart.

/// Reconnects log capture and metrics push for instances that are still running after app restart.
/// stdout/stderr pipes are unavailable after restart, so read from the log file in tail mode.
/// Also creates a new history session to continue recording.
pub fn register_restored_runtime_instance(
    app: &tauri::AppHandle,
    instance_id: &str,
    record: &RunningInstance,
) -> Option<Arc<InstanceProcess>> {
    let state = app.state::<AppState>();
    let owner = record.process();
    let running = state.running.lock().unwrap();
    if !running.get(instance_id).is_some_and(|current| owner.matches(current)) {
        return None;
    }
    let mut attached = state.restored_runtime_instances.lock().unwrap();
    if attached.get(instance_id).map(Arc::as_ref) == Some(&owner) {
        return None;
    }
    let attachment = Arc::new(owner);
    attached.insert(instance_id.to_owned(), Arc::clone(&attachment));
    Some(attachment)
}

pub(crate) fn forget_log_attachment(state: &AppState, instance_id: &str, owner: &InstanceProcess) {
    let mut attached = state.restored_runtime_instances.lock().unwrap();
    if attached.get(instance_id).map(Arc::as_ref) == Some(owner) {
        attached.remove(instance_id);
    }
}

pub fn reconnect_running_instance(
    instance_id: &str,
    process: Arc<InstanceProcess>,
    config: &InstanceConfig,
    config_dir: &std::path::Path,
    app: tauri::AppHandle,
) {
    reconnect_instance_logs(instance_id, RestoredLogOwner::Desktop(Arc::clone(&process), config.engine_kind), config_dir, app.clone());

    // Metrics recovery: restart monitor_loop and keep recording with the new session.
    {
        let app_metrics = app.clone();
        let id_metrics = instance_id.to_string();
        let host_m = if config.host == "0.0.0.0" {
            "localhost".to_string()
        } else {
            config.host.clone()
        };
        let endpoint_base = crate::utils::service_url(
            effective_server_scheme(config),
            &host_m,
            config.port,
            &config.api_prefix,
            "",
        );
        let ak = effective_api_key(config);
        let telemetry_session_id = crate::commands::telemetry::latest_open_session_id(&id_metrics)
            .ok()
            .flatten();
        let workload =
            crate::commands::telemetry::session_workload(telemetry_session_id.as_deref())
                .unwrap_or(ModelWorkload::Inference);
        let launch_config = config.clone();
        std::thread::spawn(move || {
            monitor_loop(
                &id_metrics,
                process,
                MonitorLoopConfig {
                    endpoint_base,
                    api_key: ak,
                    telemetry_session_id,
                    workload,
                    launch_config,
                },
                app_metrics,
            );
        });
    }
}

/// Replays and tails a runtime-service-owned instance log without starting a
/// second lifecycle or metrics monitor in the GUI process.
pub fn reconnect_runtime_instance_logs(
    instance_id: &str,
    attachment: Arc<InstanceProcess>,
    config_dir: &std::path::Path,
    app: tauri::AppHandle,
) {
    reconnect_instance_logs(instance_id, RestoredLogOwner::Runtime(attachment), config_dir, app);
}

enum RestoredLogOwner {
    Desktop(Arc<InstanceProcess>, crate::gufo::EngineKind),
    Runtime(Arc<InstanceProcess>),
}

fn reconnect_instance_logs(
    instance_id: &str,
    owner: RestoredLogOwner,
    config_dir: &std::path::Path,
    app: tauri::AppHandle,
) {
    if let Err(error) = validate_instance_id(instance_id) {
        eprintln!("Refusing to reconnect an invalid instance log path: {error}");
        return;
    }
    let log_path = config_dir.join("logs").join(format!("{}.log", instance_id));
    let id_log = instance_id.to_string();
    let (process, engine) = match owner {
        RestoredLogOwner::Runtime(process) => {
            std::thread::spawn(move || tail_log_file_read_only(&log_path, &id_log, process, app));
            return;
        }
        RestoredLogOwner::Desktop(process, engine) => (process, engine),
    };
    let telemetry_session_id = crate::commands::telemetry::latest_open_session_id(&id_log)
        .ok()
        .flatten();
    let workload = crate::commands::telemetry::session_workload(telemetry_session_id.as_deref())
        .unwrap_or(ModelWorkload::Inference);
    std::thread::spawn(move || {
        tail_log_file(&log_path, &id_log, process, telemetry_session_id, PerfParser::new(workload, engine), None, app);
    });
}

// Performance analysis parser.

use std::collections::HashMap;

/// Performance profile for one inference task.
mod qwenox_requests;

#[derive(Clone, Default, serde::Serialize)]
struct TaskPerfState {
    slot_id: u32,
    task_id: u32,
    started_at_ms: i64,
    updated_at_ms: i64,
    n_decoded: u64,
    tg: f64,
    tg_3s: Option<f64>,
    /// Historical (generated tokens, tg) samples used for speed curves.
    history: Vec<(u64, f64)>,
    // Final summary.
    #[serde(skip_serializing_if = "Option::is_none")]
    cached_tokens: Option<u64>,
    prompt_tokens: Option<u64>,
    prompt_time_ms: Option<f64>,
    prompt_tps: Option<f64>,
    gen_tokens: Option<u64>,
    gen_time_ms: Option<f64>,
    gen_tps: Option<f64>,
    total_tokens: Option<u64>,
    total_time_ms: Option<f64>,
    input_tokens: Option<u64>,
    // Speculative decoding.
    spec_accept_rate: Option<f64>,
    spec_accepted: Option<u64>,
    spec_generated: Option<u64>,
    spec_gen_time_ms: Option<f64>,
    completed: bool,
}

#[derive(Debug, Clone)]
struct VectorTaskEvent {
    task_id: u32,
    workload: ModelWorkload,
    started_at: i64,
    completed_at: i64,
    duration_ms: f64,
    item_count: u64,
    input_tokens: Option<u64>,
}

/// Precompiled regex collection to avoid recompiling for every line.
struct PerfParser {
    engine: crate::gufo::EngineKind,
    workload: ModelWorkload,
    re_ids: regex_lite::Regex,
    re_launch: regex_lite::Regex,
    re_release: regex_lite::Regex,
    re_generation: regex_lite::Regex,
    re_tg_3s: regex_lite::Regex,
    re_prompt_progress: regex_lite::Regex,
    re_prompt: regex_lite::Regex,
    re_eval: regex_lite::Regex,
    re_total: regex_lite::Regex,
    re_draft: regex_lite::Regex,
    re_stats: regex_lite::Regex,
    re_stop_tokens: regex_lite::Regex,
}

impl PerfParser {
    fn new(workload: ModelWorkload, engine: crate::gufo::EngineKind) -> Self {
        PerfParser {
            engine, workload,
            re_ids: regex_lite::Regex::new(r"id\s+(\d+)\s*\|\s*task\s+(\d+)").unwrap(),
            re_launch: regex_lite::Regex::new(r"launch_slot_.*processing\s+task").unwrap(),
            re_release: regex_lite::Regex::new(r"slot\s+release.*id\s+\d+\s*\|\s*task\s+\d+\s*\|\s*stop").unwrap(),
            // llama.cpp v0.1.1+ reports `n_gen`; retain the older `n_decoded`
            // spelling so previously supported engines keep their live telemetry.
            re_generation: regex_lite::Regex::new(
                r"n_(?:gen|decoded)\s*=\s*(\d+).*?tg\s*=\s*([\d.]+)\s*t/s",
            )
            .unwrap(),
            re_tg_3s: regex_lite::Regex::new(r"tg_3s\s*=\s*([\d.]+)\s*t/s").unwrap(),
            re_prompt_progress: regex_lite::Regex::new(
                r"prompt processing,\s*n_tokens\s*=\s*(\d+).*?\bt\s*=\s*([\d.]+)\s*s\s*/\s*([\d.]+)\s*tokens per second",
            )
            .unwrap(),
            re_prompt: regex_lite::Regex::new(r"prompt eval time\s*=\s*([\d.]+)\s*ms\s*/\s*(\d+)\s*tokens.*?,\s*([\d.]+)\s*tokens per second\)").unwrap(),
            re_eval: regex_lite::Regex::new(r"eval time\s*=\s*([\d.]+)\s*ms\s*/\s*(\d+)\s*tokens.*?,\s*([\d.]+)\s*tokens per second\)").unwrap(),
            re_total: regex_lite::Regex::new(r"total time\s*=\s*([\d.]+)\s*ms\s*/\s*(\d+)\s*tokens").unwrap(),
            re_draft: regex_lite::Regex::new(r"draft acceptance\s*=\s*([\d.]+)\s*\(\s*(\d+)\s*accepted\s*/\s*(\d+)\s*generated\)").unwrap(),
            re_stats: regex_lite::Regex::new(r"statistics\s+draft-mtp.*?#gen tokens\s*=\s*(\d+).*?#acc tokens\s*=\s*(\d+).*?dur\(g\)\s*=\s*([\d.]+)").unwrap(),
            re_stop_tokens: regex_lite::Regex::new(
                r"stop processing:\s*n_tokens\s*=\s*(\d+)",
            )
            .unwrap(),
        }
    }

    fn extract_ids(&self, line: &str) -> Option<(u32, u32)> {
        self.re_ids.captures(line).and_then(|c| {
            let slot = c.get(1)?.as_str().parse::<u32>().ok()?;
            let task = c.get(2)?.as_str().parse::<u32>().ok()?;
            Some((slot, task))
        })
    }

    fn is_launch(&self, line: &str) -> bool {
        self.re_launch.is_match(line)
    }
    fn is_release(&self, line: &str) -> bool {
        self.re_release.is_match(line)
    }

    fn vector_event(&self, task: &TaskPerfState) -> Option<VectorTaskEvent> {
        if !self.workload.is_vector() || !task.completed || task.input_tokens.is_none() {
            return None;
        }
        Some(VectorTaskEvent {
            task_id: task.task_id,
            workload: self.workload,
            started_at: task.started_at_ms,
            completed_at: task.updated_at_ms,
            duration_ms: task.updated_at_ms.saturating_sub(task.started_at_ms) as f64,
            item_count: 1,
            input_tokens: task.input_tokens,
        })
    }
}

fn persist_completed_task(
    telemetry_session_id: Option<&str>,
    parser: &PerfParser,
    task: &TaskPerfState,
) -> Result<(), String> {
    if let Some(event) = parser.vector_event(task) {
        let record = crate::commands::telemetry::VectorActivityRecord {
            source: crate::commands::vector_metrics::VectorEventSource::Log,
            source_event_id: i64::from(event.task_id),
            workload: event.workload,
            endpoint: None,
            started_at: event.started_at,
            completed_at: event.completed_at,
            duration_ms: event.duration_ms,
            item_count: event.item_count,
            input_tokens: event.input_tokens,
            http_status: None,
            error_text: None,
        };
        crate::commands::telemetry::record_vector_activity(telemetry_session_id, &record)?;
        return Ok(());
    }
    if parser.workload.is_vector() {
        return Ok(());
    }

    let record = crate::commands::telemetry::InferenceRequestRecord {
        task_id: task.task_id,
        slot_id: task.slot_id,
        prompt_tokens: task.prompt_tokens,
        cached_tokens: task.cached_tokens,
        prompt_time_ms: task.prompt_time_ms,
        prompt_tps: task.prompt_tps,
        generated_tokens: task.gen_tokens,
        generation_time_ms: task.gen_time_ms,
        generation_tps: task.gen_tps,
        total_tokens: task.total_tokens,
        total_time_ms: task.total_time_ms,
        spec_accept_rate: task.spec_accept_rate,
        spec_accepted: task.spec_accepted,
        spec_generated: task.spec_generated,
        spec_gen_time_ms: task.spec_gen_time_ms,
    };
    crate::commands::telemetry::record_inference_request(telemetry_session_id, &record)
}

/// Parses one log line and updates task performance state. Returns whether perf-update should be emitted.
fn parse_perf_line(
    parser: &PerfParser,
    line: &str,
    tasks: &mut HashMap<u32, TaskPerfState>,
    last_completed: &mut Option<TaskPerfState>,
) -> bool {
    if parser.engine == crate::gufo::EngineKind::Qwenox {
        return qwenox_requests::parse(line,tasks,last_completed);
    }
    let Some((slot_id, task_id)) = parser.extract_ids(line) else {
        return false;
    };

    // Task creation.
    if parser.is_launch(line) {
        let timestamp = crate::commands::telemetry::current_time_ms();
        if tasks.len() >= MAX_TRACKED_PERF_TASKS {
            if let Some(oldest_task_id) = tasks
                .values()
                .min_by_key(|task| task.updated_at_ms)
                .map(|task| task.task_id)
            {
                tasks.remove(&oldest_task_id);
            }
        }
        tasks.insert(
            task_id,
            TaskPerfState {
                slot_id,
                task_id,
                started_at_ms: timestamp,
                updated_at_ms: timestamp,
                n_decoded: 0,
                tg: 0.0,
                tg_3s: None,
                history: Vec::new(),
                cached_tokens: None,
                prompt_tokens: None,
                prompt_time_ms: None,
                prompt_tps: None,
                gen_tokens: None,
                gen_time_ms: None,
                gen_tps: None,
                total_tokens: None,
                total_time_ms: None,
                input_tokens: None,
                spec_accept_rate: None,
                spec_accepted: None,
                spec_generated: None,
                spec_gen_time_ms: None,
                completed: false,
            },
        );
        return true;
    }

    let task = match tasks.get_mut(&task_id) {
        Some(t) => t,
        None => return false, // stale line from before app started
    };
    task.updated_at_ms = crate::commands::telemetry::current_time_ms();

    // Progress update.
    if let Some(c) = parser.re_generation.captures(line) {
        if let (Ok(n), Ok(tg)) = (
            c.get(1).unwrap().as_str().parse::<u64>(),
            c.get(2).unwrap().as_str().parse::<f64>(),
        ) {
            task.n_decoded = n;
            task.tg = tg;
            task.tg_3s = parser
                .re_tg_3s
                .captures(line)
                .and_then(|captures| captures.get(1))
                .and_then(|value| value.as_str().parse::<f64>().ok());
            if task.history.len() < 500 {
                task.history.push((n, tg));
            }
            return true;
        }
    }

    // Ongoing prompt processing. This is the only live throughput signal for
    // long prompts and vector workloads before the final timing summary.
    if let Some(c) = parser.re_prompt_progress.captures(line) {
        task.prompt_tokens = c.get(1).and_then(|m| m.as_str().parse::<u64>().ok());
        task.prompt_time_ms = c
            .get(2)
            .and_then(|m| m.as_str().parse::<f64>().ok())
            .map(|seconds| seconds * 1_000.0);
        task.prompt_tps = c.get(3).and_then(|m| m.as_str().parse::<f64>().ok());
        return true;
    }

    // Prompt phase summary.
    if let Some(c) = parser.re_prompt.captures(line) {
        task.prompt_time_ms = c.get(1).and_then(|m| m.as_str().parse::<f64>().ok());
        task.prompt_tokens = c.get(2).and_then(|m| m.as_str().parse::<u64>().ok());
        task.prompt_tps = c.get(3).and_then(|m| m.as_str().parse::<f64>().ok());
        return true;
    }

    // Generation phase summary.
    if let Some(c) = parser.re_eval.captures(line) {
        task.gen_time_ms = c.get(1).and_then(|m| m.as_str().parse::<f64>().ok());
        task.gen_tokens = c.get(2).and_then(|m| m.as_str().parse::<u64>().ok());
        task.gen_tps = c.get(3).and_then(|m| m.as_str().parse::<f64>().ok());
        return true;
    }

    // Total timing.
    if let Some(c) = parser.re_total.captures(line) {
        task.total_time_ms = c.get(1).and_then(|m| m.as_str().parse::<f64>().ok());
        task.total_tokens = c.get(2).and_then(|m| m.as_str().parse::<u64>().ok());
        return true;
    }

    // Speculative decoding.
    if let Some(c) = parser.re_draft.captures(line) {
        task.spec_accept_rate = c.get(1).and_then(|m| m.as_str().parse::<f64>().ok());
        task.spec_accepted = c.get(2).and_then(|m| m.as_str().parse::<u64>().ok());
        task.spec_generated = c.get(3).and_then(|m| m.as_str().parse::<u64>().ok());
        return true;
    }

    // Detailed draft-mtp statistics.
    if let Some(c) = parser.re_stats.captures(line) {
        task.spec_generated = c
            .get(1)
            .and_then(|m| m.as_str().parse::<u64>().ok())
            .or(task.spec_generated);
        task.spec_accepted = c
            .get(2)
            .and_then(|m| m.as_str().parse::<u64>().ok())
            .or(task.spec_accepted);
        task.spec_gen_time_ms = c.get(3).and_then(|m| m.as_str().parse::<f64>().ok());
        return true;
    }

    // Task completion.
    if parser.is_release(line) {
        task.input_tokens = parser
            .re_stop_tokens
            .captures(line)
            .and_then(|captures| captures.get(1))
            .and_then(|value| value.as_str().parse::<u64>().ok());
        task.completed = true;
        *last_completed = Some(task.clone());
        return true;
    }

    false
}

pub(crate) struct RuntimePerfTracker {
    instance_id: String,
    telemetry_session_id: Option<String>,
    workload: ModelWorkload,
    parser: PerfParser,
    tasks: HashMap<u32, TaskPerfState>,
    last_completed: Option<TaskPerfState>,
    last_recorded_task_id: Option<u32>,
    finished: bool,
}

// llama.cpp common/log.cpp prefixes lines with minutes.ss.mmm.uuu.
fn llama_log_us(line: &str) -> Option<u64> {
    let mut parts = line.split_ascii_whitespace().next()?.split('.');
    let minutes: u64 = parts.next()?.parse().ok()?;
    let mut part = |width, max| {
        let raw = parts.next()?;
        let n: u64 = raw.parse().ok()?;
        (raw.len() == width && n < max).then_some(n)
    };
    let remainder = part(2, 60)? * 1_000_000 + part(3, 1000)? * 1000 + part(3, 1000)?;
    if parts.next().is_some() { return None; }
    minutes.checked_mul(60_000_000)?.checked_add(remainder)
}

// Only call for newly observed lines, never for the persisted log tail replay.
fn observe_inference_line(
    parser: &PerfParser,
    line: &str,
    instance_id: &str,
    session_id: Option<&str>,
) {
    use crate::commands::inference_metrics::LogObservation;
    if parser.workload != ModelWorkload::Inference {
        return;
    }
    if parser.engine == crate::gufo::EngineKind::FastFlowLm {
        if let Some(event) = super::live_rates::FlmEvent::parse(line) {
            super::monitoring::observe_flm_phase(instance_id, session_id, event);
        }
        return;
    }
    if parser.engine == crate::gufo::EngineKind::Gufo {
        if let Some(complete) = super::live_rates::Completion::gufo(line) {
            super::monitoring::live_completion(instance_id, session_id, complete);
        }
        if let (Some(session), Some(record)) = (session_id, super::gufo_requests::parse(line)) {
            if let Err(error) = crate::commands::telemetry::record_gufo_prefill(session, Box::new(record)) {
                eprintln!("Failed to record Gufo Prefill: {error}");
            }
        }
        return;
    }
    let Some((slot, task)) = parser.extract_ids(line) else {
        return;
    };
    let observation = if parser.is_launch(line) {
        Some(llama_log_us(line).map_or(LogObservation::Start, LogObservation::TimedStart))
    } else if parser.is_release(line) {
        Some(LogObservation::Finish)
    } else if let Some(c) = parser.re_prompt_progress.captures(line) {
        c.get(1)
            .and_then(|v| v.as_str().parse().ok())
            .zip(c.get(2).and_then(|v| v.as_str().parse::<f64>().ok()))
            .zip(c.get(3).and_then(|v| v.as_str().parse().ok()))
            .map(|((tokens, seconds), average)| {
                let progress = line
                    .split("progress =")
                    .nth(1)
                    .and_then(|value| value.split(',').next())
                    .and_then(|value| value.trim().parse().ok());
                LogObservation::Prefill {
                    tokens,
                    elapsed_ms: seconds * 1000.0,
                    average,
                    progress,
                }
            })
    } else if let Some(c) = parser.re_generation.captures(line) {
        c.get(1)
            .and_then(|v| v.as_str().parse().ok())
            .zip(c.get(2).and_then(|v| v.as_str().parse().ok()))
            .map(|(tokens, average)| LogObservation::Decode {
                tokens,
                average,
                engine_us: if line.contains("n_gen") { llama_log_us(line) } else { None },
                recent: parser
                    .re_tg_3s
                    .captures(line)
                    .and_then(|c| c.get(1))
                    .and_then(|v| v.as_str().parse().ok()),
            })
    } else {
        None
    };
    if let Some(observation) = observation {
        crate::commands::monitoring::observe_inference_log(
            instance_id,
            session_id,
            slot,
            task as u64,
            observation,
        );
    }
}

impl RuntimePerfTracker {
    pub(crate) fn new(
        instance_id: String,
        telemetry_session_id: Option<String>,
        workload: ModelWorkload,
        engine: crate::gufo::EngineKind,
    ) -> Self {
        Self {
            instance_id,
            telemetry_session_id,
            workload,
            parser: PerfParser::new(workload, engine),
            tasks: HashMap::new(),
            last_completed: None,
            last_recorded_task_id: None,
            finished: false,
        }
    }

    fn update_live_tasks(&self) {
        let active = self
            .tasks
            .values()
            .filter(|task| !task.completed)
            .collect::<Vec<_>>();
        let throughput = if self.workload == ModelWorkload::Inference {
            active
                .iter()
                .map(|task| task.tg_3s.unwrap_or(task.tg).max(0.0))
                .sum()
        } else {
            active
                .iter()
                .filter_map(|task| task.prompt_tps)
                .map(|value| value.max(0.0))
                .sum()
        };
        crate::commands::monitoring::update_tasks(
            &self.instance_id,
            self.telemetry_session_id.as_deref(),
            self.workload,
            active.len() as u64,
            throughput,
        );
    }

    pub(crate) fn process_line(&mut self, line: &str) {
        if self.finished {
            return;
        }
        observe_inference_line(
            &self.parser,
            line,
            &self.instance_id,
            self.telemetry_session_id.as_deref(),
        );
        if !parse_perf_line(
            &self.parser,
            line,
            &mut self.tasks,
            &mut self.last_completed,
        ) {
            return;
        }
        if self.parser.engine == crate::gufo::EngineKind::Qwenox {
            if let Some(task) = self.last_completed.as_mut() {
                if let Some(slot) = super::monitoring::qwenox_task_slot(
                    &self.instance_id, self.telemetry_session_id.as_deref(), task.task_id
                ) { task.slot_id=slot; }
            }
        }
        if let Some(task) = self.last_completed.as_ref() {
            if self.last_recorded_task_id != Some(task.task_id) {
                if self.parser.workload == ModelWorkload::Inference {
                    if let Some(complete) = super::live_rates::Completion::new(task.gen_tps, task.prompt_tps) {
                        super::monitoring::live_completion(&self.instance_id, self.telemetry_session_id.as_deref(), complete);
                    }
                }
                if let Some(event) = self.parser.vector_event(task) {
                    crate::commands::monitoring::record_vector_activity(
                        &self.instance_id,
                        self.telemetry_session_id.as_deref(),
                        event.workload,
                        crate::commands::monitoring::VectorMetricSource::Log,
                        event.completed_at,
                        event.item_count,
                        event.input_tokens,
                        event.duration_ms,
                        true,
                    );
                }
                if let Err(error) =
                    persist_completed_task(self.telemetry_session_id.as_deref(), &self.parser, task)
                {
                    eprintln!(
                        "Runtime telemetry warning for {}: {error}",
                        self.instance_id
                    );
                }
                self.last_recorded_task_id = Some(task.task_id);
            }
        }
        self.tasks.retain(|_, task| !task.completed);
        self.update_live_tasks();
    }

    pub(crate) fn finish(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        self.tasks.clear();
        crate::commands::monitoring::update_tasks(
            &self.instance_id,
            self.telemetry_session_id.as_deref(),
            self.workload,
            0,
            0.0,
        );
    }

    pub(crate) fn snapshot(&self) -> serde_json::Value {
        let active = self
            .tasks
            .values()
            .filter(|task| !task.completed)
            .collect::<Vec<_>>();
        serde_json::json!({
            "instanceId": self.instance_id,
            "tasks": active,
            "lastCompleted": self.last_completed,
        })
    }

    pub(crate) fn completed_checkpoint_task(&self) -> Option<u64> {
        self.last_completed.as_ref().filter(|task| task.slot_id == 0)
            .map(|task| u64::from(task.task_id))
    }
}

/// Reads existing content from the log file and tails new lines through server-log events.
/// Mirrors the behavior of Docker `docker logs -f` or systemd `journalctl -f`.
fn read_log_tail(path: &std::path::Path, max_lines: usize) -> std::io::Result<(Vec<String>, u64)> {
    let mut file = std::fs::File::open(path)?;
    let file_len = file.metadata()?.len();
    read_log_tail_from_file(&mut file, file_len, max_lines)
}

fn read_log_tail_from_file(
    file: &mut std::fs::File,
    file_len: u64,
    max_lines: usize,
) -> std::io::Result<(Vec<String>, u64)> {
    let min_offset = file_len.saturating_sub(LOG_REPLAY_MAX_BYTES);
    let mut offset = file_len;
    let mut chunks = Vec::new();
    let mut newline_count = 0_usize;
    while offset > min_offset && newline_count <= max_lines {
        let chunk_start = offset.saturating_sub(64 * 1024).max(min_offset);
        let chunk_len = usize::try_from(offset - chunk_start).unwrap_or(0);
        if chunk_len == 0 {
            break;
        }
        let mut chunk = vec![0_u8; chunk_len];
        file.seek(SeekFrom::Start(chunk_start))?;
        file.read_exact(&mut chunk)?;
        newline_count += chunk.iter().filter(|byte| **byte == b'\n').count();
        chunks.push(chunk);
        offset = chunk_start;
    }
    chunks.reverse();
    let bytes = chunks.into_iter().flatten().collect::<Vec<_>>();
    let valid_start = if offset > 0 {
        bytes
            .iter()
            .position(|byte| *byte == b'\n')
            .map(|index| index + 1)
            .unwrap_or(bytes.len())
    } else {
        0
    };
    let complete_end = bytes
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map(|index| index + 1)
        .filter(|end| *end >= valid_start)
        .unwrap_or(valid_start);
    let text = String::from_utf8_lossy(&bytes[valid_start..complete_end]);
    let mut lines = text
        .lines()
        .rev()
        .take(max_lines)
        .map(redact_command_secrets)
        .collect::<Vec<_>>();
    lines.reverse();
    Ok((lines, offset.saturating_add(complete_end as u64)))
}

fn emit_log_batches(app: &tauri::AppHandle, instance_id: &str, lines: &[String]) {
    for chunk in lines.chunks(LOG_EVENT_BATCH_SIZE) {
        let _ = app.emit(
            "server-log-batch",
            serde_json::json!({
                "instanceId": instance_id,
                "lines": chunk,
            }),
        );
    }
}

fn tail_log_file_read_only(
    log_path: &std::path::Path,
    instance_id: &str,
    owner: Arc<InstanceProcess>,
    app: tauri::AppHandle,
) {
    let current_owner = || {
        let state = app.state::<AppState>();
        let running = state.running.lock().unwrap();
        let current = running.get(instance_id)?;
        let attached = state.restored_runtime_instances.lock().unwrap();
        Some(owner.matches(current) && attached.get(instance_id).is_some_and(|active| Arc::ptr_eq(active, &owner)))
    };
    if current_owner() != Some(true) {
        return;
    }
    let mut last_size = 0_u64;
    let mut pending = Vec::new();
    if log_path.exists() {
        if let Ok((lines, replay_end)) = read_log_tail(log_path, LOG_REPLAY_LINES) {
            last_size = replay_end;
            let replay_lines = lines
                .into_iter()
                .filter(|line| !line.trim().is_empty())
                .map(|line| format!("{line}\n"))
                .collect::<Vec<_>>();
            emit_log_batches(&app, instance_id, &replay_lines);
        }
    }

    loop {
        std::thread::sleep(std::time::Duration::from_millis(500));
        let still_running = match current_owner() {
            Some(false) => return, // The log path now belongs to another process lifetime.
            value => value.is_some(),
        };
        let current_size = match std::fs::metadata(log_path) {
            Ok(metadata) => metadata.len(),
            Err(_) => 0,
        };
        if current_size < last_size {
            pending.clear();
            last_size = current_size;
        }
        if current_size > last_size {
            let mut bytes = Vec::new();
            if let Ok(mut file) = std::fs::File::open(log_path) {
                if file.seek(SeekFrom::Start(last_size)).is_ok() {
                    let _ = Read::take(&mut file, current_size - last_size).read_to_end(&mut bytes);
                }
            }
            last_size = current_size;
            let lines = take_complete_log_lines(&mut pending, &bytes)
                .into_iter()
                .filter(|line| !line.trim().is_empty())
                .map(|line| format!("{line}\n"))
                .collect::<Vec<_>>();
            emit_log_batches(&app, instance_id, &lines);
        }

        if !still_running {
            if !pending.is_empty() {
                let line = String::from_utf8_lossy(&pending).trim().to_string();
                if !line.is_empty() {
                    emit_log_batches(&app, instance_id, &[format!("{line}\n")]);
                }
            }
            break;
        }
    }
}

fn tail_log_file(
    log_path: &std::path::Path,
    instance_id: &str,
    process: Arc<InstanceProcess>,
    telemetry_session_id: Option<String>,
    parser: PerfParser,
    log_writer: Option<Arc<CappedLogWriter>>,
    app: tauri::AppHandle,
) {
    let expected_pid = process.pid;
    let workload = parser.workload;
    let mut tasks: HashMap<u32, TaskPerfState> = HashMap::new();
    let mut last_completed: Option<TaskPerfState> = None;
    let mut last_recorded_task_id: Option<u32> = None;

    let record_completed = |last: &Option<TaskPerfState>, recorded: &mut Option<u32>| {
        let Some(task) = last else {
            return;
        };
        if *recorded == Some(task.task_id) {
            return;
        }
        if task.slot_id == 0 {
            app.state::<AppState>().checkpoint_coordinator.observe_completed_request(
                instance_id, expected_pid, u64::from(task.task_id));
        }
        if let Some(event) = parser.vector_event(task) {
            crate::commands::monitoring::record_vector_activity(
                instance_id,
                telemetry_session_id.as_deref(),
                event.workload,
                crate::commands::monitoring::VectorMetricSource::Log,
                event.completed_at,
                event.item_count,
                event.input_tokens,
                event.duration_ms,
                true,
            );
        }
        if let Err(error) = persist_completed_task(telemetry_session_id.as_deref(), &parser, task) {
            let _ = app.emit(
                "server-log",
                serde_json::json!({
                    "instanceId": instance_id,
                    "text": format!("Telemetry warning: {error}\n"),
                }),
            );
        }
        *recorded = Some(task.task_id);
    };

    let emit_perf = |app: &tauri::AppHandle,
                     tasks: &HashMap<u32, TaskPerfState>,
                     last: &Option<TaskPerfState>| {
        let active: Vec<&TaskPerfState> = tasks.values().filter(|t| !t.completed).collect();
        let throughput = if workload == ModelWorkload::Inference {
            active
                .iter()
                .map(|task| task.tg_3s.unwrap_or(task.tg).max(0.0))
                .sum()
        } else {
            active
                .iter()
                .filter_map(|task| task.prompt_tps)
                .map(|value| value.max(0.0))
                .sum()
        };
        crate::commands::monitoring::update_tasks(
            instance_id,
            telemetry_session_id.as_deref(),
            workload,
            active.len() as u64,
            throughput,
        );
        let _ = app.emit(
            "perf-update",
            serde_json::json!({
                "instanceId": instance_id,
                "tasks": active,
                "lastCompleted": last,
            }),
        );
    };

    // Phase 1: replay only the tail needed by the frontend cap.
    let mut last_size = 0;
    let mut observed_generation = 0;
    let mut pending = Vec::new();
    if log_path.exists() {
        let replay = if let Some(writer) = log_writer.as_ref() {
            writer.read_tail(LOG_REPLAY_LINES)
        } else {
            read_log_tail(log_path, LOG_REPLAY_LINES)
                .map(|(lines, offset)| (lines, offset, observed_generation))
        };
        if let Ok((lines, replay_end, generation)) = replay {
            last_size = replay_end;
            observed_generation = generation;
            let replay_lines = lines
                .iter()
                .filter(|line| !line.trim().is_empty())
                .map(|line| format!("{line}\n"))
                .collect::<Vec<_>>();
            emit_log_batches(&app, instance_id, &replay_lines);
            for line in &lines {
                if line.trim().is_empty() {
                    continue;
                }
                if parse_perf_line(&parser, line, &mut tasks, &mut last_completed) {
                    record_completed(&last_completed, &mut last_recorded_task_id);
                }
            }
            // Clean up completed tasks from replay
            tasks.retain(|_, t| !t.completed);
        }
    }
    emit_perf(&app, &tasks, &last_completed);

    // Phase 2: continuously tail new content.
    // Wait briefly for in-flight writes to finish so half-lines are avoided.
    std::thread::sleep(std::time::Duration::from_millis(200));

    loop {
        std::thread::sleep(std::time::Duration::from_millis(500));

        let read_chunk = if let Some(writer) = log_writer.as_ref() {
            match writer.read_since(last_size, observed_generation) {
                Ok(chunk) => chunk,
                Err(_) => break,
            }
        } else {
            let current_size = match std::fs::metadata(log_path) {
                Ok(meta) => meta.len(),
                Err(_) => break,
            };
            if current_size < last_size {
                pending.clear();
                last_size = current_size;
            }
            let mut bytes = Vec::new();
            if current_size > last_size {
                if let Ok(mut file) = std::fs::File::open(log_path) {
                    if file.seek(SeekFrom::Start(last_size)).is_ok() {
                        let available = current_size.saturating_sub(last_size);
                        let _ = file.take(available).read_to_end(&mut bytes);
                    }
                }
            }
            LogReadChunk {
                bytes,
                end_offset: current_size,
                generation: observed_generation,
                rotated: false,
            }
        };

        if read_chunk.rotated {
            debug_assert_ne!(observed_generation, read_chunk.generation);
            pending.clear();
        }
        last_size = read_chunk.end_offset;
        observed_generation = read_chunk.generation;

        if !read_chunk.bytes.is_empty() {
            let mut perf_changed = false;
            let mut log_lines = Vec::new();
            for text in take_complete_log_lines(&mut pending, &read_chunk.bytes) {
                if text.trim().is_empty() {
                    continue;
                }
                log_lines.push(format!("{text}\n"));
                observe_inference_line(
                    &parser,
                    &text,
                    instance_id,
                    telemetry_session_id.as_deref(),
                );
                if parse_perf_line(&parser, &text, &mut tasks, &mut last_completed) {
                    perf_changed = true;
                    record_completed(&last_completed, &mut last_recorded_task_id);
                }
            }
            emit_log_batches(&app, instance_id, &log_lines);
            if perf_changed {
                tasks.retain(|_, t| !t.completed);
                emit_perf(&app, &tasks, &last_completed);
            }
        }

        let still_running = {
            let st = app.state::<AppState>();
            let guard = st.running.lock().unwrap();
            guard
                .get(instance_id)
                .map(|running| process.matches(running))
                .unwrap_or(false)
        };
        if !still_running {
            if !pending.is_empty() {
                let text = String::from_utf8_lossy(&pending).trim().to_string();
                if !text.is_empty() {
                    emit_log_batches(&app, instance_id, &[format!("{text}\n")]);
                    observe_inference_line(&parser, &text, instance_id, telemetry_session_id.as_deref());
                    if parse_perf_line(&parser, &text, &mut tasks, &mut last_completed) {
                        record_completed(&last_completed, &mut last_recorded_task_id);
                        tasks.retain(|_, task| !task.completed);
                        emit_perf(&app, &tasks, &last_completed);
                    }
                }
                pending.clear();
            }
            break;
        }
    }
    crate::commands::monitoring::update_tasks(
        instance_id,
        telemetry_session_id.as_deref(),
        workload,
        0,
        0.0,
    );
    emit_perf(&app, &HashMap::new(), &last_completed);
}

/// Split custom argument strings while preserving ordinary Windows path separators.
fn split_args(input: &str) -> Vec<String> {
    split_args_checked(input).unwrap_or_default()
}

pub(crate) fn split_args_checked(input: &str) -> Result<Vec<String>, String> {
    crate::utils::split_command_line_checked(input)
}

#[cfg(test)]
mod perf_parser_tests {
    use super::*;

    #[test]
    fn current_process_identity_is_available() {
        let (start_time, executable) = read_process_identity(std::process::id())
            .expect("current process identity should be readable");
        assert!(start_time > 0);
        assert!(executable.is_absolute());
    }

    fn collect_vector_events(workload: ModelWorkload, lines: &[&str]) -> Vec<VectorTaskEvent> {
        let parser = PerfParser::new(workload, crate::gufo::EngineKind::LlamaCpp);
        let mut tasks = HashMap::new();
        let mut last_completed = None;
        let mut last_event_id = None;
        let mut events = Vec::new();
        for line in lines {
            if !parse_perf_line(&parser, line, &mut tasks, &mut last_completed) {
                continue;
            }
            let Some(task) = last_completed.as_ref() else {
                continue;
            };
            if last_event_id == Some(task.task_id) {
                continue;
            }
            if let Some(event) = parser.vector_event(task) {
                last_event_id = Some(task.task_id);
                events.push(event);
            }
        }
        events
    }

    fn polluted_embedding_config() -> InstanceConfig {
        InstanceConfig {
            model_path: "C:/models/bge-small.gguf".into(),
            flash_attn: "on".into(),
            spec_type: "draft-mtp".into(),
            custom_args: vec!["--temp 1.5".into()],
            ..InstanceConfig::default()
        }
    }

    fn has_flag_value(command: &[String], flag: &str, value: &str) -> bool {
        command
            .windows(2)
            .any(|arguments| arguments[0] == flag && arguments[1] == value)
    }

    #[test]
    fn inherited_fit_preserves_explicit_memory_constraints_without_pinning_parent() {
        let config = InstanceConfig {
            fit_target: "2048,3072".into(),
            fit_ctx: 8192,
            explicit_overrides: Some(vec!["fit_target".into(), "fit_ctx".into()]),
            ..InstanceConfig::default()
        };
        let command = generate_normalized_command(&config, "llama-server");
        assert!(has_flag_value(&command, "-fitt", "2048,3072"));
        assert!(has_flag_value(&command, "-fitc", "8192"));
        assert!(!command.iter().any(|arg| arg == "--fit"));

        let disabled = InstanceConfig {
            fit_mode: "off".into(),
            explicit_overrides: Some(vec![
                "fit_mode".into(),
                "fit_target".into(),
                "fit_ctx".into(),
            ]),
            ..config
        };
        let command = generate_normalized_command(&disabled, "llama-server");
        assert!(has_flag_value(&command, "--fit", "off"));
        assert!(!command.iter().any(|arg| arg == "-fitt" || arg == "-fitc"));

        let inherited = generate_normalized_command(&InstanceConfig::default(), "llama-server");
        assert!(!inherited
            .iter()
            .any(|arg| arg == "--fit" || arg == "-fitt" || arg == "-fitc"));
    }

    #[test]
    fn main_backend_sampling_is_emitted_with_each_draft_type() {
        for spec_type in ["draft-mtp", "draft-dflash", "draft-dspark"] {
            let config = InstanceConfig {
                spec_type: spec_type.into(),
                backend_sampling: true,
                spec_draft_backend_sampling: false,
                explicit_overrides: Some(vec![
                    "spec_type".into(),
                    "backend_sampling".into(),
                    "spec_draft_backend_sampling".into(),
                ]),
                ..InstanceConfig::default()
            };
            let command = generate_normalized_command(&config, "llama-server");
            assert!(has_flag_value(&command, "--spec-type", spec_type));
            assert!(command.iter().any(|arg| arg == "-bs"));
            assert!(command
                .iter()
                .any(|arg| arg == "--no-spec-draft-backend-sampling"));
        }
    }

    #[test]
    fn disabled_checkpoint_keeps_generated_command_byte_for_byte_unchanged() {
        let mut command = vec![
            "llama-server".to_string(),
            "-m".to_string(),
            "model.gguf".to_string(),
        ];
        let expected = command.clone();
        let mut plan = CheckpointLaunchPlan::ineligible(CheckpointReasonCode::Disabled);
        apply_managed_checkpoint_arguments(&mut command, &mut plan);
        assert_eq!(command, expected);
    }

    #[test]
    fn eligible_checkpoint_injects_exactly_one_private_slot_path() {
        let scratch = std::path::PathBuf::from("C:/private/checkpoints/instance/scratch");
        let mut plan = CheckpointLaunchPlan {
            eligibility: CheckpointEligibility {
                qualification: None, can_validate: false,
                eligible: true,
                reason_code: CheckpointReasonCode::None,
                reasons: Vec::new(),
                custom_argument_blockers: Vec::new(),
                slot_count: 1,
            },
            fingerprint: None,
            scratch_path: Some(scratch.clone()),
        };
        let mut command = vec!["llama-server".into(), "-m".into(), "model.gguf".into()];
        apply_managed_checkpoint_arguments(&mut command, &mut plan);
        assert_eq!(
            command
                .iter()
                .filter(|argument| argument.as_str() == "--slot-save-path")
                .count(),
            1
        );
        assert!(has_flag_value(
            &command,
            "--slot-save-path",
            &scratch.to_string_lossy()
        ));

        apply_managed_checkpoint_arguments(&mut command, &mut plan);
        assert!(!plan.eligibility.eligible);
        assert_eq!(
            plan.eligibility.reason_code,
            CheckpointReasonCode::ConflictingSlotSavePath
        );
        assert_eq!(
            command
                .iter()
                .filter(|argument| argument.as_str() == "--slot-save-path")
                .count(),
            1
        );
    }

    #[test]
    fn custom_argument_splitter_handles_escaped_quotes_and_windows_paths() {
        assert_eq!(
            split_args(r#"--prompt "say \"hello\"" --model C:\models\chat.gguf"#),
            vec![
                "--prompt",
                "say \"hello\"",
                "--model",
                r"C:\models\chat.gguf",
            ]
        );
        assert_eq!(split_args(r#"--value "a\\b""#), vec!["--value", r"a\\b"]);
        assert_eq!(
            split_args(r#"--model "\\server\share\chat.gguf""#),
            vec!["--model", r"\\server\share\chat.gguf"]
        );
    }

    #[test]
    fn tracked_defaults_emit_only_application_required_arguments() {
        let config = InstanceConfig {
            model_path: "C:/models/chat.gguf".into(),
            explicit_overrides: Some(Vec::new()),
            ..InstanceConfig::default()
        };

        assert_eq!(
            generate_normalized_command(&config, "llama-server"),
            vec![
                "llama-server",
                "-m",
                "C:/models/chat.gguf",
                "--host",
                "127.0.0.1",
                "--port",
                "8080",
                "--metrics",
                "--props",
                "--slots",
            ]
        );
    }

    #[test]
    fn managed_launch_emits_a_safe_alias_when_the_user_left_it_empty() {
        let config = InstanceConfig {
            name: "Public model".into(),
            model_path: r"C:\private\models\model.gguf".into(),
            explicit_overrides: Some(Vec::new()),
            ..InstanceConfig::default()
        };

        let (normalized, _, command) = prepare_launch(config, "llama-server");

        assert_eq!(normalized.alias, "Public model");
        assert!(normalized
            .explicit_overrides
            .as_ref()
            .is_some_and(|fields| fields.iter().any(|field| field == "alias")));
        assert!(has_flag_value(&command, "-a", "Public model"));
        assert!(!command
            .iter()
            .any(|argument| argument.contains("private") && argument != &normalized.model_path));
    }

    #[test]
    fn tracked_speculative_command_omits_inherited_children() {
        let config = InstanceConfig {
            model_path: "model.gguf".into(),
            spec_type: "draft-mtp".into(),
            draft_tokens: 2,
            explicit_overrides: Some(vec!["spec_type".into(), "draft_tokens".into()]),
            ..InstanceConfig::default()
        };

        let command = generate_normalized_command(&config, "llama-server");
        assert!(has_flag_value(&command, "--spec-type", "draft-mtp"));
        assert!(has_flag_value(&command, "--spec-draft-n-max", "2"));
        for inherited in [
            "-ngld",
            "--spec-draft-n-min",
            "--spec-draft-p-min",
            "--spec-draft-p-split",
        ] {
            assert!(!command.iter().any(|argument| argument == inherited));
        }
    }

    #[test]
    fn speculative_command_normalizes_a_multi_type_fallback_chain() {
        let config = InstanceConfig {
            model_path: "model.gguf".into(),
            spec_type: " draft-mtp,ngram-mod,ngram-mod ".into(),
            explicit_overrides: Some(vec!["spec_type".into()]),
            ..InstanceConfig::default()
        };

        let command = generate_normalized_command(&config, "llama-server");
        assert!(has_flag_value(
            &command,
            "--spec-type",
            "ngram-mod,draft-mtp"
        ));
        assert_eq!(
            command
                .iter()
                .filter(|argument| argument.as_str() == "--spec-type")
                .count(),
            1
        );
    }

    #[test]
    fn tracked_default_valued_and_sentinel_overrides_are_preserved() {
        let config = InstanceConfig {
            model_path: "model.gguf".into(),
            temp: 0.8,
            n_predict: -1,
            explicit_overrides: Some(vec!["temp".into(), "n_predict".into()]),
            ..InstanceConfig::default()
        };
        let command = generate_normalized_command(&config, "llama-server");
        assert!(has_flag_value(&command, "--temp", "0.8"));
        assert!(has_flag_value(&command, "-n", "-1"));
    }

    #[test]
    fn tracked_positive_and_negative_boolean_choices_are_both_explicit() {
        let override_keys = vec![
            "load_mode".into(),
            "no_repack".into(),
            "no_kv_offload".into(),
            "mmproj_path".into(),
            "no_mmproj_offload".into(),
            "no_ui".into(),
            "perf".into(),
            "spec_type".into(),
            "spec_draft_backend_sampling".into(),
        ];
        let positive = InstanceConfig {
            model_path: "model.gguf".into(),
            mmproj_path: "projector.gguf".into(),
            load_mode: "mmap".into(),
            spec_type: "draft-mtp".into(),
            explicit_overrides: Some(override_keys.clone()),
            ..InstanceConfig::default()
        };
        let positive_command = generate_normalized_command(&positive, "llama-server");
        assert!(has_flag_value(&positive_command, "--load-mode", "mmap"));
        for flag in [
            "--repack",
            "--kv-offload",
            "--mmproj-offload",
            "--ui",
            "--no-perf",
            "--spec-draft-backend-sampling",
        ] {
            assert!(
                positive_command.iter().any(|argument| argument == flag),
                "missing positive/default-valued pin {flag}: {positive_command:?}"
            );
        }

        let negative = InstanceConfig {
            load_mode: "none".into(),
            no_repack: true,
            no_kv_offload: true,
            no_mmproj_offload: true,
            no_ui: true,
            perf: true,
            spec_draft_backend_sampling: false,
            ..positive
        };
        let negative_command = generate_normalized_command(&negative, "llama-server");
        assert!(has_flag_value(&negative_command, "--load-mode", "none"));
        for flag in [
            "--no-repack",
            "--no-kv-offload",
            "--no-mmproj-offload",
            "--no-ui",
            "--perf",
            "--no-spec-draft-backend-sampling",
        ] {
            assert!(
                negative_command.iter().any(|argument| argument == flag),
                "missing inverse pin {flag}: {negative_command:?}"
            );
        }
    }

    #[test]
    fn load_mode_auto_emits_the_b10423_default_mode() {
        let config = InstanceConfig {
            model_path: "model.gguf".into(),
            load_mode: "auto".into(),
            explicit_overrides: Some(vec!["load_mode".into()]),
            ..InstanceConfig::default()
        };
        let command = generate_normalized_command(&config, "llama-server");
        assert!(has_flag_value(&command, "--load-mode", "auto"));
    }

    #[test]
    fn load_mode_auto_adapts_to_mmap_for_pre_b10423_engines() {
        let command = vec![
            "llama-server".to_string(),
            "--load-mode".to_string(),
            "auto".to_string(),
        ];
        let legacy_native = EngineCapabilities {
            status: "detected".into(),
            version_status: "detected".into(),
            version_probe_detail: Some("version: 10354 (d2f83055d)".into()),
            supported_flags: vec!["--load-mode".into()],
            ..EngineCapabilities::default()
        };
        assert_eq!(
            adapt_load_mode_for_capabilities(&command, Some(&legacy_native)),
            vec![
                "llama-server".to_string(),
                "--load-mode".to_string(),
                "mmap".to_string(),
            ]
        );
    }

    #[test]
    fn load_mode_uses_the_native_flag_or_one_legacy_equivalent() {
        let command = vec![
            "llama-server".to_string(),
            "--load-mode".to_string(),
            "mlock".to_string(),
        ];
        let modern = EngineCapabilities {
            status: "detected".into(),
            supported_flags: vec!["--load-mode".into(), "--mlock".into()],
            ..EngineCapabilities::default()
        };
        assert_eq!(
            adapt_load_mode_for_capabilities(&command, Some(&modern)),
            command
        );
        let short_only = EngineCapabilities {
            status: "detected".into(),
            supported_flags: vec!["-lm".into()],
            ..EngineCapabilities::default()
        };
        assert_eq!(
            adapt_load_mode_for_capabilities(&command, Some(&short_only)),
            vec![
                "llama-server".to_string(),
                "-lm".to_string(),
                "mlock".to_string()
            ]
        );

        let legacy = EngineCapabilities {
            status: "detected".into(),
            supported_flags: vec![
                "--mmap".into(),
                "--no-mmap".into(),
                "--mlock".into(),
                "--direct-io".into(),
            ],
            ..EngineCapabilities::default()
        };
        for (mode, flag) in [
            ("auto", "--mmap"),
            ("none", "--no-mmap"),
            ("mmap", "--mmap"),
            ("mlock", "--mlock"),
            ("dio", "--direct-io"),
        ] {
            let command = vec![
                "llama-server".to_string(),
                "--load-mode".to_string(),
                mode.to_string(),
            ];
            assert_eq!(
                adapt_load_mode_for_capabilities(&command, Some(&legacy)),
                vec!["llama-server".to_string(), flag.to_string()]
            );
        }

        let combined = vec![
            "llama-server".to_string(),
            "--load-mode".to_string(),
            "mmap+mlock".to_string(),
        ];
        assert_eq!(
            adapt_load_mode_for_capabilities(&combined, Some(&legacy)),
            vec![
                "llama-server".to_string(),
                "--mmap".to_string(),
                "--mlock".to_string(),
            ]
        );
    }

    #[test]
    fn lazy_mode_emits_the_current_canonical_flag() {
        let config = InstanceConfig {
            model_path: "model.gguf".into(),
            lazy_mode: "ON".into(),
            explicit_overrides: Some(vec!["lazy_mode".into()]),
            ..InstanceConfig::default()
        };
        let command = generate_normalized_command(&config, "llama-server");
        assert!(has_flag_value(&command, "--lazy-mode", "on"));
    }

    #[test]
    fn lazy_mode_negotiates_current_short_and_legacy_aliases() {
        let command = vec![
            "llama-server".to_string(),
            "--lazy-mode".to_string(),
            "on".to_string(),
        ];
        for (supported_flags, expected_flag) in [
            (
                vec![
                    LEGACY_TENSOR_READ_LAZY_FLAG.into(),
                    LAZY_MODE_SHORT_FLAG.into(),
                    "--lazy-mode".into(),
                ],
                "--lazy-mode",
            ),
            (vec![LAZY_MODE_SHORT_FLAG.into()], LAZY_MODE_SHORT_FLAG),
            (
                vec![LEGACY_TENSOR_READ_LAZY_FLAG.into()],
                LEGACY_TENSOR_READ_LAZY_FLAG,
            ),
        ] {
            let capabilities = EngineCapabilities {
                status: "detected".into(),
                supported_flags,
                ..EngineCapabilities::default()
            };
            assert_eq!(
                adapt_lazy_mode_for_capabilities(&command, Some(&capabilities)),
                vec![
                    "llama-server".to_string(),
                    expected_flag.to_string(),
                    "on".to_string(),
                ]
            );
        }

        let unsupported = EngineCapabilities {
            status: "detected".into(),
            supported_flags: vec!["--load-mode".into()],
            ..EngineCapabilities::default()
        };
        assert_eq!(
            adapt_lazy_mode_for_capabilities(&command, Some(&unsupported)),
            command
        );
    }

    #[test]
    fn reasoning_effort_prefers_the_native_b10435_flag_with_a_legacy_fallback() {
        let config = InstanceConfig {
            model_path: "model.gguf".into(),
            reasoning_effort: "xhigh".into(),
            explicit_overrides: Some(vec!["reasoning_effort".into()]),
            ..InstanceConfig::default()
        };
        let command = generate_normalized_command(&config, "llama-server");
        assert!(has_flag_value(
            &command,
            "--chat-template-kwargs",
            r#"{"reasoning_effort":"xhigh"}"#
        ));

        let modern = EngineCapabilities {
            status: "detected".into(),
            supported_flags: vec!["--reasoning-effort".into(), "--chat-template-kwargs".into()],
            ..EngineCapabilities::default()
        };
        let adapted = adapt_reasoning_effort_for_capabilities(&command, Some(&modern));
        assert!(has_flag_value(&adapted, "--reasoning-effort", "xhigh"));
        assert!(!adapted
            .iter()
            .any(|argument| argument == "--chat-template-kwargs"));

        let legacy = EngineCapabilities {
            status: "detected".into(),
            supported_flags: vec!["--chat-template-kwargs".into()],
            ..EngineCapabilities::default()
        };
        assert_eq!(
            adapt_reasoning_effort_for_capabilities(&command, Some(&legacy)),
            command
        );
    }

    #[test]
    fn projector_mode_off_suppresses_explicit_sources_and_offload() {
        let disabled_auto = InstanceConfig {
            model_path: "model.gguf".into(),
            mmproj_mode: "off".into(),
            no_mmproj_offload: true,
            explicit_overrides: Some(vec!["mmproj_mode".into(), "no_mmproj_offload".into()]),
            ..InstanceConfig::default()
        };
        let without_projector = generate_normalized_command(&disabled_auto, "llama-server");
        assert!(!without_projector
            .iter()
            .any(|argument| argument == "--no-mmproj-offload"));

        let with_projector = InstanceConfig {
            mmproj_path: "projector.gguf".into(),
            explicit_overrides: Some(vec![
                "mmproj_path".into(),
                "mmproj_mode".into(),
                "no_mmproj_offload".into(),
            ]),
            ..disabled_auto
        };
        let with_projector_command = generate_normalized_command(&with_projector, "llama-server");
        assert!(!with_projector_command
            .iter()
            .any(|argument| argument == "--no-mmproj-offload"));
        assert!(!with_projector_command
            .iter()
            .any(|argument| argument == "--mmproj" || argument == "--mmproj-url"));
        assert!(with_projector_command
            .iter()
            .any(|argument| argument == "--no-mmproj"));

        let enabled_projector = InstanceConfig {
            mmproj_mode: String::new(),
            no_mmproj: false,
            ..with_projector
        };
        let enabled_command = generate_normalized_command(&enabled_projector, "llama-server");
        assert!(enabled_command
            .windows(2)
            .any(|arguments| arguments == ["--mmproj", "projector.gguf"]));
        assert!(enabled_command
            .iter()
            .any(|argument| argument == "--no-mmproj-offload"));
    }

    #[test]
    fn tool_runtime_and_mcp_sources_are_emitted_as_distinct_arguments() {
        let config = InstanceConfig {
            model_path: "model.gguf".into(),
            tools_runtime: "docker:ubuntu:24.04".into(),
            mcp_servers_config: "C:/config/mcp.json".into(),
            mcp_servers_json: r#"{"mcpServers":{"local":{}}}"#.into(),
            ..InstanceConfig::default()
        };

        let command = generate_normalized_command(&config, "llama-server");
        assert!(has_flag_value(
            &command,
            "--tools-runtime",
            "docker:ubuntu:24.04"
        ));
        assert!(has_flag_value(
            &command,
            "--mcp-servers-config",
            "C:/config/mcp.json"
        ));
        assert!(has_flag_value(
            &command,
            "--mcp-servers-json",
            r#"{"mcpServers":{"local":{}}}"#
        ));
    }

    #[test]
    fn tracked_dependent_parameter_does_not_activate_its_controller() {
        let config = InstanceConfig {
            model_path: "model.gguf".into(),
            spec_type: "draft-mtp".into(),
            spec_draft_n_min: 1,
            explicit_overrides: Some(vec!["spec_draft_n_min".into()]),
            ..InstanceConfig::default()
        };
        let command = generate_normalized_command(&config, "llama-server");
        assert!(!command.iter().any(|argument| argument == "--spec-type"));
        assert!(!command
            .iter()
            .any(|argument| argument == "--spec-draft-n-min"));
    }

    #[test]
    fn custom_arguments_are_never_silently_projected_from_incomplete_capabilities() {
        let config = InstanceConfig {
            custom_args: vec!["--future-flag 1".into()],
            ..InstanceConfig::default()
        };
        let partial = EngineCapabilities {
            status: "partial".into(),
            ..EngineCapabilities::default()
        };
        let detected = EngineCapabilities {
            status: "detected".into(),
            ..EngineCapabilities::default()
        };

        assert!(validate_custom_argument_capabilities(&config, None).is_err());
        assert!(validate_custom_argument_capabilities(&config, Some(&partial)).is_err());
        assert!(validate_custom_argument_capabilities(&config, Some(&detected)).is_ok());
    }

    #[test]
    fn security_regression_managed_custom_arguments_cannot_override_network_or_auth() {
        for custom_argument in [
            "--host 0.0.0.0",
            "--host=0.0.0.0",
            "--api-key-file C:/outside/key.txt",
            "--ssl-key-file=key.pem",
            "--path /shadow",
            "--connect",
            "--service-sock /tmp/service.sock",
            "--connect-code 0123456789012345678901234567890123456789",
            "--connect-code=0123456789012345678901234567890123456789",
            "--allow-unauthenticated-tools",
            "--media-allow-private-urls",
            "--ui-mcp-proxy-allow-private-urls",
            "--ui-mcp-proxy-allow-private-urls=true",
            "--ple C:/outside/extra.gguf",
            "--ple=C:/outside/extra.gguf",
            "--shard C:/outside/extra.gguf",
            "--shard=C:/outside/extra.gguf",
        ] {
            let config = InstanceConfig {
                model_path: "model.gguf".into(),
                custom_args: vec![custom_argument.into()],
                ..InstanceConfig::default()
            };
            assert!(
                prepare_launch_checked(config, "llama-server").is_err(),
                "managed custom argument must not override security-sensitive settings: {custom_argument}"
            );
        }

        let safe = InstanceConfig {
            model_path: "model.gguf".into(),
            custom_args: vec!["--verbose".into()],
            ..InstanceConfig::default()
        };
        assert!(prepare_launch_checked(safe, "llama-server").is_ok());
    }

    #[test]
    fn v080_custom_router_memory_and_manual_tunnel_arguments_are_preserved() {
        let config = InstanceConfig {
            model_path: "model.gguf".into(),
            models_dir: "models".into(),
            custom_args: vec!["--models-memory-margin 1024".into()],
            ..InstanceConfig::default()
        };
        let (_, _, command) = prepare_launch_checked(config, "llama-server").unwrap();
        assert!(has_flag_value(&command, "--models-memory-margin", "1024"));
        let code = "0123456789012345678901234567890123456789";
        for argument in [
            format!("--connect-code {code}"),
            format!("--connect-code={code}"),
        ] {
            let config = InstanceConfig {
                launch_mode: "manual".into(),
                manual_command: format!("-m model.gguf --connect {argument}"),
                ..InstanceConfig::default()
            };
            let (_, _, command) = prepare_launch_checked(config, "llama-server").unwrap();
            assert!(command.iter().any(|value| value == "--connect"));
            assert!(command.iter().any(|value| value.contains(code)));
            let display = format_command_for_display(&command);
            assert!(display.contains("--connect-code"));
            assert!(!display.contains(code));
            let log = redact_command_secrets(&format!("launch --connect {argument} --port 8080"));
            assert!(!log.contains(code));
            assert!(log.ends_with("--port 8080"));
        }
    }

    #[test]
    fn v1_reviewed_custom_and_manual_only_arguments_preserve_explicit_intent() {
        let config = InstanceConfig {
            model_path: "model.gguf".into(),
            custom_args: vec!["--moe-cache-cpu-share 0.25 --tts-lang en --tts-voice speaker".into()],
            ..InstanceConfig::default()
        };
        let (_, _, command) = prepare_launch_checked(config, "llama-server").unwrap();
        for (flag, value) in [("--moe-cache-cpu-share", "0.25"), ("--tts-lang", "en"), ("--tts-voice", "speaker")] {
            assert!(has_flag_value(&command, flag, value));
        }
        for argument in ["--ple extra.gguf", "--shard=extra.gguf", "--allow-unauthenticated-tools", "--media-allow-private-urls", "--ui-mcp-proxy-allow-private-urls"] {
            let config = InstanceConfig {
                launch_mode: "manual".into(),
                manual_command: format!("-m model.gguf {argument}"),
                ..InstanceConfig::default()
            };
            let (_, _, command) = prepare_launch_checked(config, "llama-server").unwrap();
            assert!(command.iter().any(|token| token == argument.split_whitespace().next().unwrap()));
        }
        let default = generate_normalized_command(&InstanceConfig::default(), "llama-server");
        assert!(!default.iter().any(|arg| ["--allow-unauthenticated-tools", "--media-allow-private-urls", "--ple", "--shard", "f8_e4m3"].contains(&arg.as_str())));
    }

    #[test]
    fn browser_agent_follows_ui_intent_without_enabling_server_tools() {
        let mut config = InstanceConfig {
            ui_agent: true, no_ui: true, explicit_overrides: Some(vec!["ui_agent".into()]),
            ..InstanceConfig::default()
        };
        let command = generate_normalized_command(&config, "llama-server");
        assert!(command.iter().any(|arg| arg == "--ui-agent"));
        assert!(!command.iter().any(|arg| matches!(arg.as_str(), "--agent" | "--tools" | "--ui-mcp-proxy")));
        config.explicit_overrides.as_mut().unwrap().push("no_ui".into());
        assert!(!generate_normalized_command(&config, "llama-server").iter().any(|s| s == "--ui-agent"));
        assert!(!generate_normalized_command(&InstanceConfig::default(), "llama-server").iter().any(|s| s == "--ui-agent"));
    }

    #[test]
    fn reasoning_preservation_inherits_or_emits_exactly_one_explicit_switch() {
        for (value, expected) in [
            ("", None),
            ("on", Some("--reasoning-preserve")),
            ("off", Some("--no-reasoning-preserve")),
        ] {
            for tracked in [false, true] {
                let config = InstanceConfig {
                    model_path: "model.gguf".into(),
                    reasoning_preserve: value.into(),
                    explicit_overrides: tracked.then(|| vec!["reasoning_preserve".into()]),
                    ..InstanceConfig::default()
                };
                let command = generate_normalized_command(&config, "llama-server");
                let switches = command
                    .iter()
                    .map(String::as_str)
                    .filter(|flag| {
                        matches!(*flag, "--reasoning-preserve" | "--no-reasoning-preserve")
                    })
                    .collect::<Vec<_>>();
                assert_eq!(switches, expected.into_iter().collect::<Vec<_>>());
            }
        }
    }

    #[test]
    fn security_regression_effective_argv_is_revalidated_for_runtime_launches() {
        let config = InstanceConfig {
            host: "127.0.0.1".into(),
            ..InstanceConfig::default()
        };
        let unsafe_command = vec![
            "llama-server".into(),
            "--host".into(),
            "127.0.0.1".into(),
            "--host=0.0.0.0".into(),
        ];
        assert!(validate_effective_launch_security(&config, &unsafe_command).is_err());

        let mut authenticated = unsafe_command;
        authenticated.extend(["--api-key".into(), "secret".into()]);
        assert!(validate_effective_launch_security(&config, &authenticated).is_ok());
    }

    #[test]
    fn emitted_override_metadata_tracks_only_arguments_that_reach_the_final_command() {
        let config = InstanceConfig {
            model_path: "model.gguf".into(),
            temp: 0.6,
            metrics: true,
            spec_type: "none".into(),
            spec_draft_n_min: 2,
            kv_unified: true,
            kv_unified_mode: "on".into(),
            explicit_overrides: Some(vec![
                "temp".into(),
                "metrics".into(),
                "spec_draft_n_min".into(),
                "kv_unified".into(),
                "kv_unified_mode".into(),
                "temp".into(),
            ]),
            ..InstanceConfig::default()
        };
        let command = generate_normalized_command(&config, "llama-server");
        let capabilities = EngineCapabilities {
            status: "detected".into(),
            ..EngineCapabilities::default()
        };
        let keys = emitted_override_keys(&config, "llama-server", Some(&capabilities), &command);

        assert_eq!(keys, vec!["temp", "kv_unified_mode"]);
        assert!(command.iter().any(|value| value == "--metrics"));
        assert!(command.iter().any(|value| value == "--kv-unified"));
        assert!(!command.iter().any(|value| value == "--spec-draft-n-min"));

        let conservative = command_for_capabilities(&command, None);
        assert!(emitted_override_keys(&config, "llama-server", None, &conservative).is_empty());
    }

    #[test]
    fn emitted_override_metadata_collapses_automatic_value_aliases() {
        let config = InstanceConfig {
            model_path: "model.gguf".into(),
            gpu_layers: 7,
            gpu_layers_auto: false,
            ctx_size: 4096,
            ctx_size_auto: false,
            explicit_overrides: Some(vec![
                "gpu_layers".into(),
                "gpu_layers_auto".into(),
                "ctx_size".into(),
                "ctx_size_auto".into(),
            ]),
            ..InstanceConfig::default()
        };
        let command = generate_normalized_command(&config, "llama-server");
        let capabilities = EngineCapabilities {
            status: "detected".into(),
            ..EngineCapabilities::default()
        };

        assert_eq!(
            emitted_override_keys(&config, "llama-server", Some(&capabilities), &command),
            vec!["gpu_layers", "ctx_size"]
        );
    }

    #[test]
    fn manual_command_uses_selected_executable_and_syncs_runtime_metadata() {
        let engine = r"C:\Program Files\llama\llama-server.exe";
        let config = InstanceConfig {
            launch_mode: "manual".into(),
            manual_command: format!(
                "\"{engine}\" -m \"C:\\models\\embed model.gguf\"\n--host 0.0.0.0 --port=9001 --api-key secret --embedding"
            ),
            ..InstanceConfig::default()
        };

        let (effective, workload, command) = prepare_launch_checked(config, engine).unwrap();
        assert_eq!(command[0], engine);
        assert!(has_flag_value(
            &command,
            "-m",
            r"C:\models\embed model.gguf"
        ));
        assert_eq!(effective.host, "0.0.0.0");
        assert_eq!(effective.port, 9001);
        assert_eq!(effective.api_key, "secret");
        assert_eq!(workload, ModelWorkload::Embedding);
        let display = format_command_for_display(&command);
        assert!(display.contains("--api-key ********"));
        assert!(!display.contains("--api-key secret"));
    }

    #[test]
    fn manual_command_rejects_mismatched_executable_and_unclosed_quotes() {
        let mismatched = InstanceConfig {
            launch_mode: "manual".into(),
            manual_command: r#""C:\other\llama-server.exe" -m model.gguf"#.into(),
            ..InstanceConfig::default()
        };
        assert!(prepare_launch_checked(mismatched, r"C:\selected\different-server.exe").is_err());

        let malformed = InstanceConfig {
            launch_mode: "manual".into(),
            manual_command: r#"-m "model.gguf"#.into(),
            ..InstanceConfig::default()
        };
        assert!(prepare_launch_checked(malformed, "llama-server").is_err());

        let zero_port = InstanceConfig {
            launch_mode: "manual".into(),
            manual_command: "-m model.gguf --port 0".into(),
            ..InstanceConfig::default()
        };
        assert!(prepare_launch_checked(zero_port, "llama-server").is_err());
    }

    #[test]
    fn manual_omitted_port_is_pinned_to_instance_for_old_and_new_engines() {
        for port in [8080, 9931, 18081] {
            let config = InstanceConfig {
                launch_mode: "manual".into(),
                manual_command: "-m model.gguf".into(),
                port,
                ..InstanceConfig::default()
            };
            let (effective, _, command) = prepare_launch_checked(config, "llama-server").unwrap();
            assert_eq!(effective.port, port);
            assert!(has_flag_value(&command, "--port", &port.to_string()));
            assert_eq!(command.iter().filter(|arg| *arg == "--port").count(), 1);
        }
        for argument in ["--port 9001", "--port=9002", "--port 9001 --port=9002"] {
            let config = InstanceConfig {
                launch_mode: "manual".into(),
                manual_command: format!("-m model.gguf {argument}"),
                port: 18081,
                ..InstanceConfig::default()
            };
            let (effective, _, command) = prepare_launch_checked(config, "llama-server").unwrap();
            assert_eq!(
                effective.port,
                if argument.ends_with("9001") {
                    9001
                } else {
                    9002
                }
            );
            assert!(!command.iter().any(|arg| arg == "18081"));
        }
        for argument in [
            "",
            "--port",
            "--port=",
            "--port 0",
            "--port 65536",
            "--port -1",
        ] {
            let config = InstanceConfig {
                launch_mode: "manual".into(),
                manual_command: format!("-m model.gguf {argument}"),
                port: 0,
                ..InstanceConfig::default()
            };
            assert!(
                prepare_launch_checked(config, "llama-server").is_err(),
                "{argument}"
            );
        }
    }

    #[test]
    fn v070_parameters_preserve_inheritance_zero_overrides_and_draft_dependencies() {
        let flags = [
            "--moe-cache-mib",
            "--spec-draft-n-ubatch",
            "--spec-draft-sampling",
        ];
        let defaults = generate_normalized_command(&InstanceConfig::default(), "llama-server");
        assert!(flags
            .iter()
            .all(|flag| !defaults.iter().any(|arg| arg == flag)));
        let mut config = InstanceConfig {
            moe_cache_mib: 1024,
            spec_type: "draft-mtp".into(),
            spec_draft_n_ubatch: 128,
            spec_draft_sampling: "probabilistic".into(),
            explicit_overrides: Some(vec![
                "spec_type".into(),
                "moe_cache_mib".into(),
                "spec_draft_n_ubatch".into(),
                "spec_draft_sampling".into(),
            ]),
            ..InstanceConfig::default()
        };
        let (_, _, command) = prepare_launch_checked(config.clone(), "llama-server").unwrap();
        assert!(has_flag_value(&command, flags[0], "1024"));
        assert!(has_flag_value(&command, flags[1], "128"));
        assert!(has_flag_value(&command, flags[2], "probabilistic"));
        let older = EngineCapabilities {
            status: "detected".into(),
            supported_flags: vec!["--spec-type".into()],
            ..EngineCapabilities::default()
        };
        let unsupported = unsupported_command_flags(&command, &older);
        assert!(flags
            .iter()
            .all(|flag| unsupported.iter().any(|arg| arg == flag)));
        config.moe_cache_mib = 0;
        config.spec_draft_n_ubatch = 0;
        config.spec_draft_sampling = "greedy".into();
        let (_, _, zero) = prepare_launch_checked(config.clone(), "llama-server").unwrap();
        assert!(has_flag_value(&zero, flags[0], "0"));
        assert!(has_flag_value(&zero, flags[1], "0"));
        assert!(has_flag_value(&zero, flags[2], "greedy"));
        for kind in ["none", "", "ngram-mod"] {
            config.spec_type = kind.into();
            let (_, _, inactive) = prepare_launch_checked(config.clone(), "llama-server").unwrap();
            assert!(!inactive
                .iter()
                .any(|arg| arg == flags[1] || arg == flags[2]));
        }
        config.spec_type = "draft-mtp".into();
        for kind in ["draft-dflash", "draft-eagle3", "draft-dspark"] {
            config.spec_type = kind.into();
            let (_, _, command) = prepare_launch_checked(config.clone(), "llama-server").unwrap();
            assert!(has_flag_value(&command, flags[1], "0"));
            assert!(!command.iter().any(|arg| arg == flags[2]));
        }
        config.spec_type = "draft-mtp".into();
        config.embedding = true;
        let (vector, _, command) = prepare_launch_checked(config.clone(), "llama-server").unwrap();
        assert!(vector.spec_draft_sampling.is_empty());
        assert!(!command.iter().any(|arg| arg == flags[1] || arg == flags[2]));
        assert!(has_flag_value(&command, flags[0], "0"));
        config.embedding = false;
        config.explicit_overrides = Some(Vec::new());
        let (_, _, inherited) = prepare_launch_checked(config, "llama-server").unwrap();
        assert!(flags
            .iter()
            .all(|flag| !inherited.iter().any(|arg| arg == flag)));
    }

    #[test]
    fn v070_parameters_validate_values_and_load_older_configs() {
        let base = InstanceConfig {
            spec_type: "draft-mtp".into(),
            ..InstanceConfig::default()
        };
        for invalid in [
            InstanceConfig {
                moe_cache_mib: u32::MAX,
                ..base.clone()
            },
            InstanceConfig {
                spec_draft_n_ubatch: u32::MAX,
                ..base.clone()
            },
            InstanceConfig {
                spec_draft_sampling: "invalid".into(),
                ..base.clone()
            },
        ] {
            assert!(prepare_launch_checked(invalid, "llama-server").is_err());
        }
        let mut old = serde_json::to_value(&base).unwrap();
        for field in [
            "moe_cache_mib",
            "spec_draft_n_ubatch",
            "spec_draft_sampling",
        ] {
            old.as_object_mut().unwrap().remove(field);
        }
        let restored: InstanceConfig = serde_json::from_value(old.clone()).unwrap();
        assert_eq!(restored.moe_cache_mib, 0);
        assert_eq!(restored.spec_draft_n_ubatch, 0);
        assert!(restored.spec_draft_sampling.is_empty());
        old["moe_cache_mib"] = serde_json::json!(-1);
        assert!(serde_json::from_value::<InstanceConfig>(old).is_err());
    }

    #[test]
    fn non_sampling_application_defaults_remain_explicit() {
        let command = generate_normalized_command(&InstanceConfig::default(), "llama-server");

        for flag in [
            "--jinja",
            "--warmup",
            "-cb",
            "--prefill-assistant",
            "--models-autoload",
            "--cache-prompt",
            "--cache-idle-slots",
            "--no-context-shift",
            "--slots",
        ] {
            assert!(
                command.iter().any(|argument| argument == flag),
                "default command is missing explicit {flag}: {command:?}"
            );
        }
        for (flag, value) in [("-cram", "8192"), ("-cms", "8192"), ("--models-max", "4")] {
            assert!(
                has_flag_value(&command, flag, value),
                "default command is missing explicit {flag} {value}: {command:?}"
            );
        }

        for flag in ["-n", "--temp", "--top-k", "--top-p", "--min-p"] {
            assert!(
                !command.iter().any(|argument| argument == flag),
                "default sampling flag should be omitted: {flag}: {command:?}"
            );
        }
    }

    #[test]
    fn explicit_zero_negative_and_default_true_overrides_reach_llama_server() {
        let config = InstanceConfig {
            model_path: "C:/models/chat.gguf".into(),
            reasoning_preserve: "off".into(),
            jinja: false,
            cont_batching: false,
            keep: -1,
            cache_ram: 0,
            warmup: false,
            checkpoint_min_step: 0,
            numa_mode: "isolate".into(),
            fit_mode: "off".into(),
            kv_unified_mode: "off".into(),
            mmproj_mode: "off".into(),
            spec_type: "draft-simple".into(),
            draft_gpu_layers: 0,
            cors_origins: "https://example.test".into(),
            cors_methods: "GET, POST".into(),
            cors_headers: "Authorization, Content-Type".into(),
            cors_credentials: "off".into(),
            n_predict: 0,
            temp: 0.0,
            top_k: 0,
            min_p: 0.0,
            presence_penalty: -0.5,
            frequency_penalty: -0.25,
            repeat_last_n: 0,
            dry_multiplier: 1.0,
            dry_penalty_last_n: 0,
            adaptive_target: 0.0,
            prefill_assistant: false,
            log_prompts_dir: "C:/logs/prompts".into(),
            models_autoload: false,
            ..InstanceConfig::default()
        };
        let command = generate_normalized_command(&config, "llama-server");

        for flag in [
            "--no-reasoning-preserve",
            "--no-jinja",
            "--no-cont-batching",
            "--no-warmup",
            "--no-cors-credentials",
            "--no-kv-unified",
            "--no-mmproj",
            "--no-prefill-assistant",
            "--no-models-autoload",
        ] {
            assert!(
                command.iter().any(|argument| argument == flag),
                "missing {flag}"
            );
        }
        for (flag, value) in [
            ("--keep", "-1"),
            ("-cram", "0"),
            ("-cms", "0"),
            ("--numa", "isolate"),
            ("--fit", "off"),
            ("-ngld", "0"),
            ("--cors-origins", "https://example.test"),
            ("--cors-methods", "GET, POST"),
            ("--cors-headers", "Authorization, Content-Type"),
            ("-n", "0"),
            ("--temp", "0"),
            ("--top-k", "0"),
            ("--min-p", "0"),
            ("--presence-penalty", "-0.5"),
            ("--frequency-penalty", "-0.25"),
            ("--repeat-last-n", "0"),
            ("--dry-penalty-last-n", "0"),
            ("--adaptive-target", "0"),
            ("--log-prompts-dir", "C:/logs/prompts"),
        ] {
            assert!(
                has_flag_value(&command, flag, value),
                "missing {flag} {value}: {command:?}"
            );
        }
    }

    #[test]
    fn embedding_normalization_accepts_all_official_normalization_modes() {
        let command = generate_normalized_command(
            &InstanceConfig {
                model_path: "C:/models/embedding.gguf".into(),
                embedding: true,
                embd_normalize: -1,
                ..InstanceConfig::default()
            },
            "llama-server",
        );

        assert!(has_flag_value(&command, "--embd-normalize", "-1"));
    }

    #[test]
    fn command_preview_uses_launch_normalization() {
        let (_, _, cmd) = prepare_launch(polluted_embedding_config(), "");

        assert!(cmd.iter().any(|arg| arg == "--embedding"));
        assert!(cmd.windows(2).any(|args| args == ["-fa", "on"]));
        assert!(!cmd.iter().any(|arg| arg == "--spec-type"));
        assert!(has_flag_value(&cmd, "--temp", "1.5"));
    }

    #[test]
    fn start_preparation_hashes_and_launches_the_normalized_config() {
        let (config, workload, cmd) = prepare_launch(polluted_embedding_config(), "");

        assert_eq!(workload, crate::vector_policy::ModelWorkload::Embedding);
        assert!(config.embedding);
        assert!(config.spec_type.is_empty());
        assert_eq!(config.custom_args, vec!["--temp 1.5"]);
        assert!(cmd.iter().any(|arg| arg == "--embedding"));
        assert!(cmd.windows(2).any(|args| args == ["-fa", "on"]));
        assert!(!cmd.iter().any(|arg| arg == "--spec-type"));
        assert!(has_flag_value(&cmd, "--temp", "1.5"));
        assert_eq!(
            telemetry_config_hash(&config),
            telemetry_config_hash(&normalize_for_launch(config.clone()).config)
        );
    }

    #[test]
    fn llama_metrics_use_unambiguous_decode_names() {
        let sample = parse_llama_metric_sample(
            "llamacpp:predicted_tokens_seconds 12.5\n\
             llamacpp:prompt_tokens_total 120\n\
             llamacpp:tokens_predicted_total 80\n\
             llamacpp:n_decode_total 9\n\
             llamacpp:n_tokens_max 4096\n\
             llamacpp:prompt_tokens_seconds 48.0\n\
             llamacpp:requests_processing 2\n\
             llamacpp:requests_deferred 1\n\
             llamacpp:n_busy_slots_per_decode 1.5\n",
        )
        .unwrap();

        assert_eq!(sample.decode_calls_total, Some(9));
        assert_eq!(sample.max_tokens_observed, 4096);
        assert_eq!(sample.tokens_per_sec, 12.5);
        assert_eq!(sample.prompt_tokens_per_sec, 48.0);
    }

    #[test]
    fn gufo_metrics_preserve_available_counters_without_inventing_llama_fields() {
        let sample = parse_llama_metric_sample(concat!(
            "llamacpp:predicted_tokens_seconds 12.5\n",
            "llamacpp:prompt_tokens_total 120\n",
            "llamacpp:tokens_predicted_total 80\n",
            "llamacpp:n_tokens_max 4096\n",
            "llamacpp:prompt_tokens_seconds 48\n",
            "llamacpp:requests_processing 1\n",
            "llamacpp:requests_deferred 0\n",
            "llamacpp:kv_cache_usage_ratio 0.5\n",
        )).unwrap();
        assert_eq!(sample.tokens_per_sec, 12.5);
        assert_eq!(sample.requests_processing, 1);
        assert_eq!(sample.decode_calls_total, None);
        assert_eq!(sample.busy_slots_per_decode, None);
    }

    #[test]
    fn malformed_llama_metrics_are_not_reported_as_zero() {
        let error =
            parse_llama_metric_sample("llamacpp:predicted_tokens_seconds nope").unwrap_err();
        assert!(error.contains("Missing or invalid llama metric"));
    }

    #[test]
    fn gufo_prefill_poll_observes_inflight_chunks_before_completion() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::{Duration, Instant};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let count = Arc::new(AtomicU64::new(0));
        let observed = Arc::clone(&count);
        let accepted = std::thread::spawn(move || {
            let start = Instant::now();
            while observed.load(Ordering::SeqCst) < 3 && start.elapsed() < Duration::from_secs(8) {
                let Ok((mut socket, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(3));
                    continue;
                };
                // Winsock can inherit the listener's nonblocking mode before the request arrives.
                socket.set_nonblocking(false).unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(1)))
                    .unwrap();
                let mut bytes = [0u8; 4096];
                let n = socket.read(&mut bytes).unwrap();
                let header = String::from_utf8_lossy(&bytes[..n]);
                let body = if header.starts_with("GET /metrics ") {
                    let poll = observed.fetch_add(1, Ordering::SeqCst) + 1;
                    format!("llamacpp:requests_processing 1\nllamacpp:requests_deferred 0\nllamacpp:prompt_tokens_total {}\nllamacpp:tokens_predicted_total 0\nllamacpp:prompt_seconds_total 0\n",poll*1024)
                } else {
                    "[]".to_string()
                };
                let _ = write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        let id = "gufo-live-prefill-test";
        let session = Some("gufo-live-prefill-session");
        let start = Instant::now();
        let ts = crate::commands::telemetry::current_time_ms();
        crate::commands::monitoring::update_tasks(id, session, ModelWorkload::Inference, 0, 0.0);
        crate::commands::monitoring::observe_prefill_counters(
            id,
            session,
            crate::gufo::EngineKind::Gufo,
            start,
            ts,
            Some(crate::commands::prefill::CounterTotals {
                prompt: 0,
                generated: 0,
                seconds: Some(0.0),
            }),
        );
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .build()
            .unwrap();
        wait_with_inference_sampling(
            &client,
            &url,
            "",
            id,
            session,
            ModelWorkload::Inference,
            &InstanceConfig{engine_kind:crate::gufo::EngineKind::Gufo,..Default::default()},
            start,
            || count.load(Ordering::SeqCst) < 3,
        );
        accepted.join().unwrap();
        let frame = crate::commands::monitoring::capture_frame(id).unwrap();
        crate::commands::monitoring::remove_instance(id);
        let intervals = frame.inference.unwrap().instance_prefill;
        let live: Vec<_> = intervals.iter().filter(|p| p.rate.is_some()).collect();
        assert_eq!(live.len(), 2);
        assert!(live
            .iter()
            .all(|p| p.tokens == Some(1024)
                && p.basis == crate::commands::prefill::CounterBasis::WallTime));
        assert_eq!(
            prefill_counters("llamacpp:prompt_tokens_total 1024\nllamacpp:prompt_seconds_total 2"),
            None
        );
    }

    #[test]
    fn start_slot_rejects_duplicate_reservations_and_recovers_after_release() {
        let running = HashMap::new();
        let mut starting = std::collections::HashSet::new();

        assert!(reserve_start_slot(&running, &mut starting, "instance-a").is_ok());
        assert!(reserve_start_slot(&running, &mut starting, "instance-a").is_err());
        starting.remove("instance-a");
        assert!(reserve_start_slot(&running, &mut starting, "instance-a").is_ok());
    }

    #[test]
    fn normalized_embedding_generator_rejects_context_shift() {
        let config = InstanceConfig {
            embedding: true,
            context_shift: true,
            ..InstanceConfig::default()
        };

        let cmd = generate_normalized_command(&config, "");

        assert!(!cmd.iter().any(|arg| arg == "--context-shift"));
    }

    #[test]
    fn command_groups_preserve_workload_and_device_boundaries() {
        struct Case {
            name: &'static str,
            config: InstanceConfig,
            required: &'static [&'static str],
            forbidden: &'static [&'static str],
        }

        let cases = [
            Case {
                name: "inference-vulkan-speculative",
                config: InstanceConfig {
                    model_path: "C:/models/chat.gguf".into(),
                    device: "Vulkan0".into(),
                    spec_type: "draft".into(),
                    draft_model_path: "C:/models/draft.gguf".into(),
                    custom_args: vec!["--temp 0.7".into()],
                    ..InstanceConfig::default()
                },
                required: &["-dev", "Vulkan0", "--spec-type", "draft", "--temp", "0.7"],
                forbidden: &["--embedding", "--reranking"],
            },
            Case {
                name: "embedding-cuda-cleans-generation",
                config: InstanceConfig {
                    model_path: "C:/models/Qwen3-Embedding-8B.gguf".into(),
                    device: "CUDA0".into(),
                    spec_type: "draft-mtp".into(),
                    custom_args: vec!["--top-p 0.2".into()],
                    ..InstanceConfig::default()
                },
                required: &["-dev", "CUDA0", "--embedding", "--top-p", "0.2"],
                forbidden: &["--reranking", "--spec-type"],
            },
            Case {
                name: "reranker-cpu-cleans-generation",
                config: InstanceConfig {
                    model_path: "C:/models/Qwen3-Reranker-8B.gguf".into(),
                    device: "none".into(),
                    spec_type: "draft".into(),
                    ..InstanceConfig::default()
                },
                required: &["-dev", "none", "--embedding", "--reranking"],
                forbidden: &["--spec-type", "--context-shift"],
            },
        ];

        for case in cases {
            let (_, _, command) = prepare_launch(case.config, "llama-server");
            for expected in case.required {
                assert!(
                    command.iter().any(|arg| arg == expected),
                    "{} missing {expected}: {command:?}",
                    case.name
                );
            }
            for forbidden in case.forbidden {
                assert!(
                    !command.iter().any(|arg| arg == forbidden),
                    "{} leaked {forbidden}: {command:?}",
                    case.name
                );
            }
        }
    }

    #[test]
    fn parses_llama_cpp_print_timing_token_stats() {
        let parser = PerfParser::new(ModelWorkload::Inference, crate::gufo::EngineKind::LlamaCpp);
        let mut tasks = HashMap::new();
        let mut last_completed = None;

        let lines = [
            "0.34.994.322 I slot launch_slot_: id  3 | task 6 | processing task, is_child = 0",
            "31.32.633.180 I slot print_timing: id  3 | task 6 | n_gen =    100, tg =  18.16 t/s, tg_3s =  18.34 t/s",
            "1.29.406.958 I slot print_timing: id  3 | task 6 | prompt eval time =    1193.36 ms /   707 tokens (    1.69 ms per token,   592.45 tokens per second)",
            "1.29.406.983 I slot print_timing: id  3 | task 6 |        eval time =   53204.70 ms /  3519 tokens (   15.12 ms per token,    66.14 tokens per second)",
            "1.29.406.993 I slot print_timing: id  3 | task 6 |       total time =   54398.06 ms /  4226 tokens",
            "1.29.407.011 I slot print_timing: id  3 | task 6 | draft acceptance = 0.92624 ( 2587 accepted /  2793 generated), mean len =  3.78",
            "1.29.409.737 I slot      release: id  3 | task 6 | stop processing: n_tokens = 4225, truncated = 0",
        ];

        for line in lines {
            assert!(parse_perf_line(
                &parser,
                line,
                &mut tasks,
                &mut last_completed
            ));
        }

        let task = last_completed.expect("completed task should be captured");
        assert_eq!(task.prompt_tokens, Some(707));
        assert_eq!(task.gen_tokens, Some(3519));
        assert_eq!(task.total_tokens, Some(4226));
        assert_eq!(task.prompt_tps, Some(592.45));
        assert_eq!(task.gen_tps, Some(66.14));
        assert_eq!(task.n_decoded, 100);
        assert_eq!(task.tg, 18.16);
        assert_eq!(task.tg_3s, Some(18.34));
        assert_eq!(task.history, vec![(100, 18.16)]);
        assert_eq!(task.spec_accept_rate, Some(0.92624));

        // v0.4.1 --log-jsonl wraps the same messages as type=log / msg.
        // The original JSONL line remains visible in logs; performance counters
        // must agree with the plain-text engine mode without enabling JSONL by default.
        tasks.clear();
        let mut json_completed = None;
        for line in lines {
            let json = serde_json::json!({ "type": "log", "time": 1234, "level": "info", "msg": format!("{line}\n") }).to_string();
            assert!(parse_perf_line(
                &parser,
                &json,
                &mut tasks,
                &mut json_completed
            ));
        }
        let json_task = json_completed.unwrap();
        assert_eq!(json_task.prompt_tokens, task.prompt_tokens);
        assert_eq!(json_task.gen_tokens, task.gen_tokens);
        assert_eq!(json_task.total_tokens, task.total_tokens);
        assert_eq!(json_task.prompt_tps, task.prompt_tps);
        assert_eq!(json_task.gen_tps, task.gen_tps);
        assert_eq!(json_task.history, task.history);
        assert_eq!(json_task.spec_accept_rate, task.spec_accept_rate);
    }

    #[test]
    fn older_timing_lines_without_rolling_rate_remain_supported() {
        let parser = PerfParser::new(ModelWorkload::Inference, crate::gufo::EngineKind::LlamaCpp);
        let mut tasks = HashMap::new();
        let mut last_completed = None;
        assert!(parse_perf_line(
            &parser,
            "0 I slot launch_slot_: id 0 | task 7 | processing task, is_child = 0",
            &mut tasks,
            &mut last_completed,
        ));
        assert!(parse_perf_line(
            &parser,
            "3 I slot print_timing: id 0 | task 7 | n_decoded = 90, tg = 30.00 t/s",
            &mut tasks,
            &mut last_completed,
        ));

        let task = &tasks[&7];
        assert_eq!(task.tg, 30.0);
        assert_eq!(task.tg_3s, None);
    }

    #[test]
    fn current_generation_progress_reaches_live_monitoring() {
        let instance_id = "perf-parser-current-generation".to_string();
        let mut tracker =
            RuntimePerfTracker::new(instance_id.clone(), None, ModelWorkload::Inference, crate::gufo::EngineKind::LlamaCpp);

        tracker.process_line(
            "31.26.617.728 I slot launch_slot_: id  1 | task 4418 | processing task, is_child = 0",
        );
        tracker.process_line(
            "31.32.633.180 I slot print_timing: id  1 | task 4418 | n_gen =    100, tg =  18.16 t/s, tg_3s =  18.34 t/s",
        );

        let active = crate::commands::monitoring::capture_frame(&instance_id)
            .expect("the live monitoring bridge should contain the task");
        assert_eq!(active.active_requests, 1);
        assert_eq!(active.output_tokens_per_second, Some(18.34));
        assert_eq!(active.source, "task");
        assert_eq!(
            active.inference.unwrap().decode.value,
            None,
            "the first 100-token interval exceeds the recent-rate window"
        );
        tracker.process_line(
            "34.32.633.180 I slot print_timing: id  1 | task 4418 | n_gen =    160, tg =  18.90 t/s, tg_3s =  20.00 t/s",
        );
        let recent = crate::commands::monitoring::capture_frame(&instance_id)
            .unwrap()
            .inference
            .unwrap();
        assert_eq!(recent.decode.value, Some(20.0));
        assert_eq!(recent.decode.window_ms, Some(3000));
        assert_eq!(recent.tasks[0].decode_average, Some(18.9));

        tracker.process_line(
            "31.56.107.589 I slot      release: id  1 | task 4418 | stop processing: n_tokens = 781, truncated = 0",
        );
        let idle = crate::commands::monitoring::capture_frame(&instance_id)
            .expect("the monitoring bridge should remain available after completion");
        assert_eq!(idle.active_requests, 0);
        assert_eq!(idle.output_tokens_per_second, Some(0.0));
        assert_eq!(idle.source, "idle");
        assert_eq!(idle.inference.unwrap().decode.value, Some(0.0));

        crate::commands::monitoring::remove_instance(&instance_id);
    }

    #[test]
    fn monotonic_engine_clock_rejects_ambiguous_timestamps() {
        assert_eq!(llama_log_us("1.02.345.678 I slot launch_slot_:"), Some(62_345_678));
        for text in ["1.60.000.000 I", "00:10:32.234 I", "3.124 I", "1.03.014.256.91 I", "18446744073709551615.59.999.999 I"] {
            assert_eq!(llama_log_us(text), None);
        }
    }

    #[test]
    fn native_completion_logs_reach_the_live_view_without_creating_decode_samples() {
        use crate::commands::monitoring::{live_views, remove_instance};
        use crate::gufo::EngineKind;
        for (engine, id, line) in [
            (EngineKind::FastFlowLm, "flm-summary-test",
             "[FLM] Request done: prompt 270 tokens (20 cached) (prefill 0.100 s, 2500.00 tok/s), generated 126 tokens (decode 4.000 s, 31.50 tok/s), kv 396/8192, finish stop"),
            (EngineKind::Gufo, "gufo-summary-test",
             "2026-01-01 [INFO] [http] request=r27 event=completed method=POST status=200 outcome=completed prefill_tokens=250 finish=stop prefill_tps=2500 decode_tps=31.5"),
        ] {
            let mut tracker = RuntimePerfTracker::new(
                id.into(), None, ModelWorkload::Inference, engine,
            );
            tracker.process_line(line);
            let view = live_views(&[(id.into(), 123)]).pop().unwrap();
            let last = view.last.unwrap();
            assert_eq!(last.decode, Some(31.5));
            assert_eq!(last.prefill, Some(2500.0));
            assert!(view.inference.decode.value.is_none());
            assert!(view.inference.prefill.value.is_none());
            assert!(view.inference.tasks.is_empty());
            remove_instance(id);
        }
    }

    #[test]
    fn restored_prompt_logs_observe_deltas_without_an_old_launch_line() {
        let id = "restored-inference-prompt-parser";
        let mut tracker =
            RuntimePerfTracker::new(id.into(), Some("restored".into()), ModelWorkload::Inference, crate::gufo::EngineKind::LlamaCpp);
        tracker.process_line("4 I slot print_timing: id  0 | task 22 | prompt processing, n_tokens =   2048, progress = 0.50, t =   4.00 s / 512.00 tokens per second");
        let first = crate::commands::monitoring::capture_frame(id)
            .unwrap()
            .inference
            .unwrap();
        assert_eq!(first.prefill.value, None);
        tracker.process_line("6 I slot print_timing: id  0 | task 22 | prompt processing, n_tokens =   4096, progress = 1.00, t =   6.00 s / 682.67 tokens per second");
        let next = crate::commands::monitoring::capture_frame(id)
            .unwrap()
            .inference
            .unwrap();
        assert_eq!(next.prefill.value, Some(1024.0));
        assert_eq!(next.tasks[0].prefill_average, Some(682.67));
        assert_eq!(next.tasks[0].progress, Some(1.0));
        crate::commands::monitoring::remove_instance(id);
    }

    #[test]
    fn current_prompt_progress_reaches_vector_monitoring() {
        let instance_id = "perf-parser-current-prompt".to_string();
        let mut tracker =
            RuntimePerfTracker::new(instance_id.clone(), None, ModelWorkload::Embedding, crate::gufo::EngineKind::LlamaCpp);

        tracker
            .process_line("0 I slot launch_slot_: id  0 | task 22 | processing task, is_child = 1");
        tracker.process_line(
            "4 I slot print_timing: id  0 | task 22 | prompt processing, n_tokens =   2048, progress = 0.50, t =   4.00 s / 512.00 tokens per second",
        );

        let active = crate::commands::monitoring::capture_frame(&instance_id)
            .expect("the vector monitoring bridge should contain prompt progress");
        assert_eq!(active.active_requests, 1);
        assert_eq!(active.input_tokens_per_second, Some(512.0));
        assert_eq!(active.source, "task");
        assert!(
            active.inference.is_none(),
            "vector input is not inference Prefill"
        );

        let snapshot = tracker.snapshot();
        let task = &snapshot["tasks"][0];
        assert_eq!(task["prompt_tokens"], 2048);
        assert_eq!(task["prompt_time_ms"], 4_000.0);
        assert_eq!(task["prompt_tps"], 512.0);

        tracker.finish();
        crate::commands::monitoring::remove_instance(&instance_id);
    }

    #[test]
    fn finished_tracker_cannot_overwrite_replacement_monitoring() {
        let id = "finished-tracker-replacement";
        let mut old = RuntimePerfTracker::new(id.into(), None, ModelWorkload::Inference, crate::gufo::EngineKind::LlamaCpp);
        old.finish();
        crate::commands::monitoring::update_tasks(
            id,
            Some("replacement"),
            ModelWorkload::Inference,
            1,
            42.0,
        );
        old.process_line("0 I slot launch_slot_: id 0 | task 22 | processing task, is_child = 0");
        old.finish();
        let frame = crate::commands::monitoring::capture_frame(id).unwrap();
        assert_eq!(frame.session_id.as_deref(), Some("replacement"));
        assert_eq!(frame.active_requests, 1);
        assert_eq!(frame.output_tokens_per_second, Some(42.0));
        crate::commands::monitoring::remove_instance(id);
    }

    #[test]
    fn embedding_child_tasks_emit_one_log_event_each() {
        let lines = [
            "0 I slot launch_slot_: id 0 | task 10 | processing task, is_child = 1",
            "1 I slot release: id 0 | task 10 | stop processing: n_tokens = 12, truncated = 0",
            "2 I slot launch_slot_: id 1 | task 11 | processing task, is_child = 1",
            "3 I slot release: id 1 | task 11 | stop processing: n_tokens = 20, truncated = 0",
            "4 I slot launch_slot_: id 2 | task 12 | processing task, is_child = 1",
            "5 I slot release: id 2 | task 12 | stop processing: n_tokens = 64, truncated = 0",
        ];

        let events = collect_vector_events(ModelWorkload::Embedding, &lines);

        assert_eq!(events.len(), 3);
        assert_eq!(events.iter().map(|event| event.item_count).sum::<u64>(), 3);
        assert_eq!(
            events
                .iter()
                .map(|event| event.input_tokens.unwrap())
                .sum::<u64>(),
            96
        );
        assert!(events
            .iter()
            .all(|event| event.workload == ModelWorkload::Embedding));
    }

    #[test]
    fn reranker_documents_emit_document_item_events() {
        let lines = [
            "0 I slot launch_slot_: id 0 | task 20 | processing task, is_child = 1",
            "1 I slot release: id 0 | task 20 | stop processing: n_tokens = 40, truncated = 0",
            "2 I slot launch_slot_: id 1 | task 21 | processing task, is_child = 1",
            "3 I slot release: id 1 | task 21 | stop processing: n_tokens = 48, truncated = 0",
        ];

        let events = collect_vector_events(ModelWorkload::Reranker, &lines);

        assert_eq!(events.len(), 2);
        assert_eq!(events.iter().map(|event| event.item_count).sum::<u64>(), 2);
        assert!(events
            .iter()
            .all(|event| event.workload == ModelWorkload::Reranker));
    }

    #[test]
    fn inference_and_incomplete_vector_tasks_do_not_emit_vector_events() {
        let completed = [
            "0 I slot launch_slot_: id 0 | task 30 | processing task, is_child = 0",
            "1 I slot release: id 0 | task 30 | stop processing: n_tokens = 10, truncated = 0",
        ];
        let incomplete = [
            "0 I slot launch_slot_: id 0 | task 31 | processing task, is_child = 1",
            "1 I slot release: id 0 | task 31 | stop without token summary",
        ];

        assert!(collect_vector_events(ModelWorkload::Inference, &completed).is_empty());
        assert!(collect_vector_events(ModelWorkload::Embedding, &incomplete).is_empty());
    }

    #[test]
    fn malformed_logs_cannot_grow_pending_task_state_without_bound() {
        let parser = PerfParser::new(ModelWorkload::Embedding, crate::gufo::EngineKind::LlamaCpp);
        let mut tasks = HashMap::new();
        let mut last_completed = None;

        for task_id in 0..(MAX_TRACKED_PERF_TASKS as u32 + 50) {
            let line = format!(
                "0 I slot launch_slot_: id 0 | task {task_id} | processing task, is_child = 1"
            );
            assert!(parse_perf_line(
                &parser,
                &line,
                &mut tasks,
                &mut last_completed
            ));
        }

        assert_eq!(tasks.len(), MAX_TRACKED_PERF_TASKS);
    }

    #[test]
    fn unterminated_log_lines_are_capped_and_report_truncation() {
        let mut pending = Vec::new();
        let oversized = vec![b'x'; MAX_PENDING_LOG_BYTES + 4096];

        let lines = take_complete_log_lines(&mut pending, &oversized);

        assert_eq!(pending.len(), MAX_PENDING_LOG_BYTES);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("truncated"));

        let lines = take_complete_log_lines(&mut pending, b"\n");
        assert!(pending.is_empty());
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("truncated"));
        assert_eq!(lines[1].len(), MAX_PENDING_LOG_BYTES - 1);
    }

    #[test]
    fn never_ready_service_transitions_to_failed_after_startup_grace() {
        let mut failures = 0;
        let mut last_ready = None;

        for _ in 0..HEALTH_FAILURE_THRESHOLD {
            assert_eq!(
                advance_health_state(false, false, &mut failures, &mut last_ready),
                HealthTransition::None
            );
        }
        assert_eq!(last_ready, None);

        assert_eq!(
            advance_health_state(false, true, &mut failures, &mut last_ready),
            HealthTransition::Failed
        );
        assert_eq!(last_ready, Some(false));
    }

    #[test]
    fn recovered_service_emits_ready_after_a_failure() {
        let mut failures = HEALTH_FAILURE_THRESHOLD - 1;
        let mut last_ready = Some(true);
        assert_eq!(
            advance_health_state(false, true, &mut failures, &mut last_ready),
            HealthTransition::Failed
        );
        assert_eq!(
            advance_health_state(true, true, &mut failures, &mut last_ready),
            HealthTransition::Ready
        );
        assert_eq!(last_ready, Some(true));
    }

    #[test]
    fn browser_url_rejects_command_metacharacters_in_host() {
        let err = browser_url_for_host("127.0.0.1 & calc", 8080, false, "").unwrap_err();
        assert!(err.contains("Invalid host"));
    }

    #[test]
    fn command_display_masks_api_keys_as_argument_values() {
        assert_eq!(
            format_command_for_display(&[
                "llama-server".to_string(),
                "--api-key".to_string(),
                "secret value".to_string(),
                "--port".to_string(),
                "8080".to_string(),
            ]),
            "llama-server --api-key ******** --port 8080"
        );
        assert_eq!(
            format_command_for_display(&[
                "llama-server".to_string(),
                "--api-key=secret value".to_string(),
            ]),
            "llama-server --api-key=********"
        );
    }

    #[test]
    fn test_connection_accepts_models_when_health_is_bad_gateway() {
        let result = classify_test_connection_result(
            Err("HTTP 502 Bad Gateway".to_string()),
            Ok(reqwest::StatusCode::OK),
        );

        assert!(result.is_ok());
    }

    #[test]
    fn fallback_probe_treats_successful_models_as_ready() {
        assert!(!probe_status_is_success(&Err(
            "HTTP 502 Bad Gateway".to_string()
        )));
        assert!(probe_status_is_success(&Ok(reqwest::StatusCode::OK)));
    }

    #[test]
    fn browser_url_maps_wildcard_host_to_localhost() {
        let url = browser_url_for_host("0.0.0.0", 8080, false, "").unwrap();
        assert_eq!(url, "http://localhost:8080");
    }

    #[test]
    fn browser_url_uses_tls_and_api_prefix() {
        let url = browser_url_for_host("::1", 8443, true, "/llama/").unwrap();
        assert_eq!(url, "https://[::1]:8443/llama");
    }

    #[test]
    fn tls_configuration_requires_an_atomic_key_certificate_pair() {
        let key_only = InstanceConfig {
            ssl_key_file: "server.key".into(),
            ..InstanceConfig::default()
        };
        assert!(validate_tls_configuration(&key_only).is_err());

        let complete = InstanceConfig {
            ssl_key_file: "server.key".into(),
            ssl_cert_file: "server.crt".into(),
            ..InstanceConfig::default()
        };
        assert!(validate_tls_configuration(&complete).is_ok());
        assert_eq!(effective_server_scheme(&complete), "https");
    }

    #[test]
    fn effective_api_key_prefers_inline_key() {
        let config = InstanceConfig {
            api_key: " inline-key ".into(),
            api_key_file: "missing-key-file.txt".into(),
            ..InstanceConfig::default()
        };

        assert_eq!(effective_api_key(&config), "inline-key");
    }

    #[test]
    fn effective_api_key_uses_first_inline_csv_key() {
        let config = InstanceConfig {
            api_key: " first-key, second-key ".into(),
            ..InstanceConfig::default()
        };
        assert_eq!(effective_api_key(&config), "first-key");
    }

    #[test]
    fn effective_api_key_reads_first_non_empty_file_line() {
        let dir = std::env::temp_dir().join(format!("lsm-api-key-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("api-key.txt");
        std::fs::write(&path, "\n # comment \n file-key \n second-key \n").unwrap();

        let config = InstanceConfig {
            api_key_file: path.to_string_lossy().to_string(),
            ..InstanceConfig::default()
        };

        assert_eq!(effective_api_key(&config), "file-key");
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_dir(dir);
    }

    #[test]
    fn non_loopback_server_bind_requires_an_api_key() {
        let public = InstanceConfig {
            host: "0.0.0.0".into(),
            ..InstanceConfig::default()
        };
        assert!(validate_public_bind_auth(&public).is_err());

        let authenticated = InstanceConfig {
            api_key: "secret".into(),
            ..public
        };
        assert!(validate_public_bind_auth(&authenticated).is_ok());

        let key_file = std::env::temp_dir().join(format!(
            "llama-server-manager-exposure-key-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::write(&key_file, b"file-secret\n").unwrap();
        let file_authenticated = InstanceConfig {
            host: "::".into(),
            api_key_file: key_file.to_string_lossy().to_string(),
            ..InstanceConfig::default()
        };
        assert!(validate_public_bind_auth(&file_authenticated).is_ok());
        let _ = std::fs::remove_file(key_file);

        let loopback = InstanceConfig {
            host: "127.0.0.1".into(),
            ..InstanceConfig::default()
        };
        assert!(validate_public_bind_auth(&loopback).is_ok());
    }

    #[test]
    fn instance_ids_cannot_escape_the_log_directory() {
        assert!(validate_instance_id("instance-1234").is_ok());
        assert!(validate_instance_id("../instances").is_err());
        assert!(validate_instance_id("nested/instance").is_err());
        assert!(validate_instance_id("").is_err());
    }

    #[test]
    fn quick_failure_is_reaped_once_and_late_exit_cannot_remove_a_replacement() {
        #[cfg(windows)]
        let args = vec![
            std::env::var("COMSPEC").unwrap(),
            "/D".into(),
            "/C".into(),
            "exit".into(),
            "17".into(),
        ];
        #[cfg(not(windows))]
        let args = vec!["/bin/sh".into(), "-c".into(), "exit 17".into()];
        let mut child = crate::engine_process::spawn(&args, None, &InstanceConfig::default()).unwrap();
        let original = RunningInstance {
            private_console: false,
            graceful_exit_safe: false,
            instance_id: "quick-exit".into(),
            pid: child.id(),
            port: 8080,
            host: "127.0.0.1".into(),
            start_time: 100,
            executable_path: args[0].clone(),
            telemetry_session_id: None,
            workload: "inference".into(),
            launch_config: None,
        };
        let process = original.process();
        let id = original.instance_id.clone();
        let mut live = HashMap::from([(id.clone(), original.clone())]);
        let mut persisted = live.clone();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let status = loop {
            if let Some(status) = startup_failure_status(&mut child) {
                break status;
            }
            if std::time::Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("quick failure was not detected");
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        assert_eq!(status.code(), Some(17));
        assert!(take_exited_instance(&mut live, &id, &process).is_some());
        assert!(take_exited_instance(&mut live, &id, &process).is_none());

        // A recovery can replace the process before the persistence callback runs.
        let replacement = RunningInstance {
            start_time: 101,
            ..original
        };
        persisted.insert(id.clone(), replacement.clone());
        live.insert(id.clone(), replacement.clone());
        for map in [&mut live, &mut persisted] {
            assert!(take_exited_instance(map, &id, &process).is_none());
            assert_eq!(map[&id].process(), replacement.process());
        }
    }

    #[test]
    fn recorded_process_identity_rejects_pid_reuse() {
        let running = RunningInstance {
            private_console: false,
            graceful_exit_safe: false,
            instance_id: "instance-1".into(),
            pid: 42,
            port: 8080,
            host: "127.0.0.1".into(),
            start_time: 100,
            executable_path: "C:\\tools\\llama-server.exe".into(),
            telemetry_session_id: None,
            workload: "inference".into(),
            launch_config: None,
        };

        assert!(!process_identity_matches(
            &running,
            101,
            std::path::Path::new("C:\\tools\\llama-server.exe")
        ));
        assert!(!process_identity_matches(
            &running,
            100,
            std::path::Path::new("C:\\other\\process.exe")
        ));
    }

    #[test]
    fn process_metrics_refresh_discovers_a_new_process() {
        let mut system = System::new_all();
        #[cfg(target_os = "windows")]
        let mut child = Command::new("cmd")
            .args(["/C", "ping -n 4 127.0.0.1 >NUL"])
            .spawn()
            .unwrap();
        #[cfg(not(target_os = "windows"))]
        let mut child = Command::new("sleep").arg("3").spawn().unwrap();

        let child_pid = Pid::from_u32(child.id());
        let (cpu_percent, memory_mb) = get_process_metrics(&mut system, child.id());
        let process_was_discovered = system.process(child_pid).is_some();
        let _ = child.kill();
        let _ = child.wait();

        assert!(process_was_discovered);
        assert!(cpu_percent.is_finite());
        assert!(memory_mb.is_finite() && memory_mb >= 0.0);
    }

    #[test]
    fn capped_log_writer_keeps_recent_output_within_limit() {
        let dir = std::env::temp_dir().join(format!("lsm-capped-log-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("server.log");
        let writer = CappedLogWriter::new(path.clone(), 64, 16).unwrap();

        writer.append(&[b'a'; 48]).unwrap();
        writer.append(&[b'b'; 48]).unwrap();

        let content = std::fs::read(&path).unwrap();
        assert!(content.len() <= 64);
        assert!(content.ends_with(&[b'b'; 48]));
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_dir(dir);
    }

    #[test]
    fn complete_log_lines_wait_for_the_line_terminator() {
        let mut pending = Vec::new();
        assert!(take_complete_log_lines(&mut pending, b"partial").is_empty());
        assert_eq!(
            take_complete_log_lines(&mut pending, b" line\nnext\r\n"),
            vec!["partial line".to_string(), "next".to_string()]
        );
        assert!(pending.is_empty());
    }

    #[test]
    fn capped_log_reader_skips_the_retained_tail_after_rotation() {
        let dir =
            std::env::temp_dir().join(format!("lsm-capped-log-reader-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("server.log");
        let writer = CappedLogWriter::new(path.clone(), 32, 8).unwrap();
        writer.append(b"old-line-0000000000\n").unwrap();
        let (_, old_offset, old_generation) = writer.read_tail(20).unwrap();

        writer.append(b"new-line-1111111111\n").unwrap();
        let chunk = writer.read_since(old_offset, old_generation).unwrap();

        assert!(chunk.rotated);
        assert_eq!(chunk.bytes, b"new-line-1111111111\n");
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_dir(dir);
    }

    #[test]
    fn log_replay_reads_only_requested_tail_lines() {
        let dir = std::env::temp_dir().join(format!("lsm-log-tail-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("server.log");
        let content = (0..3_000)
            .map(|index| format!("line-{index:04}\n"))
            .collect::<String>();
        std::fs::write(&path, content).unwrap();

        let (lines, end_offset) = read_log_tail(&path, 2_000).unwrap();

        assert_eq!(lines.len(), 2_000);
        assert_eq!(end_offset, std::fs::metadata(&path).unwrap().len());
        assert_eq!(lines.first().map(String::as_str), Some("line-1000"));
        assert_eq!(lines.last().map(String::as_str), Some("line-2999"));
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_dir(dir);
    }

    #[test]
    fn log_replay_leaves_an_unterminated_line_for_the_tail_reader() {
        let dir = std::env::temp_dir().join(format!("lsm-log-partial-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("server.log");
        std::fs::write(&path, b"complete\npartial").unwrap();

        let (lines, end_offset) = read_log_tail(&path, 20).unwrap();

        assert_eq!(lines, vec!["complete".to_string()]);
        assert_eq!(end_offset, b"complete\n".len() as u64);
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_dir(dir);
    }
}

// IPC compatibility boundary: legacy command internals keep their existing error flow,
// while every registered command serializes a stable AppError object.
#[allow(dead_code, unused_imports, unused_mut)] // Tauri references adapters through generated macros.
pub mod ipc {
    use super::*;

    // Preserve the existing pre-start save of a legacy unbound instance. Bound
    // instances take the normal start path without another inventory roundtrip.
    #[tauri::command]
    pub fn resolve_default_instance_engine(
        engine_kind: crate::gufo::EngineKind,
        state: tauri::State<'_, AppState>,
    ) -> AppResult<String> {
        Ok(crate::engine_selection::with_instance_engine(state.inner(), engine_kind, "", |engine| engine.id.clone())?)
    }

    #[tauri::command]
    pub async fn generate_server_command(
        config: InstanceConfig,
        engine_exe: String,
        require_complete_probe: Option<bool>,
        state: tauri::State<'_, AppState>,
    ) -> crate::error::AppResult<GeneratedServerCommand> {
        super::generate_server_command_with_probe_policy(
            config, engine_exe, state, require_complete_probe.unwrap_or(false),
        ).await
    }

    #[tauri::command]
    pub async fn stop_server(
        instance_id: String,
        state: tauri::State<'_, AppState>,
        app: tauri::AppHandle,
    ) -> crate::error::AppResult<()> {
        super::stop_server(instance_id, state, app)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn open_browser(
        host: String,
        port: u16,
        use_tls: Option<bool>,
        api_prefix: Option<String>,
        instance_id: Option<String>,
        state: tauri::State<'_, AppState>,
    ) -> crate::error::AppResult<()> {
        super::open_browser(host, port, use_tls, api_prefix, instance_id, state)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn test_connection(
        instance_id: String,
        state: tauri::State<'_, AppState>,
    ) -> crate::error::AppResult<String> {
        super::test_connection(instance_id, state)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn check_port(port: u16, host: Option<String>) -> crate::error::AppResult<bool> {
        super::check_port(port, host)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn get_system_metrics(
        instance_id: String,
        state: tauri::State<'_, AppState>,
    ) -> crate::error::AppResult<SystemMetrics> {
        super::get_system_metrics(instance_id, state)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn get_system_health() -> crate::error::AppResult<SystemMetrics> {
        super::get_system_health()
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn get_slots(
        instance_id: String,
        state: tauri::State<'_, AppState>,
    ) -> crate::error::AppResult<Vec<SlotInfo>> {
        super::get_slots(instance_id, state)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn get_metrics(
        instance_id: String,
        state: tauri::State<'_, AppState>,
    ) -> crate::error::AppResult<Option<MetricsInfo>> {
        super::get_metrics(instance_id, state)
            .await
            .map_err(crate::error::AppError::from)
    }
}
