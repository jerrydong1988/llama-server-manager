pub mod autostart;
mod compatibility;
#[cfg(all(windows, test))]
#[path = "../../windows/desktop_exit.rs"]
mod desktop_exit;
#[cfg(windows)]
#[allow(dead_code)]
#[path = "../../windows/host_events.rs"]
mod host_events;
#[cfg(windows)]
#[allow(dead_code)]
#[path = "../../windows/host_files.rs"]
mod host_files;
mod live_upgrade;
pub mod protocol;
mod reconcile;
mod supervisor;
mod transport;
pub mod update;

use fs2::FileExt;
use protocol::{
    RuntimeCommand, RuntimeReply, RuntimeRequest, RuntimeResponse, RuntimeServiceStatus,
    RUNTIME_PROTOCOL_VERSION,
};
use std::fs::OpenOptions;
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use supervisor::{start_runtime_maintenance, start_watchdog, RuntimeSupervisor};

pub use protocol::{RuntimeCheckpointLaunchSpec, RuntimeLaunchSpec};

static CONFIG_REVISION: AtomicU64 = AtomicU64::new(0);
static CONFIG_CHANGE_GENERATION: AtomicU64 = AtomicU64::new(1);
static CONFIG_SYNCED_GENERATION: AtomicU64 = AtomicU64::new(0);
static CONFIG_SYNC_NOTIFY: tokio::sync::Notify = tokio::sync::Notify::const_new();
static RUNTIME_READY: AtomicBool = AtomicBool::new(false);
static DEFERRED_RUNTIME: AtomicBool = AtomicBool::new(false);
static LIVE_RATES_AVAILABLE: AtomicBool = AtomicBool::new(false);
static APP_SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);
static RUNTIME_START_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static APP_CONFIG_SYNC_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
const MAX_RUNTIME_SERVICE_LOG_BYTES: u64 = 4 * 1024 * 1024;
const RETAINED_RUNTIME_SERVICE_LOG_BYTES: u64 = 1024 * 1024;

pub(crate) fn maintain_runtime_service_log() -> Result<u64, String> {
    crate::artifact_maintenance::compact_regular_file_tail(
        &transport::service_log_path(),
        MAX_RUNTIME_SERVICE_LOG_BYTES,
        RETAINED_RUNTIME_SERVICE_LOG_BYTES,
    )
}

fn has_required_runtime_capabilities(status: &RuntimeServiceStatus) -> bool {
    status.protocol_version == RUNTIME_PROTOCOL_VERSION && compatibility::REQUIRED.iter().all(|required| {
        status
            .capabilities
            .iter()
            .any(|capability| capability.as_str() == *required)
    })
}

pub fn next_config_revision() -> u64 {
    let wall_clock = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(1);
    let mut current = CONFIG_REVISION.load(Ordering::Acquire);
    loop {
        let next = wall_clock.max(current.saturating_add(1));
        match CONFIG_REVISION.compare_exchange(current, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return next,
            Err(actual) => current = actual,
        }
    }
}

pub fn mark_config_sync_pending() -> u64 {
    let generation = CONFIG_CHANGE_GENERATION.fetch_add(1, Ordering::AcqRel) + 1;
    CONFIG_SYNC_NOTIFY.notify_one();
    generation
}

pub fn mark_config_sync_complete(generation: u64) {
    CONFIG_SYNCED_GENERATION.fetch_max(generation, Ordering::AcqRel);
}

fn config_sync_pending() -> bool {
    CONFIG_CHANGE_GENERATION.load(Ordering::Acquire)
        > CONFIG_SYNCED_GENERATION.load(Ordering::Acquire)
}

pub fn manages_instances() -> bool {
    true
}

pub fn persisted_managed_instance_ids() -> std::collections::HashSet<String> {
    let primary = transport::runtime_state_path();
    [primary.clone(), primary.with_extension("json.bak")]
        .into_iter()
        .find_map(|path| {
            std::fs::read_to_string(path).ok().and_then(|json| {
                serde_json::from_str::<protocol::PersistedRuntimeState>(&json).ok()
            })
        })
        .map(|state| {
            state
                .running
                .into_keys()
                .chain(state.desired_instances.into_keys())
                .collect()
        })
        .unwrap_or_default()
}

pub async fn start_instance(
    spec: RuntimeLaunchSpec,
) -> Result<crate::models::RunningInstance, String> {
    match call_recovering(RuntimeCommand::StartInstance {
        spec: Box::new(spec),
    })
    .await?
    {
        RuntimeReply::Instance(running) => Ok(*running),
        _ => Err("runtime service returned an unexpected instance response".into()),
    }
}

pub(crate) async fn stop_idle_instance(instance_id: String, guard: crate::commands::server::service_ops::IdleGuard) -> Result<(), String> {
    match call(RuntimeCommand::StopIdleInstance { instance_id, guard }).await? {
        RuntimeReply::Ack => Ok(()),
        _ => Err("runtime service returned an unexpected stop response".into()),
    }
}

pub async fn stop_instance(instance_id: String) -> Result<(), String> {
    match call_recovering(RuntimeCommand::StopInstance { instance_id }).await? {
        RuntimeReply::Ack => Ok(()),
        _ => Err("runtime service returned an unexpected stop response".into()),
    }
}

