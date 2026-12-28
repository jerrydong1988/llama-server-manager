use crate::commands::model_inventory;
use crate::model_artifacts::resolve_engine_runtime_artifacts;
use crate::models::{AppState, EngineCapabilities, EngineInfo};
use crate::path_utils::{path_identity_key, paths_equal};
use std::collections::{BTreeSet, HashMap};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
#[cfg(windows)]
use std::process::Command;
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_PROBE_STREAM_BYTES: usize = 512 * 1024;
const MIN_CONFIDENT_FLAG_COUNT: usize = 10;
// Revision 3 also records the per-option KV type enums from --help.
pub(crate) const REPORTED_DEFAULTS_VERSION: u8 = 4;
const GUFO_HELP_VERSION: u8 = 6; // Per-service flags and structured provider discovery.
const CONTEXT_CHECKPOINT_HELP_MARKER: &str = "path to save slot kv cache and context checkpoints";
#[cfg(test)]
#[path = "engine_capabilities_b12469_tests.rs"]
mod b12469_tests;
pub(crate) const PERSISTENCE_REVISION: u8 = 9;
fn single_slot_scope() -> Vec<i32> {
    vec![1]
}
fn single_mtp_strategy() -> Vec<String> {
    vec!["draft-mtp".to_string()]
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ModelPersistenceScope {
    model_sha256: String,
    draft_sha256: String,
    contexts: Vec<u32>,
    cache_types: Vec<String>,
    #[serde(default = "single_slot_scope")]
    parallel: Vec<i32>,
    #[serde(default = "single_mtp_strategy")]
    spec_types: Vec<String>,
    #[serde(default)]
    embedded_mtp: bool,
    #[serde(default)]
    per_slot_context: Option<u32>,
    #[allow(dead_code)]
    evidence: String,
}

impl ModelPersistenceScope {
    fn matches_config(&self, config: &crate::models::InstanceConfig) -> bool {
        let cache = |s: &str| {
            if s.is_empty() {
                "f16".to_string()
            } else {
                s.to_string()
            }
        };
        let kv = cache(&config.cache_type_k);
        // An explicit-override config can retain values which the command builder
        // intentionally omits. Those values cannot qualify the effective launch.
        let emits = |keys: &[&str]| {
            config.explicit_overrides.as_ref().is_none_or(|fields| {
                keys.iter()
                    .any(|key| fields.iter().any(|field| field.as_str() == *key))
            })
        };
        let emitted_shape = [
            &["ctx_size", "ctx_size_auto"][..],
            &["gpu_layers", "gpu_layers_auto"],
            &["draft_gpu_layers"],
            &["draft_model_path"],
            &["flash_attn"],
            &["fit_mode", "fit"],
            &["parallel"],
            &["ctx_checkpoints"],
            &["draft_tokens"],
            &["spec_type"],
            &["kv_unified", "kv_unified_mode"],
        ]
        .iter()
        .all(|keys| emits(keys))
            && [
                (&config.cache_type_k, "cache_type_k"),
                (&config.cache_type_v, "cache_type_v"),
                (&config.cache_type_draft_k, "cache_type_draft_k"),
                (&config.cache_type_draft_v, "cache_type_draft_v"),
            ]
            .iter()
            .all(|(value, key)| value.is_empty() || emits(&[*key]));
        self.spec_types.iter().any(|strategy| {
            crate::speculative::normalize_speculative_types(strategy)
                == crate::speculative::normalize_speculative_types(&config.spec_type)
        })
            && config.draft_tokens == 3
            && self.parallel.contains(&config.parallel)
            && match self.per_slot_context {
                Some(size) => config.parallel > 0 && size.checked_mul(config.parallel as u32) == Some(config.ctx_size),
                None => config.parallel == 1 || config.ctx_size == 4096 * config.parallel as u32,
            }
            && (!self.embedded_mtp || (config.draft_model_path.trim().is_empty()
                && config.batch_size == 512 && config.ubatch_size == 512
                && config.checkpoint_min_step == 512
                && ["batch_size", "ubatch_size", "checkpoint_min_step"].iter().all(|key| emits(&[*key]))))
            && config.ctx_checkpoints == 2
            && !config.swa_full
            && config.kv_unified
            && matches!(config.kv_unified_mode.as_str(), "" | "on")
            && self.contexts.contains(&config.ctx_size)
            && self.cache_types.contains(&kv)
            && emitted_shape
            && (config.parallel == 1 || emits(&["cache_idle_slots"]))
            && [
                &config.cache_type_v,
                &config.cache_type_draft_k,
                &config.cache_type_draft_v,
            ]
            .iter()
            .all(|s| cache(s) == kv)
    }
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PersistenceProfile {
    id: String,
    artifact_sha256: String,
    #[serde(default)]
    base_artifact_sha256: Option<String>,
    #[allow(dead_code)]
    launcher_sha256: String,
    draft_types: Vec<String>,
    managed_lookup_cache: bool,
    max_context: u32,
    #[serde(default)]
    model_scopes: Vec<ModelPersistenceScope>,
    // Capability evidence permits only these candidates to run local validation;
    // it is never a portable restore certificate for another machine/config.
    #[serde(default)]
    local_validation_only: bool,
    #[allow(dead_code)]
    evidence: String,
}

fn profiles() -> &'static [PersistenceProfile] {
    static PROFILES: std::sync::OnceLock<Vec<PersistenceProfile>> = std::sync::OnceLock::new();
    PROFILES.get_or_init(|| serde_json::from_str(include_str!("persistence_profiles.json"))
        .expect("embedded persistence profiles must be valid"))
}

// Newly reviewed bundles may require HIP's external kernel/data trees in
// addition to adjacent DLLs. Existing reviewed identities remain unchanged.
pub(crate) fn legacy_runtime_identity(base_artifacts: &str) -> bool {
    profiles().iter().any(|p| p.base_artifact_sha256.is_none() && p.artifact_sha256 == base_artifacts)
}

pub(crate) fn requires_auxiliary_runtime(base_artifacts: &str) -> bool {
    profiles().iter().any(|p| p.base_artifact_sha256.as_deref() == Some(base_artifacts))
}

fn profile_for_artifacts(artifacts: Option<&str>) -> Option<&'static PersistenceProfile> {
    cfg!(windows).then(|| profiles().iter().find(|p| Some(p.artifact_sha256.as_str()) == artifacts)).flatten()
}

pub(crate) fn supports_managed_lookup_cache(artifacts: &str) -> bool {
    profile_for_artifacts(Some(artifacts)).is_some_and(|p| p.managed_lookup_cache)
}

#[cfg(test)]
// Full launcher + all 28 adjacent DLL hashes, not a version/path heuristic.
pub(crate) const B11769_ARTIFACTS: &str = "51721bd434546a540548be496a58c9878774d41f7bc594b245031f38a1e0dfeb";

fn persistence_evidence(help: &str, artifacts: Option<&str>) -> (bool, Option<String>, Vec<String>) {
    if let Some(profile) = profile_for_artifacts(artifacts) {
        return (true, Some(profile.id.clone()), profile.draft_types.clone());
    }
    // A help claim establishes SCKP support, not qualification of every advertised draft mode.
    (detects_context_checkpoint_persistence(help), None, Vec::new())
}

pub(crate) fn reviewed_context_checkpoint_persistence(caps: &EngineCapabilities) -> bool {
    // Recognizing native serialization must not also admit every previously
    // reviewed hybrid architecture through a local-validation-only bundle.
    caps.context_checkpoint_persistence && !profiles().iter().any(|p|
        p.local_validation_only && Some(p.id.as_str()) == caps.persistence_profile.as_deref())
}

#[cfg(test)]
fn checkpoint_types(config: &crate::models::InstanceConfig, caps: &EngineCapabilities) -> Vec<String> {
    checkpoint_types_with_models(config, caps, None)
}

pub(crate) fn hardware_scope(config: &crate::models::InstanceConfig) -> bool {
    !config.ctx_size_auto
        && config.gpu_layers >= 99
        && !config.gpu_layers_auto
        && config.draft_gpu_layers >= 99
        && config.flash_attn == "on"
        && config.fit_mode == "off"
        && !config.no_kv_offload
        && !config.cpu_moe
        && config.moe_cpu_layers == 0
        && config.rpc_servers.trim().is_empty()
        && config.device.trim().is_empty()
        && config.spec_draft_device.trim().is_empty()
}

pub(crate) fn needs_checkpoint_model_identity(
    config: &crate::models::InstanceConfig,
    caps: &EngineCapabilities,
) -> bool {
    config.kv_checkpoint.enabled
        && hardware_scope(config)
        && profiles()
            .iter()
            .filter(|p| Some(p.id.as_str()) == caps.persistence_profile.as_deref())
            .any(|p| p.model_scopes.iter().any(|s| s.matches_config(config)))
}

pub(crate) fn reviewed_windowed_swa(
    config: &crate::models::InstanceConfig,
    caps: &EngineCapabilities,
    models: Option<(&str, &str)>,
) -> bool {
    let Some((model, draft)) = models else {
        return false;
    };
    cfg!(windows)
        && caps.persistence_revision == PERSISTENCE_REVISION
        && hardware_scope(config)
        && caps.checkpoint_draft_types.iter().any(|k| k == "draft-mtp")
        && caps.speculative_types.iter().any(|k| k == "draft-mtp")
        && crate::speculative::parse_speculative_types(&config.spec_type)
            .iter()
            .all(|kind| caps.speculative_types.contains(kind))
        && profiles()
            .iter()
            .filter(|p| !p.local_validation_only && Some(p.id.as_str()) == caps.persistence_profile.as_deref())
            .any(|p| {
                p.model_scopes.iter().any(|s| {
                    s.matches_config(config) && s.model_sha256 == model && s.draft_sha256 == draft
                })
            })
}

pub(crate) fn scoped_embedded_mtp_candidate(
    config: &crate::models::InstanceConfig,
    caps: &EngineCapabilities,
    models: Option<(&str, &str)>,
) -> bool {
    let Some((model, draft)) = models else { return false; };
    cfg!(windows) && caps.persistence_revision == PERSISTENCE_REVISION
        && caps.context_checkpoint_persistence && hardware_scope(config)
        && caps.checkpoint_draft_types.iter().any(|k| k == "draft-mtp")
        && caps.speculative_types.iter().any(|k| k == "draft-mtp")
        && profiles().iter().any(|p| p.local_validation_only
            && Some(p.id.as_str()) == caps.persistence_profile.as_deref()
            && p.model_scopes.iter().any(|s| s.embedded_mtp && s.matches_config(config)
                && s.model_sha256 == model && s.draft_sha256 == draft))
}

