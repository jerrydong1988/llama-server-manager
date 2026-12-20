//! Typed FastFlowLM process boundary. Never accept a caller-supplied executable or argv.
use crate::{
    gufo::EngineKind,
    models::{AppState, EngineInfo, InstanceConfig},
    security,
};
use serde_json::{json, Value};
use std::{
    io::{BufRead, Read},
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

fn engine(state: &AppState, id: &str) -> Result<EngineInfo, String> {
    let en = state
        .engines
        .lock()
        .unwrap()
        .iter()
        .find(|item| item.kind == EngineKind::FastFlowLm && item.id == id)
        .cloned()
        .ok_or("FastFlowLM engine is not registered")?;
    let root = security::require_authorized_engine_root(Path::new(&en.dir))?;
    let checked = security::require_path_within_root(Path::new(&en.exe), &root)?;
    if !cfg!(windows)
        || EngineKind::for_executable(&checked.to_string_lossy()) != EngineKind::FastFlowLm
    {
        return Err("Expected an authorized Windows flm.exe".into());
    }
    Ok(en)
}

pub fn ensure_port(port: u16) -> Result<(), String> {
    std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port))
        .map(drop)
        .map_err(|e| format!("FastFlowLM port {port}: {e}"))
}

pub fn validate_spec(
    config: &InstanceConfig,
    command: &[String],
    instance_id: &str,
) -> Result<(), String> {
    if !cfg!(windows)
        || config.id != instance_id
        || !config.engine_options.is_empty()
        || !config.api_prefix.is_empty()
        || !config.model_extra_files.is_empty()
        || config.hip_no_pinned
    {
        return Err("Invalid FastFlowLM launch identity".into());
    }
    crate::commands::server::validate_instance_id(instance_id).map_err(|e| e.to_string())?;
    let exe = command.first().ok_or("Missing flm.exe")?;
    let path = Path::new(exe);
    let dir =
        security::require_authorized_engine_root(path.parent().ok_or("Invalid engine path")?)?;
    security::require_path_within_root(path, &dir)?;
    let (_, _, args) =
        crate::fastflowlm::prepare(config.clone(), exe).map_err(|e| e.to_string())?;
    if args != command {
        return Err("FastFlowLM launch arguments do not match the configuration".into());
    }
    Ok(())
}

pub const CANCELLED: &str = "FastFlowLM operation cancelled. Refresh inventory before retry.";
static ACTIVE: std::sync::Mutex<Option<std::sync::Arc<std::sync::atomic::AtomicBool>>> =
    std::sync::Mutex::new(None);
struct Operation;
impl Drop for Operation {
    fn drop(&mut self) {
        *ACTIVE.lock().unwrap() = None;
    }
}
pub fn lock_store(writer: bool) -> Result<std::fs::File, String> {
    let parent = crate::utils::get_data_dir().join("fastflowlm");
    std::fs::create_dir_all(&parent).map_err(|err| err.to_string())?;
    security::require_path_within_root(&parent, &crate::utils::get_data_dir())?;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(parent.join("store.lock"))
        .map_err(|e| e.to_string())?;
    if writer {
        file.try_lock()
    } else {
        file.try_lock_shared()
    }
    .map_err(|_| "FastFlowLM store busy; stop instances or retry after the active task")?;
    Ok(file)
}

pub fn cancel() -> bool {
    if let Some(cancelled) = ACTIVE.lock().unwrap().as_ref() {
        cancelled.store(true, std::sync::atomic::Ordering::Release);
        true
    } else {
        false
    }
}

#[tauri::command]
pub fn flm_cancel() -> bool {
    cancel()
}