pub async fn checkpoint_statuses(
) -> Result<std::collections::HashMap<String, crate::checkpoint::CheckpointStatus>, String> {
    // Startup hydration must join the same authenticated handoff as the bridge,
    // rather than racing an old daemon while the installer replaces it.
    Ok(ensure_runtime_service().await?.checkpoints)
}

pub async fn clear_checkpoint(
    instance_id: String,
) -> Result<crate::checkpoint::CheckpointStatus, String> {
    match call_recovering(RuntimeCommand::ClearCheckpoint { instance_id }).await? {
        RuntimeReply::CheckpointStatus(status) => Ok(status),
        _ => Err("runtime service returned an unexpected checkpoint response".into()),
    }
}

pub async fn clear_last_error() -> Result<(), String> {
    match call_recovering(RuntimeCommand::ClearLastError).await? {
        RuntimeReply::Ack => Ok(()),
        _ => Err("runtime service returned an unexpected error acknowledgement response".into()),
    }
}

pub async fn start_proxy() -> Result<crate::models::ProxyStatus, String> {
    match call_recovering(RuntimeCommand::StartProxy).await? {
        RuntimeReply::ProxyStatus(status) => Ok(status),
        _ => Err("runtime service returned an unexpected proxy response".into()),
    }
}

pub async fn stop_proxy() -> Result<crate::models::ProxyStatus, String> {
    match call_recovering(RuntimeCommand::StopProxy).await? {
        RuntimeReply::ProxyStatus(status) => Ok(status),
        _ => Err("runtime service returned an unexpected proxy response".into()),
    }
}

pub async fn set_background_enabled(enabled: bool) -> Result<RuntimeServiceStatus, String> {
    match call_recovering(RuntimeCommand::SetBackgroundEnabled { enabled }).await? {
        RuntimeReply::Status(status) => Ok(*status),
        _ => Err("runtime service returned an unexpected background response".into()),
    }
}

pub async fn sync_config(
    revision: u64,
    proxy_config: crate::models::ProxyConfig,
    instances: std::collections::HashMap<String, crate::models::InstanceConfig>,
) -> Result<(), String> {
    let command = RuntimeCommand::SyncConfig {
        revision,
        proxy_config: proxy_config.clone(),
        instances: instances.clone(),
    };
    let reply = match call_recovering(command).await {
        Ok(reply) => reply,
        Err(error) if error.contains("stale runtime configuration revision") => {
            let status = match call_recovering(RuntimeCommand::GetStatus).await? {
                RuntimeReply::Status(status) => *status,
                _ => return Err("runtime service returned an unexpected status response".into()),
            };
            call_recovering(RuntimeCommand::SyncConfig {
                revision: next_config_revision().max(status.config_revision.saturating_add(1)),
                proxy_config,
                instances,
            })
            .await?
        }
        Err(error) => return Err(error),
    };
    match reply {
        RuntimeReply::Ack => Ok(()),
        _ => Err("runtime service returned an unexpected configuration response".into()),
    }
}

pub async fn sync_app_config(state: &crate::models::AppState) -> Result<(), String> {
    let _sync = APP_CONFIG_SYNC_LOCK.lock().await;
    let proxy_config = state.proxy_config.lock().unwrap().clone();
    let instances = state.instances.lock().unwrap().clone();
    sync_config(next_config_revision(), proxy_config, instances).await
}

pub async fn prepare_background_detach(
    state: &crate::models::AppState,
) -> Result<RuntimeServiceStatus, String> {
    let _sync = APP_CONFIG_SYNC_LOCK.lock().await;
    let current = ensure_runtime_service().await?;
    let gui_running = state.running.lock().unwrap().clone();
    let mut gui_ids = gui_running.keys().cloned().collect::<Vec<_>>();
    let mut runtime_ids = current.running.keys().cloned().collect::<Vec<_>>();
    gui_ids.sort();
    runtime_ids.sort();
    if gui_ids != runtime_ids {
        return Err(format!(
            "后台接管前运行状态尚未同步：界面 [{}]，后台 [{}]；请等待状态刷新后重试",
            gui_ids.join(", "),
            runtime_ids.join(", ")
        ));
    }
    let proxy_config = state.proxy_config.lock().unwrap().clone();
    let instances = state.instances.lock().unwrap().clone();
    let revision = next_config_revision().max(current.config_revision.saturating_add(1));
    match call_recovering(RuntimeCommand::PrepareBackgroundDetach {
        revision,
        proxy_config,
        instances,
        // The daemon may have been upgraded and restarted by ensure_runtime_service,
        // so its freshly authenticated process identities are authoritative here.
        expected_running: current.running,
    })
    .await?
    {
        RuntimeReply::Status(status) => Ok(*status),
        _ => Err("runtime service returned an unexpected background detach response".into()),
    }
}

pub async fn heartbeat() -> Result<RuntimeServiceStatus, String> {
    match call(RuntimeCommand::Heartbeat {
        gui_pid: std::process::id(),
    })
    .await?
    {
        RuntimeReply::Status(status) => {
            if DEFERRED_RUNTIME.load(Ordering::Acquire) && !has_live_work(&status) {
                return ensure_runtime_service().await;
            }
            Ok(*status)
        }
        _ => Err("runtime service returned an unexpected heartbeat response".into()),
    }
}