pub(crate) fn allows_local_checkpoint_validation(
    config: &crate::models::InstanceConfig,
    caps: &EngineCapabilities,
    models: Option<(&str, &str)>,
) -> bool {
    !profiles().iter().any(|p| p.local_validation_only
        && Some(p.id.as_str()) == caps.persistence_profile.as_deref())
        || scoped_embedded_mtp_candidate(config, caps, models)
}

pub(crate) fn reviewed_multi_slot(
    config: &crate::models::InstanceConfig,
    caps: &EngineCapabilities,
    models: Option<(&str, &str)>,
) -> bool {
    matches!(config.parallel, 2 | 4) && reviewed_windowed_swa(config, caps, models)
}

// Recheck the runtime identity used by the final checkpoint fingerprint, after
// the potentially long model hashing step. A probe is not a launch-time lease.
pub(crate) fn persistence_runtime_matches(caps: &EngineCapabilities, digest: &str) -> bool {
    caps.persistence_profile.as_deref().is_none_or(|id| {
        profile_for_artifacts(Some(digest)).is_some_and(|p| p.id == id)
    })
}

pub(crate) fn checkpoint_types_with_models(
    config: &crate::models::InstanceConfig,
    caps: &EngineCapabilities,
    models: Option<(&str, &str)>,
) -> Vec<String> {
    // Independent algorithm support does not qualify their combined rollback
    // and restore behavior. Mixed draft pipelines need an exact model scope.
    if crate::speculative::uses_draft_context(&config.spec_type)
        && crate::speculative::parse_speculative_types(&config.spec_type).len() > 1
        && !reviewed_windowed_swa(config, caps, models)
    {
        return Vec::new();
    }
    let profile = profiles()
        .iter()
        .find(|p| Some(p.id.as_str()) == caps.persistence_profile.as_deref());
    let profile_scope = profile
        .is_some_and(|p| !p.local_validation_only && config.ctx_size > 0 && config.ctx_size <= p.max_context)
        && hardware_scope(config)
        && [
            &config.cache_type_k,
            &config.cache_type_v,
            &config.cache_type_draft_k,
            &config.cache_type_draft_v,
        ]
        .iter()
        .all(|s| s.is_empty() || s.as_str() == "f16");
    caps.speculative_types
        .iter()
        .filter(|kind| {
            !kind.starts_with("draft-")
                || (kind.as_str() == "draft-mtp" && reviewed_windowed_swa(config, caps, models))
                || (profile_scope
                    && profile.is_some_and(|p| p.draft_types.contains(kind))
                    && caps.checkpoint_draft_types.contains(kind)
                    && (kind.as_str() != "draft-simple"
                        || paths_equal(
                            std::path::Path::new(&config.model_path),
                            std::path::Path::new(&config.draft_model_path),
                        )))
        })
        .cloned()
        .collect()
}

#[derive(Debug)]
struct CommandOutput {
    text: String,
    timed_out: bool,
    error: Option<String>,
}

fn read_stream_capped<R: Read>(mut reader: R) -> Vec<u8> {
    let mut captured = Vec::new();
    let mut buffer = [0_u8; 8 * 1024];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(count) => {
                let remaining = MAX_PROBE_STREAM_BYTES.saturating_sub(captured.len());
                if remaining > 0 {
                    captured.extend_from_slice(&buffer[..count.min(remaining)]);
                }
            }
        }
    }
    captured
}

fn probe_output_file() -> Result<(std::path::PathBuf, File), String> {
    for _ in 0..4 {
        let path = std::env::temp_dir().join(format!(
            "llama-server-manager-probe-{}-{}.log",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        match OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("cannot create probe output file: {error}")),
        }
    }
    Err("cannot reserve a unique probe output file".to_string())
}

fn terminate_probe_process_tree(child: &mut std::process::Child) -> Option<String> {
    let pid = child.id();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let tree_killed = Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .creation_flags(0x08000000)
            .status()
            .map(|status| status.success())
            .unwrap_or(false);
        if !tree_killed {
            let _ = child.kill();
        }
    }
    #[cfg(unix)]
    {
        let killed_group = unsafe { libc::kill(-(pid as i32), libc::SIGKILL) } == 0;
        if !killed_group {
            let _ = child.kill();
        }
    }
    child.wait().err().map(|error| error.to_string())
}

fn run_bounded(executable: &str, argument: &str) -> CommandOutput {
    run_bounded_args(executable, &[argument])
}

fn run_bounded_args(executable: &str, arguments: &[&str]) -> CommandOutput {
    let (output_path, mut output_file) = match probe_output_file() {
        Ok(output) => output,
        Err(error) => {
            return CommandOutput {
                text: String::new(),
                timed_out: false,
                error: Some(error),
            }
        }
    };
    let stdout_file = match output_file.try_clone() {
        Ok(file) => file,
        Err(error) => {
            drop(output_file);
            let _ = std::fs::remove_file(output_path);
            return CommandOutput {
                text: String::new(),
                timed_out: false,
                error: Some(format!("cannot clone probe output handle: {error}")),
            };
        }
    };
    let stderr_file = match output_file.try_clone() {
        Ok(file) => file,
        Err(error) => {
            drop(stdout_file);
            drop(output_file);
            let _ = std::fs::remove_file(output_path);
            return CommandOutput {
                text: String::new(),
                timed_out: false,
                error: Some(format!("cannot clone probe error handle: {error}")),
            };
        }
    };
    let mut command = crate::process_environment::external_command(executable);
    command
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000 | 0x00000200);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            drop(command);
            drop(output_file);
            let _ = std::fs::remove_file(output_path);
            return CommandOutput {
                text: String::new(),
                timed_out: false,
                error: Some(format!("cannot execute llama-server: {error}")),
            };
        }
    };
    drop(command);
    let started = Instant::now();
    let mut timed_out = false;
    let wait_error = loop {
        match child.try_wait() {
            Ok(Some(_)) => break None,
            Ok(None) if started.elapsed() < PROBE_TIMEOUT => {
                thread::sleep(Duration::from_millis(20));
            }
            Ok(None) => {
                timed_out = true;
                break terminate_probe_process_tree(&mut child);
            }
            Err(error) => {
                let cleanup_error = terminate_probe_process_tree(&mut child);
                break Some(match cleanup_error {
                    Some(cleanup) => format!("{error}; cleanup failed: {cleanup}"),
                    None => error.to_string(),
                });
            }
        }
    };

    let _ = output_file.seek(SeekFrom::Start(0));
    let combined = read_stream_capped(&mut output_file);
    drop(output_file);
    let _ = std::fs::remove_file(output_path);

    CommandOutput {
        text: String::from_utf8_lossy(&combined).into_owned(),
        timed_out,
        error: wait_error,
    }
}

/// Only declaration rows advertise options. Both help formats indent descriptions further.
fn declared_flags(line: &str) -> Vec<String> {
    let trimmed = line.trim_start();
    if line.len() - trimmed.len() > 8 { return Vec::new(); }
    let mut flags = Vec::new();
    for word in trimmed.split_whitespace() {
        let name = word.trim_end_matches(',').split(['[', '=']).next().unwrap_or("");
        let body = name.strip_prefix("--").or_else(|| name.strip_prefix('-')).unwrap_or("");
        if !body.starts_with(|c: char| c.is_ascii_alphabetic())
            || !body.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.')) { break; }
        flags.push(name.to_owned());
        if !word.ends_with(',') { break; }
    }
    flags
}

pub(crate) fn extract_supported_flags(output: &str) -> Vec<String> {
    output.lines().flat_map(declared_flags).collect::<BTreeSet<_>>().into_iter().collect()
}

fn is_speculative_type_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value.chars().all(|character| {
            character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-'
        })
        && (value == "none" || value.contains('-'))
}

pub(crate) fn extract_speculative_types(output: &str) -> Vec<String> {
    let Some(marker) = output.find("--spec-type") else {
        return Vec::new();
    };
    let tail = &output[marker + "--spec-type".len()..];
    let lowercase = tail.to_ascii_lowercase();
    let end = lowercase
        .find("comma-separated list")
        .unwrap_or_else(|| tail.len().min(2048));
    let declaration = tail[..end.min(2048)].split_whitespace().collect::<String>();
    let mut types = Vec::new();
    for value in declaration.split(',') {
        let value = value
            .trim_matches(|character: char| !character.is_ascii_alphanumeric() && character != '-')
            .to_ascii_lowercase();
        if is_speculative_type_name(&value) && !types.contains(&value) {
            types.push(value);
        }
    }
    types
}

fn defaults_from_help_block(flags: &[String], block: &str, defaults: &mut HashMap<String, String>) {
    let Some(marker) = block.find("(default:") else {
        return;
    };
    let value = &block[marker + "(default:".len()..];
    let Some(end) = value.find(')') else {
        return;
    };
    let value = value[..end]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if value.is_empty() {
        return;
    }
    for flag in flags {
        defaults.insert(flag.clone(), value.clone());
    }
}

const KV_CACHE_FLAGS: &[&str] = &[
    "-ctk", "--cache-type-k",
    "-ctv", "--cache-type-v",
    "-ctkd", "--spec-draft-type-k", "--cache-type-k-draft",
    "-ctvd", "--spec-draft-type-v", "--cache-type-v-draft",
];

pub(crate) fn extract_kv_cache_types(output: &str) -> HashMap<String, Vec<String>> {
    fn collect(flags: &[String], block: &str, result: &mut HashMap<String, Vec<String>>) {
        let Some((_, values)) = block.split_once("allowed values:") else {
            return;
        };
        let values = values.split('(').next().unwrap_or_default();
        let types = values
            .split(',')
            .map(str::trim)
            .filter(|value| {
                !value.is_empty()
                    && value.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            })
            .map(str::to_string)
            .collect::<Vec<_>>();
        if types.is_empty() {
            return;
        }
        for flag in flags.iter().filter(|flag| KV_CACHE_FLAGS.contains(&flag.as_str())) {
            result.insert(flag.clone(), types.clone());
        }
    }
    let mut result = HashMap::new();
    let mut flags = Vec::new();
    let mut block = String::new();
    for line in output.lines() {
        let trimmed = line.trim_start();
        if line.len() - trimmed.len() <= 4 && trimmed.starts_with('-') {
            collect(&flags, &block, &mut result);
            flags = extract_supported_flags(trimmed);
            block.clear();
        }
        block.push(' ');
        block.push_str(trimmed);
    }
    collect(&flags, &block, &mut result);
    result
}