pub async fn operate(
    app: tauri::AppHandle,
    state: &AppState,
    id: String,
    action: String,
    tag: String,
    managed: bool,
    mirror: bool,
) -> Result<Value, String> {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use tauri::Emitter;
    let en = engine(state, &id)?;
    if !matches!(
        action.as_str(),
        "preview" | "pull" | "updates" | "update" | "check" | "remove"
    ) {
        return Err("Unsupported model action".into());
    }
    let write = !matches!(action.as_str(), "updates" | "preview");
    if !managed && write {
        return Err(
            "The shared FastFlowLM catalog is read-only. Use a Manager-owned store for changes."
                .into(),
        );
    }
    if action != "updates"
        && (tag.len() > 128
            || !tag.starts_with(|c: char| c.is_ascii_alphanumeric())
            || tag.contains("..")
            || !tag
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'.' | b'-' | b'_')))
    {
        return Err("Invalid FastFlowLM tag".into());
    }
    let root = if managed {
        managed_root().to_string_lossy().into_owned()
    } else {
        String::new()
    };
    let refs = state
        .instances
        .lock()
        .unwrap()
        .values()
        .filter(|c| crate::fastflowlm::is_flm(c))
        .map(|c| c.fastflowlm.clone())
        .collect::<Vec<_>>();
    let cancelled = Arc::new(AtomicBool::new(false));
    let guard = {
        let mut slot = ACTIVE.lock().unwrap();
        if slot.is_some() {
            return Err("FastFlowLM operation already running".into());
        }
        *slot = Some(cancelled.clone());
        Operation
    };
    tokio::task::spawn_blocking(move||{
        let _guard=guard;
        let _lease=if managed {Some(lock_store(write)?)}else{None};
        if managed && write{std::fs::create_dir_all(&root).map_err(|err|err.to_string())?;}
        if action=="updates"{return query(&en.exe,&root,&["list","--check-updates","--json"],120)}
        let before=inventory(&en.exe,&root)?;
        let ms=before["models"].as_array().ok_or("Missing model list")?;
        let model=ms.iter().find(|m|m["name"]==tag).ok_or("Unknown FLM tag")?;
        if action=="update" && (mirror || model["can_update"]!=true || model["installed"]!=true){return Err("Updates require a supported installed HF package".into())}
        if matches!(action.as_str(),"remove"|"check"|"update") {
            let refers=|t:&str| t==tag || ms.iter().any(|m|m["name"]==t && m["base_model"]==tag);
            let busy=refs.iter().filter(|f|f.model_root==root).any(|f|[&f.primary_tag,&f.embed,&f.asr,&f.decision].into_iter().chain(f.auto_models.iter()).any(|t|refers(t)));
            if action=="remove" && (busy || ms.iter().any(|m|m["base_model"]==tag && m["installed"]==true)){
                return Err("A model or instance still references this package".into())
            }
        }
        let mut cmd=command(&en.exe,&root)?;
        cmd.arg(match action.as_str(){"check"=>"check","remove"=>"remove",_=>"pull"}).arg(&tag);
        if action=="preview"{cmd.arg("--dry-run");}
        if action=="update"{cmd.arg("--update");}
        if mirror && action!="remove"{cmd.args(["--modelscope","1"]);}
        cmd.env("FLM_PROGRESS_JSON","1");
        if cancelled.load(Ordering::Acquire) { return Err(CANCELLED.into()); }
        let mut child=cmd.spawn().map_err(|err|err.to_string())?;
        let Some(pipe)=child.stdout.take() else{let _=child.kill();let _=child.wait();return Err("Missing output".to_string())};
        let (tx,rx)=std::sync::mpsc::sync_channel(1);
        let emit=app.clone();
        std::thread::spawn(move||{
            let mut log=String::new();
            let input=std::io::BufReader::new(pipe);
            for line in input.lines().map_while(Result::ok) {
                if let Some(data)=line.strip_prefix("@@FLM_PROGRESS@@ "){
                    if let Ok(obj)=serde_json::from_str::<Value>(data){
                        let _=emit.emit("flm-progress",json!({"percent":obj["percent"],"bytes":obj["overall_bytes_done"],"total":obj["overall_bytes_total"],"speed":obj["speed_bps"]}));
                    }
                }else if log.len()+line.len()<16384{log.push_str(&line);log.push('\n');}
            }
            let _=tx.send(log);
        });
        let start=Instant::now();
        loop{
            match child.try_wait(){
                Ok(Some(exit)) if exit.success()=>break,
                Ok(None) if !cancelled.load(Ordering::Acquire) && start.elapsed().as_secs()<24*3600=>std::thread::sleep(Duration::from_millis(150)),
                Ok(None) | Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    if cancelled.load(Ordering::Acquire) { return Err(CANCELLED.into()); }
                    return Err("FLM task timed out or stopped responding. Refresh inventory before retry.".into());
                }
                _=>return Err("FLM command failed".into())
            }
        }
        let output=rx.recv_timeout(Duration::from_secs(3)).map_err(|_|"Incomplete CLI output")?;
        if action=="preview"{return Ok(json!({"preview":output}))}
        let after=inventory(&en.exe,&root)?;
        let found=after["models"].as_array().and_then(|models|models.iter().find(|m|m["name"]==tag)).ok_or("Cannot verify catalog result")?;
        let installed=found["installed"]==true;
        if installed==(action=="remove") || (action=="check" && !output.contains("Model check completed successfully.")){
            return Err("FLM result not verified; inspect the catalog".into())
        }
        Ok(json!({"tag":tag,"installed":installed,"operation":action}))
    }).await.map_err(|err|err.to_string())?
}