/// Observe the existing shutdown on a separate authenticated connection. A
/// missed progress packet must never retry, cancel or postpone the shutdown.
pub async fn shutdown_with_progress(app: &tauri::AppHandle) -> Result<(), String> {
    use tauri::Emitter;
    let watch = async {
        let mut previous = None;
        loop {
            tokio::time::sleep(Duration::from_millis(180)).await;
            let Ok(RuntimeReply::ExitProgress(Some(progress))) =
                call_unchecked(RuntimeCommand::ExitProgress).await
            else {
                continue;
            };
            if previous.as_ref() != Some(&progress) {
                let _ = app.emit("runtime-exit-progress", &progress);
                previous = Some(progress);
            }
        }
    };
    tokio::select! {
        result = shutdown(true) => result,
        _ = watch => unreachable!(),
    }
}

pub async fn shutdown(stop_instances: bool) -> Result<(), String> {
    APP_SHUTTING_DOWN.store(true, Ordering::Release);
    // Finish any startup already in flight before stopping its daemon. The app
    // bridge must not recreate it between the shutdown ACK and app exit.
    let _transition = RUNTIME_START_LOCK.lock().await;
    let result = match call(RuntimeCommand::Shutdown { stop_instances }).await {
        Ok(RuntimeReply::Ack) => {
            RUNTIME_READY.store(false, Ordering::Release);
            Ok(())
        }
        Ok(_) => Err("runtime service returned an unexpected shutdown response".into()),
        Err(error) => Err(error),
    };
    if result.is_err() {
        APP_SHUTTING_DOWN.store(false, Ordering::Release);
        CONFIG_SYNC_NOTIFY.notify_one();
    }
    result
}

pub fn is_runtime_service_invocation() -> bool {
    std::env::args_os().any(|argument| argument == "--runtime-service")
}

pub fn configure_runtime_data_dir_from_args() -> Result<(), String> {
    let mut arguments = std::env::args_os();
    while let Some(argument) = arguments.next() {
        if argument == "--runtime-data-dir" {
            let path = arguments
                .next()
                .ok_or_else(|| "--runtime-data-dir requires a path".to_string())?;
            return crate::utils::set_data_dir_override(std::path::PathBuf::from(path));
        }
    }
    Ok(())
}

fn is_runtime_autostart_invocation() -> bool {
    std::env::args_os().any(|argument| argument == "--autostart")
}

fn runtime_registration_enabled() -> bool {
    // The cross-process smoke test uses an isolated data directory and must not
    // write a real login item into the developer's OS account.
    #[cfg(debug_assertions)]
    if std::env::var_os("LSM_RUNTIME_TEST_LOGIN_REGISTERED").as_deref()
        == Some(std::ffi::OsStr::new("1"))
    {
        return true;
    }
    autostart::is_runtime_autostart_enabled().unwrap_or(false)
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    let mut difference = left.len() ^ right.len();
    for index in 0..left.len().max(right.len()) {
        let left_byte = left.get(index).copied().unwrap_or(0);
        let right_byte = right.get(index).copied().unwrap_or(0);
        difference |= usize::from(left_byte ^ right_byte);
    }
    difference == 0
}

fn load_or_create_control_token() -> Result<String, String> {
    let path = transport::control_token_path();
    let parent = path
        .parent()
        .ok_or_else(|| "runtime token path has no parent directory".to_string())?;
    std::fs::create_dir_all(parent)
        .map_err(|error| format!("failed to create runtime directory: {error}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))
            .map_err(|error| format!("failed to protect runtime directory: {error}"))?;
    }
    let lock_path = parent.join("control-token.lock");
    let token_lock = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|error| format!("failed to open runtime token lock: {error}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&lock_path, std::fs::Permissions::from_mode(0o600))
            .map_err(|error| format!("failed to protect runtime token lock: {error}"))?;
    }
    let lock_deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        match FileExt::try_lock_exclusive(&token_lock) {
            Ok(()) => break,
            Err(error)
                if error.raw_os_error() == fs2::lock_contended_error().raw_os_error()
                    && std::time::Instant::now() < lock_deadline =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) if error.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {
                return Err("timed out acquiring runtime token lock".into());
            }
            Err(error) => {
                return Err(format!("failed to acquire runtime token lock: {error}"));
            }
        }
    }

    match std::fs::read_to_string(&path) {
        Ok(token) if token.trim().len() >= 32 => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
                    .map_err(|error| format!("failed to protect runtime control token: {error}"))?;
            }
            return Ok(token.trim().to_string());
        }
        Ok(_) => std::fs::remove_file(&path)
            .map_err(|error| format!("failed to replace invalid runtime control token: {error}"))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("failed to read runtime control token: {error}")),
    }
    let token = format!("{}{}", uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&path)
        .map_err(|error| format!("failed to create runtime control token: {error}"))?;
    file.write_all(token.as_bytes())
        .map_err(|error| format!("failed to write runtime control token: {error}"))?;
    file.sync_all()
        .map_err(|error| format!("failed to sync runtime control token: {error}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .map_err(|error| format!("failed to protect runtime control token: {error}"))?;
    }
    Ok(token)
}

fn load_control_token() -> Result<String, String> {
    let token = std::fs::read_to_string(transport::control_token_path())
        .map_err(|error| format!("failed to read runtime control token: {error}"))?;
    let token = token.trim();
    if token.len() < 32 {
        return Err("runtime control token is invalid".into());
    }
    Ok(token.to_string())
}