/// Extract defaults reported by the selected executable for explanation only.
/// Command generation never relies on this data because upstream help text can
/// itself contain mistakes (b10068's --perf wording is one known example).
pub(crate) fn extract_reported_defaults(output: &str) -> HashMap<String, String> {
    let mut defaults = HashMap::new();
    let mut current_flags = Vec::new();
    let mut block = String::new();

    for line in output.lines() {
        let trimmed = line.trim_start();
        let candidates = declared_flags(line);
        if !candidates.is_empty() {
            defaults_from_help_block(&current_flags, &block, &mut defaults);
            current_flags = candidates;
            block.clear();
        }
        if !block.is_empty() {
            block.push(' ');
        }
        block.push_str(trimmed);
    }
    defaults_from_help_block(&current_flags, &block, &mut defaults);
    defaults
}

fn help_hash(output: &str) -> String {
    let mut hash = 0xcbf29ce484222325_u64;
    for byte in output
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .bytes()
    {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

pub(crate) fn detects_context_checkpoint_persistence(output: &str) -> bool {
    output
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
        .contains(CONTEXT_CHECKPOINT_HELP_MARKER)
}

fn first_nonempty_line(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(
                trimmed
                    .chars()
                    .filter(|character| !character.is_control())
                    .take(160)
                    .collect(),
            )
        }
    })
}

fn extract_engine_version(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        let trimmed = line.trim();
        let lowercase = trimmed.to_ascii_lowercase();
        let payload = [
            "version:",
            "version =",
            "llama-server version",
            "llama.cpp version",
        ]
        .iter()
        .find_map(|prefix| {
            lowercase
                .strip_prefix(prefix)
                .map(|rest| rest.trim_start_matches([' ', ':', '=']).trim())
        });
        if !matches!(payload, Some(value) if !value.is_empty()) {
            return None;
        }
        let sanitized = trimmed
            .chars()
            .filter(|character| !character.is_control())
            .take(160)
            .collect::<String>();
        (!sanitized.is_empty()).then_some(sanitized)
    })
}

fn compact_error(message: impl Into<String>) -> String {
    message
        .into()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|character| !character.is_control())
        .take(240)
        .collect()
}

fn classify_probe_status(supported_flags: &[String], timed_out: bool) -> &'static str {
    if timed_out {
        return "timeout";
    }
    let has_model = supported_flags
        .iter()
        .any(|flag| flag == "-m" || flag == "--model");
    let has_server = supported_flags
        .iter()
        .any(|flag| flag == "--host" || flag == "--port");
    if has_model && has_server && supported_flags.len() >= MIN_CONFIDENT_FLAG_COUNT {
        "detected"
    } else if !supported_flags.is_empty() {
        "partial"
    } else {
        "failed"
    }
}

fn update_fingerprint_hash(hash: &mut u64, bytes: &[u8]) {
    for byte in bytes {
        *hash ^= u64::from(*byte);
        *hash = hash.wrapping_mul(0x100000001b3);
    }
}

pub(crate) fn executable_fingerprint(executable: &str) -> String {
    if crate::gufo::EngineKind::for_executable(executable) == crate::gufo::EngineKind::Qwenox {
        return crate::qwenox::fingerprint(executable);
    }
    const SAMPLE_BYTES: u64 = 32 * 1024;

    let path = std::fs::canonicalize(executable).unwrap_or_else(|_| executable.into());
    let Some(mut artifacts) = resolve_engine_runtime_artifacts(&path) else {
        return String::new();
    };
    if crate::gufo::EngineKind::for_executable(executable)==crate::gufo::EngineKind::FastFlowLm {
        if let Some(parent)=path.parent(){
            artifacts.extend(["model_list.json","model_info.json"].map(|name|parent.join(name)).into_iter().filter(|f|f.is_file()));
        }
    }
    let normalized_path = path_identity_key(&path);

    let mut hash = 0xcbf29ce484222325_u64;
    update_fingerprint_hash(&mut hash, normalized_path.as_bytes());
    update_fingerprint_hash(&mut hash, &(artifacts.len() as u32).to_le_bytes());
    for artifact in &artifacts {
        let canonical = match std::fs::canonicalize(artifact) {
            Ok(path) => path,
            Err(_) => return String::new(),
        };
        let metadata = match canonical.metadata() {
            Ok(metadata) if metadata.is_file() => metadata,
            _ => return String::new(),
        };
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let name = artifact
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase();
        update_fingerprint_hash(&mut hash, name.as_bytes());
        update_fingerprint_hash(&mut hash, &metadata.len().to_le_bytes());
        update_fingerprint_hash(&mut hash, &modified.to_le_bytes());

        let mut file = match File::open(&canonical) {
            Ok(file) => file,
            Err(_) => return String::new(),
        };
        let mut offsets = BTreeSet::new();
        offsets.insert(0_u64);
        offsets.insert(metadata.len().saturating_sub(SAMPLE_BYTES) / 2);
        offsets.insert(metadata.len().saturating_sub(SAMPLE_BYTES));
        let mut buffer = vec![0_u8; SAMPLE_BYTES as usize];
        for offset in offsets {
            if file.seek(SeekFrom::Start(offset)).is_err() {
                return String::new();
            }
            let count = match file.read(&mut buffer) {
                Ok(count) => count,
                Err(_) => return String::new(),
            };
            update_fingerprint_hash(&mut hash, &offset.to_le_bytes());
            update_fingerprint_hash(&mut hash, &buffer[..count]);
        }
        let after = match canonical.metadata() {
            Ok(metadata) if metadata.is_file() => metadata,
            _ => return String::new(),
        };
        let modified_after = after
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        if after.len() != metadata.len() || modified_after != modified {
            return String::new();
        }
    }

    format!("v3:{normalized_path}:{}:{hash:016x}", artifacts.len())
}

pub(crate) fn capabilities_match_executable(
    executable: &str,
    capabilities: &EngineCapabilities,
) -> bool {
    capabilities.persistence_revision == PERSISTENCE_REVISION
        && capabilities.reported_defaults_version >= REPORTED_DEFAULTS_VERSION
        && (crate::gufo::EngineKind::for_executable(executable) != crate::gufo::EngineKind::Gufo
            || (capabilities.gufo_draft_tokens_ignored.is_some()
                && capabilities.reported_defaults_version >= GUFO_HELP_VERSION))
        && !capabilities.executable_fingerprint.is_empty()
        && capabilities.executable_fingerprint == executable_fingerprint(executable)
        && (capabilities.persistence_profile.is_none() ||
            crate::checkpoint::CheckpointStore::new(crate::utils::get_data_dir())
                .engine_artifact_sha256(std::path::Path::new(executable)).ok()
                .and_then(|hash| profile_for_artifacts(Some(&hash)))
                .is_some_and(|profile| capabilities.persistence_profile.as_deref() == Some(profile.id.as_str())
                    && capabilities.checkpoint_draft_types == profile.draft_types))
}

fn gufo_deployment_commit(exe: &std::path::Path) -> Option<String> {
    let path = exe.parent()?.join("deployment.json");
    let metadata = std::fs::symlink_metadata(&path).ok()?;
    if !metadata.is_file() || metadata.len() > 128 * 1024 { return None; }
    let file = File::open(path).ok()?;
    let receipt: serde_json::Value = serde_json::from_reader(file.take(128 * 1024)).ok()?;
    let sha = receipt.get("source_commit")?.as_str()?;
    if sha.len() != 40 || !sha.bytes().all(|c| c.is_ascii_hexdigit()) { return None; }
    let expected = receipt.get("sha256")?.as_str()?;
    expected.eq_ignore_ascii_case(&crate::security::executable_sha256(exe).ok()?).then(|| sha.to_owned())
}

