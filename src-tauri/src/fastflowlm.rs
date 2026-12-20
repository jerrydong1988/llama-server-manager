//! FastFlowLM's managed launch contract (Windows `flm.exe serve`). No llama.cpp,
//! Gufo, checkpoint or lookup-cache argument projection applies here.
use crate::error::{AppError, AppResult};
use crate::gufo::EngineKind;
use crate::models::InstanceConfig;
use crate::vector_policy::ModelWorkload;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

const POWER_MODES: &[&str] = &["balanced", "powersaver", "performance", "turbo", "default"];
const MIN_CTX_LEN: u32 = 512;
const MAX_CTX_LEN: u32 = 4_194_304;
const MAX_AUTO_MODELS: usize = 16;
const MAX_TAG_LEN: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FastFlowConfig {
    /// Value for FLM_MODEL_PATH: the parent of the `models` directory.
    pub model_root: String,
    pub primary_tag: String,
    pub local_dir: String,
    pub family: String,
    pub xclbin_folder: String,
    pub asr: String,
    pub embed: String,
    pub decision: String,
    pub power_mode: String,
    pub backend: String,
    pub auto_model: bool,
    pub auto_models: Vec<String>,
    pub max_loaded_models: u8,
    /// chat | embedding | rerank | on_demand | local
    pub primary_role: String,
    /// Raw long options without the leading `--`; only a whitelist is accepted.
    pub advanced: BTreeMap<String, String>,
}

impl Default for FastFlowConfig {
    fn default() -> Self {
        Self {
            model_root: String::new(),
            primary_tag: String::new(),
            local_dir: String::new(),
            family: String::new(),
            xclbin_folder: String::new(),
            asr: String::new(),
            embed: String::new(),
            decision: String::new(),
            power_mode: "balanced".into(),
            backend: String::new(),
            auto_model: false,
            auto_models: Vec::new(),
            max_loaded_models: 1,
            primary_role: "chat".into(),
            advanced: BTreeMap::new(),
        }
    }
}

pub fn is_flm(config: &InstanceConfig) -> bool {
    config.engine_kind == EngineKind::FastFlowLm
}

fn invalid(message: impl Into<String>) -> AppError {
    AppError::new("FLM_CONFIG_INVALID", message, false)
}

fn has_control(value: &str) -> bool {
    value.chars().any(char::is_control)
}

/// Catalog tags, family names and backend names: one conservative token that
/// can never be parsed as an option or a path.
fn token(field: &str, value: &str) -> AppResult<()> {
    let mut chars = value.chars();
    let valid = value.len() <= MAX_TAG_LEN
        && chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ':'))
        && !value.contains("..");
    if valid {
        Ok(())
    } else {
        Err(invalid(format!(
            "FastFlowLM {field} 无效：只允许字母、数字及 . _ - :，且必须以字母或数字开头。"
        )))
    }
}

fn optional_token(field: &str, value: &str) -> AppResult<()> {
    if value.is_empty() {
        Ok(())
    } else {
        token(field, value)
    }
}

/// Absolute path without traversal components, control characters or a leading dash.
fn absolute_path(field: &str, value: &str) -> AppResult<()> {
    let path = Path::new(value);
    let plain = path.is_absolute()
        && !has_control(value)
        && !value.starts_with('-')
        && path
            .components()
            .all(|c| !matches!(c, Component::ParentDir | Component::CurDir));
    if plain {
        Ok(())
    } else {
        Err(invalid(format!(
            "FastFlowLM {field} 必须是不含 .. 的绝对路径。"
        )))
    }
}

fn is_within(child: &str, root: &str) -> bool {
    let norm = |p: &str| -> Vec<String> {
        Path::new(p)
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
            .collect()
    };
    let (child, root) = (norm(child), norm(root));
    child.len() > root.len() && child.starts_with(&root)
}

fn digits(key: &str, value: &str, max: u32) -> AppResult<()> {
    match value.parse::<u32>() {
        Ok(n) if value.bytes().all(|b| b.is_ascii_digit()) && n <= max => Ok(()),
        _ => Err(invalid(format!(
            "FastFlowLM 高级参数 --{key} 必须是 0 到 {max} 的整数。"
        ))),
    }
}