#[tauri::command]
pub async fn flm_model_action(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    engine_id: String,
    action: String,
    tag: String,
    managed: bool,
    mirror: bool,
) -> crate::error::AppResult<Value> {
    operate(app, &state, engine_id, action, tag, managed, mirror)
        .await
        .map_err(Into::into)
}

pub fn managed_root() -> PathBuf {
    crate::utils::get_data_dir()
        .join("fastflowlm")
        .join("store")
}

fn resolve_root(value: &str) -> Result<Option<PathBuf>, String> {
    if value.is_empty() {
        return Ok(None);
    }
    let path = Path::new(value);
    if path == managed_root() {
        if path.exists() {
            security::require_path_within_root(path, &crate::utils::get_data_dir())?;
        }
        return Ok(Some(path.to_path_buf()));
    }
    security::require_authorized_model_root(path)?;
    Ok(Some(path.to_path_buf()))
}

#[cfg(windows)]
pub fn validate_roots(config: &InstanceConfig) -> Result<(), String> {
    let f = &config.fastflowlm;
    resolve_root(&f.model_root)?;
    if f.primary_role == "local" {
        let local = Path::new(&f.local_dir);
        security::require_authorized_model_root(local)?;
        security::require_path_within_root(local, Path::new(&f.model_root))?;
        if !local.join("model.q4nx").is_file() && !local.join("genai_config.json").is_file() {
            return Err("Expected a Q4NX or OGA package in the selected folder".into());
        }
    }
    if let Some(folder) = f.advanced.get("kv-spill-dir") {
        let allowed = crate::utils::get_data_dir()
            .join("fastflowlm")
            .join("spill")
            .join(&config.id);
        if Path::new(folder) != allowed {
            return Err("Select the per-instance FastFlowLM spill directory".into());
        }
        if allowed.exists() {
            security::require_path_within_root(&allowed, &crate::utils::get_data_dir())?;
        }
    }
    Ok(())
}

fn command(exe: &str, root: &str) -> Result<std::process::Command, String> {
    let mut cmd = crate::process_environment::external_command(exe);
    cmd.current_dir(Path::new(exe).parent().ok_or("Missing engine directory")?)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env("FLM_DISABLE_UPDATE_CHECK", "1")
        .env("FLM_DESKTOP_METADATA", "1")
        .env_remove("FLM_SHUTDOWN_EVENT")
        .env_remove("FLM_BACKEND")
        .env_remove("FLM_LOG_CONTENT");
    if let Some(root) = resolve_root(root)? {
        cmd.env("FLM_MODEL_PATH", crate::engine_process::launch_path(&root.to_string_lossy()));
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    Ok(cmd)
}

fn query(exe: &str, root: &str, args: &[&str], seconds: u64) -> Result<Value, String> {
    const LIMIT: u64 = 8 * 1024 * 1024;
    let mut p = command(exe, root)?
        .args(args)
        .spawn()
        .map_err(|e| e.to_string())?;
    let stdout = p.stdout.take().ok_or("No CLI output")?;
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut body = vec![];
        let read = stdout.take(LIMIT + 1).read_to_end(&mut body);
        let _ = tx.send(read.map(|_| body));
    });
    let start = Instant::now();
    loop {
        match p.try_wait() {
            Ok(Some(code)) => {
                let body = rx
                    .recv_timeout(Duration::from_secs(2))
                    .map_err(|_| "FLM output did not close")?
                    .map_err(|e| e.to_string())?;
                if body.len() as u64 > LIMIT {
                    return Err("FLM response exceeds 8 MiB".into());
                }
                if !code.success() && args[0] != "validate" {
                    return Err(format!("flm {} failed ({code})", args[0]));
                }
                return serde_json::from_slice(&body)
                    .map_err(|_| format!("Invalid JSON from flm {}", args[0]));
            }
            Ok(None) if start.elapsed() < Duration::from_secs(seconds) => {
                std::thread::sleep(Duration::from_millis(60))
            }
            _ => {
                let _ = p.kill();
                let _ = p.wait();
                return Err("FLM command timed out".into());
            }
        }
    }
}

pub fn inventory(exe: &str, root: &str) -> Result<Value, String> {
    let mut data = query(exe, root, &["list", "--json", "--filter", "all"], 60)?;
    let items = data["models"].as_array_mut().ok_or("Invalid FLM catalog")?;
    for m in items {
        m.as_object_mut()
            .ok_or("Invalid model record")?
            .retain(|k, _| {
                matches!(
                    k.as_str(),
                    "name"
                        | "installed"
                        | "details"
                        | "label"
                        | "model_kind"
                        | "backend"
                        | "available_backends"
                        | "platform"
                        | "base_model"
                        | "default_context_length"
                        | "size"
                        | "can_update"
                        | "vlm"
                        | "asr"
                        | "backend_provider"
                )
            });
    }
    Ok(data)
}