fn probe_engine(mut engine: EngineInfo) -> EngineInfo {
    if engine.kind == crate::gufo::EngineKind::Qwenox {
        let package = crate::qwenox::Installation::from_exe(&engine.exe).and_then(|b| {
            b.verify_package()?;
            Ok(b.version)
        });
        engine.version = package.clone().unwrap_or_default();
        let status = if package.is_ok() {"detected"} else {"failed"};
        engine.capabilities = EngineCapabilities {
            status:status.into(),version_status:status.into(),
            version_probe_detail:Some("Qwenox runtime.json v1 · HIP gfx1151".into()),
            executable_fingerprint: executable_fingerprint(&engine.exe),
            reported_defaults_version:REPORTED_DEFAULTS_VERSION,
            persistence_revision:PERSISTENCE_REVISION,
            probed_at:Some(SystemTime::now().duration_since(UNIX_EPOCH).map(|d|d.as_secs()).unwrap_or(0)),
            error:package.err(),..Default::default()
        };
        return engine;
    }
    let fingerprint_before = executable_fingerprint(&engine.exe);
    let flm = engine.kind == crate::gufo::EngineKind::FastFlowLm;
    let version_output = if flm { run_bounded_args(&engine.exe, &["version", "--json"]) } else { run_bounded(&engine.exe, "--version") };
    let is_gufo = engine.kind == crate::gufo::EngineKind::Gufo;
    let mut gufo_service_flags = std::collections::BTreeMap::new();
    let mut gufo_providers = Vec::new();
    let help_output = if is_gufo {
        let mut llm = run_bounded_args(&engine.exe, &["serve", "llm", "--help"]);
        if !llm.timed_out && llm.error.is_none() {
            let server = run_bounded_args(&engine.exe, &["serve", "--help"]);
            llm.timed_out = server.timed_out;
            llm.error = server.error;
            gufo_providers = crate::gufo::available_providers(None, &version_output.text);
            if gufo_providers.is_empty() {
                let probe = run_bounded_args(&engine.exe, &["diagnose", "--section", "extensions", "--json"]);
                if !probe.timed_out && probe.error.is_none() {
                    let json = serde_json::from_str::<serde_json::Value>(probe.text.trim()).ok();
                    gufo_providers = crate::gufo::available_providers(json.as_ref(), &version_output.text);
                }
            }
            for (role, provider) in crate::gufo::VECTOR_ROLES {
                if gufo_providers.iter().any(|id| id == provider)
                    && server.text.lines().any(|line| line.split_whitespace().next() == Some(role)) {
                    let sub = run_bounded_args(&engine.exe, &["serve", role, "--help"]);
                    if !sub.timed_out && sub.error.is_none() {
                        let flags = crate::gufo::help_flags(&sub.text);
                        if flags.iter().any(|s| s == "--model") {
                            gufo_service_flags.insert(role.to_string(), flags);
                        }
                    }
                }
            }
            llm.text.push('\n');
            llm.text.push_str(&server.text);
        }
        llm
    } else { run_bounded(&engine.exe, "--help") };
    let supported_flags = if flm {
        help_output.text.lines().take_while(|s| !s.trim_start().starts_with("Examples"))
            .filter(|line| line.trim_start().starts_with('-'))
            .flat_map(|line| line.split_whitespace())
            .filter(|item| item.starts_with("--"))
            .map(|v| v.trim_end_matches([',',']']).to_string()).collect::<BTreeSet<_>>().into_iter().collect()
    } else if is_gufo { crate::gufo::help_flags(&help_output.text) } else { extract_supported_flags(&help_output.text) };
    let reported_defaults = extract_reported_defaults(&help_output.text);
    let speculative_types = extract_speculative_types(&help_output.text);
    let kv_cache_types = extract_kv_cache_types(&help_output.text);
    let status = if flm && !help_output.timed_out && help_output.error.is_none() &&
        ["--host","--port","--pmode","--json"].iter().all(|f| supported_flags.iter().any(|v| v == *f)) {
        "detected"
    } else { classify_probe_status(&supported_flags, help_output.timed_out) };
    let artifacts = if engine.kind == crate::gufo::EngineKind::LlamaCpp && cfg!(windows) && status == "detected" {
        crate::checkpoint::CheckpointStore::new(crate::utils::get_data_dir())
            .engine_artifact_sha256(std::path::Path::new(&engine.exe)).ok()
    } else { None };
    let (context_checkpoint_persistence, persistence_profile, checkpoint_draft_types) =
        if engine.kind == crate::gufo::EngineKind::LlamaCpp && status == "detected" && help_output.error.is_none() {
            persistence_evidence(&help_output.text, artifacts.as_deref())
        } else { (false, None, Vec::new()) };
    let fingerprint = executable_fingerprint(&engine.exe);
    if fingerprint_before.is_empty() || fingerprint_before != fingerprint {
        engine.version.clear();
        engine.capabilities = EngineCapabilities {
            error: Some("engine executable changed while compatibility probing was in progress; probe again".to_string()),
            ..EngineCapabilities::default()
        };
        return engine;
    }
    let detected_version = if flm {
        serde_json::from_str::<serde_json::Value>(version_output.text.trim()).ok()
            .and_then(|v| v["version"].as_str().filter(|s| !s.is_empty() && s.len()<100).map(str::to_owned))
    } else if engine.kind == crate::gufo::EngineKind::Gufo {
        version_output.text.lines().find(|line| line.starts_with("gufo version ")).map(|line| {
            if line.contains("(unknown)") {
                if let Some(commit) = gufo_deployment_commit(std::path::Path::new(&engine.exe)) {
                    return format!("{line} [{}]", &commit[..12]);
                }
            }
            line.chars().take(160).collect()
        })
    } else { extract_engine_version(&version_output.text) };
    let preserve_existing_version = engine.capabilities.version_status == "detected"
        && engine.capabilities.executable_fingerprint == fingerprint
        && !engine.version.trim().is_empty();

    let mut errors = Vec::new();
    if version_output.timed_out {
        errors.push("--version timed out".to_string());
    }
    if help_output.timed_out {
        errors.push("--help timed out".to_string());
    }
    if let Some(error) = version_output.error {
        errors.push(error);
    }
    if let Some(error) = help_output.error {
        errors.push(error);
    }
    if status == "partial" {
        errors
            .push("help output was incomplete; compatibility enforcement is disabled".to_string());
    } else if status == "failed" && errors.is_empty() {
        errors.push("llama-server help did not expose recognizable command-line flags".to_string());
    }

    if let Some(version) = detected_version {
        engine.version = version;
    } else if !preserve_existing_version {
        engine.version.clear();
    }
    engine.capabilities = EngineCapabilities {
        status: status.to_string(),
        version_status: if engine.version.trim().is_empty() {
            "unknown".to_string()
        } else {
            "detected".to_string()
        },
        version_probe_detail: first_nonempty_line(&version_output.text),
        supported_flags,
        ui_agent_ignored: !is_gufo && help_output.text.lines().any(|line|
            declared_flags(line).iter().any(|flag| flag == "--ui-agent")
                && line.to_ascii_lowercase().contains("deprecated and ignored")),
        gufo_providers,
        gufo_service_flags,
        gufo_draft_tokens_ignored: (engine.kind == crate::gufo::EngineKind::Gufo)
            .then(|| crate::gufo::draft_tokens_ignored(&help_output.text)),
        reported_defaults,
        reported_defaults_version: if is_gufo { GUFO_HELP_VERSION } else { REPORTED_DEFAULTS_VERSION },
        speculative_types,
        kv_cache_types,
        context_checkpoint_persistence,
        persistence_revision: PERSISTENCE_REVISION,
        persistence_profile,
        checkpoint_draft_types,
        help_hash: if help_output.text.is_empty() {
            String::new()
        } else {
            help_hash(&help_output.text)
        },
        executable_fingerprint: fingerprint,
        probed_at: Some(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_secs())
                .unwrap_or(0),
        ),
        error: if errors.is_empty() {
            None
        } else {
            Some(compact_error(errors.join("; ")))
        },
    };
    engine
}

fn command_flag(token: &str) -> Option<&str> {
    if !token.starts_with('-') {
        return None;
    }
    let flag = token.split_once('=').map(|(name, _)| name).unwrap_or(token);
    let body = flag.trim_start_matches('-');
    if body.is_empty()
        || !body
            .chars()
            .any(|character| character.is_ascii_alphabetic())
    {
        return None;
    }
    Some(flag)
}

fn known_flag_value_count(flag: &str) -> Option<usize> {
    let count = match flag {
        "-m"
        | "--model"
        | "--ple"
        | "--shard"
        | "--cache-disk"
        | "--cache-disk-max-size"
        | "--cache-disk-min-tokens"
        | "--kv-window"
        | "--kv-region-pool"
        | "--spec-draft-kv-window"
        | "--spec-draft-mtp-vocab"
        | "--spec-draft-n-start"
        | "--spec-draft-n-min-adaptive"
        | "--limit-host-experts"
        | "--interactive-batch-size"
        | "--moe-cache-cpu-share"
        | "--tts-lang"
        | "--tts-voice"
        | "-a"
        | "--lora"
        | "--lora-scaled"
        | "--mmproj"
        | "--mmproj-url"
        | "--chat-template"
        | "--chat-template-file"
        | "--reasoning-format"
        | "--reasoning"
        | "--reasoning-budget"
        | "--reasoning-budget-message"
        | "--chat-template-kwargs"
        | "--grammar-file"
        | "--grammar"
        | "-c"
        | "-ngl"
        | "-t"
        | "-b"
        | "-ub"
        | "-np"
        | "--threads-batch"
        | "--threads-http"
        | "--keep"
        | "--cache-reuse"
        | "-cram"
        | "-ctxcp"
        | "-cms"
        | "--rope-scaling"
        | "--rope-scale"
        | "--rope-freq-base"
        | "--rope-freq-scale"
        | "--yarn-ext-factor"
        | "--yarn-attn-factor"
        | "--yarn-beta-slow"
        | "--yarn-beta-fast"
        | "--yarn-orig-ctx"
        | "-fa"
        | "--n-cpu-moe"
        | "--numa"
        | "--fit"
        | "-fitt"
        | "-fitc"
        | "--load-mode"
        | "-lm"
        | "-ctk"
        | "-ctv"
        | "-ctkd"
        | "-ctvd"
        | "-dev"
        | "-sm"
        | "-ts"
        | "-mg"
        | "--override-kv"
        | "-md"
        | "-ngld"
        | "--spec-draft-n-max"
        | "--spec-draft-n-min"
        | "--spec-draft-p-min"
        | "--spec-draft-p-split"
        | "--spec-draft-device"
        | "--spec-type"
        | "-lcs"
        | "-lcd"
        | "-td"
        | "-tbd"
        | "--api-key"
        | "--api-key-file"
        | "--ssl-key-file"
        | "--ssl-cert-file"
        | "--path"
        | "--api-prefix"
        | "--cors-origins"
        | "--cors-methods"
        | "--cors-headers"
        | "--ui-config-file"
        | "--ui-config"
        | "--pooling"
        | "--embd-normalize"
        | "-n"
        | "--json-schema"
        | "-jf"
        | "--temp"
        | "--top-k"
        | "--top-p"
        | "--repeat-penalty"
        | "--seed"
        | "--min-p"
        | "--xtc-probability"
        | "--xtc-threshold"
        | "--typical-p"
        | "--repeat-last-n"
        | "-r"
        | "--frequency-penalty"
        | "--presence-penalty"
        | "--mirostat"
        | "--mirostat-lr"
        | "--mirostat-ent"
        | "--dynatemp-range"
        | "--dynatemp-exp"
        | "--dry-multiplier"
        | "--dry-base"
        | "--dry-allowed-length"
        | "--dry-penalty-last-n"
        | "--dry-sequence-breaker"
        | "--adaptive-target"
        | "--adaptive-decay"
        | "--top-n-sigma"
        | "-l"
        | "--samplers"
        | "--sampler-seq"
        | "-to"
        | "--sleep-idle-seconds"
        | "--slot-save-path"
        | "--log-prompts-dir"
        | "-sps"
        | "--rpc"
        | "--host"
        | "--port"
        | "--models-dir"
        | "--models-preset"
        | "--models-max"
        | "--models-memory-margin"
        | "--connect-code"
        | "--service-sock"
        | "--sse-ping-interval"
        | "--tags"
        | "--media-path"
        | "--tools"
        | "--tools-runtime"
        | "--mcp-servers-config"
        | "--mcp-servers-json"
        | "--image-min-tokens"
        | "--image-max-tokens"
        | "--mtmd-batch-max-tokens" => 1,
        "--lora-init-without-apply"
        | "--mmproj-auto"
        | "--no-mmproj"
        | "--no-mmproj-offload"
        | "--mmproj-offload"
        | "--skip-chat-parsing"
        | "--reasoning-preserve"
        | "--connect"
        | "--no-reasoning-preserve"
        | "--jinja"
        | "--no-jinja"
        | "-cb"
        | "--no-cont-batching"
        | "--cache-prompt"
        | "--no-cache-prompt"
        | "--warmup"
        | "--no-warmup"
        | "--swa-full"
        | "--cpu-moe"
        | "--mlock"
        | "--no-mmap"
        | "--mmap"
        | "--no-repack"
        | "--repack"
        | "--direct-io"
        | "--check-tensors"
        | "--perf"
        | "--no-perf"
        | "--kv-unified"
        | "--no-kv-unified"
        | "--no-kv-offload"
        | "--kv-offload"
        | "--cache-idle-slots"
        | "--no-cache-idle-slots"
        | "--spec-default"
        | "--no-spec-draft-backend-sampling"
        | "--spec-draft-backend-sampling"
        | "--no-ui"
        | "--ui"
        | "--offline"
        | "--cors-credentials"
        | "--no-cors-credentials"
        | "--ui-mcp-proxy"
        | "--ui-agent"
        | "--ui-mcp-proxy-allow-private-urls"
        | "--allow-unauthenticated-tools"
        | "--media-allow-private-urls"
        | "--agent"
        | "--embedding"
        | "--reranking"
        | "--ignore-eos"
        | "-sp"
        | "--spm-infill"
        | "-bs"
        | "--context-shift"
        | "--no-context-shift"
        | "-v"
        | "--metrics"
        | "--props"
        | "--slots"
        | "--no-slots"
        | "--prefill-assistant"
        | "--no-prefill-assistant"
        | "--reuse-port"
        | "--models-autoload"
        | "--moe-cache-fit"
        | "--kv-unified-preempt"
        | "--no-kv-unified-preempt"
        | "--chat-input-special"
        | "--no-chat-input-special"
        | "--model-scan"
        | "--no-model-scan"
        | "--two-lane-prefill"
        | "--no-models-autoload" => 0,
        _ => return None,
    };
    Some(count)
}

