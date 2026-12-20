//! Opt-in controls. Never forward unknown keys or paths supplied as arbitrary flags.
use crate::commands::server::{split_args_checked, validate_instance_id};
use crate::error::{AppError, AppResult};
use crate::models::{EngineCapabilities, InstanceConfig};

// Included in the upstream drift gate. Fork-only options are gated by the binary's own help.
fn upstream_flag(key: &str, negative: bool) -> Option<&'static str> {
    Some(match (key, negative) {
        ("cache-disk", false) => "--cache-disk",
        ("cache-disk-max-size", false) => "--cache-disk-max-size",
        ("cache-disk-min-tokens", false) => "--cache-disk-min-tokens",
        ("moe-cache-fit", false) => "--moe-cache-fit",
        ("kv-unified-preempt", false) => "--kv-unified-preempt",
        ("kv-unified-preempt", true) => "--no-kv-unified-preempt",
        ("chat-input-special", false) => "--chat-input-special",
        ("chat-input-special", true) => "--no-chat-input-special",
        _ => return None,
    })
}

fn bad(reason: &str) -> AppError {
    AppError::new("ENGINE_OPTION_INVALID", reason, false)
}

fn number(value: &str, min: u32, max: u32) -> bool {
    value.bytes().all(|c| c.is_ascii_digit())
        && value.parse::<u32>().is_ok_and(|n| (min..=max).contains(&n))
}

fn age(value: &str) -> bool {
    let Some(unit) = value.chars().last() else {
        return false;
    };
    let seconds = match unit {
        's' => 1,
        'm' => 60,
        'h' => 3600,
        'd' => 86400,
        _ => return false,
    };
    number(&value[..value.len() - 1], 1, u32::MAX / seconds)
}

// llama-server requires an existing directory. A preview never creates one.
// Derive both components locally and reject redirects in the cache tree.
fn create_cache(root: &std::path::Path, id: &str) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    validate_instance_id(id)
        .map_err(|_| Error::new(ErrorKind::InvalidInput, "Invalid instance ID"))?;
    let mut path = root.canonicalize()?;
    for name in ["prompt-cache", id] {
        path.push(name);
        if let Err(err) = std::fs::create_dir(&path) {
            if err.kind() != ErrorKind::AlreadyExists {
                return Err(err);
            }
        }
        let meta = path.symlink_metadata()?;
        #[cfg(windows)]
        let redirect = std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0;
        #[cfg(not(windows))]
        let redirect = meta.is_symlink();
        if redirect || !meta.is_dir() {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "Prompt cache requires an ordinary directory",
            ));
        }
    }
    Ok(())
}

pub(crate) fn prepare_storage(c: &InstanceConfig) -> std::io::Result<()> {
    if c.launch_mode != "manual"
        && !crate::gufo::is_gufo(c)
        && c.engine_options
            .get("cache-disk")
            .is_some_and(|v| v == "on")
    {
        create_cache(&crate::utils::get_data_dir(), &c.id)?;
    }
    Ok(())
}