#[cfg(windows)]
fn role(m: &Value) -> &'static str {
    let has = |label: &str| {
        m["label"]
            .as_array()
            .is_some_and(|a| a.iter().any(|k| k == label))
    };
    let family = m["details"]["family"].as_str().unwrap_or("");
    if has("transcription")
        || family.starts_with("whisper")
        || family == "r2t2"
        || family.starts_with("cohere-transcribe")
        || family.starts_with("parakeet-tdt")
    {
        "asr"
    } else if has("decision") {
        "decision"
    } else if m["model_kind"] == "embedding" || has("embeddings") || has("embedding") {
        "embedding"
    } else if m["model_kind"] == "rerank" || has("reranking") || has("rerank") {
        "rerank"
    } else {
        "chat"
    }
}
#[cfg(windows)]
fn check_models(c: &InstanceConfig, list: &Value) -> Result<(), String> {
    let f = &c.fastflowlm;
    let models = list["models"].as_array().ok_or("Invalid inventory")?;
    let find = |tag: &str| {
        models
            .iter()
            .find(|m| m["name"] == tag && m["installed"] == true)
    };
    let tags = [
        (&f.primary_tag, f.primary_role.as_str()),
        (&f.asr, "asr"),
        (&f.embed, "embedding"),
        (&f.decision, "decision"),
    ];
    for (tag, kind) in tags
        .into_iter()
        .chain(f.auto_models.iter().map(|t| (t, "chat")))
    {
        if tag.is_empty() {
            continue;
        }
        let Some(m) = find(tag) else {
            return Err(format!("FastFlowLM model not installed: {tag}"));
        };
        if role(m) != kind {
            return Err(format!("Wrong model role for {tag}: expected {kind}"));
        }
        if let Some(base) = m["base_model"].as_str().filter(|s| !s.is_empty()) {
            if find(base).is_none() {
                return Err(format!("Missing base model {base} for {tag}"));
            }
        }
        if kind == "chat"
            && !f.backend.is_empty()
            && !m["available_backends"]
                .as_array()
                .is_some_and(|a| a.iter().any(|b| b == &f.backend))
        {
            return Err(format!("Backend unavailable for {tag}"));
        }
        if kind == "chat"
            && f.advanced.contains_key("kv-cache-bits")
            && ((f.backend != "core" && !(f.backend.is_empty() && m["backend"] == "core"))
                || (f.advanced["kv-cache-bits"] == "8" && m["platform"] != "aie4"))
        {
            return Err("KV precision requires a compatible Core backend and device".into());
        }
    }
    Ok(())
}

#[cfg(windows)]
pub fn preflight(c: &InstanceConfig, exe: &str) -> Result<(), String> {
    validate_roots(c)?;
    let f = &c.fastflowlm;
    if let Some(folder) = f.advanced.get("kv-spill-dir") {
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        security::require_path_within_root(Path::new(folder), &crate::utils::get_data_dir())?;
    }
    check_models(c, &inventory(exe, &f.model_root)?)
}

pub async fn catalog(state: &AppState, id: &str, root: String) -> Result<Value, String> {
    let en = engine(state, id)?;
    tokio::task::spawn_blocking(move || {
        let mut data = inventory(&en.exe, &root)?;
        data["validation"] =
            query(&en.exe, &root, &["validate", "--json"], 30).unwrap_or(Value::Null);
        data["managedRoot"] = json!(managed_root());
        Ok(data)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn flm_catalog(
    state: tauri::State<'_, AppState>,
    engine_id: String,
    root: String,
) -> crate::error::AppResult<Value> {
    catalog(state.inner(), &engine_id, root)
        .await
        .map_err(Into::into)
}

pub async fn status(config: InstanceConfig) -> Result<Value, String> {
    if !crate::fastflowlm::is_flm(&config) || config.host != "127.0.0.1" {
        return Err("No managed FastFlowLM instance".into());
    }
    tokio::task::spawn_blocking(move || {
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| e.to_string())?;
        let endpoint = format!("http://127.0.0.1:{}", config.port);
        let mut data = crate::flm_status::read_status(&client, &endpoint)?;
        data["ready"] = json!(crate::flm_status::ready(
            &data["health"],
            &data["ps"],
            &config
        ));
        for key in ["asr", "embed", "decision", "rerank"] {
            data["roles"][key] = json!(crate::flm_status::role_ready(&data["ps"], &config, key));
        }
        Ok(data)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn flm_status_snapshot(
    state: tauri::State<'_, AppState>,
    instance_id: String,
) -> crate::error::AppResult<Value> {
    status(crate::commands::server::running_launch_config(
        &state,
        &instance_id,
    )?)
    .await
    .map_err(Into::into)
}