fn rotate_control_token() -> Result<String, String> {
    let token = format!("{}{}", uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    crate::persistence::atomic_write(&transport::control_token_path(), token.as_bytes(), None)
        .map_err(|error| format!("failed to rotate runtime control token: {error}"))?;
    Ok(token)
}

async fn call_with_token(token: String, command: RuntimeCommand) -> Result<RuntimeReply, String> {
    let request = RuntimeRequest {
        protocol_version: RUNTIME_PROTOCOL_VERSION,
        request_id: uuid::Uuid::new_v4().to_string(),
        token,
        command,
    };
    let response = transport::send_request(&request).await?;
    if let Some(error) = response.error {
        return Err(error);
    }
    response
        .reply
        .ok_or_else(|| "runtime service returned an empty response".to_string())
}

pub async fn call(command: RuntimeCommand) -> Result<RuntimeReply, String> {
    let _permit = update::request_permit().await?;
    call_unchecked(command).await
}

async fn call_unchecked(command: RuntimeCommand) -> Result<RuntimeReply, String> {
    call_with_token(load_control_token()?, command).await
}

async fn call_recovering(command: RuntimeCommand) -> Result<RuntimeReply, String> {
    let _permit = update::request_permit().await?;
    if !RUNTIME_READY.load(Ordering::Acquire) {
        ensure_runtime_service_inner().await?;
    }

    match call_unchecked(command.clone()).await {
        Ok(reply) => Ok(reply),
        Err(first_error) => {
            if first_error == live_upgrade::RETIRING {
                RUNTIME_READY.store(false, Ordering::Release);
                ensure_runtime_service_inner().await?;
                return call_unchecked(command).await;
            }
            let service_is_reachable = match load_control_token() {
                Ok(token) => ping_with_token(token).await,
                Err(_) => false,
            };
            if service_is_reachable {
                return Err(first_error);
            }

            RUNTIME_READY.store(false, Ordering::Release);
            ensure_runtime_service_inner().await?;
            call_unchecked(command).await.map_err(|retry_error| {
                format!(
                    "runtime request failed ({first_error}); recovery retry failed: {retry_error}"
                )
            })
        }
    }
}

pub async fn runtime_status() -> Result<RuntimeServiceStatus, String> {
    let _permit = update::request_permit().await?;
    runtime_status_unchecked().await
}

async fn runtime_status_unchecked() -> Result<RuntimeServiceStatus, String> {
    match call_unchecked(RuntimeCommand::GetStatus).await? {
        RuntimeReply::Status(status) => Ok(*status),
        _ => Err("runtime service returned an unexpected status response".into()),
    }
}

#[tauri::command]
pub async fn get_runtime_service_status() -> crate::error::AppResult<serde_json::Value> {
    Ok(ensure_runtime_service()
        .await
        .map(|status| runtime_status_payload(&status, None))?)
}

#[tauri::command]
pub async fn clear_runtime_service_error() -> crate::error::AppResult<()> {
    Ok(clear_last_error().await?)
}

async fn ping_with_token(token: String) -> bool {
    matches!(
        call_with_token(token, RuntimeCommand::Ping).await,
        Ok(RuntimeReply::Pong)
    )
}

fn runtime_image() -> Result<std::path::PathBuf, String> {
    let executable = std::env::current_exe()
        .map_err(|error| format!("failed to locate runtime executable: {error}"))?;
    #[cfg(windows)]
    {
        live_upgrade::launch_image(&executable)
    }
    #[cfg(not(windows))]
    {
        Ok(executable)
    }
}

fn spawn_runtime_process(executable: &std::path::Path, autostart: bool) -> Result<(), String> {
    let log_path = transport::service_log_path();
    if let Some(parent) = log_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("failed to create runtime log directory: {error}"))?;
    }
    maintain_runtime_service_log()?;
    let mut log_options = OpenOptions::new();
    log_options.create(true).append(true);
    let stdout = log_options
        .open(&log_path)
        .map_err(|error| format!("failed to open runtime service log: {error}"))?;
    let stderr = stdout
        .try_clone()
        .map_err(|error| format!("failed to clone runtime service log: {error}"))?;
    let mut command = Command::new(executable);
    #[cfg(windows)]
    command.current_dir(executable.parent().ok_or("runtime image has no installation directory")?);
    if autostart {
        command.arg("--autostart");
    }
    command
        .arg("--runtime-service")
        .arg("--runtime-data-dir")
        .arg(crate::utils::get_data_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW already detaches the daemon from the GUI console.
        // NEW_PROCESS_GROUP additionally disables Ctrl+C in descendants.
        command.creation_flags(0x08000000);
    }
    #[cfg(unix)]
    unsafe {
        use std::os::unix::process::CommandExt;
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = command
        .spawn()
        .map_err(|error| format!("failed to start runtime service: {error}"))?;
    #[cfg(unix)]
    {
        // `Child` does not wait on drop. Keep one lightweight reaper so an unexpectedly short-lived
        // detached runtime service cannot remain as a zombie until the desktop process exits.
        std::thread::spawn(move || {
            let mut child = child;
            let _ = child.wait();
        });
    }
    #[cfg(not(unix))]
    drop(child);
    Ok(())
}