#[derive(Debug)]
struct CommandArgumentGroup<'a> {
    start: usize,
    flag: &'a str,
    tokens: &'a [String],
}

fn command_argument_groups(command: &[String]) -> Vec<CommandArgumentGroup<'_>> {
    let mut groups = Vec::new();
    let mut index = 1;
    while index < command.len() {
        let Some(flag) = command_flag(&command[index]) else {
            index += 1;
            continue;
        };
        let start = index;
        index += 1;
        let value_count = if command[start].contains('=') {
            0
        } else if let Some(count) = known_flag_value_count(flag) {
            count
        } else if index < command.len() && command_flag(&command[index]).is_none() {
            1
        } else {
            0
        };
        index = (index + value_count).min(command.len());
        groups.push(CommandArgumentGroup {
            start,
            flag,
            tokens: &command[start..index],
        });
    }
    groups
}

pub(super) fn omit_ui_agent(command: &mut Vec<String>) {
    let positions: Vec<_> = command_argument_groups(command).into_iter()
        .filter(|g| g.flag == "--ui-agent")
        .map(|g| g.start).collect();
    for i in positions.into_iter().rev() { command.remove(i); }
}

pub(crate) fn unsupported_command_flags(
    command: &[String],
    capabilities: &EngineCapabilities,
) -> Vec<String> {
    let fully_detected = capabilities.status == "detected";
    let supported = capabilities
        .supported_flags
        .iter()
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    let reported_speculative_types = capabilities
        .speculative_types
        .iter()
        .map(|value| value.trim().to_ascii_lowercase())
        .collect::<BTreeSet<_>>();
    let mut unsupported = BTreeSet::new();
    for group in command_argument_groups(command) {
        if fully_detected && !supported.contains(group.flag) {
            unsupported.insert(group.flag.to_string());
            continue;
        }
        let value = group.tokens[0]
            .split_once('=')
            .map(|(_, value)| value)
            .or_else(|| group.tokens.get(1).map(String::as_str))
            .unwrap_or_default();
        if KV_CACHE_FLAGS.contains(&group.flag) {
            // Old/forked help without an enum retains existing types, but the new
            // FP8 value requires explicit evidence from this exact executable.
            let allowed = capabilities.kv_cache_types.get(group.flag);
            if (fully_detected && allowed.is_some_and(|types| !types.iter().any(|kind| kind == value)))
                || (value == "f8_e4m3" && (!fully_detected || allowed.is_none()))
            {
                unsupported.insert(format!("{}={value}", group.flag));
            }
            continue;
        }
        if group.flag != "--spec-type" {
            continue;
        }
        for speculative_type in crate::speculative::parse_speculative_types(value) {
            // Older help may omit the enum. Preserve legacy modes, but require
            // positive evidence before sending newer or fork-specific draft modes.
            let needs_evidence = matches!(speculative_type.as_str(), "draft-dflash2" | "draft-lilicorr" | "draft-dspine" | "draft-mtp-adaptive");
            let reported = fully_detected && reported_speculative_types.contains(&speculative_type);
            if !reported && (needs_evidence || (fully_detected && !reported_speculative_types.is_empty())) {
                unsupported.insert(format!("--spec-type={speculative_type}"));
            }
        }
    }
    unsupported.into_iter().collect()
}

fn preserve_in_conservative_mode(flag: &str) -> bool {
    matches!(
        flag,
        "-m" | "--model"
            | "--host"
            | "--port"
            | "--embedding"
            | "--reranking"
            | "--pooling"
            | "--api-key"
            | "--api-key-file"
            | "--ssl-key-file"
            | "--ssl-cert-file"
            | "--offline"
            | "--no-ui"
    )
}

