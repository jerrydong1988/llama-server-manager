use super::*;
use std::{
    fs, io,
    net::{Ipv4Addr, TcpListener},
};
pub(crate) struct SpawnPlan {
    pub cwd: String,
    pub engine_env: Vec<(String, String)>,
    pub api_env: Vec<(String, String)>,
    pub lease: fs::File,
}
pub(crate) fn spawn_plan(c: &InstanceConfig, cmd: &[String]) -> io::Result<SpawnPlan> {
    launch(c, cmd).map_err(io::Error::other)
}
fn launch(c: &InstanceConfig, cmd: &[String]) -> Result<SpawnPlan, String> {
    validate_spec(c, cmd, &c.id)?;
    let b = Installation::from_exe(&cmd[0])?;
    if b.digest != c.qwenox.manifest_sha256 {
        return Err("Qwenox runtime changed".into());
    }
    b.verify_package()?;
    let cwd = directory(c);
    let dir = crate::utils::get_data_dir().join("qwenox");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let lock_name = format!(
        "{:x}",
        <sha2::Sha256 as sha2::Digest>::digest(
            crate::path_utils::path_identity_key(&b.root).as_bytes()
        )
    );
    let lease = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join(format!("{lock_name}.lock")))
        .map_err(|e| e.to_string())?;
    fs2::FileExt::try_lock_exclusive(&lease)
        .map_err(|_| "该 Qwenox 安装已有实例在运行 / Qwenox installation in use")?;
    let memory = b.estimate(c)?;
    if memory["available"] != true || memory["allowed"] != true {
        return Err(format!(
            "Qwenox: {}",
            memory["error"]
                .as_str()
                .unwrap_or("Model could not be validated")
        ));
    }
    let q = &c.qwenox;
    if memory["within_arena_budget"] != true && !q.allow_over_budget {
        return Err(
            "Qwenox 超出主显存池预算，请减小上下文或确认共享内存分配 / memory budget exceeded"
                .into(),
        );
    }
    let gb = memory["budget_gib"]
        .as_f64()
        .filter(|n| *n >= 1.0)
        .ok_or("Invalid Qwenox memory plan")?;
    for port in [internal_port(c), c.port] {
        let _listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
            .map_err(|_| format!("Qwenox 端口已占用 / port busy: {port}"))?;
    }
    let key = format!(
        "{:x}",
        <sha2::Sha256 as sha2::Digest>::digest(format!(
            "{}|{}|{}|{}|{}|{}|{}|{}|{}",
            b.version,
            c.model_path,
            c.mmproj_path,
            q.mtp_path,
            q.ngram_path,
            q.overlay_path,
            q.tokenizer_path,
            c.ctx_size,
            q.rope_factor
        ))
    );
    let cache = cwd.join("snapshots").join(&key);
    for path in [
        cwd.clone(),
        cwd.join("data"),
        cwd.join("snapshots"),
        cache.clone(),
    ] {
        fs::create_dir_all(&path).map_err(|e| e.to_string())?;
        security::require_path_within_root(&path, &dir)?;
    }
    let mut env = BTreeMap::<String, String>::new();
    for (name, value) in [
        ("KV_TYPE", "bf16".into()),
        ("MTP_KV_TYPE", "bf16".into()),
        ("KV_PAGED", "1".into()),
        ("KV_POOL_TOKENS", pool(c).to_string()),
        ("PARALLEL", c.parallel.to_string()),
        ("ARENA_CAP_GB", gb.to_string()),
        ("RCKPT_MAX", q.ram_checkpoints.to_string()),
        ("KVSNAP", u8::from(q.disk_cache_gib > 0).to_string()),
        ("KVSNAP_MAX_GB", q.disk_cache_gib.to_string()),
        ("KVSNAP_DIR", cache.to_string_lossy().into_owned()),
        ("ROUTER_Q8", u8::from(q.router_q8).to_string()),
        ("ROPE_FACTOR", q.rope_factor.to_string()),
        (
            "ROPE_ORIGINAL_CTX",
            if q.family == "35b" {
                "1048576"
            } else {
                "262144"
            }
            .into(),
        ),
    ] {
        env.insert(format!("QWENOX_{name}"), value);
    }
    if q.ram_checkpoints == 0 {
        env.insert("QWENOX_RCKPT".into(), "0".into());
    }
    if q.prefill_chunk > 0 {
        env.insert("QWENOX_PREFILL_CHUNK".into(), q.prefill_chunk.to_string());
    }
    if q.mtp_gamma > 0 {
        env.insert("QWENOX_SPEC_GAMMA".into(), q.mtp_gamma.to_string());
    }
    if q.drafter != "auto" {
        env.insert("QWENOX_DRAFTER".into(), q.drafter.clone());
    }
    if is_gguf(c) {
        env.insert(
            "QWENOX_GGUF_MTP".into(),
            if q.mtp_path.is_empty() {
                "none".into()
            } else {
                q.mtp_path.clone()
            },
        );
        env.insert("QWENOX_GGUF_NATIVE".into(), q.gguf_native.clone());
    }
    if q.mtp_path.is_empty() {
        env.insert("QWENOX_NOSPEC".into(), "1".into());
    }
    for (name, lib) in [
        ("ROCBLAS_TENSILE_LIBPATH", "rocblas"),
        ("HIPBLASLT_TENSILE_LIBPATH", "hipblaslt"),
    ] {
        env.insert(
            name.into(),
            crate::engine_process::launch_path(
                &b.dir
                    .join(lib)
                    .join("library")
                    .join("gfx1151")
                    .to_string_lossy(),
            ),
        );
    }
    let api_env = vec![
        ("GDEC_API_KEY".into(), c.api_key.clone()),
        (
            "GDEC_API_ADMIN_KEY".into(),
            uuid::Uuid::new_v4().simple().to_string(),
        ),
        ("GDEC_API_MAX_IMAGES".into(), q.max_images.to_string()),
        ("GDEC_REQSTAT".into(), "1".into()),
        (
            "GDEC_API_FIRST_TOKEN_TIMEOUT_S".into(),
            q.startup_timeout_seconds.to_string(),
        ),
        (
            "GDEC_API_TOKCACHE_FILE".into(),
            if q.token_cache {
                format!("data/tokens-{key}.bin")
            } else {
                String::new()
            },
        ),
        ("GDEC_ROPE_FACTOR".into(), q.rope_factor.to_string()),
        (
            "GDEC_ROPE_ORIGINAL_CTX".into(),
            env["QWENOX_ROPE_ORIGINAL_CTX"].clone(),
        ),
        ("TOKENIZER_DIR".into(), q.tokenizer_path.clone()),
        ("QWENOX_API_CORS".into(), "0".into()),
    ];
    let mut plan = SpawnPlan {
        cwd: cwd.to_string_lossy().into_owned(),
        engine_env: env.into_iter().collect(),
        api_env,
        lease,
    };
    if !q.token_cache {
        plan.api_env.push(("GDEC_API_TOKCACHE".into(), "0".into()));
    }
    Ok(plan)
}