fn append_runtime_startup_failure(error: &str) {
    let log_path = transport::service_log_path();
    let Some(parent) = log_path.parent() else {
        return;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    let _ = maintain_runtime_service_log();
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    let Ok(mut log) = options.open(log_path) else {
        return;
    };
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let _ = writeln!(log, "[{timestamp}] runtime service startup failed: {error}");
    let _ = log.sync_all();
}

pub async fn ensure_runtime_service() -> Result<RuntimeServiceStatus, String> {
    let _permit = update::request_permit().await?;
    ensure_runtime_service_inner().await
}

// A previous GUI/runtime can still be exiting after an MSI replacement. Recheck
// the OS lock on every retry; endpoint failure alone never proves it is free.
async fn wait_for_existing_runtime(
    token: &mut String,
    timeout: Duration,
) -> Result<Option<std::fs::File>, String> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if let Some(lock) = transport::acquire_runtime_lock()? {
            return Ok(Some(lock));
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let probe = tokio::time::timeout(
            remaining.min(Duration::from_secs(3)),
            call_with_token(token.clone(), RuntimeCommand::Ping),
        )
        .await;
        if matches!(probe, Ok(Ok(RuntimeReply::Pong))) {
            return Ok(None);
        }
        if tokio::time::Instant::now() >= deadline {
            let detail = match probe {
                Ok(Err(error)) => error,
                Ok(Ok(_)) => "unexpected runtime ping response".into(),
                Err(_) => "runtime ping timed out".into(),
            };
            return Err(format!(
                "runtime lock is held but the authenticated service is unavailable: {detail}"
            ));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        *token = load_control_token()?;
    }
}

fn has_live_work(status: &RuntimeServiceStatus) -> bool {
    !status.running.is_empty()
        || status.desired_instance_count > 0
        || status.proxy.in_flight_requests > 0
        || status
            .proxy
            .admission
            .as_ref()
            .is_some_and(|a| a.queued > 0)
}

fn supports_live_rates(status: &RuntimeServiceStatus) -> bool {
    status.capabilities.iter().any(|cap| cap == protocol::LIVE_RATES)
}

// Never start, recover or synchronize the daemon on behalf of a display poll.
// A retained older host continues serving and the UI falls back to normal frames.
#[tauri::command]
pub async fn get_live_inference() -> Option<Vec<crate::commands::live_rates::LiveView>> {
    if APP_SHUTTING_DOWN.load(Ordering::Acquire) || !LIVE_RATES_AVAILABLE.load(Ordering::Acquire) {
        return None;
    }
    match tokio::time::timeout(Duration::from_millis(650), call(RuntimeCommand::LiveRates)).await {
        Ok(Ok(RuntimeReply::LiveRates(values))) => Some(values),
        _ => None,
    }
}

fn can_keep_runtime(status: &RuntimeServiceStatus) -> bool {
    has_required_runtime_capabilities(status)
        && ((status.service_version == env!("CARGO_PKG_VERSION")
            && (supports_live_rates(status) || has_live_work(status)))
            || (status
                .capabilities
                .iter()
                .any(|c| c == live_upgrade::CAPABILITY)
                && has_live_work(status)))
}

fn accept_runtime(status: RuntimeServiceStatus) -> RuntimeServiceStatus {
    let older = status.service_version != env!("CARGO_PKG_VERSION") || !supports_live_rates(&status);
    LIVE_RATES_AVAILABLE.store(supports_live_rates(&status), Ordering::Release);
    if DEFERRED_RUNTIME.swap(older, Ordering::AcqRel) && !older {
        mark_config_sync_pending();
    }
    RUNTIME_READY.store(true, Ordering::Release);
    status
}

async fn ensure_runtime_service_inner() -> Result<RuntimeServiceStatus, String> {
    let _transition = RUNTIME_START_LOCK.lock().await;
    if APP_SHUTTING_DOWN.load(Ordering::Acquire) {
        return Err("application shutdown is in progress".into());
    }
    if RUNTIME_READY.load(Ordering::Acquire) {
        match runtime_status_unchecked().await {
            Ok(status) if can_keep_runtime(&status) => return Ok(accept_runtime(status)),
            _ => RUNTIME_READY.store(false, Ordering::Release),
        }
    }
    // Different desktop/management processes may encounter the same idle
    // predecessor. Only one may rotate the credential and launch a replacement.
    let _launcher = transport::wait_for_launcher_lock().await?;
    let mut token = load_or_create_control_token()?;
    let runtime_lock_probe = match transport::acquire_runtime_lock()? {
        Some(lock) => Some(lock),
        None => wait_for_existing_runtime(&mut token, Duration::from_secs(30)).await?,
    };
    let stopped = if let Some(stopped) = runtime_lock_probe {
        stopped
    } else {
        let status = runtime_status_unchecked().await?;
        if can_keep_runtime(&status) {
            return Ok(accept_runtime(status));
        }
        if has_live_work(&status) {
            return Err(format!("Runtime {} still has active workloads. Finish or stop them in the previous version before switching to {}.", status.service_version, env!("CARGO_PKG_VERSION")));
        }
        RUNTIME_READY.store(false, Ordering::Release);
        let retirement = if status
            .capabilities
            .iter()
            .any(|c| c == live_upgrade::CAPABILITY)
        {
            RuntimeCommand::RetireIfIdle
        } else {
            RuntimeCommand::Shutdown {
                stop_instances: false,
            }
        };
        match call_unchecked(retirement).await? {
            RuntimeReply::Ack => {}
            RuntimeReply::Status(busy) if can_keep_runtime(&busy) => {
                return Ok(accept_runtime(*busy))
            }
            _ => return Err("runtime service returned an unexpected shutdown response".into()),
        }
        transport::wait_for_runtime_lock(Duration::from_secs(10)).await?
    };
    token = rotate_control_token()?;
    drop(stopped);
    spawn_runtime_process(&runtime_image()?, false)?;
    if !transport::wait_until_ready(&token, Duration::from_secs(8)).await {
        return Err(format!(
            "runtime service did not become ready; inspect {}",
            transport::service_log_path().display()
        ));
    }
    if !ping_with_token(token).await {
        return Err("runtime service rejected the authenticated startup probe".into());
    }
    let status = runtime_status_unchecked().await?;
    if !has_required_runtime_capabilities(&status) {
        return Err("runtime service started without required capabilities".into());
    }
    Ok(accept_runtime(status))
}

pub fn run_runtime_service() -> Result<(), String> {
    #[cfg(windows)]
    {
        // Login registration always points at the installed desktop so that it
        // also follows slot rotation while no GUI is present.
        let current = std::env::current_exe().map_err(|e| e.to_string())?;
        let image = live_upgrade::launch_image(&current)?;
        if image != current {
            return spawn_runtime_process(&image, is_runtime_autostart_invocation());
        }
    }
    if let Err(error) = maintain_runtime_service_log() {
        eprintln!("Runtime service log maintenance failed: {error}");
    }
    let result = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("llama-runtime")
        .build()
        .map_err(|error| format!("failed to create runtime service executor: {error}"))
        .and_then(|runtime| {
            runtime.block_on(async {
                let launcher = if is_runtime_autostart_invocation() {
                    Some(transport::wait_for_launcher_lock().await?)
                } else {None};
                let Some(runtime_lock) = transport::acquire_runtime_lock()? else {
                    return Ok(());
                };
                let mut token = load_or_create_control_token()?;
                let supervisor = RuntimeSupervisor::load()?;
                if is_runtime_autostart_invocation() && !supervisor.background_enabled() {
                    return Ok(());
                }
                if is_runtime_autostart_invocation() {
                    token = rotate_control_token()?;
                }
                drop(launcher);
                let registered_for_login =
                    std::sync::Arc::new(AtomicBool::new(runtime_registration_enabled()));
                let supervisor_for_initialization = supervisor.clone();
                transport::run_server(
                    runtime_lock,
                    token.clone(),
                    move || {
                        let supervisor = supervisor_for_initialization.clone();
                        async move {
                            supervisor.restore().await?;
                            start_watchdog(supervisor.clone());
                            start_runtime_maintenance(supervisor);
                            Ok(())
                        }
                    },
                    move |request| {
                        let token = token.clone();
                        let supervisor = supervisor.clone();
                        let registered_for_login = registered_for_login.clone();
                        async move {
                            if request.protocol_version != RUNTIME_PROTOCOL_VERSION {
                                return RuntimeResponse::failure(
                                    request.request_id,
                                    format!(
                                        "runtime protocol mismatch: service {}, client {}",
                                        RUNTIME_PROTOCOL_VERSION, request.protocol_version
                                    ),
                                );
                            }
                            if !constant_time_eq(request.token.as_bytes(), token.as_bytes()) {
                                return RuntimeResponse::failure(
                                    request.request_id,
                                    "unauthorized",
                                );
                            }
                            let refresh_registration = matches!(
                                &request.command,
                                RuntimeCommand::PrepareBackgroundDetach { .. }
                                    | RuntimeCommand::SetBackgroundEnabled { .. }
                            );
                            let registered = if refresh_registration {
                                let registered = runtime_registration_enabled();
                                registered_for_login.store(registered, Ordering::Release);
                                registered
                            } else {
                                registered_for_login.load(Ordering::Acquire)
                            };
                            match supervisor.handle_command(request.command, registered).await {
                                Ok(reply) => RuntimeResponse::success(request.request_id, reply),
                                Err(error) => RuntimeResponse::failure(request.request_id, error),
                            }
                        }
                    },
                )
                .await
            })
        });
    if let Err(error) = &result {
        append_runtime_startup_failure(error);
    }
    result
}

fn runtime_status_payload(
    status: &RuntimeServiceStatus,
    previously_managed: Option<&std::collections::HashSet<String>>,
) -> serde_json::Value {
    let running = status
        .running
        .iter()
        .map(|(instance_id, running)| {
            (
                instance_id.clone(),
                serde_json::json!({
                    "pid": running.pid,
                    "host": running.host,
                    "port": running.port,
                    "startTime": running.start_time,
                }),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    serde_json::json!({
        "protocolVersion": status.protocol_version,
        "serviceVersion": status.service_version,
        "servicePid": status.service_pid,
        "attachedGuiPid": status.attached_gui_pid,
        "liveUpgradePending": status.live_upgrade_pending,
        "capabilities": status.capabilities,
        "configRevision": status.config_revision,
        "backgroundEnabled": status.background_enabled,
        "registeredForLogin": status.registered_for_login,
        "lastError": status.last_error,
        "proxy": status.proxy,
        "running": running,
        "health": status.health,
        "checkpoints": status.checkpoints,
        "previouslyManaged": previously_managed
            .map(|ids| ids.iter().cloned().collect::<Vec<_>>())
            .unwrap_or_default(),
    })
}

static SNAPSHOT_ORDER: std::sync::LazyLock<reconcile::SnapshotOrder> = std::sync::LazyLock::new(Default::default);

pub(crate) fn begin_status_observation() -> u64 {
    SNAPSHOT_ORDER.begin()
}

pub(crate) fn instance_ownership_changed() {
    SNAPSHOT_ORDER.after_mutation();
}

pub(crate) fn reconcile_app_runtime(app: &tauri::AppHandle, status: &RuntimeServiceStatus, observation: u64) {
    use tauri::{Emitter, Manager};

    let Some(_publication) = SNAPSHOT_ORDER.accept(observation) else { return };
    LIVE_RATES_AVAILABLE.store(supports_live_rates(status), Ordering::Release);
    let state = app.state::<crate::models::AppState>();
    let (changes, previous_managed) = {
        let mut running = state.running.lock().unwrap();
        let mut known = state.runtime_managed_instances.lock().unwrap();
        let changes = reconcile::InstanceChanges::between(&running, &known, &status.running);
        changes.apply(&mut running, &mut known);
        (changes, known.keys().cloned().collect())
    };
    for (id, owner) in &changes.stopped {
        crate::commands::server::forget_log_attachment(state.inner(), id, owner);
        crate::commands::monitoring::remove_instance(id);
    }
    *state.proxy_bound_addr.lock().unwrap() = status
        .proxy
        .running
        .then(|| status.proxy.bound_addr.clone());
    *state.proxy_last_error.lock().unwrap() = status.proxy.last_error.clone();

    for &(instance_id, instance) in &changes.reconnect {
        if let Some(attachment) = crate::commands::server::register_restored_runtime_instance(app, instance_id, instance) {
            let config_dir = state.config_dir.lock().unwrap().clone();
            crate::commands::server::reconnect_runtime_instance_logs(
                instance_id,
                attachment,
                &config_dir,
                app.clone(),
            );
        }
    }

    for (instance_id, health) in &status.health {
        let _ = app.emit(
            "health-status",
            serde_json::json!({ "instanceId": instance_id, "status": health }),
        );
    }
    for frame in status.monitoring.values() {
        if crate::commands::monitoring::ingest_external_frame(frame.clone()) {
            let _ = app.emit("monitoring-frame", frame);
        }
    }
    for performance in status.performance.values() {
        let _ = app.emit("perf-update", performance);
    }

    if changes.running_changed() {
        let _ = crate::commands::config::update_and_persist(&state, |global| {
            global.running = state.running.lock().unwrap().clone();
        });
    }
    let _ = app.emit(
        "runtime-service-status",
        runtime_status_payload(status, Some(&previous_managed)),
    );
}

async fn synchronize_from_app(app: &tauri::AppHandle, attaching: bool) -> Result<RuntimeServiceStatus, String> {
    use tauri::Manager;

    let state = app.state::<crate::models::AppState>();
    let _proxy_transition = state.proxy_lifecycle_lock.lock().await;
    let sync_generation = CONFIG_CHANGE_GENERATION.load(Ordering::Acquire);
    // Validate runtime compatibility/takeover before claiming ownership or
    // mutating config, background persistence, or the proxy listener.
    let live = ensure_runtime_service().await?;
    // Claim the full process identity, even when a PID was reused. If a bind
    // fails, the next pending sync must still refresh the watchdog heartbeat.
    let claimed = heartbeat().await?;
    if claimed.service_pid != live.service_pid {
        // A deferred runtime retired between the compatibility check and claim.
        // Never apply the old snapshot to an unchecked replacement.
        mark_config_sync_pending();
        return Ok(claimed);
    }
    if (attaching || live.attached_gui_pid != Some(std::process::id()))
        && live
            .capabilities
            .iter()
            .any(|c| c == live_upgrade::CAPABILITY)
        && (live.live_upgrade_pending || live.service_version != env!("CARGO_PKG_VERSION"))
        && (has_live_work(&live) || live.proxy.running)
    {
        // The live listener is authoritative during handoff.
        mark_config_sync_complete(sync_generation);
        return Ok(claimed);
    }
    let proxy_config = state.proxy_config.lock().unwrap().clone();
    sync_app_config(&state).await?;
    let status = if proxy_config.runtime_service_enabled {
        if !autostart::is_runtime_autostart_enabled().unwrap_or(false) {
            autostart::enable_runtime_autostart()?;
        }
        set_background_enabled(true).await?
    } else if autostart::is_runtime_autostart_enabled().unwrap_or(false) {
        set_background_enabled(false).await?;
        autostart::disable_runtime_autostart()?;
        set_background_enabled(false).await?
    } else {
        set_background_enabled(false).await?
    };
    let status = if proxy_config.enabled && !status.proxy.running {
        start_proxy().await?;
        runtime_status().await
    } else if !proxy_config.enabled && status.proxy.running {
        stop_proxy().await?;
        runtime_status().await
    } else {
        Ok(status)
    }?;
    // A recovering command can have started a replacement during this sync.
    // Older peers may omit attached_gui_pid, so never spin on that field.
    if status.service_pid == claimed.service_pid {
        mark_config_sync_complete(sync_generation);
    } else {
        mark_config_sync_pending();
    }
    Ok(status)
}

pub fn start_app_bridge(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut attaching = true;
        loop {
            if APP_SHUTTING_DOWN.load(Ordering::Acquire) {
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
            let observation = begin_status_observation();
            let result = if attaching || config_sync_pending() {
                synchronize_from_app(&app, attaching).await
            } else {
                match heartbeat().await {
                    Ok(status) => Ok(status),
                    Err(error)
                        if update::is_update_pause(&error)
                            || APP_SHUTTING_DOWN.load(Ordering::Acquire) =>
                    {
                        Err(error)
                    }
                    Err(_) => {
                        attaching = true;
                        synchronize_from_app(&app, true).await
                    }
                }
            };
            match result {
                Ok(status) => {
                    attaching = false;
                    reconcile_app_runtime(&app, &status, observation);
                }
                Err(error)
                    if update::is_update_pause(&error)
                        || APP_SHUTTING_DOWN.load(Ordering::Acquire) => {}
                Err(error) => {
                    use tauri::Emitter;
                    let _ = app.emit(
                        "runtime-service-error",
                        serde_json::json!({ "error": error }),
                    );
                }
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(3)) => {}
                _ = CONFIG_SYNC_NOTIFY.notified() => {}
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::compatibility::*;

    #[test]
    fn runtime_mode_detection_ignores_normal_test_arguments() {
        assert!(!is_runtime_service_invocation());
    }

    #[test]
    fn token_comparison_rejects_length_and_content_changes() {
        assert!(constant_time_eq(b"same", b"same"));
        assert!(!constant_time_eq(b"same", b"different"));
        assert!(!constant_time_eq(b"same", b"sane"));
    }

    #[test]
    fn runtime_event_payload_carries_previously_managed_instances() {
        let status = RuntimeServiceStatus {
            protocol_version: RUNTIME_PROTOCOL_VERSION,
            service_version: "test".into(),
            service_pid: 1,
            attached_gui_pid: None,
            live_upgrade_pending: false,
            desired_instance_count: 0,
            capabilities: vec![
                BACKGROUND_DETACH_CAPABILITY.into(),
                CONFIG_SYNC_ACK_CAPABILITY.into(),
                RUNTIME_ERROR_ACK_CAPABILITY.into(),
                KV_CHECKPOINT_CAPABILITY.into(),
                compatibility::EXIT_PROGRESS_CAPABILITY.into(),
                ROUTER_USAGE_CAPABILITY.into(),
                ROUTER_LISTENER_CAPABILITY.into(),
                GUFO_ENGINE_CAPABILITY.into(),
                compatibility::FLM_ENGINE_CAPABILITY.into(),
                compatibility::QWENOX_ENGINE_CAPABILITY.into(),
            ],
            config_revision: 1,
            background_enabled: false,
            registered_for_login: false,
            last_error: None,
            proxy: crate::models::ProxyStatus {
                running: false,
                bound_addr: "127.0.0.1:11435".into(),
                active_routes: 0,
                healthy_routes: 0,
                unhealthy_routes: 0,
                in_flight_requests: 0,
                total_requests: 0,
                admission: None,
                last_error: None,
            },
            running: Default::default(),
            health: Default::default(),
            monitoring: Default::default(),
            performance: Default::default(),
            checkpoints: Default::default(),
        };
        let previously_managed = ["stale-instance".to_string()].into_iter().collect();
        let mut same_version = status.clone();
        same_version.service_version = env!("CARGO_PKG_VERSION").into();
        assert!(!can_keep_runtime(&same_version));
        same_version.proxy.in_flight_requests = 1;
        assert!(can_keep_runtime(&same_version));
        same_version.proxy.in_flight_requests = 0;
        same_version.capabilities.push(protocol::LIVE_RATES.into());
        assert!(can_keep_runtime(&same_version));
        let mut older = status.clone();
        older.service_version = "previous".into();
        older.proxy.in_flight_requests = 1;
        assert!(!can_keep_runtime(&older));
        older.capabilities.push(live_upgrade::CAPABILITY.into());
        assert!(can_keep_runtime(&older));
        older.proxy.in_flight_requests = 0;
        assert!(!can_keep_runtime(&older));
        older.desired_instance_count = 1;
        assert!(can_keep_runtime(&older));
        older.capabilities.retain(|cap| cap != GUFO_ENGINE_CAPABILITY);
        assert!(!can_keep_runtime(&older));
        let payload = runtime_status_payload(&status, Some(&previously_managed));
        assert_eq!(payload["previouslyManaged"][0], "stale-instance");
        assert!(payload["checkpoints"]
            .as_object()
            .is_some_and(|value| value.is_empty()));
        assert!(has_required_runtime_capabilities(&status));

        let mut old_checkpoint = status.clone();
        old_checkpoint.capabilities.retain(|cap| cap != compatibility::EXIT_PROGRESS_CAPABILITY);
        assert!(!has_required_runtime_capabilities(&old_checkpoint));
        let mut old_engine = status.clone();
        old_engine.capabilities.retain(|cap|cap!=compatibility::QWENOX_ENGINE_CAPABILITY);
        old_engine.capabilities.push("qwenox_engine_v1".into());
        assert!(!has_required_runtime_capabilities(&old_engine));
        let mut old_router = status.clone();
        old_router
            .capabilities
            .retain(|value| value != ROUTER_USAGE_CAPABILITY);
        old_router.capabilities.push("router_usage_v5".into());
        assert!(!has_required_runtime_capabilities(&old_router));

        for missing in [RUNTIME_ERROR_ACK_CAPABILITY, ROUTER_LISTENER_CAPABILITY, GUFO_ENGINE_CAPABILITY] {
            let mut legacy_status = status.clone();
            legacy_status
                .capabilities
                .retain(|capability| capability != missing);
            if missing == GUFO_ENGINE_CAPABILITY {
                legacy_status.capabilities.push("gufo_engine_v3".into());
            }
            assert!(!has_required_runtime_capabilities(&legacy_status));
        }
    }
}