pub(crate) fn blocked_security_flags(
    command: &[String],
    capabilities: Option<&EngineCapabilities>,
) -> Vec<String> {
    const SECURITY_FLAGS: [&str; 5] = [
        "--cors-origins",
        "--cors-methods",
        "--cors-headers",
        "--cors-credentials",
        "--no-cors-credentials",
    ];
    let supported = capabilities
        .filter(|value| matches!(value.status.as_str(), "detected" | "partial"))
        .map(|value| {
            value
                .supported_flags
                .iter()
                .map(String::as_str)
                .collect::<BTreeSet<_>>()
        })
        .unwrap_or_default();
    command_argument_groups(command)
        .into_iter()
        .map(|group| group.flag)
        .filter(|flag| SECURITY_FLAGS.contains(flag) && !supported.contains(flag))
        .map(str::to_string)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

pub(crate) fn command_for_capabilities(
    command: &[String],
    capabilities: Option<&EngineCapabilities>,
) -> Vec<String> {
    let Some(executable) = command.first() else {
        return Vec::new();
    };
    if capabilities.is_some_and(|value| value.status == "detected") {
        return command.to_vec();
    }

    let recognized = capabilities
        .filter(|value| value.status == "partial")
        .map(|value| {
            value
                .supported_flags
                .iter()
                .map(String::as_str)
                .collect::<BTreeSet<_>>()
        })
        .unwrap_or_default();
    let mut projected = vec![executable.clone()];
    for group in command_argument_groups(command) {
        let retain = preserve_in_conservative_mode(group.flag) || recognized.contains(group.flag);
        if retain {
            projected.extend(group.tokens.iter().cloned());
        }
    }
    projected
}

pub async fn probe_engine_capabilities(
    engine_id: String,
    state: tauri::State<'_, AppState>,
) -> Result<EngineInfo, String> {
    let engine = state
        .engines
        .lock()
        .unwrap()
        .iter()
        .find(|engine| {
            paths_equal(
                std::path::Path::new(&engine.id),
                std::path::Path::new(&engine_id),
            )
        })
        .cloned()
        .ok_or_else(|| "engine not found".to_string())?;
    let authorized_root =
        crate::security::require_authorized_engine_root(std::path::Path::new(&engine.dir))?;
    crate::security::require_path_within_root(std::path::Path::new(&engine.exe), &authorized_root)?;
    let mut probed = tokio::task::spawn_blocking(move || probe_engine(engine))
        .await
        .map_err(|error| format!("engine capability probe task failed: {error}"))?;
    let mut engines = state.engines.lock().unwrap();
    let current = engines
        .iter_mut()
        .find(|engine| {
            paths_equal(
                std::path::Path::new(&engine.id),
                std::path::Path::new(&probed.id),
            )
        })
        .ok_or_else(|| "engine was removed while capability probing was in progress".to_string())?;
    let current_path =
        std::fs::canonicalize(&current.exe).unwrap_or_else(|_| current.exe.clone().into());
    let probed_path =
        std::fs::canonicalize(&probed.exe).unwrap_or_else(|_| probed.exe.clone().into());
    if !paths_equal(&current_path, &probed_path) {
        return Err(
            "engine executable changed while capability probing was in progress".to_string(),
        );
    }
    if !capabilities_match_executable(&current.exe, &probed.capabilities) {
        return Err(probed.capabilities.error.clone().unwrap_or_else(|| {
            "engine executable changed while capability probing was in progress".to_string()
        }));
    }
    *current = probed.clone();
    if let Err(error) = model_inventory::update_engine_probe(&probed) {
        let warning = compact_error(format!("capability cache was not persisted: {error}"));
        probed.capabilities.error = Some(match probed.capabilities.error.take() {
            Some(existing) => compact_error(format!("{existing}; {warning}")),
            None => warning,
        });
        current.capabilities = probed.capabilities.clone();
    }
    drop(engines);
    Ok(probed)
}

#[allow(dead_code, unused_imports)]
pub mod ipc {
    use super::*;

    #[tauri::command]
    pub async fn probe_engine_capabilities(
        engine_id: String,
        state: tauri::State<'_, AppState>,
    ) -> crate::error::AppResult<EngineInfo> {
        super::probe_engine_capabilities(engine_id, state)
            .await
            .map_err(crate::error::AppError::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_is_unique_bounded_and_does_not_trust_serialized_extra_modes() {
        let mut ids = BTreeSet::new();
        let mut artifacts = BTreeSet::new();
        for profile in profiles() {
            assert!(ids.insert(&profile.id));
            assert!(artifacts.insert(&profile.artifact_sha256));
            for digest in [&profile.artifact_sha256, &profile.launcher_sha256] {
                assert_eq!(digest.len(), 64);
                assert!(digest.bytes().all(|c| c.is_ascii_hexdigit()));
            }
            if let Some(base) = &profile.base_artifact_sha256 {
                assert_eq!(base.len(), 64);
                assert!(base.bytes().all(|c| c.is_ascii_hexdigit()));
                assert_ne!(base, &profile.artifact_sha256);
                assert!(profile_for_artifacts(Some(base)).is_none());
                assert!(requires_auxiliary_runtime(base));
            }
            assert!(if profile.local_validation_only { profile.max_context == 0 } else { profile.max_context > 0 && profile.max_context <= 4096 });
            assert!(!profile.evidence.is_empty());
            for scope in &profile.model_scopes {
                for digest in [&scope.model_sha256, &scope.draft_sha256].into_iter().filter(|d| !scope.embedded_mtp || !d.is_empty()) {
                    assert_eq!(digest.len(), 64);
                    assert!(digest.bytes().all(|c| c.is_ascii_hexdigit()));
                }
                assert!(!scope.contexts.is_empty());
                assert!(scope.contexts.iter().all(|n| [4096, 8192, 16384, 32768].contains(n)));
                if scope.embedded_mtp {
                    assert!(profile.local_validation_only && scope.draft_sha256.is_empty());
                }
                assert!(!scope.cache_types.is_empty());
                assert!(scope.cache_types.iter().all(|k| ["f16", "q8_0"].contains(&k.as_str())));
                assert!(!scope.evidence.is_empty());
            }
            let caps = EngineCapabilities {
                persistence_profile: Some(profile.id.clone()),
                checkpoint_draft_types: vec!["draft-eagle3".into()],
                speculative_types: vec!["draft-eagle3".into()],
                ..Default::default()
            };
            let config = crate::models::InstanceConfig {
                ctx_size: 4096, ctx_size_auto: false, gpu_layers: 99,
                gpu_layers_auto: false, draft_gpu_layers: 99,
                flash_attn: "on".into(), fit_mode: "off".into(), ..Default::default()
            };
            assert!(checkpoint_types(&config, &caps).is_empty());
        }
        assert!(profile_for_artifacts(Some("95ec5d0a")).is_none());
    }

    #[test]
    fn persistence_requires_bundle_evidence_and_separate_draft_qualification() {
        let old_help = "--slot-save-path FNAME path to save slot kv cache (default: disabled)";
        assert_eq!(persistence_evidence(old_help, None), (false, None, vec![]));
        assert!(!persistence_evidence(old_help, Some("b11769")).0);
        assert!(persistence_evidence(CONTEXT_CHECKPOINT_HELP_MARKER, None).0);
        assert!(persistence_evidence(CONTEXT_CHECKPOINT_HELP_MARKER, None).2.is_empty());
        if cfg!(windows) {
            let (supported, profile, kinds) = persistence_evidence(old_help, Some(B11769_ARTIFACTS));
            assert!(supported);
            assert!(!kinds.contains(&"draft-eagle3".to_string()));
            let mut caps = EngineCapabilities { persistence_profile: profile, checkpoint_draft_types: kinds,
                speculative_types: vec!["ngram-cache".into(), "draft-mtp".into(), "draft-eagle3".into()], ..Default::default() };
            let mut config = crate::models::InstanceConfig { ctx_size: 4096, ctx_size_auto: false,
                gpu_layers: 99, gpu_layers_auto: false, draft_gpu_layers: 99,
                flash_attn: "on".into(), fit_mode: "off".into(), ..Default::default() };
            assert_eq!(checkpoint_types(&config, &caps), vec!["ngram-cache", "draft-mtp"]);
            config.cache_type_draft_k = "q8_0".into();
            assert_eq!(checkpoint_types(&config, &caps), vec!["ngram-cache"]);
            config.cache_type_draft_k.clear(); config.cpu_moe = true;
            assert_eq!(checkpoint_types(&config, &caps), vec!["ngram-cache"]);
            config.cpu_moe = false; config.ctx_size = 0;
            assert_eq!(checkpoint_types(&config, &caps), vec!["ngram-cache"]);
            config.ctx_size = 4096; caps.persistence_profile = None;
            assert_eq!(checkpoint_types(&config, &caps), vec!["ngram-cache"]);
        }
    }

    #[test]
    fn individual_draft_support_does_not_qualify_a_mixed_pipeline() {
        let caps = EngineCapabilities {
            persistence_profile: Some("windows-rocm-b11913-rocm103-sckp1-sdft1".into()),
            persistence_revision: PERSISTENCE_REVISION,
            checkpoint_draft_types: vec!["draft-mtp".into()],
            speculative_types: vec!["ngram-mod".into(), "draft-mtp".into()],
            ..Default::default()
        };
        let mut config = crate::models::InstanceConfig {
            spec_type: "draft-mtp".into(), ctx_size: 4096, ctx_size_auto: false,
            gpu_layers: 99, gpu_layers_auto: false, draft_gpu_layers: 99,
            flash_attn: "on".into(), fit_mode: "off".into(), ..Default::default()
        };
        assert!(checkpoint_types(&config, &caps).contains(&"draft-mtp".to_string()));
        for combination in ["ngram-mod,draft-mtp", " draft-mtp,ngram-mod,ngram-mod "] {
            config.spec_type = combination.into();
            assert!(checkpoint_types(&config, &caps).is_empty());
        }
        config.spec_type = "ngram-mod".into();
        assert!(checkpoint_types(&config, &caps).contains(&"ngram-mod".to_string()));
    }

    #[test]
    fn model_strategy_scope_matches_combinations_without_widening_them() {
        let mut scope: ModelPersistenceScope = serde_json::from_value(serde_json::json!({
            "model_sha256": "target", "draft_sha256": "draft", "contexts": [16384],
            "cache_types": ["f16"], "parallel": [4], "evidence": "fixture"
        })).unwrap();
        let mut config = crate::models::InstanceConfig {
            spec_type: "draft-mtp".into(), draft_tokens: 3, parallel: 4,
            ctx_size: 16384, ctx_checkpoints: 2, kv_unified: true,
            ..Default::default()
        };
        assert!(scope.matches_config(&config));
        config.spec_type = "ngram-mod,draft-mtp".into();
        assert!(!scope.matches_config(&config));
        scope.spec_types.push(config.spec_type.clone());
        config.spec_type = " draft-mtp,ngram-mod,ngram-mod ".into();
        assert!(scope.matches_config(&config));
        for unreviewed in ["ngram-cache,draft-mtp", "ngram-mod,draft-dflash", "ngram-mod", "none"] {
            config.spec_type = unreviewed.into();
            assert!(!scope.matches_config(&config));
        }
    }

    #[test]
    fn model_scopes_require_exact_pair_and_reviewed_launch_shape() {
        let profile = profiles()
            .iter()
            .find(|p| p.id == "windows-rocm-b11849-rocm103-sckp1-sdft1")
            .unwrap();
        let scope = profile
            .model_scopes
            .first()
            .expect("Gemma acceptance scope");
        let caps = EngineCapabilities {
            persistence_profile: Some(profile.id.clone()),
            persistence_revision: PERSISTENCE_REVISION,
            checkpoint_draft_types: vec!["draft-mtp".into()],
            speculative_types: vec!["draft-mtp".into()],
            ..Default::default()
        };
        let config = crate::models::InstanceConfig {
            spec_type: "draft-mtp".into(),
            draft_tokens: 3,
            parallel: 1,
            ctx_checkpoints: 2,
            ctx_size: 16384,
            ctx_size_auto: false,
            kv_unified: true,
            gpu_layers: 99,
            gpu_layers_auto: false,
            draft_gpu_layers: 99,
            flash_attn: "on".into(),
            fit_mode: "off".into(),
            cache_type_k: "q8_0".into(),
            cache_type_v: "q8_0".into(),
            cache_type_draft_k: "q8_0".into(),
            cache_type_draft_v: "q8_0".into(),
            ..Default::default()
        };
        let pair = Some((scope.model_sha256.as_str(), scope.draft_sha256.as_str()));
        for context in [4096, 16384] {
            for kv in ["f16", "q8_0"] {
                let mut tested = config.clone();
                tested.ctx_size = context;
                tested.cache_type_k = kv.into();
                tested.cache_type_v = kv.into();
                tested.cache_type_draft_k = kv.into();
                tested.cache_type_draft_v = kv.into();
                assert_eq!(reviewed_windowed_swa(&tested, &caps, pair), cfg!(windows));
            }
        }
        let mut explicit = config.clone();
        explicit.explicit_overrides = Some(
            [
                "ctx_size",
                "gpu_layers",
                "draft_gpu_layers",
                "draft_model_path",
                "flash_attn",
                "fit_mode",
                "parallel",
                "ctx_checkpoints",
                "draft_tokens",
                "spec_type",
                "kv_unified",
                "cache_type_k",
                "cache_type_v",
                "cache_type_draft_k",
                "cache_type_draft_v",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect(),
        );
        assert_eq!(reviewed_windowed_swa(&explicit, &caps, pair), cfg!(windows));
        for key in [
            "ctx_size",
            "draft_model_path",
            "cache_type_v",
            "ctx_checkpoints",
        ] {
            let mut missing = explicit.clone();
            missing
                .explicit_overrides
                .as_mut()
                .unwrap()
                .retain(|field| field != key);
            assert!(
                !reviewed_windowed_swa(&missing, &caps, pair),
                "unemitted {key}"
            );
        }
        for altered in [
            None,
            Some(("changed", scope.draft_sha256.as_str())),
            Some((scope.model_sha256.as_str(), "changed")),
        ] {
            assert!(!reviewed_windowed_swa(&config, &caps, altered));
            assert!(checkpoint_types_with_models(&config, &caps, altered).is_empty());
        }
        let mutations: &[fn(&mut crate::models::InstanceConfig)] = &[
            |c| c.ctx_size = 8192,
            |c| c.parallel = 2,
            |c| c.ctx_checkpoints = 0,
            |c| c.draft_tokens = 1,
            |c| c.cache_type_draft_v = "f16".into(),
            |c| c.cache_type_k = "q4_0".into(),
            |c| c.fit_mode = "on".into(),
            |c| c.gpu_layers = 20,
            |c| c.draft_gpu_layers = 0,
            |c| c.swa_full = true,
            |c| c.kv_unified = false,
            |c| c.kv_unified_mode = "off".into(),
            |c| c.spec_type = "draft-eagle3".into(),
            |c| c.explicit_overrides = Some(vec!["spec_type".into()]),
        ];
        for mutate in mutations {
            let mut altered = config.clone();
            mutate(&mut altered);
            assert!(!reviewed_windowed_swa(&altered, &caps, pair));
        }
        for mutate in [
            (|c: &mut EngineCapabilities| c.persistence_profile = None)
                as fn(&mut EngineCapabilities),
            |c| c.persistence_revision -= 1,
            |c| c.speculative_types.clear(),
            |c| c.checkpoint_draft_types.clear(),
            |c| c.persistence_profile = Some("windows-rocm-b11838-sckp1-sdft1".into()),
        ] {
            let mut altered = caps.clone();
            mutate(&mut altered);
            assert!(!reviewed_windowed_swa(&config, &altered, pair));
        }
        assert_eq!(
            persistence_runtime_matches(&caps, &profile.artifact_sha256),
            cfg!(windows)
        );
        assert!(!persistence_runtime_matches(
            &caps,
            profile.base_artifact_sha256.as_deref().unwrap()
        ));
        assert!(!persistence_runtime_matches(
            &caps,
            "changed-during-model-hash"
        ));
    }

    fn detected(flags: &[&str]) -> EngineCapabilities {
        EngineCapabilities {
            status: "detected".to_string(),
            supported_flags: flags.iter().map(|flag| (*flag).to_string()).collect(),
            ..EngineCapabilities::default()
        }
    }

    #[test]
    fn gufo_cached_probes_need_explicit_draft_policy_evidence() {
        let root = std::env::temp_dir().join(format!("lsm-gufo-probe-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let exe = root.join(if cfg!(windows) { "gufo.exe" } else { "gufo" });
        std::fs::write(&exe, b"fixture").unwrap();
        let executable = exe.to_str().unwrap();
        let mut caps = EngineCapabilities {
            persistence_revision: PERSISTENCE_REVISION,
            executable_fingerprint: executable_fingerprint(executable),
            ..EngineCapabilities::default()
        };
        assert!(!capabilities_match_executable(executable, &caps));
        for ignored in [false, true] {
            caps.gufo_draft_tokens_ignored = Some(ignored);
            caps.reported_defaults_version = REPORTED_DEFAULTS_VERSION;
            assert!(!capabilities_match_executable(executable, &caps));
            caps.reported_defaults_version = GUFO_HELP_VERSION;
            assert!(capabilities_match_executable(executable, &caps));
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn deployed_help_declarations_and_defaults() {
        for help in [
            include_str!("../../../scripts/fixtures/engine-help/llama-b13002.txt"),
            include_str!("../../../scripts/fixtures/engine-help/llama-b13145.txt"),
        ] {
            let flags = extract_supported_flags(help);
            assert_eq!(flags.len(), 425);
            assert!(flags.iter().any(|f| f == "--fim-qwen-1.5b-default"));
            assert!(!flags.iter().any(|f| f == "--n-ubatch"));
        }
        let gufo = include_str!("../../../scripts/fixtures/engine-help/gufo-87b8240d.txt");
        let flags = extract_supported_flags(gufo);
        assert_eq!(flags.len(), 63);
        assert!(flags.iter().any(|f| f == "--stream-experts"));
        let defaults = extract_reported_defaults(gufo);
        assert_eq!(defaults.get("--max-pending").map(String::as_str), Some("16"));
        assert!(!defaults.contains_key("--draft-tokens") && !defaults.contains_key("--sessions"));
    }

    #[test]
    fn extracts_short_long_and_negative_flags_without_numeric_values() {
        let flags = extract_supported_flags(
            "  -m, --model FNAME\n  --port PORT\n  --no-warmup\n range -1 and value=-0.5",
        );
        assert!(flags.contains(&"-m".to_string()));
        assert!(flags.contains(&"--model".to_string()));
        assert!(flags.contains(&"--no-warmup".to_string()));
        assert!(!flags.contains(&"-1".to_string()));
    }

    #[test]
    fn extracts_reported_defaults_from_single_and_multiline_help_blocks() {
        let defaults = extract_reported_defaults(
            r#"  -t, --threads N              number of threads
                                  (default: -1)
  --temp N                     sampling temperature (default: 0.8)
  --models-autoload            load models on demand
                                  (default: enabled)
                                  --not-an-option-line (default: ignored)"#,
        );

        assert_eq!(defaults.get("-t").map(String::as_str), Some("-1"));
        assert_eq!(defaults.get("--threads").map(String::as_str), Some("-1"));
        assert_eq!(defaults.get("--temp").map(String::as_str), Some("0.8"));
        assert_eq!(
            defaults.get("--models-autoload").map(String::as_str),
            Some("enabled")
        );
        assert!(!defaults.contains_key("--not-an-option-line"));
    }

    #[test]
    fn extracts_wrapped_speculative_type_choices_in_engine_order() {
        let types = extract_speculative_types(
            "--spec-type none,draft-simple,draft-eagle3,draft-mtp,draft-dflash,draft-dspark,ngram-simple,ngram-map-k,ngram-map-k4v\n,ngram-mod,ngram-cache\n    comma-separated list of types of speculative decoding to use (default: none)\n",
        );
        assert_eq!(
            types,
            vec![
                "none",
                "draft-simple",
                "draft-eagle3",
                "draft-mtp",
                "draft-dflash",
                "draft-dspark",
                "ngram-simple",
                "ngram-map-k",
                "ngram-map-k4v",
                "ngram-mod",
                "ngram-cache",
            ]
        );
        assert!(extract_speculative_types("--model FILE\n").is_empty());
    }

    #[test]
    fn multi_slot_scope_requires_exact_models_topology_and_emitted_shape() {
        for profile in profiles().iter().filter(|p| !p.local_validation_only) {
            let caps = EngineCapabilities {
                persistence_profile: Some(profile.id.clone()),
                persistence_revision: PERSISTENCE_REVISION,
                checkpoint_draft_types: vec!["draft-mtp".into()],
                speculative_types: vec!["draft-mtp".into()],
                ..Default::default()
            };
            for scope in profile
                .model_scopes
                .iter()
                .filter(|s| s.parallel.iter().any(|n| *n > 1))
            {
                let cfg = crate::models::InstanceConfig {
                    spec_type: "draft-mtp".into(),
                    draft_tokens: 3,
                    parallel: 4,
                    ctx_checkpoints: 2,
                    ctx_size: 16384,
                    ctx_size_auto: false,
                    kv_unified: true,
                    gpu_layers: 99,
                    gpu_layers_auto: false,
                    draft_gpu_layers: 99,
                    flash_attn: "on".into(),
                    fit_mode: "off".into(),
                    ..Default::default()
                };
                let pair = Some((scope.model_sha256.as_str(), scope.draft_sha256.as_str()));
                assert_eq!(reviewed_multi_slot(&cfg, &caps, pair), cfg!(windows));
                assert!(!reviewed_multi_slot(&cfg, &caps, None));
                assert!(!reviewed_multi_slot(
                    &cfg,
                    &caps,
                    Some(("unknown", &scope.draft_sha256))
                ));
                for mutate in [
                    |c: &mut crate::models::InstanceConfig| c.parallel = 1,
                    |c: &mut crate::models::InstanceConfig| c.parallel = 3,
                    |c: &mut crate::models::InstanceConfig| c.ctx_size = 8192,
                    |c: &mut crate::models::InstanceConfig| c.ctx_checkpoints = 0,
                    |c: &mut crate::models::InstanceConfig| c.kv_unified = false,
                    |c: &mut crate::models::InstanceConfig| c.cache_type_draft_k = "q8_0".into(),
                    |c: &mut crate::models::InstanceConfig| {
                        c.explicit_overrides = Some(vec!["spec_type".into()])
                    },
                ] {
                    let mut changed = cfg.clone();
                    mutate(&mut changed);
                    assert!(!reviewed_multi_slot(&changed, &caps, pair));
                }
            }
        }
    }

    #[test]
    fn previous_persistence_revision_requires_reprobe_even_for_unchanged_executable() {
        let executable = std::env::current_exe().unwrap();
        let executable = executable.to_str().unwrap();
        let mut caps = EngineCapabilities {
            persistence_revision: PERSISTENCE_REVISION,
            reported_defaults_version: REPORTED_DEFAULTS_VERSION,
            executable_fingerprint: executable_fingerprint(executable),
            ..Default::default()
        };
        assert!(capabilities_match_executable(executable, &caps));
        caps.persistence_revision -= 1;
        assert!(!capabilities_match_executable(executable, &caps));
    }

    #[test]
    fn detects_only_the_documented_context_checkpoint_capability_marker() {
        assert!(detects_context_checkpoint_persistence(
            "  --slot-save-path PATH\n      path to save slot KV cache and context checkpoints (default: disabled)\n"
        ));
        assert!(!detects_context_checkpoint_persistence(
            "  --slot-save-path PATH\n      path to save slot kv cache (default: disabled)\n"
        ));
    }

    #[test]
    fn version_extraction_skips_backend_logs_and_requires_a_version_marker() {
        let output = "load_backend: loaded RPC backend\nversion: 9055 (8e52631d5)\nbuilt with MSVC";
        assert_eq!(
            extract_engine_version(output).as_deref(),
            Some("version: 9055 (8e52631d5)")
        );
        assert_eq!(
            extract_engine_version("ggml_cuda_init: found 1 device"),
            None
        );
        assert_eq!(extract_engine_version("version:"), None);
        assert_eq!(
            extract_engine_version("llama-server version 1.2.3").as_deref(),
            Some("llama-server version 1.2.3")
        );
        assert_eq!(
            extract_engine_version(
                "version: 0.2.0 (build 10566, commit bb4caa754)\nbuilt with Clang 23.0.0 for Windows AMD64"
            )
            .as_deref(),
            Some("version: 0.2.0 (build 10566, commit bb4caa754)")
        );
    }

    #[test]
    fn validates_only_detected_capabilities_and_deduplicates_flags() {
        let command = vec![
            "llama-server".to_string(),
            "-m".to_string(),
            "model.gguf".to_string(),
            "--temp".to_string(),
            "-1".to_string(),
            "--future=value".to_string(),
            "--future".to_string(),
        ];
        assert_eq!(
            unsupported_command_flags(&command, &detected(&["-m", "--temp"])),
            vec!["--future".to_string()]
        );

        let mut unknown = detected(&["-m"]);
        unknown.status = "partial".to_string();
        assert!(unsupported_command_flags(&command, &unknown).is_empty());
    }

    #[test]
    fn v080_flags_are_checked_against_the_selected_engine() {
        let flags = extract_supported_flags(
            "--connect  open tunnel\n--connect-code CODE  connection code\n--models-memory-margin N  free MiB\n",
        );
        for arguments in [
            vec![
                "--connect",
                "--connect-code",
                "0123456789012345678901234567890123456789",
                "--models-memory-margin",
                "1024",
            ],
            vec![
                "--connect",
                "--connect-code=0123456789012345678901234567890123456789",
                "--models-memory-margin=1024",
            ],
        ] {
            let command = std::iter::once("llama-server")
                .chain(arguments)
                .map(str::to_string)
                .collect::<Vec<_>>();
            let current = EngineCapabilities {
                status: "detected".into(),
                supported_flags: flags.clone(),
                ..EngineCapabilities::default()
            };
            assert!(unsupported_command_flags(&command, &current).is_empty());
            assert_eq!(
                unsupported_command_flags(&command, &detected(&[])),
                vec!["--connect", "--connect-code", "--models-memory-margin"],
            );
        }
    }

    #[test]
    fn validates_speculative_type_values_reported_by_the_engine() {
        let command = vec![
            "llama-server".to_string(),
            "--spec-type".to_string(),
            "ngram-mod,ngram-future,draft-mtp".to_string(),
        ];
        let mut capabilities = detected(&["--spec-type"]);
        capabilities.speculative_types = vec!["ngram-mod".into(), "draft-mtp".into()];
        assert_eq!(
            unsupported_command_flags(&command, &capabilities),
            vec!["--spec-type=ngram-future".to_string()]
        );

        capabilities.speculative_types.clear();
        assert!(unsupported_command_flags(&command, &capabilities).is_empty());
    }

    #[test]
    fn v11_draft_modes_require_an_explicit_engine_enum() {
        for mode in ["draft-dflash2", "draft-lilicorr"] {
            let command = vec!["llama-server".into(), format!("--spec-type={mode}")];
            let mut caps = detected(&["--spec-type"]);
            let unsupported = vec![format!("--spec-type={mode}")];
            assert_eq!(unsupported_command_flags(&command, &caps), unsupported);
            caps.speculative_types.push("draft-dflash".into());
            assert_eq!(unsupported_command_flags(&command, &caps), unsupported);
            caps.speculative_types.push(mode.into());
            assert!(unsupported_command_flags(&command, &caps).is_empty());
            caps.status = "partial".into();
            assert_eq!(unsupported_command_flags(&command, &caps), unsupported);
        }
    }

    #[test]
    fn v1_kv_cache_enums_are_scoped_to_each_option_and_its_aliases() {
        let help = "-ctk, --cache-type-k TYPE  KV cache data type for K\n\
                    \x20        allowed values: f32, f16, bf16, f8_e4m3,\n\
                    \x20                        q8_0, q4_0\n\
                    \x20        (default: f16)\n\
                    -ctv, --cache-type-v TYPE allowed values: f16, q8_0 (default: f16)\n\
                    --spec-draft-type-k, -ctkd, --cache-type-k-draft TYPE\n\
                    \x20        allowed values: f16, f8_e4m3 (default: f16)\n\
                    --spec-draft-type-v, -ctvd, --cache-type-v-draft TYPE\n\
                    \x20        allowed values: f16, f8_e4m3 (default: f16)\n\
                    --unrelated TYPE allowed values: secret (default: secret)";
        let values = extract_kv_cache_types(help);
        assert_eq!(values["-ctk"], values["--cache-type-k"]);
        assert!(values["-ctk"].contains(&"f8_e4m3".to_string()));
        assert!(values["-ctk"].contains(&"q4_0".to_string()));
        assert!(!values["-ctv"].contains(&"f8_e4m3".to_string()));
        assert!(!values.contains_key("--unrelated"));
        let mut capabilities = detected(KV_CACHE_FLAGS);
        capabilities.kv_cache_types = values;
        for flag in KV_CACHE_FLAGS {
            for arguments in [vec![flag.to_string(), "f8_e4m3".into()], vec![format!("{flag}=f8_e4m3")]] {
                let mut command = vec!["llama-server".into()];
                command.extend(arguments);
                let rejected = unsupported_command_flags(&command, &capabilities);
                if ["-ctv", "--cache-type-v"].contains(flag) {
                    assert_eq!(rejected, vec![format!("{flag}=f8_e4m3")]);
                } else {
                    assert!(rejected.is_empty(), "{flag}: {rejected:?}");
                }
            }
        }
    }

    #[test]
    fn v1_fp8_requires_a_complete_probe_while_legacy_types_remain_compatible() {
        for status in ["detected", "partial", "failed", "unprobed"] {
            let capabilities = EngineCapabilities { status: status.into(), ..detected(KV_CACHE_FLAGS) };
            for flag in KV_CACHE_FLAGS {
                let command = vec!["llama-server".into(), flag.to_string(), "f8_e4m3".into()];
                assert_eq!(unsupported_command_flags(&command, &capabilities), vec![format!("{flag}=f8_e4m3")]);
                let legacy = vec!["llama-server".into(), flag.to_string(), "q8_0".into()];
                assert!(unsupported_command_flags(&legacy, &capabilities).is_empty());
            }
        }
        assert!(extract_kv_cache_types("--cache-type-k TYPE (default: f16)").is_empty());
        let mut old = detected(&["-ctk"]);
        old.kv_cache_types = HashMap::from([("-ctk".into(), vec!["f16".into(), "q8_0".into()])]);
        assert_eq!(unsupported_command_flags(&["llama-server".into(), "-ctk=f8_e4m3".into()], &old), vec!["-ctk=f8_e4m3"]);
        old.status = "partial".into();
        old.kv_cache_types.insert("-ctk".into(), vec!["f16".into(), "f8_e4m3".into()]);
        assert!(unsupported_command_flags(&["llama-server".into(), "-ctk=q8_0".into()], &old).is_empty());
        assert_eq!(unsupported_command_flags(&["llama-server".into(), "-ctk=f8_e4m3".into()], &old), vec!["-ctk=f8_e4m3"]);
    }

    #[test]
    fn v1_removed_and_reviewed_custom_flags_follow_the_selected_engine() {
        let command = ["llama-server", "--moe-cache-cpu-share", "0.25", "--tts-lang", "en", "--tts-voice", "speaker", "--defrag-thold", "0.1", "-dt", "0.1"].map(str::to_string);
        let current = detected(&["--moe-cache-cpu-share", "--tts-lang", "--tts-voice"]);
        assert_eq!(unsupported_command_flags(&command, &current), vec!["--defrag-thold", "-dt"]);
        let old = detected(&["--defrag-thold", "-dt"]);
        assert_eq!(unsupported_command_flags(&command, &old), vec!["--moe-cache-cpu-share", "--tts-lang", "--tts-voice"]);
    }

    #[test]
    fn conservative_projection_keeps_only_recognized_and_essential_parameters() {
        let command = vec![
            "llama-server".to_string(),
            "-m".to_string(),
            "model.gguf".to_string(),
            "-c".to_string(),
            "8192".to_string(),
            "--temp".to_string(),
            "-1".to_string(),
            "--future=value".to_string(),
            "--host".to_string(),
            "127.0.0.1".to_string(),
            "--port".to_string(),
            "8080".to_string(),
        ];
        let partial = EngineCapabilities {
            status: "partial".to_string(),
            supported_flags: vec!["-c".to_string()],
            ..EngineCapabilities::default()
        };
        assert_eq!(
            command_for_capabilities(&command, Some(&partial)),
            vec![
                "llama-server",
                "-m",
                "model.gguf",
                "-c",
                "8192",
                "--host",
                "127.0.0.1",
                "--port",
                "8080",
            ]
        );
    }

    #[test]
    fn projection_keeps_hyphen_prefixed_values_attached_to_known_flags() {
        let command = vec![
            "llama-server".to_string(),
            "-m".to_string(),
            "model.gguf".to_string(),
            "--api-key".to_string(),
            "-secret value".to_string(),
            "--temp".to_string(),
            "0.7".to_string(),
        ];

        assert_eq!(
            command_for_capabilities(&command, None),
            vec![
                "llama-server",
                "-m",
                "model.gguf",
                "--api-key",
                "-secret value"
            ]
        );
    }

    #[test]
    fn conservative_mode_blocks_unverified_cors_policy() {
        let command = vec![
            "llama-server".to_string(),
            "-m".to_string(),
            "model.gguf".to_string(),
            "--cors-origins".to_string(),
            "https://example.test".to_string(),
            "--no-cors-credentials".to_string(),
        ];
        assert_eq!(
            blocked_security_flags(&command, None),
            vec!["--cors-origins", "--no-cors-credentials"]
        );

        let partial = EngineCapabilities {
            status: "partial".to_string(),
            supported_flags: vec![
                "--cors-origins".to_string(),
                "--no-cors-credentials".to_string(),
            ],
            ..EngineCapabilities::default()
        };
        assert!(blocked_security_flags(&command, Some(&partial)).is_empty());
    }

    #[test]
    fn executable_fingerprint_covers_the_launcher_and_adjacent_runtime_libraries() {
        let directory = std::env::temp_dir().join(format!(
            "lsm-engine-fingerprint-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("llama-server");
        let library = directory.join("llama-server-impl.dll");
        std::fs::write(&path, vec![b'a'; 128 * 1024]).unwrap();
        std::fs::write(&library, vec![b'c'; 128 * 1024]).unwrap();
        let first = executable_fingerprint(&path.to_string_lossy());
        std::fs::write(&path, vec![b'b'; 128 * 1024]).unwrap();
        let second = executable_fingerprint(&path.to_string_lossy());
        assert_ne!(first, second);

        std::fs::write(&library, vec![b'd'; 128 * 1024]).unwrap();
        let third = executable_fingerprint(&path.to_string_lossy());
        assert_ne!(second, third);

        std::fs::write(directory.join("release-notes.txt"), b"not runtime code").unwrap();
        assert_eq!(third, executable_fingerprint(&path.to_string_lossy()));
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn minimal_projection_preserves_vector_mode_and_security_but_not_tuning() {
        let command = vec![
            "llama-server".to_string(),
            "-m".to_string(),
            "embedding.gguf".to_string(),
            "-b".to_string(),
            "2048".to_string(),
            "--embedding".to_string(),
            "--pooling".to_string(),
            "rank".to_string(),
            "--reranking".to_string(),
            "--api-key".to_string(),
            "secret".to_string(),
        ];
        assert_eq!(
            command_for_capabilities(&command, None),
            vec![
                "llama-server",
                "-m",
                "embedding.gguf",
                "--embedding",
                "--pooling",
                "rank",
                "--reranking",
                "--api-key",
                "secret",
            ]
        );
    }

    #[test]
    fn capped_reader_drains_input_but_retains_only_the_limit() {
        let input = vec![b'x'; MAX_PROBE_STREAM_BYTES + 8 * 1024];
        assert_eq!(
            read_stream_capped(std::io::Cursor::new(input)).len(),
            MAX_PROBE_STREAM_BYTES
        );
    }

    #[test]
    fn old_and_forked_help_outputs_remain_non_blocking_until_detection_is_confident() {
        let partial = vec!["-m".to_string(), "--port".to_string()];
        assert_eq!(classify_probe_status(&partial, false), "partial");
        assert_eq!(classify_probe_status(&[], false), "failed");
        assert_eq!(classify_probe_status(&partial, true), "timeout");

        let detected = [
            "-m",
            "--model",
            "--host",
            "--port",
            "-c",
            "-ngl",
            "-t",
            "-b",
            "-ub",
            "--metrics",
        ]
        .into_iter()
        .map(str::to_string)
        .collect::<Vec<_>>();
        assert_eq!(classify_probe_status(&detected, false), "detected");
    }
}