fn one_of(key: &str, value: &str, allowed: &[&str]) -> AppResult<()> {
    if allowed.contains(&value) {
        Ok(())
    } else {
        Err(invalid(format!(
            "FastFlowLM 高级参数 --{key} 只允许 {}。",
            allowed.join("/")
        )))
    }
}

fn validate_advanced(key: &str, value: &str, local: bool) -> AppResult<()> {
    match key {
        "prefix-slots" => digits(key, value, 32),
        "img-pre-resize" => digits(key, value, 8),
        "kv-spill-max-gb"
            if value
                .parse::<f64>()
                .is_ok_and(|gb| gb > 0.0 && gb <= 1048576.0) =>
        {
            Ok(())
        }
        "prefix-min-boundary" => digits(key, value, 1_000_000),
        "q-len"
        | "max-requests-per-connection"
        | "socket"
        | "max-raw-frames"
        | "prefill-chunk-len"
        | "idle-timeout"
        | "read-timeout"
        | "write-timeout"
            if value.parse::<u32>().is_ok_and(|v| v > 0) =>
        {
            digits(key, value, 1_000_000)
        }
        "prefix-cache-mb" | "max-raw-mb" => digits(key, value, 10_000_000),
        "prefix-min-gain" => digits(key, value, 100_000_000),
        "kv-cache-bits" => one_of(key, value, &["8", "16"]),
        "kv-spill-dir" => absolute_path("kv-spill-dir", value),
        "think" | "tools" if local => one_of(key, value, &["on", "off"]),
        "think" | "tools" => Err(invalid(format!(
            "FastFlowLM 高级参数 --{key} 仅适用于本地模型目录。"
        ))),
        "preemption" => one_of(key, value, &["1"]),
        "cors" => one_of(key, value, &["0", "1"]),
        _ => Err(invalid(format!("FastFlowLM 不支持高级参数 --{key}。"))),
    }
}

fn workload(role: &str) -> AppResult<ModelWorkload> {
    Ok(match role {
        "chat" | "on_demand" | "local" => ModelWorkload::Inference,
        "embedding" => ModelWorkload::Embedding,
        "rerank" => ModelWorkload::Reranker,
        other => return Err(invalid(format!("FastFlowLM 主模型角色 {other:?} 无效。"))),
    })
}

fn validate_launch_surface(config: &InstanceConfig) -> AppResult<()> {
    let mut rejected = Vec::new();
    let mut flag = |name: &'static str, present: bool| {
        if present {
            rejected.push(name)
        }
    };
    flag("manual_command", !config.manual_command.trim().is_empty());
    flag("model_path", !config.model_path.trim().is_empty());
    flag("api_key", !config.api_key.is_empty());
    flag("api_key_file", !config.api_key_file.is_empty());
    flag("ssl_key_file", !config.ssl_key_file.is_empty());
    flag("ssl_cert_file", !config.ssl_cert_file.is_empty());
    flag("custom_args", !config.custom_args.is_empty());
    flag(
        "lookup_cache",
        !config.lookup_cache_static.is_empty()
            || !config.lookup_cache_dynamic.is_empty()
            || config.lookup_cache_managed,
    );
    flag("kv_checkpoint", config.kv_checkpoint.enabled);
    if !rejected.is_empty() {
        return Err(invalid(format!(
            "FastFlowLM 不支持这些设置：{}。",
            rejected.join("、")
        )));
    }
    if config.launch_mode != "managed" {
        return Err(invalid("FastFlowLM 仅支持托管启动模式。"));
    }
    if config.host != "127.0.0.1" {
        return Err(invalid("FastFlowLM 只能监听 127.0.0.1。"));
    }
    if config.port == 0 {
        return Err(invalid("FastFlowLM 端口无效。"));
    }
    let alias = config.alias.trim();
    if alias.len() > 128 || has_control(alias) || alias.contains(['/', '\\']) {
        return Err(invalid(
            "FastFlowLM 别名只能是公开模型名称，不能包含路径或控制字符。",
        ));
    }
    Ok(())
}

fn validate_executable(executable: &str) -> AppResult<()> {
    let path = Path::new(executable);
    let is_flm_exe = path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("flm.exe"));
    if is_flm_exe && absolute_path("可执行文件", executable).is_ok() {
        Ok(())
    } else {
        Err(invalid("FastFlowLM 必须通过绝对路径的 flm.exe 启动。"))
    }
}