pub(crate) fn arguments(c: &InstanceConfig) -> AppResult<Vec<String>> {
    let modes = crate::speculative::parse_speculative_types(&c.spec_type);
    let adaptive = modes.iter().any(|mode| mode == "draft-mtp-adaptive");
    let fixed = modes.iter().any(|mode| mode == "draft-mtp");
    if adaptive && fixed {
        return Err(bad("Choose either draft-mtp or draft-mtp-adaptive"));
    }
    let opts = &c.engine_options;
    let mut args = Vec::new();
    if opts.is_empty() {
        return Ok(args);
    }
    validate_instance_id(&c.id)?;
    if c.embedding || c.reranking {
        return Err(bad("Engine options require text generation"));
    }
    let gufo = crate::gufo::is_gufo(c);
    let mtp = fixed || adaptive;
    let value = |key: &str| opts.get(key).map(String::as_str);
    if !gufo {
        if value("cache-disk").is_some() && c.cache_ram == 0 {
            return Err(bad("Disk prompt caching requires a non-zero RAM cache"));
        }
        if value("kv-unified-preempt") == Some("on") && c.kv_unified_mode == "off" {
            return Err(bad("Enable unified KV before enabling preemption"));
        }
        if value("kv-region-pool") == Some("on") && !matches!(value("kv-window"), None | Some("0"))
        {
            return Err(bad("Choose one KV residency policy"));
        }
        if let (Some(min), Some(start)) = (
            value("spec-draft-n-min-adaptive"),
            value("spec-draft-n-start"),
        ) {
            if min.parse::<u32>().ok() > start.parse::<u32>().ok() {
                return Err(bad("Adaptive minimum exceeds initial draft depth"));
            }
        }
    }
    let custom: Vec<String> = c
        .custom_args
        .iter()
        .flat_map(|line| split_args_checked(line).unwrap_or_default())
        .collect();
    for (key, v) in opts {
        let k = key.as_str();
        let s = v.as_str();
        let flag = upstream_flag(k, false)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("--{k}"));
        let negative = upstream_flag(k, true).unwrap_or_default().to_string();
        let alias = match k {
            "cache-disk" => Some("-cdisk"),
            "two-lane-prefill" => Some("-tlp"),
            "kv-region-pool" => Some("--kv-attendance-pool"),
            "limit-host-experts" => Some("-lme"),
            "interactive-batch-size" => Some("-ib"),
            _ => None,
        };
        if custom.iter().any(|a| {
            let f = a.split('=').next().unwrap_or_default();
            f == flag || (!negative.is_empty() && f == negative) || Some(f) == alias
        }) {
            return Err(bad(&format!("Duplicate custom argument: {flag}")));
        }
        match (gufo, k) {
            (true, "cache-disk-max-age") if c.gufo.cache_disk && age(s) => {
                args.extend([flag, v.clone()])
            }
            (true, "lora" | "steering-ablation" | "steering-addition")
                if !s.contains([',', '"', '\n', '\r']) =>
            {
                let (file, argument) = if k == "lora" {
                    (s, v.clone())
                } else if let Some((file, scale)) = s
                    .rsplit_once(':')
                    .filter(|(file, _)| file.to_ascii_lowercase().ends_with(".gguf"))
                {
                    if !scale.parse::<f32>().is_ok_and(f32::is_finite) {
                        return Err(bad("Invalid steering scale"));
                    }
                    (file, v.clone())
                } else {
                    (s, format!("{s}:1"))
                };
                let path = std::path::Path::new(file);
                if !file.to_ascii_lowercase().ends_with(".gguf")
                    || !path.is_absolute()
                    || file.trim() != file
                {
                    return Err(bad("Choose an absolute GGUF adapter path"));
                }
                crate::security::require_authorized_model_path(path).map_err(|m| bad(&m))?;
                crate::gufo::check_gguf(file, "Text adapter", false)?;
                args.extend([flag, argument]);
            }
            (false, "cache-disk") if s == "on" => {
                let path = crate::utils::get_data_dir()
                    .join("prompt-cache")
                    .join(&c.id);
                args.extend([flag, path.to_string_lossy().into_owned()]);
            }
            (false, "cache-disk-max-size" | "cache-disk-min-tokens")
                if value("cache-disk") == Some("on") && number(s, 1, i32::MAX as u32) =>
            {
                args.extend([flag, v.clone()])
            }
            (false, "moe-cache-fit" | "two-lane-prefill" | "model-scan") if s == "on" => {
                args.push(flag)
            }
            (false, "kv-unified-preempt" | "chat-input-special") if matches!(s, "on" | "off") => {
                args.push(if s == "on" { flag } else { negative })
            }
            (false, "kv-region-pool") if matches!(s, "on" | "off") => {
                args.extend([flag, v.clone()])
            }
            (false, "spec-draft-n-min-adaptive" | "spec-draft-n-start")
                if adaptive && number(s, 1, c.draft_tokens) =>
            {
                args.extend([flag, v.clone()])
            }
            (false, "spec-draft-mtp-vocab") if mtp && number(s, 0, i32::MAX as u32) => {
                args.extend([flag, v.clone()])
            }
            (false, "kv-window" | "spec-draft-kv-window")
                if (k == "kv-window" || mtp) && (s == "auto" || number(s, 0, i32::MAX as u32)) =>
            {
                args.extend([flag, v.clone()])
            }
            (false, "limit-host-experts")
                if matches!(s, "auto" | "mirror") || number(s, 0, 4096) =>
            {
                args.extend([flag, v.clone()])
            }
            (false, "interactive-batch-size") if number(s, 1, i32::MAX as u32) => {
                args.extend([flag, v.clone()])
            }
            _ => {
                return Err(bad(&format!(
                    "Unsupported option, invalid value or unmet prerequisite: {flag}"
                )))
            }
        }
    }
    Ok(args)
}

pub(crate) fn check_flags(c: &InstanceConfig, caps: &EngineCapabilities) -> AppResult<()> {
    for (key, v) in &c.engine_options {
        let flag =
            if v == "off" && matches!(key.as_str(), "kv-unified-preempt" | "chat-input-special") {
                format!("--no-{key}")
            } else {
                format!("--{key}")
            };
        if !caps.supported_flags.contains(&flag) {
            return Err(AppError::new(
                "ENGINE_PARAMETER_UNSUPPORTED",
                format!("Unsupported option: {flag}"),
                false,
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn instance() -> InstanceConfig {
        InstanceConfig {
            id: "slot-a".into(),
            ..Default::default()
        }
    }
    #[test]
    fn cache_directory_is_private_to_the_instance_and_stable() {
        let dir = std::env::temp_dir().join(format!("lsm-prompt-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let root = dir.as_path();
        assert!(create_cache(root, "../escape").is_err());
        create_cache(root, "local_1").unwrap();
        create_cache(root, "local_1").unwrap();
        assert!(root.join("prompt-cache/local_1").is_dir());
        std::fs::write(root.join("prompt-cache/other"), "keep").unwrap();
        assert!(create_cache(root, "other").is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root, root.join("prompt-cache/link")).unwrap();
            assert!(create_cache(root, "link").is_err());
            std::fs::remove_file(root.join("prompt-cache/link")).unwrap();
        }
        std::fs::remove_file(root.join("prompt-cache/other")).unwrap();
        std::fs::remove_dir(root.join("prompt-cache/local_1")).unwrap();
        std::fs::remove_dir(root.join("prompt-cache")).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn controls_require_explicit_values_and_probed_flags() {
        let mut c = instance();
        assert!(arguments(&c).unwrap().is_empty());
        c.engine_options.insert("moe-cache-fit".into(), "on".into());
        assert_eq!(arguments(&c).unwrap(), ["--moe-cache-fit"]);
        assert!(check_flags(&c, &Default::default()).is_err());
        c.engine_options.insert("api-key".into(), "test".into());
        assert!(arguments(&c).is_err());
    }
    #[test]
    fn adaptive_mtp_bounds_and_custom_conflicts() {
        let mut c = instance();
        c.spec_type = "ngram-mod,draft-mtp".into();
        c.draft_tokens = 4;
        c.engine_options
            .insert("spec-draft-n-start".into(), "5".into());
        assert!(arguments(&c).is_err());
        c.engine_options
            .insert("spec-draft-n-start".into(), "3".into());
        assert!(arguments(&c).is_err());
        c.spec_type = "draft-mtp,draft-mtp-adaptive".into();
        assert!(arguments(&c).is_err());
        c.spec_type = "ngram-mod,draft-mtp-adaptive".into();
        assert_eq!(arguments(&c).unwrap(), ["--spec-draft-n-start", "3"]);
        c.engine_options.insert("spec-draft-n-min-adaptive".into(), "4".into());
        assert!(arguments(&c).is_err());
        c.engine_options.remove("spec-draft-n-min-adaptive");
        c.custom_args.push("--spec-draft-n-start=2".into());
        assert!(arguments(&c).is_err());
    }
    #[test]
    fn disk_and_gufo_controls_do_not_cross_engines() {
        let mut c = instance();
        c.engine_options.insert("cache-disk".into(), "on".into());
        c.cache_ram = 0;
        assert!(arguments(&c).is_err());
        c.cache_ram = 1024;
        let args = arguments(&c).unwrap();
        assert!(std::path::Path::new(&args[1]).ends_with("slot-a"));
        c.engine_kind = crate::gufo::EngineKind::Gufo;
        assert!(arguments(&c).is_err());
        c.engine_options.clear();
        c.engine_options
            .insert("cache-disk-max-age".into(), "24h".into());
        assert!(arguments(&c).is_err());
        c.gufo.cache_disk = true;
        assert_eq!(arguments(&c).unwrap(), ["--cache-disk-max-age", "24h"]);
        assert!(!age("24"));
        assert!(!age("0s"));
        assert!(!age("1天"));
    }
}