/// Validate and normalize `config`, then build the exact `flm.exe` argv
/// (executable first). Path authorization and catalog checks belong to the host.
pub fn prepare(
    mut config: InstanceConfig,
    executable: &str,
) -> AppResult<(InstanceConfig, ModelWorkload, Vec<String>)> {
    if !is_flm(&config) {
        return Err(invalid("实例不是 FastFlowLM 引擎。"));
    }
    validate_executable(executable)?;
    validate_launch_surface(&config)?;

    let mut flm = config.fastflowlm.clone();
    for value in [
        &mut flm.model_root,
        &mut flm.primary_tag,
        &mut flm.local_dir,
        &mut flm.family,
        &mut flm.xclbin_folder,
        &mut flm.asr,
        &mut flm.embed,
        &mut flm.decision,
        &mut flm.backend,
    ] {
        *value = value.trim().to_string();
    }
    flm.power_mode = match flm.power_mode.trim() {
        "" => "balanced".into(),
        mode => mode.to_ascii_lowercase(),
    };
    flm.primary_role = flm.primary_role.trim().to_ascii_lowercase();
    let workload = workload(&flm.primary_role)?;
    let role = flm.primary_role.as_str();

    if !POWER_MODES.contains(&flm.power_mode.as_str()) {
        return Err(invalid(format!(
            "FastFlowLM 电源模式必须是 {}。",
            POWER_MODES.join("/")
        )));
    }
    if !(1..=2).contains(&flm.max_loaded_models) {
        return Err(invalid("FastFlowLM 同时加载的模型数只能是 1 或 2。"));
    }
    if config.ctx_size != 0 && !(MIN_CTX_LEN..=MAX_CTX_LEN).contains(&config.ctx_size) {
        return Err(invalid(format!(
            "FastFlowLM 上下文长度必须为 0（模型默认）或 {MIN_CTX_LEN}-{MAX_CTX_LEN}。"
        )));
    }

    // Exactly one model source: catalog tag, local directory, or on-demand.
    let local = role == "local";
    match role {
        "on_demand" => {
            if !flm.primary_tag.is_empty() || !flm.local_dir.is_empty() {
                return Err(invalid("按需加载模式不能同时指定主模型标签或本地目录。"));
            }
            if !flm.auto_model
                && flm.asr.is_empty()
                && flm.embed.is_empty()
                && flm.decision.is_empty()
            {
                return Err(invalid("按需加载需要伴生模型或显式启用自动选模。"));
            }
        }
        "local" => {
            if flm.local_dir.is_empty() || flm.family.is_empty() || flm.model_root.is_empty() {
                return Err(invalid("本地模型需要 model_root、本地目录和 family。"));
            }
            if !flm.primary_tag.is_empty() {
                return Err(invalid("本地模型不能同时指定目录库标签。"));
            }
        }
        _ => {
            if flm.primary_tag.is_empty() {
                return Err(invalid("请选择 FastFlowLM 主模型标签。"));
            }
            if !flm.local_dir.is_empty() {
                return Err(invalid("目录库模型不能同时指定本地目录。"));
            }
        }
    }
    if !local && (!flm.family.is_empty() || !flm.xclbin_folder.is_empty()) {
        return Err(invalid("family 与 xclbin_folder 仅适用于本地模型。"));
    }

    optional_token("主模型标签", &flm.primary_tag)?;
    optional_token("family", &flm.family)?;
    optional_token("backend", &flm.backend)?;
    for (field, tag) in [
        ("ASR 标签", &flm.asr),
        ("Embedding 标签", &flm.embed),
        ("Decision 标签", &flm.decision),
    ] {
        optional_token(field, tag)?;
        if !tag.is_empty() && *tag == flm.primary_tag {
            return Err(invalid(format!("{field}不能与主模型标签相同。")));
        }
    }
    if workload == ModelWorkload::Embedding && !flm.embed.is_empty() {
        return Err(invalid("向量主模型不能再附加 Embedding 辅助模型。"));
    }
    if !flm.xclbin_folder.is_empty()
        && (has_control(&flm.xclbin_folder)
            || flm.xclbin_folder.starts_with('-')
            || flm.xclbin_folder.contains(['/', '\\', ':'])
            || flm.xclbin_folder.contains(".."))
    {
        return Err(invalid("xclbin_folder 只能是单个目录名。"));
    }
    if !flm.model_root.is_empty() {
        absolute_path("model_root", &flm.model_root)?;
    }
    if local {
        absolute_path("本地目录", &flm.local_dir)?;
        if !is_within(&flm.local_dir, &flm.model_root) {
            return Err(invalid("本地模型目录必须位于 model_root 之内。"));
        }
    }

    // Automatic loading is limited to an explicit, bounded allowlist.
    if flm.auto_model {
        if flm.auto_models.is_empty() || flm.auto_models.len() > MAX_AUTO_MODELS {
            return Err(invalid(format!(
                "自动模型需要 1-{MAX_AUTO_MODELS} 个明确的标签白名单。"
            )));
        }
    } else if !flm.auto_models.is_empty() {
        return Err(invalid("提供自动模型白名单时必须启用自动模型。"));
    }
    flm.auto_models = flm
        .auto_models
        .iter()
        .map(|tag| tag.trim().to_string())
        .collect();
    let mut seen = BTreeSet::new();
    for tag in &flm.auto_models {
        token("自动模型标签", tag)?;
        if !seen.insert(tag.as_str()) {
            return Err(invalid(format!("自动模型标签 {tag} 重复。")));
        }
    }

    for (key, value) in &flm.advanced {
        validate_advanced(key, value, local)?;
    }

    let mut args = vec![executable.to_string(), "serve".into()];
    if !flm.primary_tag.is_empty() {
        args.push(flm.primary_tag.clone());
    }
    let mut option = |name: &str, value: String| args.extend([format!("--{name}"), value]);
    option("host", "127.0.0.1".into());
    option("port", config.port.to_string());
    option("pmode", flm.power_mode.clone());
    if config.ctx_size != 0 {
        option("ctx-len", config.ctx_size.to_string());
    }
    for (name, tag) in [
        ("asr", &flm.asr),
        ("embed", &flm.embed),
        ("decision", &flm.decision),
    ] {
        if !tag.is_empty() {
            option(name, tag.clone());
        }
    }
    if flm.max_loaded_models == 2 {
        option("max-loaded-models", "2".into());
    }
    if !flm.backend.is_empty() {
        option("backend", flm.backend.clone());
    }
    if local {
        option("model-dir", crate::engine_process::launch_path(&flm.local_dir));
        option("family", flm.family.clone());
        if !flm.xclbin_folder.is_empty() {
            option("xclbin-folder", crate::engine_process::launch_path(&flm.xclbin_folder));
        }
    }
    for (key, value) in &flm.advanced {
        let arg = if key == "kv-spill-dir" {
            crate::engine_process::launch_path(value)
        } else {
            value.clone()
        };
        option(key, arg);
    }
    if flm.auto_model {
        args.push("--auto-model".into());
        args.extend(["--auto-models".into(), flm.auto_models.join(",")]);
    }

    config.model_path.clear();
    config.alias = config.alias.trim().to_string();
    config.embedding = workload.is_vector();
    config.reranking = workload == ModelWorkload::Reranker;
    config.fastflowlm = flm;
    Ok((config, workload, args))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    const EXE: &str = r"C:\Program Files\flm\flm.exe";

    fn config() -> InstanceConfig {
        InstanceConfig {
            engine_kind: EngineKind::FastFlowLm,
            launch_mode: "managed".into(),
            host: "127.0.0.1".into(),
            port: 52625,
            fastflowlm: FastFlowConfig {
                primary_tag: "llama3.2:1b".into(),
                ..FastFlowConfig::default()
            },
            ..InstanceConfig::default()
        }
    }

    fn error_of(config: InstanceConfig) -> String {
        let error = prepare(config, EXE).unwrap_err();
        assert_eq!(error.code, "FLM_CONFIG_INVALID");
        error.message
    }

    #[test]
    fn catalog_launch_builds_minimal_argv() {
        let (config, workload, args) = prepare(config(), EXE).unwrap();
        assert_eq!(workload, ModelWorkload::Inference);
        assert!(!config.embedding && config.model_path.is_empty());
        assert_eq!(
            args,
            [
                EXE,
                "serve",
                "llama3.2:1b",
                "--host",
                "127.0.0.1",
                "--port",
                "52625",
                "--pmode",
                "balanced"
            ]
        );
    }

    #[test]
    fn serde_defaults_and_unknown_fields() {
        let flm: FastFlowConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(flm, FastFlowConfig::default());
        assert_eq!(
            (
                flm.power_mode.as_str(),
                flm.max_loaded_models,
                flm.primary_role.as_str()
            ),
            ("balanced", 1, "chat")
        );
        assert!(serde_json::from_str::<FastFlowConfig>(r#"{"api_key":"x"}"#).is_err());
        assert_eq!(
            serde_json::to_value(EngineKind::FastFlowLm).unwrap(),
            "fastflowlm"
        );
    }

    #[test]
    fn full_catalog_options_and_sidecars() {
        let mut config = config();
        config.ctx_size = 8192;
        config.fastflowlm = FastFlowConfig {
            primary_tag: "qwen3:4b".into(),
            asr: "whisper-v3:turbo".into(),
            embed: "embed-gemma:300m".into(),
            power_mode: "Turbo".into(),
            backend: "npu".into(),
            max_loaded_models: 2,
            auto_model: true,
            auto_models: vec!["llama3.2:1b".into(), "qwen3:8b".into()],
            advanced: BTreeMap::from([
                ("cors".into(), "1".into()),
                ("kv-cache-bits".into(), "8".into()),
            ]),
            ..FastFlowConfig::default()
        };
        let (_, _, args) = prepare(config, EXE).unwrap();
        assert_eq!(
            args[1..],
            [
                "serve",
                "qwen3:4b",
                "--host",
                "127.0.0.1",
                "--port",
                "52625",
                "--pmode",
                "turbo",
                "--ctx-len",
                "8192",
                "--asr",
                "whisper-v3:turbo",
                "--embed",
                "embed-gemma:300m",
                "--max-loaded-models",
                "2",
                "--backend",
                "npu",
                "--cors",
                "1",
                "--kv-cache-bits",
                "8",
                "--auto-model",
                "--auto-models",
                "llama3.2:1b,qwen3:8b",
            ]
        );
    }

    #[test]
    fn roles_map_to_workloads() {
        for (role, expected) in [
            ("embedding", ModelWorkload::Embedding),
            ("rerank", ModelWorkload::Reranker),
        ] {
            let mut config = config();
            config.fastflowlm.primary_role = role.into();
            let (config, workload, _) = prepare(config, EXE).unwrap();
            let saved = crate::vector_policy::normalize_for_launch(config.clone()).into_config();
            assert_eq!((saved.embedding, saved.reranking), (expected.is_vector(),expected == ModelWorkload::Reranker));
            assert_eq!(workload, expected);
            assert_eq!(
                (config.embedding, config.reranking),
                (
                    expected.is_vector(),
                    expected == ModelWorkload::Reranker
                )
            );
        }
        let mut config = config();
        config.fastflowlm.primary_role = "bogus".into();
        error_of(config);
    }

    #[test]
    fn on_demand_requires_explicit_allowlist_and_no_primary() {
        let mut config = config();
        config.fastflowlm = FastFlowConfig {
            primary_role: "on_demand".into(),
            auto_model: true,
            ..FastFlowConfig::default()
        };
        error_of(config.clone());
        config.fastflowlm.auto_models = vec!["llama3.2:1b".into()];
        let (_, _, args) = prepare(config.clone(), EXE).unwrap();
        assert_eq!(args[2], "--host");
        assert_eq!(
            args[args.len() - 3..],
            ["--auto-model", "--auto-models", "llama3.2:1b"]
        );
        config.fastflowlm.primary_tag = "llama3.2:1b".into();
        error_of(config);

        let mut implicit = self::config();
        implicit.fastflowlm.auto_model = true;
        error_of(implicit);
        let mut orphan = self::config();
        orphan.fastflowlm.auto_models = vec!["llama3.2:1b".into()];
        error_of(orphan);
    }

    #[test]
    fn local_launch_is_contained_and_tagless() {
        let mut config = config();
        config.fastflowlm = FastFlowConfig {
            primary_role: "local".into(),
            model_root: r"D:\flm".into(),
            local_dir: r"D:\flm\models\custom".into(),
            family: "llama".into(),
            xclbin_folder: "xclbins".into(),
            advanced: BTreeMap::from([("think".into(), "off".into())]),
            ..FastFlowConfig::default()
        };
        let (_, _, args) = prepare(config.clone(), EXE).unwrap();
        assert_eq!(args[..3], [EXE, "serve", "--host"]);
        assert!(args.join(" ").contains(
            r"--model-dir D:\flm\models\custom --family llama --xclbin-folder xclbins --think off"
        ));

        for local_dir in [r"D:\other\custom", r"D:\flm\..\x", r"D:\flm", "relative"] {
            let mut escaped = config.clone();
            escaped.fastflowlm.local_dir = local_dir.into();
            error_of(escaped);
        }
        let mut tagged = config.clone();
        tagged.fastflowlm.primary_tag = "llama3.2:1b".into();
        error_of(tagged);
        let mut cataloged = self::config();
        cataloged.fastflowlm.family = "llama".into();
        error_of(cataloged);
        config
            .fastflowlm
            .advanced
            .insert("think".into(), "maybe".into());
        error_of(config);
    }

    #[test]
    fn rejects_unsafe_tags_and_flag_injection() {
        for tag in [
            "--help",
            "-x",
            "a b",
            "a;b",
            "a/../b",
            "..",
            "a\nb",
            "",
            "x".repeat(129).as_str(),
        ] {
            let mut config = config();
            config.fastflowlm.primary_tag = tag.into();
            error_of(config);
        }
        let mut sidecar = config();
        sidecar.fastflowlm.decision = "--allow-raw-path".into();
        error_of(sidecar);
        let mut duplicate = config();
        duplicate.fastflowlm.asr = "llama3.2:1b".into();
        error_of(duplicate);
        let mut backend = config();
        backend.fastflowlm.backend = "npu --x".into();
        error_of(backend);
    }

    #[test]
    fn advanced_is_a_validated_whitelist() {
        for (key, value) in [
            ("allow-raw-path", "1"),
            ("allow-raw-extension", "1"),
            ("host", "0.0.0.0"),
            ("--cors", "1"),
            ("cors", "2"),
            ("preemption", "0"),
            ("kv-cache-bits", "5"),
            ("prefix-slots", "-1"),
            ("q-len", "1 --port 1"),
            ("think", "on"),
            ("kv-spill-dir", "relative"),
            ("kv-spill-dir", r"C:\a\..\b"),
        ] {
            let mut config = config();
            config.fastflowlm.advanced.insert(key.into(), value.into());
            error_of(config);
        }
        let mut config = config();
        config.fastflowlm.advanced = BTreeMap::from([
            ("kv-spill-dir".into(), r"D:\spill".into()),
            ("prefix-slots".into(), "4".into()),
            ("preemption".into(), "1".into()),
        ]);
        let (_, _, args) = prepare(config, EXE).unwrap();
        assert!(args
            .join(" ")
            .ends_with(r"--kv-spill-dir D:\spill --preemption 1 --prefix-slots 4"));
    }

    #[test]
    fn rejects_unsupported_launch_surface() {
        let edits: [fn(&mut InstanceConfig); 12] = [
            |c| c.host = "0.0.0.0".into(),
            |c| c.port = 0,
            |c| c.launch_mode = "manual".into(),
            |c| c.manual_command = "flm serve".into(),
            |c| c.api_key = "secret".into(),
            |c| c.ssl_cert_file = r"C:\cert.pem".into(),
            |c| c.custom_args = vec!["--allow-raw-path".into()],
            |c| c.model_path = r"C:\m.gguf".into(),
            |c| c.ctx_size = 511,
            |c| c.alias = r"C:\private\name".into(),
            |c| c.lookup_cache_static = "x".into(),
            |c| c.fastflowlm.power_mode = "ludicrous".into(),
        ];
        for edit in edits {
            let mut config = config();
            edit(&mut config);
            error_of(config);
        }
        let mut limit = config();
        limit.fastflowlm.max_loaded_models = 3;
        error_of(limit);
        let mut llama = config();
        llama.engine_kind = EngineKind::LlamaCpp;
        error_of(llama);
        for exe in ["flm.exe", r"C:\tools\llama-server.exe", r"C:\a\..\flm.exe"] {
            assert!(prepare(config(), exe).is_err(), "{exe}");
        }
    }
}
