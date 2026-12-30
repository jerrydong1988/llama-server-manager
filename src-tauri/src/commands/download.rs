#[path = "download_directory.rs"]
mod directory;
#[path = "download_ownership.rs"]
mod ownership;
mod recovery;
mod cleanup;
#[cfg(test)]
mod control_tests;
use recovery::merge_crash_recovered_inflight;
use crate::models::{AppState, DownloadArtifactState, MsFileEntry, PersistedQueueEntry};
use crate::artifact_maintenance::metadata_is_link_like;
#[cfg(test)]
use crate::path_utils::paths_equal;
use crate::path_utils::{path_identity_key, path_is_within};
use crate::utils;
use directory::DownloadDirectory;
use futures_util::StreamExt;
use reqwest::header::{HeaderMap, CONTENT_LENGTH, CONTENT_RANGE, IF_RANGE, LINK};
use serde::de::DeserializeOwned;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use tauri::{Emitter, Manager};
use tokio::io::AsyncWriteExt;

// Shared HTTP client for all download operations
static HTTP_CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::limited(5))
        .connect_timeout(std::time::Duration::from_secs(30))
        .build()
        .unwrap_or_default()
});

const DOWNLOAD_RESPONSE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const DOWNLOAD_IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
const REPOSITORY_BROWSE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const MAX_REPOSITORY_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const MAX_HUGGINGFACE_TREE_PAGES: usize = 100;
const MAX_HUGGINGFACE_TREE_ENTRIES: usize = 100_000;
const DOWNLOAD_ARTIFACT_LEDGER_SCHEMA_VERSION: u32 = 1;

static DOWNLOAD_STATE_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));
static DOWNLOAD_INFLIGHT_STATE_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));
static DOWNLOAD_ARTIFACT_LEDGER_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));
static INFLIGHT_SNAPSHOT_GENERATION: AtomicU64 = AtomicU64::new(0);
static INFLIGHT_SNAPSHOT_PERSISTED_GENERATION: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct DownloadArtifactLedger {
    schema_version: u32,
    entries: Vec<PersistedQueueEntry>,
}

impl Default for DownloadArtifactLedger {
    fn default() -> Self {
        Self {
            schema_version: DOWNLOAD_ARTIFACT_LEDGER_SCHEMA_VERSION,
            entries: Vec::new(),
        }
    }
}

async fn read_bounded_json<T: DeserializeOwned>(
    response: reqwest::Response,
    context: &str,
) -> Result<T, String> {
    if response
        .content_length()
        .is_some_and(|length| length > MAX_REPOSITORY_RESPONSE_BYTES as u64)
    {
        return Err(format!(
            "{context} response exceeded the {} MiB limit",
            MAX_REPOSITORY_RESPONSE_BYTES / (1024 * 1024)
        ));
    }

    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| format!("{context} response read failed: {error}"))?;
        if body.len().saturating_add(chunk.len()) > MAX_REPOSITORY_RESPONSE_BYTES {
            return Err(format!(
                "{context} response exceeded the {} MiB limit",
                MAX_REPOSITORY_RESPONSE_BYTES / (1024 * 1024)
            ));
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|error| format!("{context} parse failed: {error}"))
}

fn huggingface_next_page(
    headers: &HeaderMap,
    current_url: &reqwest::Url,
) -> Result<Option<reqwest::Url>, String> {
    let Some(value) = headers.get(LINK) else {
        return Ok(None);
    };
    let value = value
        .to_str()
        .map_err(|_| "Hugging Face returned an invalid Link header".to_string())?;
    for part in value.split(',') {
        let mut sections = part.trim().split(';');
        let Some(target) = sections.next() else {
            continue;
        };
        let is_next = sections.any(|section| {
            let section = section.trim();
            section.eq_ignore_ascii_case("rel=next") || section.eq_ignore_ascii_case("rel=\"next\"")
        });
        if !is_next {
            continue;
        }
        let Some(target) = target
            .trim()
            .strip_prefix('<')
            .and_then(|value| value.strip_suffix('>'))
        else {
            return Err("Hugging Face returned a malformed next-page link".to_string());
        };
        let url = current_url
            .join(target)
            .map_err(|error| format!("invalid Hugging Face next-page link: {error}"))?;
        if url.scheme() != "https"
            || url.host_str() != Some("huggingface.co")
            || url.port().is_some_and(|port| port != 443)
        {
            return Err("Hugging Face next-page link left the trusted API origin".to_string());
        }
        return Ok(Some(url));
    }
    Ok(None)
}

// #9: Shared download core.

const LOW_PRIORITY_FALLBACK_LIMIT_BYTES_PER_SEC: u64 = 2 * 1024 * 1024;

fn effective_download_bandwidth_limit(state: &AppState) -> u64 {
    let configured = *state.download_bandwidth_limit_bytes_per_sec.lock().unwrap();
    let low_priority = *state.download_low_priority_throttle.lock().unwrap();
    if !low_priority {
        return configured;
    }
    if configured > 0 {
        (configured / 2).max(1)
    } else {
        LOW_PRIORITY_FALLBACK_LIMIT_BYTES_PER_SEC
    }
}

fn effective_download_concurrency(state: &AppState) -> usize {
    let configured = (*state.download_max_concurrent.lock().unwrap()).max(1);
    apply_download_priority_concurrency(
        configured,
        *state.download_low_priority_throttle.lock().unwrap(),
    )
}

fn apply_download_priority_concurrency(configured: usize, low_priority: bool) -> usize {
    if low_priority {
        1
    } else {
        configured.max(1)
    }
}

struct GlobalDownloadSlot {
    app: tauri::AppHandle,
}

impl Drop for GlobalDownloadSlot {
    fn drop(&mut self) {
        let state = self.app.state::<AppState>();
        state
            .download_active_file_slots
            .fetch_sub(1, Ordering::AcqRel);
        state.download_slot_notify.notify_waiters();
    }
}

async fn acquire_global_download_slot(app: &tauri::AppHandle) -> GlobalDownloadSlot {
    let notify = app.state::<AppState>().download_slot_notify.clone();
    loop {
        let state = app.state::<AppState>();
        let limit = effective_download_concurrency(&state);
        let mut active = state.download_active_file_slots.load(Ordering::Acquire);
        while active < limit {
            match state.download_active_file_slots.compare_exchange_weak(
                active,
                active + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return GlobalDownloadSlot { app: app.clone() },
                Err(current) => active = current,
            }
        }
        let notified = notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let should_wait = {
            let state = app.state::<AppState>();
            state.download_active_file_slots.load(Ordering::Acquire)
                >= effective_download_concurrency(&state)
        };
        if should_wait {
            notified.as_mut().await;
        }
    }
}

fn active_download_slot_count(state: &AppState) -> usize {
    let file_slots: usize = {
        let active_entries = state.download_active_entries.lock().unwrap();
        active_entries
            .values()
            .map(|entry| entry.files.len().max(1))
            .sum()
    };
    if file_slots > 0 {
        file_slots
    } else {
        state.download_active_batches.lock().unwrap().len()
    }
}

fn take_bandwidth_tokens(
    available: &mut f64,
    bytes: u64,
    limit: u64,
) -> Option<std::time::Duration> {
    if *available >= bytes as f64 {
        *available -= bytes as f64;
        None
    } else {
        // Keep partial credit. Clearing it makes successive deficit waits
        // oscillate indefinitely when a chunk is larger than the balance.
        Some(std::time::Duration::from_secs_f64(
            (bytes as f64 - *available) / limit as f64,
        ))
    }
}

async fn throttle_download_bytes(state: &AppState, bytes: u64, run_id: &str) -> bool {
    if bytes == 0 {
        return true;
    }

    loop {
        if state
            .cancel_flags
            .lock()
            .unwrap()
            .get(run_id)
            .copied()
            .unwrap_or(false)
        {
            return false;
        }
        let wait = {
            let limit = effective_download_bandwidth_limit(state);
            if limit == 0 {
                return true;
            }

            let mut limiter = state.download_bandwidth_limiter.lock().unwrap();
            let now = std::time::Instant::now();
            let elapsed = now.duration_since(limiter.last_refill).as_secs_f64();
            let limit_f64 = limit as f64;
            let capacity = limit_f64.max(bytes as f64);
            limiter.available_bytes = (limiter.available_bytes + elapsed * limit_f64).min(capacity);
            limiter.last_refill = now;

            take_bandwidth_tokens(&mut limiter.available_bytes, bytes, limit)
        };

        if let Some(duration) = wait {
            if duration.is_zero() {
                return true;
            }
            tokio::time::sleep(duration.min(std::time::Duration::from_millis(100))).await;
        } else {
            return true;
        }
    }
}

fn sanitize_repo_id(repo_id: &str) -> Result<String, String> {
    if repo_id.is_empty() {
        return Err("仓库 ID 不能为空".to_string());
    }
    if repo_id.starts_with('/')
        || repo_id.ends_with('/')
        || repo_id.contains("//")
        || repo_id.contains("..")
        || repo_id.contains('\\')
        || Path::new(repo_id).is_absolute()
        || Path::new(repo_id).has_root()
    {
        return Err(format!("无效的仓库 ID: {}", repo_id));
    }
    #[cfg(target_os = "windows")]
    {
        if repo_id.len() >= 2 && repo_id.as_bytes()[1] == b':' {
            return Err(format!("无效的仓库 ID: {}", repo_id));
        }
    }
    for c in repo_id.chars() {
        if !c.is_alphanumeric() && c != '/' && c != '-' && c != '_' && c != '.' {
            return Err(format!("仓库 ID 包含非法字符: {}", repo_id));
        }
    }
    Ok(repo_id.to_string())
}

fn sanitize_file_name(name: &str) -> Result<String, String> {
    if name.is_empty() {
        return Err("文件名不能为空".into());
    }
    if name.contains("..") || name.contains('/') || name.contains('\\') {
        return Err(format!("文件名包含非法路径字符: {}", name));
    }
    #[cfg(target_os = "windows")]
    {
        if name.len() >= 2 && name.as_bytes()[1] == b':' {
            return Err(format!("文件名包含非法路径字符: {}", name));
        }
    }
    // Ensure name is only a file name without path separators.
    let path = Path::new(name);
    if path.file_name().and_then(|s| s.to_str()) != Some(name) {
        return Err(format!("文件名包含路径分隔符: {}", name));
    }
    Ok(name.to_string())
}

fn remote_parent_dir(root: &Path, remote_path: &str) -> Result<PathBuf, String> {
    if remote_path.is_empty()
        || remote_path.starts_with('/')
        || remote_path.contains('\\')
        || Path::new(remote_path).is_absolute()
        || Path::new(remote_path).has_root()
    {
        return Err("Remote file path is invalid".into());
    }
    let mut destination = root.to_path_buf();
    let mut segments = remote_path.split('/').peekable();
    while let Some(segment) = segments.next() {
        if segment.is_empty() || segment == "." || segment == ".." || segment.contains(':') {
            return Err("Remote file path contains an unsafe segment".into());
        }
        if segments.peek().is_some() {
            destination.push(segment);
        }
    }
    crate::security::ensure_download_path_within_root(&destination, root)?;
    crate::security::ensure_existing_download_ancestors_within_root(&destination, root)?;
    Ok(destination)
}

fn validate_managed_file(file: &MsFileEntry) -> Result<(), String> {
    let name = sanitize_file_name(&file.name)?;
    let remote_name = file
        .path
        .split('/')
        .next_back()
        .ok_or_else(|| "Remote file path has no file name".to_string())?;
    if remote_name != name {
        return Err("Download file name does not match its remote path".to_string());
    }
    let _ = remote_parent_dir(Path::new("."), &file.path)?;
    Ok(())
}

fn percent_encode_path(remote_path: &str) -> Result<String, String> {
    let _ = remote_parent_dir(Path::new("."), remote_path)?;
    let mut encoded = String::new();
    for byte in remote_path.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'/') {
            encoded.push(char::from(byte));
        } else {
            use std::fmt::Write as _;
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    Ok(encoded)
}

/// RAII guard: removes run_id from active_downloads on drop (all exit paths including panic)
struct ActiveDownloadGuard {
    app: tauri::AppHandle,
    run_id: String,
    path_key: String,
}
impl Drop for ActiveDownloadGuard {
    fn drop(&mut self) {
        let state = self.app.state::<AppState>();
        state.active_downloads.lock().unwrap().remove(&self.run_id);
        state
            .active_download_paths
            .lock()
            .unwrap()
            .remove(&self.path_key);
    }
}

fn normalized_destination_key(path: &Path) -> String {
    let absolute = path
        .parent()
        .and_then(|parent| parent.canonicalize().ok())
        .and_then(|parent| path.file_name().map(|name| parent.join(name)))
        .unwrap_or_else(|| path.to_path_buf());
    path_identity_key(&absolute)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ParsedContentRange {
    start: Option<u64>,
    end: Option<u64>,
    total: Option<u64>,
}

fn parse_content_range(value: &str) -> Option<ParsedContentRange> {
    let value = value.trim();
    let rest = value.strip_prefix("bytes ")?;
    let (range, total) = rest.split_once('/')?;
    let total = if total == "*" {
        None
    } else {
        Some(total.parse().ok()?)
    };
    if range == "*" {
        return Some(ParsedContentRange {
            start: None,
            end: None,
            total,
        });
    }
    let (start, end) = range.split_once('-')?;
    let start = start.parse().ok()?;
    let end = end.parse().ok()?;
    if end < start {
        return None;
    }
    Some(ParsedContentRange {
        start: Some(start),
        end: Some(end),
        total,
    })
}

fn response_content_range(headers: &HeaderMap) -> Option<ParsedContentRange> {
    headers
        .get(CONTENT_RANGE)
        .and_then(|value| value.to_str().ok())
        .and_then(parse_content_range)
}

fn response_total_size(headers: &HeaderMap, resume_from: u64, fallback_size: u64) -> u64 {
    if resume_from > 0 {
        if let Some(total) = response_content_range(headers).and_then(|range| range.total) {
            return total;
        }
    }
    headers
        .get(CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .map(|content_length| content_length.saturating_add(resume_from))
        .unwrap_or(fallback_size)
}

fn authoritative_download_size(response_total: u64, catalog_size: u64) -> u64 {
    if response_total > 0 {
        response_total
    } else {
        catalog_size
    }
}

fn validate_partial_response(
    headers: &HeaderMap,
    expected_start: u64,
    expected_total: u64,
) -> Result<(), String> {
    let range = response_content_range(headers)
        .ok_or_else(|| "206 response is missing a valid Content-Range header".to_string())?;
    let (Some(start), Some(end)) = (range.start, range.end) else {
        return Err("206 response contains an unsatisfied Content-Range".into());
    };
    if start != expected_start {
        return Err(format!(
            "206 response starts at byte {start}, expected {expected_start}"
        ));
    }
    if let Some(total) = range.total {
        if expected_total > 0 && total != expected_total {
            return Err(format!(
                "remote object size changed from {expected_total} to {total} bytes"
            ));
        }
        if end >= total {
            return Err(format!(
                "206 response ends at byte {end}, outside total size {total}"
            ));
        }
    }
    if let Some(content_length) = headers
        .get(CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
    {
        let range_length = end.saturating_sub(start).saturating_add(1);
        if content_length != range_length {
            return Err(format!(
                "206 response length is {content_length}, expected {range_length}"
            ));
        }
    }
    Ok(())
}

fn unsatisfied_range_is_complete(
    part_size: u64,
    expected_size: u64,
    remote_size: Option<u64>,
) -> bool {
    expected_size > 0 && part_size == expected_size && remote_size == Some(expected_size)
}

fn build_download_paths(save_dir: &Path, file_name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let final_path = save_dir.join(file_name);
    let temp_path = save_dir.join(format!("{}.part", file_name));
    let metadata_path = save_dir.join(format!("{}.part.json", file_name));
    (final_path, temp_path, metadata_path)
}

fn validate_download_file_candidate(path: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata_is_link_like(&metadata) {
                return Err(format!(
                    "Download artifact must not be a symbolic link or reparse point: {}",
                    path.display()
                ));
            }
            if !metadata.is_file() {
                return Err(format!(
                    "Download artifact is not a file: {}",
                    path.display()
                ));
            }
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!(
            "Failed to inspect download artifact {}: {error}",
            path.display()
        )),
    }
}

#[cfg(test)]
fn validate_download_artifact_paths(
    save_dir: &Path,
    final_path: &Path,
    temp_path: &Path,
    metadata_path: &Path,
) -> Result<(), String> {
    let canonical_save_dir = std::fs::canonicalize(save_dir)
        .map_err(|error| format!("Failed to resolve download directory: {error}"))?;
    for path in [final_path, temp_path, metadata_path] {
        let parent = path
            .parent()
            .ok_or_else(|| "Download artifact has no parent directory".to_string())?;
        let canonical_parent = std::fs::canonicalize(parent).map_err(|error| {
            format!(
                "Failed to resolve download artifact parent {}: {error}",
                parent.display()
            )
        })?;
        if path_identity_key(&canonical_parent) != path_identity_key(&canonical_save_dir) {
            return Err(format!(
                "Download artifact parent {} escaped its managed directory {}",
                canonical_parent.display(),
                canonical_save_dir.display()
            ));
        }
        validate_download_file_candidate(path)?;
    }
    Ok(())
}

fn replace_download_artifact(
    state: &AppState,
    task: &str,
    dir: &DownloadDirectory,
    source: &Path,
    destination: &Path,
) -> Result<(), String> {
    ownership::replace(state, task, dir, source, destination)
}

fn artifact_state_path(temp_path: &Path) -> PathBuf {
    PathBuf::from(format!("{}.json", temp_path.display()))
}

fn write_string_atomic(path: &Path, contents: &str) -> Result<(), String> {
    crate::persistence::atomic_write(path, contents.as_bytes(), None)
}

fn load_artifact_state(temp_path: &Path) -> Option<DownloadArtifactState> {
    let metadata_path = artifact_state_path(temp_path);
    std::fs::read_to_string(&metadata_path)
        .ok()
        .and_then(|s| serde_json::from_str::<DownloadArtifactState>(&s).ok())
}

async fn load_artifact_state_async(
    dir: &DownloadDirectory,
    temp_path: &Path,
) -> Option<DownloadArtifactState> {
    let metadata_path = artifact_state_path(temp_path);
    dir.read(&metadata_path)
        .ok()
        .and_then(|contents| serde_json::from_str::<DownloadArtifactState>(&contents).ok())
}

async fn save_artifact_state(
    shared: &AppState,
    dir: &DownloadDirectory,
    state: &DownloadArtifactState,
    temp_path: &Path,
) {
    let metadata_path = artifact_state_path(temp_path);
    let json = match serde_json::to_string(state) {
        Ok(json) => json,
        Err(error) => {
            eprintln!("Failed to serialize download artifact state: {error}");
            return;
        }
    };
    // The private ledger is durable before the new metadata inode is published.
    match dir.stage_write(json.as_bytes()) {
        Ok(scratch) => {
            if let Err(error) =
                ownership::replace(shared, &state.task_id, dir, &scratch, &metadata_path)
            {
                let _ = dir.remove(&scratch);
                eprintln!("Failed to persist download metadata: {error}");
            }
        }
        Err(error) => eprintln!("Failed to stage download metadata: {error}"),
    }
}

fn cleanup_artifact_state(state: &AppState, task: &str, dir: &DownloadDirectory, temp_path: &Path) {
    let metadata_path = artifact_state_path(temp_path);
    let _ = ownership::remove_in_directory(state, task, dir, temp_path);
    let _ = ownership::remove_in_directory(state, task, dir, &metadata_path);
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn queue_entry_download_dir(
    base_dir: &Path,
    entry: &PersistedQueueEntry,
) -> Result<PathBuf, String> {
    let repo_id = sanitize_repo_id(&entry.repo_id)?;
    let managed_root = queue_entry_managed_root(base_dir, entry)?;
    Ok(managed_root.join(repo_id.replace('/', std::path::MAIN_SEPARATOR_STR)))
}

fn queue_entry_managed_root(
    base_dir: &Path,
    entry: &PersistedQueueEntry,
) -> Result<PathBuf, String> {
    crate::security::resolve_authorized_download_root(base_dir, &entry.save_dir)
}

fn validate_queue_entry(base_dir: &Path, entry: &PersistedQueueEntry) -> Result<(), String> {
    let _ = sanitize_repo_id(&entry.repo_id)?;
    let managed_root = queue_entry_managed_root(base_dir, entry)?;
    let repo_dir = queue_entry_download_dir(base_dir, entry)?;
    crate::security::ensure_download_path_within_root(&repo_dir, &managed_root)?;
    if entry.files.is_empty() {
        return Err("Download queue entry has no files".to_string());
    }
    for file in &entry.files {
        validate_managed_file(file)?;
        let destination = remote_parent_dir(&repo_dir, &file.path)?;
        crate::security::ensure_download_path_within_root(&destination, &managed_root)?;
    }
    Ok(())
}

fn verified_managed_cleanup_path(root: &Path, path: &Path) -> Result<PathBuf, String> {
    if path
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err("Download cleanup path contains parent traversal".into());
    }
    let canonical_root = match std::fs::canonicalize(root) {
        Ok(path) => path,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if path_is_within(path, root) {
                return Ok(path.to_path_buf());
            }
            return Err("文件不在受管目录内".into());
        }
        Err(error) => {
            return Err(format!("Failed to resolve managed download root: {error}"));
        }
    };
    let parent = path
        .parent()
        .ok_or_else(|| "Download cleanup path has no parent directory".to_string())?;
    let mut existing_ancestor = parent;
    let canonical_ancestor = loop {
        match std::fs::canonicalize(existing_ancestor) {
            Ok(path) => break path,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                existing_ancestor = existing_ancestor.parent().ok_or_else(|| {
                    "Download cleanup path has no existing managed ancestor".to_string()
                })?;
            }
            Err(error) => {
                return Err(format!("Failed to resolve download directory: {error}"));
            }
        }
    };
    if !path_is_within(&canonical_ancestor, &canonical_root) {
        return Err("文件不在受管目录内".into());
    }
    let file_name = path
        .file_name()
        .ok_or_else(|| "Download cleanup path has no file name".to_string())?;
    if parent.exists() {
        Ok(std::fs::canonicalize(parent)
            .map_err(|error| format!("Failed to resolve download directory: {error}"))?
            .join(file_name))
    } else {
        // No deletion can occur below a missing parent, but cleanup may still remove the task.
        Ok(path.to_path_buf())
    }
}

fn refresh_download_file_identity(file: &mut MsFileEntry) -> ResumeDownloadTaskResult {
    let task_id = file
        .task_id
        .clone()
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let run_id = uuid::Uuid::new_v4().to_string();
    let version = file.version.unwrap_or(0) + 1;
    file.task_id = Some(task_id.clone());
    file.run_id = Some(run_id.clone());
    file.version = Some(version);
    file.status = Some("queued".into());
    file.error = None;
    ResumeDownloadTaskResult {
        task_id,
        run_id,
        version,
    }
}

fn normalize_crash_recovered_entry(entry: &mut PersistedQueueEntry) {
    if matches!(entry.status.as_str(), "active" | "pausing") {
        entry.status = "paused".into();
    }
    for file in entry.files.iter_mut() {
        if matches!(file.status.as_deref(), Some("active" | "pausing")) {
            file.status = Some("paused".into());
        } else if file.status.is_none() {
            file.status = Some(entry.status.clone());
        }
    }
}

fn trusted_download_cleanup_paths(
    entries: &[PersistedQueueEntry],
    base_dir: &Path,
    task_id: &str,
    file_name: &str,
    run_id: Option<&str>,
) -> Result<(PathBuf, PathBuf, PathBuf, PathBuf), String> {
    let sanitized = sanitize_file_name(file_name)?;
    let mut trusted = None;
    for entry in entries {
        for file in &entry.files {
            if file.task_id.as_deref() != Some(task_id) {
                continue;
            }
            if let Some(expected_run_id) = run_id {
                if file.run_id.as_deref() != Some(expected_run_id) {
                    continue;
                }
            }
            if file.name != sanitized {
                return Err("Download task file name does not match registered file".into());
            }
            let managed_root = queue_entry_managed_root(base_dir, entry)?;
            let dir = remote_parent_dir(&queue_entry_download_dir(base_dir, entry)?, &file.path)?;
            let (final_path, temp_path, metadata_path) = build_download_paths(&dir, &file.name);
            let candidate = (managed_root, final_path, temp_path, metadata_path);
            if trusted
                .as_ref()
                .is_some_and(|current| current != &candidate)
            {
                return Err("Download task maps to more than one managed artifact".to_string());
            }
            trusted = Some(candidate);
        }
    }

    trusted.ok_or_else(|| "Download task not found".to_string())
}

fn registered_download_paths_for_task(
    entries: &[PersistedQueueEntry],
    base_dir: &Path,
    task_id: &str,
) -> Result<(PathBuf, PathBuf, PathBuf, PathBuf), String> {
    let mut trusted = None;
    for entry in entries {
        validate_queue_entry(base_dir, entry)?;
        for file in &entry.files {
            if file.task_id.as_deref() != Some(task_id) {
                continue;
            }
            let managed_root = queue_entry_managed_root(base_dir, entry)?;
            let dir = remote_parent_dir(&queue_entry_download_dir(base_dir, entry)?, &file.path)?;
            let paths = build_download_paths(&dir, &file.name);
            let candidate = (managed_root, paths.0, paths.1, paths.2);
            if trusted
                .as_ref()
                .is_some_and(|current| current != &candidate)
            {
                return Err("Download task maps to more than one managed artifact".to_string());
            }
            trusted = Some(candidate);
        }
    }
    trusted.ok_or_else(|| "Download task not found".to_string())
}

#[derive(Clone)]
struct DownloadTaskContext {
    batch_id: Option<String>,
    task_id: String,
    run_id: String,
    version: u32,
    file_name: String,
    repo_id: String,
    source: String,
    remote_path: String,
}

// The file event and the queue scheduler have different retry contracts.
// A busy partial file or a failed final rename can be retried after batch backoff,
// even though the UI should not immediately retry that individual file.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RetryPolicy {
    FileAndBatch,
    BatchOnly,
    Never,
}

#[derive(Default)]
struct BatchFailures {
    failed: AtomicBool,
    stop_retries: AtomicBool,
}

impl BatchFailures {
    fn record(&self, policy: RetryPolicy) {
        self.failed.store(true, Ordering::SeqCst);
        if policy == RetryPolicy::Never {
            self.stop_retries.store(true, Ordering::SeqCst);
        }
    }

    fn result(&self) -> Result<(), String> {
        if self.stop_retries.load(Ordering::SeqCst) {
            Err("Non-retryable download error".into())
        } else if self.failed.load(Ordering::SeqCst) {
            Err("Download completed with errors".into())
        } else {
            Ok(())
        }
    }
}

impl DownloadTaskContext {
    // Persist exactly once before notifying the UI, including failures before
    // opening a transfer. A missing progress update must preserve prior bytes.
    fn failure_payload(
        &self,
        message: String,
        retryable: bool,
        progress: FileStatePatch,
        persist: impl FnOnce(FileStatePatch),
    ) -> serde_json::Value {
        persist(FileStatePatch {
            version: Some(self.version),
            status: Some("error".into()),
            error: Some(Some(message.clone())),
            ..progress
        });
        serde_json::json!({ "error": message, "retryable": retryable })
    }

    fn report_failure(
        &self,
        app: &tauri::AppHandle,
        message: String,
        retryable: bool,
        progress: FileStatePatch,
    ) {
        let payload = self.failure_payload(message, retryable, progress, |patch| {
            update_manager_file_state(&app.state::<AppState>(), self, patch);
        });
        self.emit(app, "download-error", payload);
    }

    fn reject(&self, app: &tauri::AppHandle, failures: &BatchFailures, message: String) {
        failures.record(RetryPolicy::Never);
        self.report_failure(app, message, false, FileStatePatch::default());
    }

    fn emit(&self, app: &tauri::AppHandle, event: &str, extra: serde_json::Value) {
        let mut payload = serde_json::Map::new();
        payload.insert(
            "taskId".into(),
            serde_json::Value::String(self.task_id.clone()),
        );
        payload.insert(
            "runId".into(),
            serde_json::Value::String(self.run_id.clone()),
        );
        payload.insert(
            "version".into(),
            serde_json::Value::Number(self.version.into()),
        );
        payload.insert(
            "fileName".into(),
            serde_json::Value::String(self.file_name.clone()),
        );
        payload.insert(
            "repoId".into(),
            serde_json::Value::String(self.repo_id.clone()),
        );
        payload.insert(
            "source".into(),
            serde_json::Value::String(self.source.clone()),
        );
        payload.insert(
            "remotePath".into(),
            serde_json::Value::String(self.remote_path.clone()),
        );

        if let serde_json::Value::Object(extra_map) = extra {
            payload.extend(extra_map);
        }

        let _ = app.emit(event, serde_json::Value::Object(payload));
    }
}

#[derive(Debug, Clone, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeDownloadTaskResult {
    pub task_id: String,
    pub run_id: String,
    pub version: u32,
}

fn build_task_context(file: &MsFileEntry, repo_id: &str, source: &str) -> DownloadTaskContext {
    DownloadTaskContext {
        batch_id: None,
        task_id: file
            .task_id
            .clone()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
        run_id: file
            .run_id
            .clone()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
        version: file.version.unwrap_or(0),
        file_name: file.name.clone(),
        repo_id: repo_id.to_string(),
        source: source.to_string(),
        remote_path: file.path.clone(),
    }
}

fn resolve_repo_save_path(
    app: &tauri::AppHandle,
    save_dir: &str,
    repo_id: &str,
) -> Result<DownloadDirectory, String> {
    let managed = app.state::<AppState>();
    let config_dir = managed.config_dir.lock().unwrap();
    let app_data_root = config_dir.parent().unwrap_or(Path::new("."));
    let base_path = crate::security::resolve_authorized_download_root(app_data_root, save_dir)?;
    let root = DownloadDirectory::open(&base_path, true).map_err(|e| e.to_string())?;
    root.descend(
        &base_path.join(repo_id.replace('/', std::path::MAIN_SEPARATOR_STR)),
        true,
    )
    .map_err(|e| e.to_string())
}

fn clear_control_flags_for_files(state: &AppState, files: &[MsFileEntry]) {
    let mut flags = state.cancel_flags.lock().unwrap();
    let mut pause = state.pause_flags.lock().unwrap();
    for file in files {
        if let Some(run_id) = &file.run_id {
            flags.remove(run_id);
            pause.remove(run_id);
        }
    }
}

fn is_retryable_error(status_code: Option<u16>) -> bool {
    match status_code {
        Some(429) => true,
        Some(code) if code >= 500 => true,
        _ => false,
    }
}

/// Shared logic for downloading a single file.
struct SingleFileTransfer<'a> {
    ctx: &'a DownloadTaskContext,
    app: &'a tauri::AppHandle,
    shared: &'a AppState,
    save_path: &'a DownloadDirectory,
    final_path: PathBuf,
    temp_path: PathBuf,
    file_size: u64,
    failures: &'a BatchFailures,
    save_etag: Option<String>,
    save_lm: Option<String>,
}

impl<'a> SingleFileTransfer<'a> {
    fn build_artifact_state(&self, expected_size: u64, downloaded_size: u64) -> DownloadArtifactState {
        DownloadArtifactState {
            task_id: self.ctx.task_id.clone(),
            run_id: self.ctx.run_id.clone(),
            repo_id: self.ctx.repo_id.clone(),
            source: self.ctx.source.clone(),
            remote_path: self.ctx.remote_path.clone(),
            final_path: self.final_path.to_string_lossy().to_string(),
            temp_path: self.temp_path.to_string_lossy().to_string(),
            expected_size,
            downloaded_size,
            etag: self.save_etag.clone(),
            last_modified: self.save_lm.clone(),
            updated_at: now_secs(),
        }
    }

    async fn save_artifact(&self, expected_size: u64, downloaded_size: u64) {
        let state = self.build_artifact_state(expected_size, downloaded_size);
        save_artifact_state(self.shared, self.save_path, &state, &self.temp_path).await;
    }

    fn cleanup_artifact(&self) {
        cleanup_artifact_state(
            self.shared,
            &self.ctx.task_id,
            self.save_path,
            &self.temp_path,
        );
    }

    fn patch_state(&self, patch: FileStatePatch) {
        update_manager_file_state(self.shared, self.ctx, patch);
    }

    fn record_failure(
        &self,
        downloaded: u64,
        size: Option<u64>,
        message: impl Into<String>,
        policy: RetryPolicy,
    ) {
        self.failures.record(policy);
        self.ctx.report_failure(
            self.app,
            message.into(),
            policy == RetryPolicy::FileAndBatch,
            FileStatePatch {
                downloaded: Some(downloaded),
                size,
                ..Default::default()
            },
        );
    }

    fn publish(&self, total: u64) -> Result<bool, String> {
        let _scheduler = self.shared.download_scheduler_lock.lock().unwrap();
        if self.is_cancelled() {
            return Ok(false);
        }
        replace_download_artifact(
            self.shared,
            &self.ctx.task_id,
            self.save_path,
            &self.temp_path,
            &self.final_path,
        )?;
        self.complete(total);
        Ok(true)
    }

    fn complete(&self, total: u64) {
        self.cleanup_artifact();
        self.patch_state(FileStatePatch {
            downloaded: Some(total),
            size: Some(total),
            version: Some(self.ctx.version),
            status: Some("completed".into()),
            error: Some(None),
            ..Default::default()
        });
        self.ctx.emit(
            self.app,
            "download-complete",
            serde_json::json!({ "path": self.final_path.to_string_lossy() }),
        );
    }

    fn is_cancelled(&self) -> bool {
        self.shared
            .cancel_flags
            .lock()
            .unwrap()
            .get(&self.ctx.run_id)
            .copied()
            .unwrap_or(false)
    }

    async fn handle_cancel_or_pause(
        &self,
        downloaded: u64,
        total: Option<u64>,
        pre_request: bool,
    ) {
        let paused = self
            .shared
            .pause_flags
            .lock()
            .unwrap()
            .get(&self.ctx.run_id)
            .copied()
            .unwrap_or(false);
        if !paused {
            if pre_request {
                self.cleanup_artifact();
                self.save_artifact(self.file_size, downloaded).await;
            }
            self.cleanup_artifact();
            self.patch_state(FileStatePatch {
                downloaded: Some(downloaded),
                size: total,
                version: Some(self.ctx.version),
                status: Some("cancelled".into()),
                ..Default::default()
            });
            self.ctx
                .emit(self.app, "download-cancelled", serde_json::json!({}));
        } else {
            let reported_total = total.unwrap_or(self.file_size);
            if !pre_request {
                self.save_artifact(reported_total, downloaded).await;
            }
            self.patch_state(FileStatePatch {
                downloaded: Some(downloaded),
                size: Some(reported_total),
                version: Some(self.ctx.version),
                status: Some("paused".into()),
                ..Default::default()
            });
            self.ctx.emit(
                self.app,
                "download-paused",
                serde_json::json!({ "downloaded": downloaded, "total": reported_total }),
            );
        }
    }
}

// A control action and the first request share a single ordering point. Never
// hold a synchronous guard across network I/O. Direct (non-queue) downloads
// also use this path and intentionally have no queue ID.
fn begin_transfer<T>(
    scheduler: &Mutex<()>,
    cancel: &Mutex<HashMap<String, bool>>,
    active: &Mutex<HashMap<String, PersistedQueueEntry>>,
    ctx: &DownloadTaskContext,
    start: impl FnOnce(Option<String>) -> T,
) -> Option<T> {
    let _scheduler = scheduler.lock().unwrap();
    if cancel
        .lock()
        .unwrap()
        .get(&ctx.run_id)
        .copied()
        .unwrap_or(false)
    {
        return None;
    }
    let queue_id = match &ctx.batch_id {
        Some(_) => Some(activate_transfer(&mut active.lock().unwrap(), ctx)?),
        None => None,
    };
    Some(start(queue_id))
}

async fn until_stopped<T>(
    notify: &tokio::sync::Notify,
    stopped: impl Fn() -> bool,
    work: impl std::future::Future<Output = T>,
) -> Option<T> {
    tokio::pin!(work);
    loop {
        // Subscribe before checking the flag so a concurrent stop is never lost.
        let changed = notify.notified();
        tokio::pin!(changed);
        changed.as_mut().enable();
        if stopped() {
            return None;
        }
        tokio::select! {
            biased;
            _ = &mut changed => {},
            result = &mut work => return (!stopped()).then_some(result),
        }
    }
}

async fn send_download_request(
    transfer: &SingleFileTransfer<'_>,
    url: &str,
    artifact: Option<&DownloadArtifactState>,
    resume_from: u64,
) -> Option<reqwest::Response> {
    let mut req = HTTP_CLIENT.get(url).header("User-Agent", "Mozilla/5.0");
    if resume_from > 0 {
        req = req.header("Range", format!("bytes={}-", resume_from));
        let if_range = artifact.and_then(|state| {
            state
                .etag
                .as_deref()
                .filter(|etag| !etag.trim_start().starts_with("W/"))
                .or(state.last_modified.as_deref())
        });
        if let Some(validator) = if_range {
            req = req.header(IF_RANGE, validator);
        }
    }

    let state = transfer.shared;
    let request =
        begin_transfer(
            &state.download_scheduler_lock,
            &state.cancel_flags,
            &state.download_active_entries,
            transfer.ctx,
            |queue_id| {
                if let Some(queue_id) = queue_id {
                    transfer.ctx.emit(transfer.app, "download-started", serde_json::json!({
                    "queueId": queue_id, "downloaded": resume_from, "total": transfer.file_size,
                }));
                }
                req.send()
            },
        );
    let response = match request {
        Some(request) => {
            until_stopped(
                &state.download_slot_notify,
                || transfer.is_cancelled(),
                tokio::time::timeout(DOWNLOAD_RESPONSE_TIMEOUT, request),
            )
            .await
        }
        // A replaced run no longer owns the destination. Never clean up its successor.
        None if !transfer.is_cancelled() => return None,
        None => None,
    };
    let Some(response) = response else {
        transfer
            .handle_cancel_or_pause(resume_from, None, true)
            .await;
        return None;
    };
    match response {
        Ok(Ok(response)) => Some(response),
        Ok(Err(error)) => {
            transfer
                .save_artifact(transfer.file_size, resume_from)
                .await;
            transfer.record_failure(
                resume_from,
                None,
                error.to_string(),
                RetryPolicy::FileAndBatch,
            );
            None
        }
        Err(_) => {
            transfer.record_failure(
                resume_from,
                None,
                "Timed out waiting for download response headers",
                RetryPolicy::FileAndBatch,
            );
            None
        }
    }
}

async fn handle_unsatisfied_range_response(
    transfer: &SingleFileTransfer<'_>,
    resp: &reqwest::Response,
) {
    let part_size = transfer
        .save_path
        .metadata(&transfer.temp_path)
        .map(|m| m.len())
        .unwrap_or(0);
    let remote_size = response_content_range(resp.headers()).and_then(|range| range.total);
    if unsatisfied_range_is_complete(part_size, transfer.file_size, remote_size) {
        match transfer.publish(transfer.file_size) {
            Ok(true) => {}
            Ok(false) => {
                transfer
                    .handle_cancel_or_pause(part_size, None, false)
                    .await
            }
            Err(error) => {
                transfer.record_failure(part_size, None, error, RetryPolicy::FileAndBatch)
            }
        }
        return;
    }

    let remote_changed = remote_size
        .map(|remote| remote != transfer.file_size)
        .unwrap_or(false);
    if part_size > transfer.file_size || remote_changed {
        let _ = transfer.save_path.remove(&transfer.temp_path);
        transfer.cleanup_artifact();
        let message =
            if let Some(remote) = remote_size.filter(|remote| *remote != transfer.file_size) {
                format!(
                    "Remote object size changed from {} to {remote} bytes",
                    transfer.file_size
                )
            } else {
                "Download corrupted: part file is larger than expected".to_string()
            };
        transfer.record_failure(0, None, message, RetryPolicy::FileAndBatch);
        return;
    }

    transfer.save_artifact(transfer.file_size, 0).await;
    transfer.record_failure(
        0,
        None,
        "Resume offset is outside the remote object; restart the download",
        RetryPolicy::FileAndBatch,
    );
}

async fn validate_download_response(
    transfer: &SingleFileTransfer<'_>,
    resp: &reqwest::Response,
    artifact: Option<&DownloadArtifactState>,
    resp_etag: &Option<String>,
    resp_last_modified: &Option<String>,
    resume_from: u64,
) -> Option<(bool, u64)> {
    // A 416 is only a completion signal when local and remote sizes agree exactly.
    if resp.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
        handle_unsatisfied_range_response(transfer, resp).await;
        return None;
    }

    if !resp.status().is_success() && resp.status() != reqwest::StatusCode::PARTIAL_CONTENT {
        let status_code = resp.status().as_u16();
        let msg = match status_code {
            404 => "文件不存在 / File not found",
            403 => "访问被拒绝 / Access denied",
            429 => "请求过于频繁，请稍后重试 / Too many requests, please retry later",
            code => &format!("HTTP {}", code),
        };
        let policy = if is_retryable_error(Some(status_code)) {
            RetryPolicy::FileAndBatch
        } else {
            RetryPolicy::Never
        };
        transfer
            .save_artifact(transfer.file_size, resume_from)
            .await;
        transfer.record_failure(resume_from, None, msg, policy);
        return None;
    }

    let is_partial = resp.status() == reqwest::StatusCode::PARTIAL_CONTENT;
    if is_partial {
        if let Err(error) = validate_partial_response(resp.headers(), resume_from, transfer.file_size)
        {
            let _ = transfer.save_path.remove(&transfer.temp_path);
            transfer.cleanup_artifact();
            transfer.record_failure(0, None, error, RetryPolicy::FileAndBatch);
            return None;
        }
    }
    let mut effective_resume = if is_partial { resume_from } else { 0 };

    // A1-05: 200 OK with .part file means server ignored Range header, so restart.
    if !is_partial && transfer.save_path.metadata(&transfer.temp_path).is_ok() {
        transfer.patch_state(FileStatePatch {
            downloaded: Some(0),
            version: Some(transfer.ctx.version),
            status: Some("active".into()),
            error: Some(None),
            ..Default::default()
        });
        transfer
            .ctx
            .emit(transfer.app, "download-restarted", serde_json::json!({}));
        effective_resume = 0;
    }

    // A1-06: Check if remote file changed (ETag/Last-Modified mismatch on resume)
    if let Some(old_state) = artifact {
        let etag_changed =
            resp_etag.is_some() && old_state.etag.is_some() && *resp_etag != old_state.etag;
        let lm_changed = resp_last_modified.is_some()
            && old_state.last_modified.is_some()
            && *resp_last_modified != old_state.last_modified;
        if (etag_changed || lm_changed) && transfer.save_path.metadata(&transfer.temp_path).is_ok()
        {
            transfer.patch_state(FileStatePatch {
                downloaded: Some(0),
                version: Some(transfer.ctx.version),
                status: Some("active".into()),
                error: Some(None),
                ..Default::default()
            });
            transfer.ctx.emit(
                transfer.app,
                "download-remote-changed",
                serde_json::json!({}),
            );
            transfer.cleanup_artifact();
            transfer.record_failure(
                0,
                None,
                "Remote object changed during resume; restarting from byte zero",
                RetryPolicy::FileAndBatch,
            );
            return None;
        }
    }

    Some((is_partial, effective_resume))
}

async fn open_partial_download_file(
    transfer: &SingleFileTransfer<'_>,
    is_partial: bool,
    downloaded: u64,
    total: u64,
) -> Option<tokio::fs::File> {
    let open_save_path = transfer.save_path.clone();
    let open_app = transfer.app.clone();
    let open_task_id = transfer.ctx.task_id.clone();
    let open_temp_path = transfer.temp_path.clone();

    match tokio::task::spawn_blocking(move || {
        ownership::open_partial(
            &open_app.state::<AppState>(),
            &open_task_id,
            &open_save_path,
            &open_temp_path,
            is_partial,
        )
    })
    .await
    .map_err(|error| format!("download file open worker failed: {error}"))
    .and_then(|result| result)
    {
        Ok(file) => Some(tokio::fs::File::from_std(file)),
        Err(error) => {
            transfer.save_artifact(total, downloaded).await;
            transfer.record_failure(downloaded, Some(total), error, RetryPolicy::BatchOnly);
            None
        }
    }
}

async fn stream_download_body(
    transfer: &SingleFileTransfer<'_>,
    resp: reqwest::Response,
    mut file: tokio::fs::File,
    initial_downloaded: u64,
    total: u64,
) -> Option<u64> {
    let mut downloaded = initial_downloaded;
    let mut win_start = std::time::Instant::now();
    let mut win_bytes: u64 = 0;
    // Emit immediately the first time.
    let mut last_emit = std::time::Instant::now() - std::time::Duration::from_secs(1);
    let mut last_artifact_save = std::time::Instant::now() - std::time::Duration::from_secs(2);
    let mut stream = resp.bytes_stream();
    let mut last_received = std::time::Instant::now();

    loop {
        if transfer.is_cancelled() {
            // Release the partial file handle before cleanup or status events on Windows.
            drop(file);
            transfer
                .handle_cancel_or_pause(downloaded, Some(total), false)
                .await;
            return None;
        }
        let chunk = match tokio::time::timeout(std::time::Duration::from_millis(500), stream.next())
            .await
        {
            Ok(Some(chunk)) => {
                last_received = std::time::Instant::now();
                chunk
            }
            Ok(None) => break,
            Err(_) if last_received.elapsed() < DOWNLOAD_IDLE_TIMEOUT => continue,
            Err(_) => {
                drop(file);
                transfer.record_failure(
                    downloaded,
                    Some(total),
                    "Download connection was idle for 60 seconds",
                    RetryPolicy::FileAndBatch,
                );
                return None;
            }
        };
        match chunk {
            Ok(bytes) => {
                let len = bytes.len() as u64;
                if !throttle_download_bytes(transfer.shared, len, &transfer.ctx.run_id).await {
                    // Re-enter the cancellation branch before writing this chunk.
                    continue;
                }
                if let Err(error) = file.write_all(&bytes).await {
                    drop(file);
                    let persisted_downloaded = transfer
                        .save_path
                        .metadata(&transfer.temp_path)
                        .map(|metadata| metadata.len())
                        .unwrap_or(downloaded);
                    transfer.save_artifact(total, persisted_downloaded).await;
                    transfer.record_failure(
                        persisted_downloaded,
                        Some(total),
                        format!("File create/write failed: {error}"),
                        RetryPolicy::Never,
                    );
                    return None;
                }
                downloaded += len;
                let now = std::time::Instant::now();
                win_bytes += len;
                let win_elapsed = now.duration_since(win_start).as_secs_f64();
                let speed = if win_elapsed >= 1.0 {
                    let s = win_bytes as f64 / win_elapsed;
                    win_start = now;
                    win_bytes = 0;
                    s
                } else if win_elapsed > 0.0 {
                    win_bytes as f64 / win_elapsed
                } else {
                    0.0
                };
                if last_emit.elapsed().as_millis() >= 500 {
                    last_emit = now;
                    transfer.patch_state(FileStatePatch {
                        run_id: Some(transfer.ctx.run_id.clone()),
                        downloaded: Some(downloaded),
                        size: Some(total),
                        version: Some(transfer.ctx.version),
                        status: Some("active".into()),
                        error: Some(None),
                    });
                    transfer.ctx.emit(
                        transfer.app,
                        "download-progress",
                        serde_json::json!({
                            "downloaded": downloaded,
                            "total": total,
                            "speed": speed,
                        }),
                    );
                    if last_artifact_save.elapsed() >= std::time::Duration::from_secs(2) {
                        last_artifact_save = now;
                        transfer.save_artifact(total, downloaded).await;
                    }
                }
            }
            Err(error) => {
                drop(file);
                transfer.save_artifact(total, downloaded).await;
                transfer.record_failure(
                    downloaded,
                    Some(total),
                    error.to_string(),
                    RetryPolicy::FileAndBatch,
                );
                return None;
            }
        }
    }

    if let Err(error) = async {
        file.flush().await?;
        file.sync_all().await
    }
    .await
    {
        drop(file);
        transfer.record_failure(
            downloaded,
            Some(total),
            format!("Failed to flush completed download: {error}"),
            RetryPolicy::FileAndBatch,
        );
        return None;
    }
    drop(file);
    Some(downloaded)
}

async fn finalize_download_file(transfer: &SingleFileTransfer<'_>, downloaded: u64, total: u64) {
    let actual_size = transfer
        .save_path
        .metadata(&transfer.temp_path)
        .map(|metadata| metadata.len())
        .unwrap_or(0);
    // Response metadata describes the object that was actually transferred. The catalog size is
    // only a fallback because a repository may replace a file after it was browsed.
    let authoritative_size = authoritative_download_size(total, transfer.file_size);
    if authoritative_size > 0 && actual_size != authoritative_size {
        let message =
            format!("Download ended at {actual_size} bytes, expected {authoritative_size} bytes");
        transfer.save_artifact(authoritative_size, actual_size).await;
        transfer.record_failure(
            actual_size,
            Some(authoritative_size),
            message,
            RetryPolicy::FileAndBatch,
        );
        return;
    }

    match transfer.publish(total) {
        Ok(true) => {}
        Ok(false) => transfer.handle_cancel_or_pause(downloaded, Some(total), false).await,
        Err(error) => {
            transfer.save_artifact(total, downloaded).await;
            transfer.record_failure(
                downloaded,
                Some(total),
                format!("Failed to finalize download: {error}"),
                RetryPolicy::BatchOnly,
            );
        }
    }
}

async fn download_single_file(
    ctx: DownloadTaskContext,
    url: String,
    save_path: DownloadDirectory,
    file_size: u64,
    app: tauri::AppHandle,
    failures: Arc<BatchFailures>,
) {
    let file_name = match sanitize_file_name(&ctx.file_name) {
        Ok(n) => n,
        Err(e) => {
            ctx.reject(&app, &failures, e);
            return;
        }
    };
    let (final_path, temp_path, _metadata_path) = build_download_paths(&save_path.path, &file_name);
    let metadata_path = artifact_state_path(&temp_path);
    let shared = app.state::<AppState>();
    let path_key = normalized_destination_key(&final_path);

    // Inspect reservations under the same scheduler lock that publishes them.
    // A replacement must not claim partials before old cleanup has finished.
    let scheduler = loop {
        let mut pending = {
            let guard = shared.download_scheduler_lock.lock().unwrap();
            let Some(wait) = cleanup::pending(&ctx.task_id, &ctx.file_name) else {
                break guard;
            };
            wait
        };
        let _ = pending.changed().await;
    };
    if let Some(batch) = &ctx.batch_id {
        let owned = shared
            .download_active_entries
            .lock()
            .unwrap()
            .get(batch)
            .is_some_and(|entry| entry.files.iter().any(|file| owns_run(file, &ctx)));
        if !owned {
            return;
        }
    }
    {
        let mut active_paths = shared.active_download_paths.lock().unwrap();
        if !active_paths.insert(path_key.clone()) {
            drop(active_paths);
            ctx.reject(
                &app,
                &failures,
                "Another download is already writing this destination".into(),
            );
            return;
        }
    }
    shared
        .active_downloads
        .lock()
        .unwrap()
        .insert(ctx.run_id.clone());
    let _guard = ActiveDownloadGuard {
        app: app.clone(),
        run_id: ctx.run_id.clone(),
        path_key,
    };
    drop(scheduler);
    if let Err(error) = ownership::claim(
        &shared,
        &ctx.task_id,
        &save_path,
        &final_path,
        &temp_path,
        &metadata_path,
    ) {
        ctx.reject(&app, &failures, error);
        return;
    }

    let artifact = load_artifact_state_async(&save_path, &temp_path).await;
    // The partial file is the source of truth. A process crash or a failed `write_all` can leave
    // more (or fewer) bytes on disk than the last artifact checkpoint recorded. Resuming from the
    // checkpoint while appending to the real file would otherwise create a gap or duplicate data.
    let resume_from = save_path
        .metadata(&temp_path)
        .map(|metadata| metadata.len())
        .unwrap_or(0);
    let mut transfer = SingleFileTransfer {
        ctx: &ctx,
        app: &app,
        shared: shared.inner(),
        save_path: &save_path,
        final_path,
        temp_path,
        file_size,
        failures: &failures,
        save_etag: artifact.as_ref().and_then(|a| a.etag.clone()),
        save_lm: artifact.as_ref().and_then(|a| a.last_modified.clone()),
    };

    let Some(resp) = send_download_request(&transfer, &url, artifact.as_ref(), resume_from).await
    else {
        return;
    };

    // A1-06: Read ETag and Last-Modified from response headers and persist immediately.
    let resp_etag = resp
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let resp_last_modified = resp
        .headers()
        .get("last-modified")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    transfer.save_etag = resp_etag.clone();
    transfer.save_lm = resp_last_modified.clone();
    transfer
        .save_artifact(transfer.file_size, resume_from)
        .await;

    let Some((is_partial, resume_from)) = validate_download_response(
        &transfer,
        &resp,
        artifact.as_ref(),
        &resp_etag,
        &resp_last_modified,
        resume_from,
    )
    .await
    else {
        return;
    };

    let total = response_total_size(resp.headers(), resume_from, transfer.file_size);
    let Some(file) = open_partial_download_file(&transfer, is_partial, resume_from, total).await
    else {
        return;
    };
    let Some(downloaded) = stream_download_body(&transfer, resp, file, resume_from, total).await
    else {
        return;
    };
    finalize_download_file(&transfer, downloaded, total).await;
}

// ModelScope browse.

fn has_supported_download_extension(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("gguf") || extension.eq_ignore_ascii_case("gguf_file") || extension.eq_ignore_ascii_case("txt")
        })
}

pub async fn browse_modelscope(repo_id: String) -> Result<Vec<MsFileEntry>, String> {
    let repo_id = sanitize_repo_id(&repo_id)?;
    let url = format!(
        "https://www.modelscope.cn/api/v1/models/{}/repo/files?Recursive=true",
        repo_id
    );
    let resp = HTTP_CLIENT
        .get(&url)
        .timeout(REPOSITORY_BROWSE_TIMEOUT)
        .send()
        .await
        .map_err(|e| format!("网络错误: {}", e))?;
    if !resp.status().is_success() {
        return Err(format!(
            "ModelScope repository request failed (HTTP {})",
            resp.status()
        ));
    }
    let body: serde_json::Value = read_bounded_json(resp, "ModelScope repository").await?;

    if !body
        .get("Success")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        let msg = body
            .get("Message")
            .and_then(|v| v.as_str())
            .unwrap_or("未知错误");
        return Err(msg.to_string());
    }

    let empty_vec = vec![];
    let files = body["Data"]["Files"].as_array().unwrap_or(&empty_vec);
    let mut result: Vec<MsFileEntry> = files
        .iter()
        .filter_map(|f| {
            if f.get("Type")?.as_str()? != "blob" {
                return None;
            }
            let name = f.get("Name")?.as_str()?.to_string();
            if !has_supported_download_extension(&name) {
                return None;
            }
            Some(MsFileEntry {
                file_type: utils::classify_gguf_file(Path::new(&name)).to_string(),
                name,
                path: f.get("Path")?.as_str()?.to_string(),
                size: f.get("Size")?.as_u64().unwrap_or(0),
                task_id: None,
                run_id: None,
                downloaded: None,
                version: None,
                status: None,
                error: None,
            })
        })
        .collect();

    result.sort_by_key(|e| match e.file_type.as_str() {
        "mmproj" => 0,
        "model" => 1,
        "imatrix" => 2,
        _ => 9,
    });
    Ok(result)
}

// ModelScope parallel download.

pub async fn download_modelscope_files(
    repo_id: String,
    files: Vec<MsFileEntry>,
    save_dir: String,
    app: tauri::AppHandle,
) -> Result<(), String> {
    download_files(repo_id, files, save_dir, app, "modelscope", None).await
}

async fn download_files(
    repo_id: String,
    files: Vec<MsFileEntry>,
    save_dir: String,
    app: tauri::AppHandle,
    source: &str,
    batch_id: Option<String>,
) -> Result<(), String> {
    let repo_id = sanitize_repo_id(&repo_id)?;
    let save_path = resolve_repo_save_path(&app, &save_dir, &repo_id)?;

    let mut handles = Vec::with_capacity(files.len());
    let failures = Arc::new(BatchFailures::default());

    for file in files {
        validate_managed_file(&file)?;
        let encoded_path = percent_encode_path(&file.path)?;
        let url = if source == "modelscope" {
            format!("https://modelscope.cn/models/{repo_id}/resolve/master/{encoded_path}")
        } else {
            format!("https://huggingface.co/{repo_id}/resolve/main/{encoded_path}")
        };
        let dest_dir = remote_parent_dir(&save_path.path, &file.path)?;
        let dest_dir = save_path
            .descend(&dest_dir, true)
            .map_err(|e| e.to_string())?;
        let mut ctx = build_task_context(&file, &repo_id, source);
        ctx.batch_id.clone_from(&batch_id);
        let failures = Arc::clone(&failures);
        let handle = tokio::spawn({
            let app = app.clone();
            async move {
                let state = app.state::<AppState>();
                let slot = until_stopped(
                    &state.download_slot_notify,
                    || {
                        state
                            .cancel_flags
                            .lock()
                            .unwrap()
                            .get(&ctx.run_id)
                            .copied()
                            .unwrap_or(false)
                    },
                    acquire_global_download_slot(&app),
                )
                .await;
                let Some(_slot) = slot else {
                    // A blocked worker has not claimed a destination. Acknowledge
                    // the stop without opening files or waiting for its siblings.
                    let _scheduler = state.download_scheduler_lock.lock().unwrap();
                    let paused = state
                        .pause_flags
                        .lock()
                        .unwrap()
                        .get(&ctx.run_id)
                        .copied()
                        .unwrap_or(false);
                    let status = if paused { "paused" } else { "cancelled" };
                    let updated = update_manager_file_state(
                        &state,
                        &ctx,
                        FileStatePatch {
                            status: Some(status.into()),
                            ..Default::default()
                        },
                    );
                    if updated || ctx.batch_id.is_none() {
                        ctx.emit(&app, if paused { "download-paused" } else { "download-cancelled" },
                            serde_json::json!({"downloaded":file.downloaded.unwrap_or(0), "total":file.size}));
                    }
                    return;
                };
                download_single_file(ctx, url, dest_dir, file.size, app, failures).await;
            }
        });
        handles.push(handle);
    }

    for h in handles {
        let _ = h.await;
    }
    failures.result()
}

// Download controls.

// The scheduler serializes control decisions with activation and publication.
// Resolve older callers that send only a task ID to the current run.
fn request_file_stop(
    state: &AppState,
    task_id: String,
    run_id: Option<String>,
    paused: bool,
) -> String {
    let key = run_id
        .or_else(|| {
            state
                .download_active_entries
                .lock()
                .unwrap()
                .values()
                .flat_map(|entry| &entry.files)
                .find(|file| file.task_id.as_ref() == Some(&task_id))
                .and_then(|file| file.run_id.clone())
        })
        .unwrap_or(task_id);
    let mut cancel = state.cancel_flags.lock().unwrap();
    let mut pause = state.pause_flags.lock().unwrap();
    if paused {
        // Once a run is cancelled, a late pause must not resurrect it.
        if !cancel.contains_key(&key) {
            pause.insert(key.clone(), true);
        }
    } else {
        pause.remove(&key);
    }
    cancel.insert(key.clone(), true);
    state.download_slot_notify.notify_waiters();
    key
}

pub async fn cancel_file_download(
    task_id: String,
    run_id: Option<String>,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let _scheduler = state
        .download_scheduler_lock
        .lock()
        .map_err(|_| "download scheduler lock is poisoned".to_string())?;
    request_file_stop(&state, task_id, run_id, false);
    Ok(())
}

pub async fn pause_file_download(
    task_id: String,
    run_id: Option<String>,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let _scheduler = state
        .download_scheduler_lock
        .lock()
        .map_err(|_| "download scheduler lock is poisoned".to_string())?;
    // A queued file has no running transfer to observe cancellation flags.
    // Move it to durable paused history without pausing its queued siblings.
    let mut queue = state.download_queue.lock().unwrap().clone();
    if let Some(paused) = take_queued_file_for_pause(&mut queue, &task_id, run_id.as_deref()) {
        update_download_state(&state, |persisted| {
            remove_task_from_entries(persisted, &task_id);
            persisted.push(paused);
            Ok(())
        })?;
        *state.download_queue.lock().unwrap() = queue;
        return Ok(());
    }
    request_file_stop(&state, task_id, run_id, true);
    Ok(())
}

fn take_queued_file_for_pause(
    queue: &mut Vec<PersistedQueueEntry>,
    task_id: &str,
    run_id: Option<&str>,
) -> Option<PersistedQueueEntry> {
    let (entry_index, file_index) = queue.iter().enumerate().find_map(|(index, entry)| {
        entry
            .files
            .iter()
            .position(|file| {
                file.task_id.as_deref() == Some(task_id)
                    && run_id.is_none_or(|id| file.run_id.as_deref() == Some(id))
                    && !is_terminal_download_file(file)
            })
            .map(|file_index| (index, file_index))
    })?;
    let mut paused = queue[entry_index].clone();
    let mut file = queue[entry_index].files.remove(file_index);
    file.status = Some("paused".into());
    paused.id = uuid::Uuid::new_v4().to_string();
    paused.files = vec![file];
    paused.status = "paused".into();
    queue[entry_index].status = derive_entry_status(&queue[entry_index]);
    queue.retain(|entry| !entry.files.is_empty());
    Some(paused)
}

pub async fn cancel_and_cleanup_download(
    task_id: String,
    file_name: String,
    run_id: Option<String>,
    version: Option<u32>,
    state: tauri::State<'_, AppState>,
    app: tauri::AppHandle,
) -> Result<(), String> {
    let _ = sanitize_file_name(&file_name)?;
    let scheduler = state
        .download_scheduler_lock
        .lock()
        .map_err(|_| "download scheduler lock is poisoned".to_string())?;
    let run_id_for_match = run_id.as_deref();
    let mut entries = load_download_state(&state)?;
    entries.extend(state.download_queue.lock().unwrap().clone());
    entries.extend(
        state
            .download_active_entries
            .lock()
            .unwrap()
            .values()
            .cloned(),
    );
    let base_dir = state
        .config_dir
        .lock()
        .unwrap()
        .parent()
        .unwrap_or(Path::new("."))
        .to_path_buf();
    let (root, trusted_final_path, trusted_temp_path, trusted_metadata_path) =
        trusted_download_cleanup_paths(
            &entries,
            &base_dir,
            &task_id,
            &file_name,
            run_id_for_match,
        )?;
    // Resolve the parent directory so symlinks and traversal cannot escape the managed root.
    let cpath = verified_managed_cleanup_path(&root, &trusted_final_path)?;
    let ctemp = verified_managed_cleanup_path(&root, &trusted_temp_path)?;
    let cmetadata = verified_managed_cleanup_path(&root, &trusted_metadata_path)?;
    let key = request_file_stop(&state, task_id.clone(), run_id, false);
    drop(scheduler);

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while state.active_downloads.lock().unwrap().contains(&key) {
        if std::time::Instant::now() >= deadline {
            return Err("Timed out waiting for the download worker to stop before cleanup".into());
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    let _scheduler = state
        .download_scheduler_lock
        .lock()
        .map_err(|_| "download scheduler lock is poisoned".to_string())?;
    for path in [&cpath, &ctemp, &cmetadata] {
        match ownership::remove(&state, &task_id, &root, path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("Failed to remove {}: {error}", path.display())),
        }
    }
    remove_manager_file(&state, &task_id)?;
    let _ = app.emit("download-removed", serde_json::json!({ "taskId": task_id, "fileName": file_name, "version": version.unwrap_or(0) }));
    Ok(())
}

// HuggingFace data structures and browse.

#[derive(serde::Deserialize)]
struct HfFileEntry {
    path: String,
    #[serde(rename = "type")]
    entry_type: String,
    size: Option<u64>,
    #[serde(default)]
    lfs: Option<HfLfsInfo>,
}

#[derive(serde::Deserialize)]
struct HfLfsInfo {
    size: u64,
}

pub async fn browse_huggingface(repo_id: String) -> Result<Vec<MsFileEntry>, String> {
    let repo_id = sanitize_repo_id(&repo_id)?;
    let initial_url = format!(
        "https://huggingface.co/api/models/{}/tree/main?recursive=true",
        repo_id
    );
    let mut next_url = Some(
        reqwest::Url::parse(&initial_url)
            .map_err(|error| format!("invalid Hugging Face repository URL: {error}"))?,
    );
    let mut entries = Vec::new();
    let mut seen_paths = HashSet::new();

    for page in 0..MAX_HUGGINGFACE_TREE_PAGES {
        let Some(url) = next_url.take() else {
            break;
        };
        let resp = HTTP_CLIENT
            .get(url.clone())
            .timeout(REPOSITORY_BROWSE_TIMEOUT)
            .send()
            .await
            .map_err(|e| format!("网络错误: {}", e))?;
        if !resp.status().is_success() {
            return Err(format!("仓库未找到 (HTTP {})", resp.status()));
        }
        next_url = huggingface_next_page(resp.headers(), &url)?;
        let page_entries: Vec<HfFileEntry> =
            read_bounded_json(resp, "Hugging Face repository page").await?;
        for entry in page_entries {
            if seen_paths.insert(entry.path.clone()) {
                entries.push(entry);
            }
        }
        if entries.len() > MAX_HUGGINGFACE_TREE_ENTRIES {
            return Err(format!(
                "Hugging Face repository exceeded the {} entry limit",
                MAX_HUGGINGFACE_TREE_ENTRIES
            ));
        }
        if next_url.is_none() {
            break;
        }
        if page + 1 == MAX_HUGGINGFACE_TREE_PAGES {
            return Err(format!(
                "Hugging Face repository exceeded the {} page limit",
                MAX_HUGGINGFACE_TREE_PAGES
            ));
        }
    }

    let mut result: Vec<MsFileEntry> = entries
        .iter()
        .filter_map(|e| {
            if e.entry_type != "file" {
                return None;
            }
            let name = e.path.split('/').next_back()?.to_string();
            if !has_supported_download_extension(&name) {
                return None;
            }
            let size = e.lfs.as_ref().map(|l| l.size).or(e.size).unwrap_or(0);
            Some(MsFileEntry {
                file_type: utils::classify_gguf_file(Path::new(&name)).to_string(),
                name,
                path: e.path.clone(),
                size,
                task_id: None,
                run_id: None,
                downloaded: None,
                version: None,
                status: None,
                error: None,
            })
        })
        .collect();

    result.sort_by_key(|e| match e.file_type.as_str() {
        "mmproj" => 0,
        "model" => 1,
        "imatrix" => 2,
        _ => 9,
    });
    Ok(result)
}

// HuggingFace download.

pub async fn download_huggingface_files(
    repo_id: String,
    files: Vec<MsFileEntry>,
    save_dir: String,
    app: tauri::AppHandle,
) -> Result<(), String> {
    download_files(repo_id, files, save_dir, app, "huggingface", None).await
}

/// Check if local file exists and return its size.
pub async fn check_local_file(path: String) -> Result<Option<u64>, String> {
    Ok(check_local_files(vec![path]).await?.pop().flatten())
}

/// Check local files in one blocking worker so repository browsing does not issue one IPC call
/// and one synchronous metadata lookup per file.
pub async fn check_local_files(paths: Vec<String>) -> Result<Vec<Option<u64>>, String> {
    if paths.len() > MAX_HUGGINGFACE_TREE_ENTRIES {
        return Err(format!(
            "local file check exceeded the {} path limit",
            MAX_HUGGINGFACE_TREE_ENTRIES
        ));
    }
    tokio::task::spawn_blocking(move || {
        paths
            .into_iter()
            .map(|path| match std::fs::metadata(path) {
                Ok(metadata) if metadata.is_file() => Some(metadata.len()),
                _ => None,
            })
            .collect()
    })
    .await
    .map_err(|error| format!("local file check worker failed: {error}"))
}

fn managed_removal_target(
    task_id: &str,
    state: &AppState,
) -> Result<(PathBuf, PathBuf, Vec<String>), String> {
    if state.download_queue.lock().unwrap().iter().any(|entry| {
        entry
            .files
            .iter()
            .any(|file| file.task_id.as_deref() == Some(task_id))
    }) || state
        .download_active_entries
        .lock()
        .unwrap()
        .values()
        .any(|entry| {
            entry.files.iter().any(|file| {
                file.task_id.as_deref() == Some(task_id)
                    && matches!(
                        file.status.as_deref(),
                        Some("active" | "queued" | "pausing")
                    )
            })
        })
    {
        return Err("Pause or cancel the active download before deleting its output".into());
    }
    let mut entries = load_download_state(state)?;
    entries.extend(load_download_artifact_entries(state)?);
    entries.extend(state.download_queue.lock().unwrap().clone());
    entries.extend(
        state
            .download_active_entries
            .lock()
            .unwrap()
            .values()
            .cloned(),
    );
    let base_dir = state
        .config_dir
        .lock()
        .unwrap()
        .parent()
        .unwrap_or(Path::new("."))
        .to_path_buf();
    let (root, final_path, _, _) =
        registered_download_paths_for_task(&entries, &base_dir, task_id)?;
    let verified = verified_managed_cleanup_path(&root, &final_path)?;
    if !ownership::owns(state, task_id, &verified)? {
        return Err("此文件没有后端下载所有权记录，请使用模型管理界面的删除操作".into());
    }
    let instances = state.instances.lock().unwrap().clone();
    let running = state.running.lock().unwrap().clone();
    let references = crate::commands::scanner::instances_referencing_models(
        &instances, &running, std::slice::from_ref(&verified),
    )?;
    Ok((root, verified, references))
}

#[tauri::command]
pub fn preview_download_removal(
    task_id: String,
    state: tauri::State<'_, AppState>,
) -> crate::error::AppResult<serde_json::Value> {
    let _scheduler = state.download_scheduler_lock.lock()
        .map_err(|_| crate::error::AppError::new("INTERNAL", "Download lock unavailable", true))?;
    let (_, path, references) = managed_removal_target(&task_id, &state)
        .map_err(crate::error::AppError::from)?;
    Ok(serde_json::json!({"path": path, "referencedBy": references}))
}

pub async fn delete_managed_local_file(
    task_id: String,
    expected_path: Option<String>,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let _scheduler = state
        .download_scheduler_lock
        .lock()
        .map_err(|_| "download scheduler lock is poisoned".to_string())?;
    let (root, verified, references) = managed_removal_target(&task_id, &state)?;
    if expected_path.as_deref().is_some_and(|path| !crate::path_utils::paths_equal(Path::new(path), &verified)) {
        return Err("CONFIG_CONFLICT: download target changed".into());
    }
    if !references.is_empty() {
        return Err(format!("MODEL_REFERENCED: {}", references.join(", ")));
    }
    match ownership::remove(&state, &task_id, &root, &verified) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("Failed to remove {}: {error}", verified.display())),
    }
    remove_manager_file(&state, &task_id)?;
    Ok(())
}

// Download queue persistence.

use crate::models::DownloadState;

fn download_artifact_ledger_path(state: &AppState) -> PathBuf {
    state
        .config_dir
        .lock()
        .unwrap()
        .join("download-artifacts-v1.json")
}

fn save_download_artifact_ledger_at_path(
    path: &Path,
    ledger: &DownloadArtifactLedger,
) -> Result<(), String> {
    if ledger.entries.is_empty() {
        return match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(format!(
                "failed to remove download artifact ledger: {error}"
            )),
        };
    }
    let bytes = serde_json::to_vec_pretty(ledger)
        .map_err(|error| format!("failed to serialize download artifact ledger: {error}"))?;
    crate::persistence::atomic_write(path, &bytes, None)
}

fn load_download_artifact_ledger_at_path(path: &Path) -> Result<DownloadArtifactLedger, String> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(DownloadArtifactLedger::default())
        }
        Err(error) => return Err(format!("failed to read download artifact ledger: {error}")),
    };
    let ledger: DownloadArtifactLedger = serde_json::from_slice(&bytes)
        .map_err(|error| format!("failed to parse download artifact ledger: {error}"))?;
    if ledger.schema_version != DOWNLOAD_ARTIFACT_LEDGER_SCHEMA_VERSION {
        return Err("download artifact ledger schema is unsupported".into());
    }
    Ok(ledger)
}

fn load_download_artifact_entries(state: &AppState) -> Result<Vec<PersistedQueueEntry>, String> {
    let _guard = DOWNLOAD_ARTIFACT_LEDGER_LOCK
        .lock()
        .map_err(|_| "download artifact ledger lock is poisoned".to_string())?;
    Ok(load_download_artifact_ledger_at_path(&download_artifact_ledger_path(state))?.entries)
}

fn update_download_artifact_ledger<R>(
    state: &AppState,
    update: impl FnOnce(&mut Vec<PersistedQueueEntry>) -> Result<R, String>,
) -> Result<R, String> {
    let _guard = DOWNLOAD_ARTIFACT_LEDGER_LOCK
        .lock()
        .map_err(|_| "download artifact ledger lock is poisoned".to_string())?;
    let path = download_artifact_ledger_path(state);
    let mut ledger = load_download_artifact_ledger_at_path(&path)?;
    let result = update(&mut ledger.entries)?;
    save_download_artifact_ledger_at_path(&path, &ledger)?;
    Ok(result)
}

fn completed_artifact_entry(
    entry: &PersistedQueueEntry,
) -> Result<Option<PersistedQueueEntry>, String> {
    let mut completed = entry.clone();
    completed
        .files
        .retain(|file| file.status.as_deref() == Some("completed"));
    if completed.files.is_empty() {
        return Ok(None);
    }
    if completed.files.iter().any(|file| file.task_id.is_none()) {
        return Err("completed download is missing its ownership identity".into());
    }
    completed.status = "completed".into();
    Ok(Some(completed))
}

fn register_completed_download_artifacts(
    state: &AppState,
    entry: &PersistedQueueEntry,
) -> Result<(), String> {
    let Some(completed) = completed_artifact_entry(entry)? else {
        return Ok(());
    };
    let base_dir = state
        .config_dir
        .lock()
        .unwrap()
        .parent()
        .unwrap_or(Path::new("."))
        .to_path_buf();
    validate_queue_entry(&base_dir, &completed)?;
    for file in &completed.files {
        let task_id = file.task_id.as_deref().unwrap_or_default();
        let (root, final_path, _, _) = registered_download_paths_for_task(
            std::slice::from_ref(&completed),
            &base_dir,
            task_id,
        )?;
        let final_path = verified_managed_cleanup_path(&root, &final_path)?;
        validate_download_file_candidate(&final_path)?;
        if !final_path.is_file() {
            return Err("completed download artifact is unavailable".into());
        }
    }
    let task_ids = completed
        .files
        .iter()
        .filter_map(|file| file.task_id.clone())
        .collect::<HashSet<_>>();
    update_download_artifact_ledger(state, move |entries| {
        for task_id in &task_ids {
            remove_task_from_entries(entries, task_id);
        }
        entries.push(completed);
        Ok(())
    })
}

fn remove_download_artifact_ownership(state: &AppState, task_id: &str) -> Result<bool, String> {
    update_download_artifact_ledger(state, |entries| {
        Ok(remove_task_from_entries(entries, task_id))
    })
}

fn persist_manager_queue(state: &AppState) -> Result<(), String> {
    let queue = state.download_queue.lock().unwrap().clone();
    persist_queue_snapshot(state, queue)
}

fn persist_queue_snapshot(state: &AppState, queue: Vec<PersistedQueueEntry>) -> Result<(), String> {
    let queued_ids = queue
        .iter()
        .map(|entry| entry.id.clone())
        .collect::<std::collections::HashSet<_>>();
    let queued_task_ids = queue
        .iter()
        .flat_map(|entry| entry.files.iter().filter_map(|file| file.task_id.clone()))
        .collect::<std::collections::HashSet<_>>();
    update_download_state(state, move |persisted| {
        persisted.retain(|entry| !is_runtime_queued(entry));
        persisted.retain(|entry| !queued_ids.contains(&entry.id));
        for entry in persisted.iter_mut() {
            entry.files.retain(|file| {
                !file
                    .task_id
                    .as_ref()
                    .is_some_and(|task_id| queued_task_ids.contains(task_id))
            });
            entry.status = derive_entry_status(entry);
        }
        persisted.retain(|entry| !entry.files.is_empty());
        persisted.extend(queue);
        Ok(())
    })
}

fn collect_manager_entries(state: &AppState) -> Vec<PersistedQueueEntry> {
    let mut entries = state.download_queue.lock().unwrap().clone();
    let mut positions = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| (entry.id.clone(), index))
        .collect::<std::collections::HashMap<_, _>>();
    let active_entries = state.download_active_entries.lock().unwrap();

    for entry in active_entries.values() {
        let mut active_entry = entry.clone();
        active_entry.status = "active".into();
        if let Some(index) = positions.get(&active_entry.id).copied() {
            entries[index] = active_entry;
        } else {
            positions.insert(active_entry.id.clone(), entries.len());
            entries.push(active_entry);
        }
    }

    entries
}

// Runtime batches can contain only the resumed files of a persisted batch.
// Overlay by task identity while retaining paused/completed siblings and history.
fn merge_download_snapshot(
    mut persisted: Vec<PersistedQueueEntry>,
    runtime: Vec<PersistedQueueEntry>,
) -> Vec<PersistedQueueEntry> {
    let live_ids: HashSet<_> = runtime
        .iter()
        .flat_map(|entry| entry.files.iter().filter_map(|file| file.task_id.as_ref()))
        .collect();
    for entry in &mut persisted {
        entry.files.retain(|file| {
            !file
                .task_id
                .as_ref()
                .is_some_and(|id| live_ids.contains(id))
        });
        entry.status = derive_entry_status(entry);
    }
    persisted.retain(|entry| !entry.files.is_empty());
    for mut entry in runtime {
        if let Some(index) = persisted.iter().position(|saved| saved.id == entry.id) {
            entry.files.extend(persisted.remove(index).files);
        }
        entry.status = derive_entry_status(&entry);
        persisted.push(entry);
    }
    persisted
}

fn derive_entry_status(entry: &PersistedQueueEntry) -> String {
    if entry
        .files
        .iter()
        .any(|file| matches!(file.status.as_deref(), Some("active") | Some("pausing")))
    {
        return "active".into();
    }
    if entry
        .files
        .iter()
        .any(|file| matches!(file.status.as_deref(), Some("error")))
    {
        return "error".into();
    }
    if entry
        .files
        .iter()
        .any(|file| matches!(file.status.as_deref(), Some("paused")))
    {
        return "paused".into();
    }
    if !entry.files.is_empty() && entry.files.iter().all(is_terminal_download_file) {
        return if entry
            .files
            .iter()
            .all(|file| matches!(file.status.as_deref(), Some("completed")))
        {
            "completed".into()
        } else {
            "cancelled".into()
        };
    }
    entry.status.clone()
}

fn download_file_identity(
    base_dir: &Path,
    entry: &PersistedQueueEntry,
    file: &MsFileEntry,
) -> Result<String, String> {
    validate_managed_file(file)?;
    let repo_dir = queue_entry_download_dir(base_dir, entry)?;
    let destination = remote_parent_dir(&repo_dir, &file.path)?.join(&file.name);
    Ok(path_identity_key(&destination))
}

fn file_can_write(entry: &PersistedQueueEntry, file: &MsFileEntry) -> bool {
    matches!(
        file.status.as_deref().unwrap_or(entry.status.as_str()),
        "" | "queued" | "active" | "paused" | "pausing"
    )
}

fn conflicting_download_identity(
    base_dir: &Path,
    candidate: &PersistedQueueEntry,
    existing: &[PersistedQueueEntry],
) -> Option<String> {
    let existing_identities = existing
        .iter()
        .flat_map(|entry| {
            entry
                .files
                .iter()
                .filter(|file| file_can_write(entry, file))
                .filter_map(|file| download_file_identity(base_dir, entry, file).ok())
        })
        .collect::<std::collections::HashSet<_>>();
    candidate
        .files
        .iter()
        .filter_map(|file| download_file_identity(base_dir, candidate, file).ok())
        .find(|identity| existing_identities.contains(identity))
}

struct InflightSnapshot {
    generation: u64,
    path: PathBuf,
    entries: Vec<PersistedQueueEntry>,
}

struct InflightSnapshotWorker {
    pending: Arc<(Mutex<Option<InflightSnapshot>>, Condvar)>,
}

impl InflightSnapshotWorker {
    fn new() -> Self {
        let pending = Arc::new((Mutex::new(None::<InflightSnapshot>), Condvar::new()));
        let worker_pending = Arc::clone(&pending);
        std::thread::Builder::new()
            .name("download-inflight-writer".into())
            .spawn(move || loop {
                let snapshot = {
                    let (lock, ready) = &*worker_pending;
                    let mut pending = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    while pending.is_none() {
                        pending = ready
                            .wait(pending)
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                    }
                    pending.take().expect("inflight snapshot was signalled")
                };
                if let Err(error) = persist_inflight_snapshot(snapshot) {
                    eprintln!("Failed to persist active download snapshot: {error}");
                }
            })
            .expect("failed to start download inflight writer");
        Self { pending }
    }

    fn schedule(&self, snapshot: InflightSnapshot) {
        let (lock, ready) = &*self.pending;
        let mut pending = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        *pending = Some(snapshot);
        ready.notify_one();
    }
}

static INFLIGHT_SNAPSHOT_WORKER: LazyLock<InflightSnapshotWorker> =
    LazyLock::new(InflightSnapshotWorker::new);

fn persist_inflight_snapshot(snapshot: InflightSnapshot) -> Result<(), String> {
    let _guard = DOWNLOAD_INFLIGHT_STATE_LOCK
        .lock()
        .map_err(|_| "download inflight state lock is poisoned".to_string())?;
    if snapshot.generation <= INFLIGHT_SNAPSHOT_PERSISTED_GENERATION.load(Ordering::Acquire) {
        return Ok(());
    }
    save_inflight_state_at_path(&snapshot.entries, &snapshot.path)?;
    INFLIGHT_SNAPSHOT_PERSISTED_GENERATION.store(snapshot.generation, Ordering::Release);
    Ok(())
}

fn persist_active_entries_snapshot(state: &AppState, force: bool) {
    if !force {
        let mut last_persist = state.download_last_inflight_persist.lock().unwrap();
        if last_persist.elapsed() < std::time::Duration::from_secs(2) {
            return;
        }
        *last_persist = std::time::Instant::now();
    }
    // Capture the state and allocate its generation under the same lock. Otherwise an older
    // snapshot can be preempted after capture, receive a newer generation, and overwrite a newer
    // concurrent state transition during crash-recovery persistence.
    let (generation, inflight): (u64, Vec<PersistedQueueEntry>) = {
        let entries = state.download_active_entries.lock().unwrap();
        let generation = INFLIGHT_SNAPSHOT_GENERATION.fetch_add(1, Ordering::AcqRel) + 1;
        (generation, entries.values().cloned().collect())
    };
    let snapshot = InflightSnapshot {
        generation,
        path: inflight_path(state),
        entries: inflight,
    };
    if force {
        if let Err(error) = persist_inflight_snapshot(snapshot) {
            eprintln!("Failed to persist active download snapshot: {error}");
        }
    } else {
        INFLIGHT_SNAPSHOT_WORKER.schedule(snapshot);
    }
}

#[derive(Default)]
struct FileStatePatch {
    run_id: Option<String>,
    downloaded: Option<u64>,
    size: Option<u64>,
    version: Option<u32>,
    status: Option<String>,
    error: Option<Option<String>>,
}

fn apply_file_patch(file: &mut MsFileEntry, patch: &FileStatePatch) {
    if let Some(run_id) = &patch.run_id {
        file.run_id = Some(run_id.clone());
    }
    if let Some(downloaded) = patch.downloaded {
        file.downloaded = Some(downloaded);
    }
    if let Some(size) = patch.size {
        file.size = size;
    }
    if let Some(version) = patch.version {
        file.version = Some(version);
    }
    if let Some(status) = &patch.status {
        file.status = Some(status.clone());
    }
    if let Some(error) = &patch.error {
        file.error = error.clone();
    }
}

fn owns_run(file: &MsFileEntry, ctx: &DownloadTaskContext) -> bool {
    file.task_id.as_ref() == Some(&ctx.task_id)
        && file.run_id.as_ref() == Some(&ctx.run_id)
        && file.version.unwrap_or(0) == ctx.version
}

fn update_manager_file_state(
    state: &AppState,
    ctx: &DownloadTaskContext,
    patch: FileStatePatch,
) -> bool {
    let force_persist = !matches!(patch.status.as_deref(), Some("active"));
    {
        let mut active_entries = state.download_active_entries.lock().unwrap();
        let mut changed = false;
        for entry in active_entries.values_mut() {
            for file in entry.files.iter_mut() {
                if owns_run(file, ctx) {
                    apply_file_patch(file, &patch);
                    changed = true;
                }
            }
            if changed {
                entry.status = derive_entry_status(entry);
            }
        }
        if changed {
            drop(active_entries);
            persist_active_entries_snapshot(state, force_persist);
            return true;
        }
    }

    let mut queue = state.download_queue.lock().unwrap();
    let mut changed = false;
    for entry in queue.iter_mut() {
        for file in entry.files.iter_mut() {
            if owns_run(file, ctx) {
                apply_file_patch(file, &patch);
                changed = true;
            }
        }
        if changed {
            entry.status = derive_entry_status(entry);
        }
    }
    if changed {
        drop(queue);
        if let Err(error) = persist_manager_queue(state) {
            eprintln!("Failed to persist download queue update: {error}");
        }
    }
    changed
}

fn remove_task_from_entries(entries: &mut Vec<PersistedQueueEntry>, task_id: &str) -> bool {
    let mut changed = false;
    entries.retain_mut(|entry| {
        let old_file_len = entry.files.len();
        entry
            .files
            .retain(|file| file.task_id.as_deref() != Some(task_id));
        if entry.files.len() != old_file_len {
            changed = true;
        }
        entry.status = derive_entry_status(entry);
        !entry.files.is_empty()
    });
    changed
}

fn remove_manager_file(state: &AppState, task_id: &str) -> Result<bool, String> {
    let (previous_persisted, persisted_changed) = update_download_state(state, |persisted| {
        let previous = persisted.clone();
        let changed = remove_task_from_entries(persisted, task_id);
        Ok((previous, changed))
    })?;

    let inflight_result = update_inflight_state(state, |inflight| {
        remove_task_from_entries(inflight, task_id)
    });
    let inflight_changed = match inflight_result {
        Ok(changed) => changed,
        Err(error) => {
            let rollback = save_download_state(&previous_persisted, state);
            return Err(match rollback {
                Ok(()) => format!("failed to remove task from inflight state: {error}"),
                Err(rollback_error) => format!(
                    "failed to remove task from inflight state: {error}; download state rollback failed: {rollback_error}"
                ),
            });
        }
    };

    let active_changed = {
        let mut active_entries = state.download_active_entries.lock().unwrap();
        let mut changed = false;
        active_entries.retain(|_, entry| {
            let old_len = entry.files.len();
            entry
                .files
                .retain(|file| file.task_id.as_deref() != Some(task_id));
            changed |= entry.files.len() != old_len;
            entry.status = derive_entry_status(entry);
            !entry.files.is_empty()
        });
        changed
    };
    let runtime_changed =
        remove_task_from_entries(&mut state.download_queue.lock().unwrap(), task_id);
    let ownership_changed = remove_download_artifact_ownership(state, task_id)?;

    Ok(persisted_changed
        || inflight_changed
        || active_changed
        || runtime_changed
        || ownership_changed)
}

fn should_cancel(file: &MsFileEntry) -> bool {
    !matches!(file.status.as_deref(), Some("completed" | "error" | "cancelled"))
}

fn cleanup_requested(
    file: &MsFileEntry,
    cancel_flags: &HashMap<String, bool>,
    pause_flags: &HashMap<String, bool>,
) -> bool {
    let key = file.run_id.as_deref().or(file.task_id.as_deref());
    key.is_some_and(|key| {
        cancel_flags.get(key).copied().unwrap_or(false)
            && !pause_flags.get(key).copied().unwrap_or(false)
    })
}

fn persist_terminal_entry(state: &AppState, mut entry: PersistedQueueEntry) -> Result<(), String> {
    register_completed_download_artifacts(state, &entry)?;
    {
        let cancel_flags = state.cancel_flags.lock().unwrap().clone();
        let pause_flags = state.pause_flags.lock().unwrap().clone();
        entry.files.retain(|file| {
            // Retain completion history for clients that were disconnected when
            // the event fired. Ownership remains in its separate ledger so
            // clearing the visible record never deletes the downloaded file.
            file.status.as_deref() != Some("cancelled")
                && (!should_cancel(file) || !cleanup_requested(file, &cancel_flags, &pause_flags))
        });
    }

    let runtime_queue = state.download_queue.lock().unwrap().clone();
    update_download_state(state, move |persisted| {
        persisted.retain(|saved| {
            saved.id != entry.id && !runtime_queue.iter().any(|queued| queued.id == saved.id)
        });
        persisted.extend(runtime_queue);

        if !entry.files.is_empty() {
            entry.status = derive_entry_status(&entry);
            persisted.push(entry);
        }
        Ok(())
    })
}

fn is_runtime_queued(entry: &PersistedQueueEntry) -> bool {
    entry.status.is_empty() || entry.status == "queued"
}

fn is_restore_runnable(entry: &PersistedQueueEntry) -> bool {
    (entry.status.is_empty() || entry.status == "queued" || entry.status == "active")
        && entry.retries <= entry.max_retries
}

fn is_terminal_download_file(file: &MsFileEntry) -> bool {
    matches!(file.status.as_deref(), Some("completed" | "cancelled"))
}

// Dequeuing reserves the batch, not a transfer slot for every file.
// Queue identity is stable while each worker waits on the global limiter.
fn prepare_inflight(entry: &mut PersistedQueueEntry) {
    entry.status = "active".into();
    for file in entry.files.iter_mut().filter(|file| is_dispatchable(file)) {
        file.task_id.get_or_insert_with(|| uuid::Uuid::new_v4().to_string());
        file.run_id.get_or_insert_with(|| uuid::Uuid::new_v4().to_string());
        file.status = Some("queued".into());
        file.error = None;
    }
}

fn activate_transfer(
    entries: &mut HashMap<String, PersistedQueueEntry>,
    ctx: &DownloadTaskContext,
) -> Option<String> {
    let entry = entries.get_mut(ctx.batch_id.as_ref()?)?;
    let file = entry
        .files
        .iter_mut()
        .find(|file| owns_run(file, ctx) && file.status.as_deref() == Some("queued"))?;
    file.status = Some("active".into());
    entry.status = "active".into();
    Some(entry.id.clone())
}

fn is_dispatchable(file: &MsFileEntry) -> bool {
    !is_terminal_download_file(file)
        && !matches!(file.status.as_deref(), Some("paused" | "pausing"))
}

fn pending_download_files(files: Vec<MsFileEntry>) -> Vec<MsFileEntry> {
    files
        .into_iter()
        .filter(is_dispatchable)
        .collect()
}

fn settle_unfinished_download_files(
    entry: &mut PersistedQueueEntry,
    error: Option<&str>,
) -> Vec<MsFileEntry> {
    let mut failed = Vec::new();
    for file in &mut entry.files {
        if file.status.as_deref() == Some("pausing") {
            file.status = Some("paused".into());
            file.error = None;
        }
        if matches!(file.status.as_deref(), Some("active" | "queued")) {
            file.status = Some("error".into());
            file.error = Some(
                error
                    .unwrap_or("Download worker exited without a final result")
                    .into(),
            );
            failed.push(file.clone());
        }
    }
    entry.status = derive_entry_status(entry);
    failed
}

fn refresh_paused_entry_for_resume(
    entry: &mut PersistedQueueEntry,
) -> Vec<ResumeDownloadTaskResult> {
    let mut identities = Vec::new();
    for file in entry.files.iter_mut() {
        if matches!(file.status.as_deref(), Some("paused" | "pausing")) {
            identities.push(refresh_download_file_identity(file));
        }
    }
    if !identities.is_empty() {
        entry.status = "queued".into();
    }
    identities
}

fn prepare_restored_entry(entry: &mut PersistedQueueEntry, auto_resume: bool) {
    normalize_crash_recovered_entry(entry);
    if auto_resume && entry.status == "paused" && entry.retries < entry.max_retries {
        let identities = refresh_paused_entry_for_resume(entry);
        if identities.is_empty()
            && entry
                .files
                .iter()
                .any(|file| file.status.as_deref() == Some("queued"))
        {
            entry.status = "queued".into();
        }
    }
    // Legacy waiting records predate task/run IDs. Give them stable
    // identities before returning the same persisted queue to the UI.
    if is_runtime_queued(entry) {
        for file in entry.files.iter_mut().filter(|file| is_dispatchable(file)) {
            file.task_id.get_or_insert_with(|| uuid::Uuid::new_v4().to_string());
            file.run_id.get_or_insert_with(|| uuid::Uuid::new_v4().to_string());
        }
    }
}

fn retain_cancel_all_terminal_entries(entries: &mut Vec<PersistedQueueEntry>) {
    entries.retain_mut(|entry| {
        entry
            .files
            .retain(|file| matches!(file.status.as_deref(), Some("completed" | "error")));
        entry.status = derive_entry_status(entry);
        !entry.files.is_empty()
    });
}

async fn run_persisted_entry(
    entry: PersistedQueueEntry,
    app: tauri::AppHandle,
) -> Result<(), String> {
    let files = pending_download_files(entry.files);
    if files.is_empty() {
        return Ok(());
    }
    download_files(
        entry.repo_id,
        files,
        entry.save_dir,
        app,
        &entry.source,
        Some(entry.id),
    )
    .await
}

fn batch_can_retry(result: &Result<(), String>) -> bool {
    matches!(result, Err(error) if !error.starts_with("Non-retryable"))
}

// Called with the scheduler held. Keep the active entry available for terminal
// settlement until the queue and any paused siblings are durable together.
fn stage_batch_retry(
    active: &mut PersistedQueueEntry,
    cancel_flags: &HashMap<String, bool>,
    pause_flags: &HashMap<String, bool>,
    queue: &mut Vec<PersistedQueueEntry>,
    persist: impl FnOnce(Vec<PersistedQueueEntry>) -> Result<(), String>,
) -> Result<bool, String> {
    for file in &mut active.files {
        if is_terminal_download_file(file) {
            continue;
        }
        let requested = file
            .run_id
            .iter()
            .chain(&file.task_id)
            .any(|key| pause_flags.get(key).copied().unwrap_or(false));
        if cleanup_requested(file, cancel_flags, pause_flags) {
            file.status = Some("cancelled".into());
            file.error = None;
        } else if requested || !is_dispatchable(file) {
            file.status = Some("paused".into());
            file.error = None;
        }
    }
    let mut retry = active.clone();
    retry
        .files
        .retain(|file| !matches!(file.status.as_deref(), Some("paused" | "cancelled")));
    if !retry.files.iter().any(is_dispatchable) {
        return Ok(false);
    }
    retry.retries += 1;
    retry.status = "queued".into();
    for file in retry.files.iter_mut().filter(|file| is_dispatchable(file)) {
        file.status = Some("queued".into());
        file.error = None;
    }
    let mut snapshot = queue.clone();
    snapshot.insert(0, retry.clone());
    if active
        .files
        .iter()
        .any(|file| file.status.as_deref() == Some("paused"))
    {
        let mut paused = active.clone();
        paused
            .files
            .retain(|file| file.status.as_deref() == Some("paused"));
        paused.id = uuid::Uuid::new_v4().to_string();
        paused.status = "paused".into();
        snapshot.push(paused);
    }
    persist(snapshot)?;
    queue.insert(0, retry);
    Ok(true)
}

fn process_download_queue_inner(app: tauri::AppHandle) -> bool {
    let state = app.state::<AppState>();
    if state.download_shutting_down.load(Ordering::SeqCst) {
        return false;
    }
    {
        let max = effective_download_concurrency(&state);
        if active_download_slot_count(&state) >= max {
            return false;
        }
    }

    let entry = {
        let mut queue = state.download_queue.lock().unwrap();
        // Drop non-runnable entries once so they cannot block later queue items.
        let old_len = queue.len();
        queue.retain(is_restore_runnable);
        if queue.is_empty() {
            if queue.len() != old_len {
                drop(queue);
                if let Err(error) = persist_manager_queue(&state) {
                    eprintln!("Failed to persist empty download queue: {error}");
                }
            }
            return false;
        }
        let queued_entry = queue.remove(0);
        let mut entry = queued_entry.clone();
        prepare_inflight(&mut entry);
        let inflight_entry = entry.clone();
        if let Err(error) = update_inflight_state(&state, |inflight| {
            inflight.retain(|saved| saved.id != entry.id);
            inflight.push(inflight_entry.clone());
        }) {
            queue.insert(0, queued_entry);
            eprintln!("Failed to hand off download entry to inflight state: {error}");
            return false;
        }
        state
            .download_active_entries
            .lock()
            .unwrap()
            .insert(entry.id.clone(), inflight_entry);
        drop(queue);
        if let Err(error) = persist_manager_queue(&state) {
            state
                .download_active_entries
                .lock()
                .unwrap()
                .remove(&entry.id);
            state.download_queue.lock().unwrap().insert(0, queued_entry);
            if let Err(rollback_error) = update_inflight_state(&state, |inflight| {
                inflight.retain(|saved| saved.id != entry.id);
            }) {
                eprintln!("Failed to roll back inflight download state: {rollback_error}");
            }
            eprintln!("Failed to persist dequeued download entry: {error}");
            return false;
        }
        entry
    };

    {
        let mut active = state.download_active_batches.lock().unwrap();
        active.insert(entry.id.clone());
    }

    tauri::async_runtime::spawn(async move {
        let batch_id = entry.id.clone();
        let entry_for_retry = entry.clone();
        let mut result = run_persisted_entry(entry, app.clone()).await;
        let retryable_result = batch_can_retry(&result);
        if result.is_err() {
            let shutting_down = app
                .state::<AppState>()
                .download_shutting_down
                .load(Ordering::SeqCst);
            if retryable_result
                && !shutting_down
                && entry_for_retry.retries < entry_for_retry.max_retries
            {
                let delay_ms = 2000u64 * 2u64.pow(entry_for_retry.retries.min(5));
                let state = app.state::<AppState>();
                let _ = until_stopped(
                    &state.download_slot_notify,
                    || {
                        !state
                            .download_active_entries
                            .lock()
                            .unwrap()
                            .contains_key(&batch_id)
                    },
                    tokio::time::sleep(std::time::Duration::from_millis(delay_ms)),
                )
                .await;

                let state = app.state::<AppState>();
                if state.download_shutting_down.load(Ordering::SeqCst) {
                    // Shutdown persists the latest active snapshot below instead of requeueing it.
                } else {
                    let scheduler = state.download_scheduler_lock.lock().unwrap();
                    let live_entry = state
                        .download_active_entries
                        .lock()
                        .unwrap()
                        .get(&batch_id)
                        .cloned();
                    let Some(mut retry_entry) = live_entry else {
                        state
                            .download_active_batches
                            .lock()
                            .unwrap()
                            .remove(&batch_id);
                        drop(scheduler);
                        fill_download_queue_slots(app);
                        return;
                    };
                    let already_paused: HashSet<_> = retry_entry
                        .files
                        .iter()
                        .filter(|file| file.status.as_deref() == Some("paused"))
                        .filter_map(|file| file.task_id.clone())
                        .collect();
                    let cancelled = state.cancel_flags.lock().unwrap().clone();
                    let flags = state.pause_flags.lock().unwrap().clone();
                    let mut queue = state.download_queue.lock().unwrap();
                    let staged = stage_batch_retry(
                        &mut retry_entry,
                        &cancelled,
                        &flags,
                        &mut queue,
                        |snapshot| persist_queue_snapshot(&state, snapshot),
                    );
                    drop(queue);
                    for file in retry_entry.files.iter().filter(|file| {
                        file.status.as_deref() == Some("paused")
                            && !file
                                .task_id
                                .as_ref()
                                .is_some_and(|id| already_paused.contains(id))
                    }) {
                        build_task_context(file, &retry_entry.repo_id, &retry_entry.source).emit(
                            &app, "download-paused",
                            serde_json::json!({ "downloaded": file.downloaded.unwrap_or(0), "total": file.size }),
                        );
                    }
                    match staged {
                        Ok(true) => {
                            state
                                .download_active_batches
                                .lock()
                                .unwrap()
                                .remove(&batch_id);
                            state
                                .download_active_entries
                                .lock()
                                .unwrap()
                                .remove(&batch_id);
                            if let Err(error) = update_inflight_state(&state, |inflight| {
                                inflight.retain(|entry| entry.id != batch_id);
                            }) {
                                eprintln!("Failed to clear inflight state before retry: {error}");
                            }
                            drop(scheduler);
                            fill_download_queue_slots(app);
                            return;
                        }
                        outcome => {
                            if let Err(error) = outcome {
                                let message = format!("Failed to persist download retry: {error}");
                                eprintln!("{message}");
                                retry_entry.last_error = Some(message.clone());
                                result = Err(message);
                            }
                            state
                                .download_active_entries
                                .lock()
                                .unwrap()
                                .insert(batch_id.clone(), retry_entry);
                        }
                    }
                    drop(scheduler);
                }
            }
        }

        {
            let state = app.state::<AppState>();
            // Serialize terminal persistence with cancellation and retry handoff.
            // Never publish an old snapshot after cancel-all has detached its owner.
            let _scheduler = state.download_scheduler_lock.lock().unwrap();
            let latest_entry = state
                .download_active_entries
                .lock()
                .unwrap()
                .get(&batch_id)
                .cloned();
            let terminal_persisted = if let Some(mut entry) = latest_entry {
                for file in settle_unfinished_download_files(
                    &mut entry,
                    result.as_ref().err().map(String::as_str),
                ) {
                    build_task_context(&file, &entry.repo_id, &entry.source).report_failure(
                        &app,
                        file.error.unwrap_or_else(|| "Download failed".into()),
                        retryable_result,
                        FileStatePatch::default(),
                    );
                }
                match persist_terminal_entry(&state, entry) {
                    Ok(()) => true,
                    Err(error) => {
                        // Keep the inflight snapshot when the terminal state is not durable.
                        eprintln!("Failed to persist terminal download entry: {error}");
                        false
                    }
                }
            } else {
                false
            };
            state
                .download_active_batches
                .lock()
                .unwrap()
                .remove(&batch_id);
            state
                .download_active_entries
                .lock()
                .unwrap()
                .remove(&batch_id);
            if terminal_persisted {
                if let Err(error) = update_inflight_state(&state, |inflight| {
                    inflight.retain(|entry| entry.id != batch_id);
                }) {
                    eprintln!("Failed to clear completed inflight download state: {error}");
                }
            }
        }
        fill_download_queue_slots(app);
    });
    true
}

fn fill_download_queue_slots(app: tauri::AppHandle) {
    let scheduler_app = app.clone();
    let scheduler_state = scheduler_app.state::<AppState>();
    let _scheduler = scheduler_state.download_scheduler_lock.lock().unwrap();
    if scheduler_state
        .download_shutting_down
        .load(Ordering::SeqCst)
    {
        return;
    }
    while process_download_queue_inner(app.clone()) {}
}

fn save_download_state_unlocked(
    queue: &[PersistedQueueEntry],
    state: &AppState,
) -> Result<(), String> {
    let path = download_state_path(state);
    let ds = DownloadState {
        queue: queue.to_vec(),
    };
    let json = serde_json::to_vec_pretty(&ds)
        .map_err(|error| format!("failed to serialize download state: {error}"))?;
    crate::persistence::atomic_write(&path, &json, None)
}

fn load_download_state_unlocked(state: &AppState) -> Result<Vec<PersistedQueueEntry>, String> {
    let path = download_state_path(state);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let json = std::fs::read_to_string(&path)
        .map_err(|error| format!("failed to read download state: {error}"))?;
    serde_json::from_str::<DownloadState>(&json)
        .map(|state| state.queue)
        .map_err(|error| format!("failed to parse download state: {error}"))
}

fn download_state_path(state: &AppState) -> PathBuf {
    state.config_dir.lock().unwrap().join("downloads.json")
}

fn quarantine_corrupt_state(path: &Path, file_prefix: &str) -> Result<PathBuf, String> {
    let quarantine = path.with_file_name(format!(
        "{file_prefix}.corrupt-{}.json",
        uuid::Uuid::new_v4()
    ));
    std::fs::rename(path, &quarantine)
        .map_err(|error| format!("failed to preserve corrupt download state: {error}"))?;
    Ok(quarantine)
}

pub(crate) fn save_download_state(
    queue: &[PersistedQueueEntry],
    state: &AppState,
) -> Result<(), String> {
    let _guard = DOWNLOAD_STATE_LOCK
        .lock()
        .map_err(|_| "download state lock is poisoned".to_string())?;
    save_download_state_unlocked(queue, state)
}

pub(crate) fn load_download_state(state: &AppState) -> Result<Vec<PersistedQueueEntry>, String> {
    let _guard = DOWNLOAD_STATE_LOCK
        .lock()
        .map_err(|_| "download state lock is poisoned".to_string())?;
    load_download_state_unlocked(state)
}

fn update_download_state<R, F>(state: &AppState, update: F) -> Result<R, String>
where
    F: FnOnce(&mut Vec<PersistedQueueEntry>) -> Result<R, String>,
{
    let _guard = DOWNLOAD_STATE_LOCK
        .lock()
        .map_err(|_| "download state lock is poisoned".to_string())?;
    let mut queue = load_download_state_unlocked(state)?;
    let result = update(&mut queue)?;
    save_download_state_unlocked(&queue, state)?;
    Ok(result)
}

fn inflight_path(state: &AppState) -> PathBuf {
    state
        .config_dir
        .lock()
        .unwrap()
        .join("downloads_inflight.json")
}

fn save_inflight_state_unlocked(
    inflight: &[PersistedQueueEntry],
    state: &AppState,
) -> Result<(), String> {
    save_inflight_state_at_path(inflight, &inflight_path(state))
}

fn save_inflight_state_at_path(
    inflight: &[PersistedQueueEntry],
    path: &Path,
) -> Result<(), String> {
    if inflight.is_empty() {
        return match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(format!("failed to remove inflight download state: {error}")),
        };
    }
    let ds = DownloadState {
        queue: inflight.to_vec(),
    };
    serde_json::to_string_pretty(&ds)
        .map_err(|error| format!("failed to serialize inflight download state: {error}"))
        .and_then(|json| write_string_atomic(path, &json))
}

fn load_inflight_state_unlocked(state: &AppState) -> Result<Vec<PersistedQueueEntry>, String> {
    let path = inflight_path(state);
    let json = match std::fs::read_to_string(&path) {
        Ok(json) => json,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("failed to read inflight download state: {error}")),
    };
    serde_json::from_str::<DownloadState>(&json)
        .map(|state| state.queue)
        .map_err(|error| format!("failed to parse inflight download state: {error}"))
}

fn update_inflight_state<R, F>(state: &AppState, update: F) -> Result<R, String>
where
    F: FnOnce(&mut Vec<PersistedQueueEntry>) -> R,
{
    let _guard = DOWNLOAD_INFLIGHT_STATE_LOCK.lock().unwrap();
    let generation = INFLIGHT_SNAPSHOT_GENERATION.fetch_add(1, Ordering::AcqRel) + 1;
    let mut inflight = load_inflight_state_unlocked(state)?;
    let result = update(&mut inflight);
    save_inflight_state_unlocked(&inflight, state)?;
    INFLIGHT_SNAPSHOT_PERSISTED_GENERATION.store(generation, Ordering::Release);
    Ok(result)
}

fn clear_inflight_state(state: &AppState) -> Result<(), String> {
    let _guard = DOWNLOAD_INFLIGHT_STATE_LOCK.lock().unwrap();
    let generation = INFLIGHT_SNAPSHOT_GENERATION.fetch_add(1, Ordering::AcqRel) + 1;
    save_inflight_state_unlocked(&[], state)?;
    INFLIGHT_SNAPSHOT_PERSISTED_GENERATION.store(generation, Ordering::Release);
    Ok(())
}

pub(crate) fn restore_runtime_queue_from_disk(
    state: &AppState,
    app: &tauri::AppHandle,
) -> Vec<PersistedQueueEntry> {
    let (mut queue, can_persist_restored_state) = {
        let state_lock = DOWNLOAD_STATE_LOCK.lock();
        match state_lock {
            Ok(_guard) => match load_download_state_unlocked(state) {
                Ok(queue) => (queue, true),
                Err(error) => {
                    eprintln!("Failed to restore download queue: {error}");
                    match quarantine_corrupt_state(&download_state_path(state), "downloads") {
                        Ok(path) => {
                            eprintln!("Preserved corrupt download queue at {}", path.display());
                            (Vec::new(), true)
                        }
                        Err(quarantine_error) => {
                            eprintln!(
                                "Failed to quarantine corrupt download queue: {quarantine_error}"
                            );
                            (Vec::new(), false)
                        }
                    }
                }
            },
            Err(_) => {
                eprintln!("Failed to restore download queue: download state lock is poisoned");
                (Vec::new(), false)
            }
        }
    };

    state.download_shutting_down.store(false, Ordering::SeqCst);
    let inflight = {
        let _guard = DOWNLOAD_INFLIGHT_STATE_LOCK.lock().unwrap();
        match load_inflight_state_unlocked(state) {
            Ok(inflight) => inflight,
            Err(error) => {
                eprintln!("Failed to restore inflight download queue: {error}");
                match quarantine_corrupt_state(&inflight_path(state), "downloads_inflight") {
                    Ok(path) => {
                        eprintln!("Preserved corrupt inflight queue at {}", path.display())
                    }
                    Err(quarantine_error) => {
                        eprintln!("Failed to quarantine corrupt inflight queue: {quarantine_error}")
                    }
                }
                Vec::new()
            }
        }
    };
    let had_inflight = !inflight.is_empty();
    if had_inflight {
        merge_crash_recovered_inflight(&mut queue, inflight);
    }

    let config_dir = state.config_dir.lock().unwrap().clone();
    let config = crate::commands::config::read_config_from_disk(&config_dir);
    let save_dir_base = config_dir.parent().unwrap_or(Path::new(".")).to_path_buf();
    let auto_resume = config.download_resume_policy == "auto_on_launch";
    queue.retain(|entry| match validate_queue_entry(&save_dir_base, entry) {
        Ok(()) => true,
        Err(error) => {
            eprintln!(
                "Discarding unsafe persisted download entry {}: {error}",
                entry.id
            );
            false
        }
    });

    for entry in queue.iter_mut() {
        prepare_restored_entry(entry, auto_resume);
        let repo_dir = save_dir_base
            .join(&entry.save_dir)
            .join(entry.repo_id.replace('/', std::path::MAIN_SEPARATOR_STR));
        for file in entry.files.iter_mut() {
            let file_dir =
                remote_parent_dir(&repo_dir, &file.path).unwrap_or_else(|_| repo_dir.clone());
            let (final_path, temp_path, _) = build_download_paths(&file_dir, &file.name);
            if temp_path.exists() {
                let artifact = load_artifact_state(&temp_path);
                if let Some(ref a) = artifact {
                    file.downloaded = Some(a.downloaded_size);
                    if file.size == 0 {
                        file.size = a.expected_size;
                    }
                } else if let Ok(meta) = std::fs::metadata(&temp_path) {
                    file.downloaded = Some(meta.len());
                }
            } else if final_path.exists() {
                if let Ok(meta) = std::fs::metadata(&final_path) {
                    file.downloaded = Some(meta.len());
                    file.size = meta.len();
                }
            }
        }
    }

    let runnable: Vec<_> = queue
        .iter()
        .filter(|e| is_restore_runnable(e))
        .cloned()
        .collect();
    *state.download_queue.lock().unwrap() = runnable;
    match can_persist_restored_state
        .then(|| save_download_state(&queue, state))
        .transpose()
    {
        Ok(Some(())) if had_inflight => {
            if let Err(error) = clear_inflight_state(state) {
                eprintln!("Failed to clear restored inflight download queue: {error}");
            }
        }
        Ok(Some(())) => {}
        Ok(None) => {}
        Err(error) => {
            eprintln!("Failed to persist restored download queue: {error}");
        }
    }

    if auto_resume {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            fill_download_queue_slots(app);
        });
    }

    queue
}

// Only the order of batches known to both sides is editable. A stale UI
// snapshot must not recreate removed work or replace a newer run or its files.
fn reorder_waiting_batches(
    entries: &mut [PersistedQueueEntry],
    order: &HashMap<&str, usize>,
) -> bool {
    let slots: Vec<_> = entries.iter().enumerate()
        .filter(|(_, entry)| is_runtime_queued(entry) && order.contains_key(entry.id.as_str()))
        .map(|(index, _)| index)
        .collect();
    let mut sources = slots.clone();
    sources.sort_by_key(|&index| order[entries[index].id.as_str()]);
    if sources == slots {
        return false;
    }
    let sorted: Vec<_> = sources.into_iter().map(|i| entries[i].clone()).collect();
    for (index, entry) in slots.into_iter().zip(sorted) {
        entries[index] = entry;
    }
    true
}

pub async fn persist_download_queue(
    queue: Vec<PersistedQueueEntry>,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let base_dir = state
        .config_dir
        .lock()
        .unwrap()
        .parent()
        .unwrap_or(Path::new("."))
        .to_path_buf();
    for entry in &queue {
        validate_queue_entry(&base_dir, entry)?;
    }
    let _scheduler = state
        .download_scheduler_lock
        .lock()
        .map_err(|_| "download scheduler lock is poisoned".to_string())?;
    // Keep the existing IPC payload shape. Only moveQueueEntry sends this
    // command. Enqueue, pause, retry and removal own membership and status.
    let mut next = state.download_queue.lock().unwrap().clone();
    let waiting: HashSet<_> = next.iter().filter(|e| is_runtime_queued(e))
        .map(|entry| entry.id.as_str()).collect();
    let order: HashMap<_, _> = queue.iter().enumerate()
        .filter(|(_, entry)| is_runtime_queued(entry) && waiting.contains(entry.id.as_str()))
        .map(|(index, entry)| (entry.id.as_str(), index))
        .collect();
    if !reorder_waiting_batches(&mut next, &order) {
        return Ok(());
    }
    update_download_state(&state, |persisted| {
        reorder_waiting_batches(persisted, &order);
        Ok(())
    })?;
    *state.download_queue.lock().unwrap() = next;
    Ok(())
}

pub async fn restore_download_queue(
    state: tauri::State<'_, AppState>,
    app: tauri::AppHandle,
) -> Result<Vec<PersistedQueueEntry>, String> {
    Ok(restore_runtime_queue_from_disk(&state, &app))
}

pub async fn enqueue_download_queue(
    mut entry: PersistedQueueEntry,
    state: tauri::State<'_, AppState>,
    app: tauri::AppHandle,
) -> Result<(), String> {
    entry.status = "queued".into();
    for file in entry.files.iter_mut() {
        if file.version.is_none() {
            file.version = Some(0);
        }
        file.status = Some("queued".into());
        file.error = None;
    }
    let base_dir = state
        .config_dir
        .lock()
        .unwrap()
        .parent()
        .unwrap_or(Path::new("."))
        .to_path_buf();
    validate_queue_entry(&base_dir, &entry)?;
    let scheduler = state
        .download_scheduler_lock
        .lock()
        .map_err(|_| "download scheduler lock is poisoned".to_string())?;
    let mut existing = load_download_state(&state)?;
    existing.extend(state.download_queue.lock().unwrap().clone());
    existing.extend(
        state
            .download_active_entries
            .lock()
            .unwrap()
            .values()
            .cloned(),
    );
    if let Some(identity) = conflicting_download_identity(&base_dir, &entry, &existing) {
        return Err(format!(
            "A queued or active download already owns this destination: {identity}"
        ));
    }
    let entry_id = entry.id.clone();
    if state.download_active_batches.lock().unwrap().contains(&entry_id) {
        return Err("Download batch ID is still active".into());
    }
    {
        let mut queue = state.download_queue.lock().unwrap();
        if queue.iter().any(|queued| queued.id == entry_id) {
            return Ok(());
        }
        if is_runtime_queued(&entry) {
            queue.push(entry);
        }
    }
    if let Err(error) = persist_manager_queue(&state) {
        state
            .download_queue
            .lock()
            .unwrap()
            .retain(|queued| queued.id != entry_id);
        return Err(error);
    }
    drop(scheduler);
    fill_download_queue_slots(app);
    Ok(())
}

fn remove_waiting_runs(
    queue: &mut Vec<PersistedQueueEntry>,
    id: &str,
    expected: &HashSet<ResumeDownloadTaskResult>,
) -> Vec<ResumeDownloadTaskResult> {
    let mut removed = Vec::new();
    queue.retain_mut(|entry| {
        if entry.id != id || !is_runtime_queued(entry) {
            return true;
        }
        entry.files.retain(|file| {
            if !matches!(file.status.as_deref(), None | Some("" | "queued")) {
                return true;
            }
            let Some(task_id) = &file.task_id else { return true };
            let run = ResumeDownloadTaskResult {
                task_id: task_id.clone(),
                run_id: file.run_id.clone().unwrap_or_default(),
                version: file.version.unwrap_or_default(),
            };
            if !expected.contains(&run) {
                return true;
            }
            removed.push(run);
            false
        });
        entry.status = derive_entry_status(entry);
        !entry.files.is_empty()
    });
    removed
}

pub async fn remove_download_queue_entry(
    id: String,
    expected: Vec<ResumeDownloadTaskResult>,
    state: tauri::State<'_, AppState>,
) -> Result<Vec<ResumeDownloadTaskResult>, String> {
    let _scheduler = state
        .download_scheduler_lock
        .lock()
        .map_err(|_| "download scheduler lock is poisoned".to_string())?;
    // Stage the change first. A batch may already have been admitted or resumed.
    let mut next = state.download_queue.lock().unwrap().clone();
    let removed = remove_waiting_runs(&mut next, &id, &expected.into_iter().collect());
    if removed.is_empty() {
        return Ok(removed);
    }
    let confirmed = removed.iter().cloned().collect();
    update_download_state(&state, |persisted| {
        remove_waiting_runs(persisted, &id, &confirmed);
        Ok(())
    })?;
    // Terminal siblings of retried batches are history, not runnable work.
    next.retain(|entry| entry.id != id || is_runtime_queued(entry));
    *state.download_queue.lock().unwrap() = next;
    Ok(removed)
}

fn prune_empty_managed_download_dirs(root: &Path, start: &Path) {
    let Ok(dir) = DownloadDirectory::open(root, false) else {
        return;
    };
    let mut current = start.to_path_buf();
    while current != root && current.starts_with(root) {
        let Some(parent) = current.parent() else {
            break;
        };
        let Ok(parent_dir) = dir.descend(parent, false) else {
            break;
        };
        if parent_dir.remove_empty_directory(&current).is_err() {
            break;
        }
        current = parent.to_path_buf();
    }
}

fn cleanup_partial_download_artifacts(
    state: &AppState,
    entries: &[PersistedQueueEntry],
    statuses: &HashSet<String>,
) -> Result<usize, String> {
    let base_dir = state
        .config_dir
        .lock()
        .unwrap()
        .parent()
        .unwrap_or(Path::new("."))
        .to_path_buf();
    let active_paths = state.active_download_paths.lock().unwrap().clone();
    let mut candidates = Vec::new();
    let mut seen = HashSet::new();
    for entry in entries {
        let matching_files = entry.files.iter().filter(|file| {
            file.status
                .as_ref()
                .is_some_and(|status| statuses.contains(status))
        });
        let matching_files = matching_files.collect::<Vec<_>>();
        if matching_files.is_empty() {
            continue;
        }
        validate_queue_entry(&base_dir, entry)?;
        let root = queue_entry_managed_root(&base_dir, entry)?;
        let repo_dir = queue_entry_download_dir(&base_dir, entry)?;
        for file in matching_files {
            let dir = remote_parent_dir(&repo_dir, &file.path)?;
            let (final_path, temp_path, metadata_path) = build_download_paths(&dir, &file.name);
            if active_paths.contains(&normalized_destination_key(&final_path)) {
                return Err("download artifact is still active and cannot be cleared".into());
            }
            for path in [temp_path, metadata_path] {
                let verified = verified_managed_cleanup_path(&root, &path)?;
                let key = path_identity_key(&verified);
                if seen.insert(key) {
                    candidates.push((
                        root.clone(),
                        verified,
                        file.task_id.clone().unwrap_or_default(),
                    ));
                }
            }
        }
    }

    let mut removed = 0;
    let mut parents = Vec::new();
    for (root, path, task_id) in candidates {
        match ownership::remove(state, &task_id, &root, &path) {
            Ok(()) => {
                removed += 1;
                if let Some(parent) = path.parent() {
                    parents.push((root, parent.to_path_buf()));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("Failed to remove {}: {error}", path.display())),
        }
    }
    for (root, parent) in parents {
        prune_empty_managed_download_dirs(&root, &parent);
    }
    Ok(removed)
}

pub async fn clear_download_tasks_by_status(
    statuses: Vec<String>,
    cleanup_artifacts: Option<bool>,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let _scheduler = state
        .download_scheduler_lock
        .lock()
        .map_err(|_| "download scheduler lock is poisoned".to_string())?;
    let status_set: std::collections::HashSet<String> = statuses.into_iter().collect();
    let previous_persisted = load_download_state(&state)?;
    let previous_runtime = state.download_queue.lock().unwrap().clone();
    if cleanup_artifacts.unwrap_or(false) {
        let mut cleanup_entries = previous_persisted.clone();
        cleanup_entries.extend(previous_runtime.clone());
        cleanup_entries.extend({
            let _guard = DOWNLOAD_INFLIGHT_STATE_LOCK.lock().unwrap();
            load_inflight_state_unlocked(&state)?
        });
        cleanup_entries.extend(
            state
                .download_active_entries
                .lock()
                .unwrap()
                .values()
                .cloned(),
        );
        cleanup_partial_download_artifacts(&state, &cleanup_entries, &status_set)?;
    }
    {
        let mut queue = state.download_queue.lock().unwrap();
        queue.retain_mut(|entry| {
            entry.files.retain(|file| {
                !file
                    .status
                    .as_ref()
                    .map(|s| status_set.contains(s))
                    .unwrap_or(false)
            });
            entry.status = derive_entry_status(entry);
            !entry.files.is_empty()
        });
    }

    let runtime_queue = state.download_queue.lock().unwrap().clone();
    let persisted_statuses = status_set.clone();
    let result = update_download_state(&state, move |persisted| {
        persisted.retain_mut(|entry| {
            entry.files.retain(|file| {
                !file
                    .status
                    .as_ref()
                    .map(|status| persisted_statuses.contains(status))
                    .unwrap_or(false)
            });
            entry.status = derive_entry_status(entry);
            !entry.files.is_empty()
        });
        persisted.retain(|entry| !runtime_queue.iter().any(|queued| queued.id == entry.id));
        persisted.extend(runtime_queue);
        Ok(())
    });
    if let Err(error) = result {
        *state.download_queue.lock().unwrap() = previous_runtime;
        return Err(error);
    }

    let inflight_statuses = status_set.clone();
    if let Err(error) = update_inflight_state(&state, |inflight| {
        inflight.retain_mut(|entry| {
            entry.files.retain(|file| {
                !file
                    .status
                    .as_ref()
                    .is_some_and(|status| inflight_statuses.contains(status))
            });
            entry.status = derive_entry_status(entry);
            !entry.files.is_empty()
        });
    }) {
        let rollback = save_download_state(&previous_persisted, &state);
        *state.download_queue.lock().unwrap() = previous_runtime;
        return Err(match rollback {
            Ok(()) => format!("failed to clear inflight download tasks: {error}"),
            Err(rollback_error) => format!(
                "failed to clear inflight download tasks: {error}; download state rollback failed: {rollback_error}"
            ),
        });
    }

    let removed_active_entries = {
        let mut active_entries = state.download_active_entries.lock().unwrap();
        let mut removed = Vec::new();
        active_entries.retain(|entry_id, entry| {
            entry.files.retain(|file| {
                !file
                    .status
                    .as_ref()
                    .is_some_and(|status| status_set.contains(status))
            });
            entry.status = derive_entry_status(entry);
            if entry.files.is_empty() {
                removed.push(entry_id.clone());
                false
            } else {
                true
            }
        });
        removed
    };
    if !removed_active_entries.is_empty() {
        let mut active_batches = state.download_active_batches.lock().unwrap();
        for entry_id in removed_active_entries {
            active_batches.remove(&entry_id);
        }
    }
    Ok(())
}

pub async fn process_download_queue(app: tauri::AppHandle) -> Result<(), String> {
    fill_download_queue_slots(app);
    Ok(())
}

pub async fn get_download_resume_policy(
    state: tauri::State<'_, AppState>,
) -> Result<String, String> {
    let config_dir = state.config_dir.lock().unwrap().clone();
    let config = crate::commands::config::read_config_from_disk(&config_dir);
    Ok(config.download_resume_policy)
}

pub async fn set_download_resume_policy(
    policy: String,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    if policy != "manual" && policy != "auto_on_launch" {
        return Err("Invalid policy. Must be 'manual' or 'auto_on_launch'".into());
    }
    crate::commands::config::update_and_persist(&state, |global| {
        global.download_resume_policy = policy;
    })?;
    Ok(())
}

pub async fn resume_download_task(
    task_id: String,
    app: tauri::AppHandle,
) -> Result<ResumeDownloadTaskResult, String> {
    let state = app.state::<AppState>();
    let scheduler = state
        .download_scheduler_lock
        .lock()
        .map_err(|_| "download scheduler lock is poisoned".to_string())?;

    if state
        .download_active_entries
        .lock()
        .unwrap()
        .values()
        .any(|entry| {
            entry
                .files
                .iter()
                .any(|file| file.task_id.as_deref() == Some(task_id.as_str()))
        })
    {
        return Err("Download task is already active".into());
    }

    if let Some(existing) = state
        .download_queue
        .lock()
        .unwrap()
        .iter()
        .find_map(|entry| {
            entry
                .files
                .iter()
                .find(|file| file.task_id.as_deref() == Some(task_id.as_str()))
        })
    {
        return Ok(ResumeDownloadTaskResult {
            task_id: task_id.clone(),
            run_id: existing.run_id.clone().unwrap_or_default(),
            version: existing.version.unwrap_or(0),
        });
    }

    let previous_persisted = load_download_state(&state)?;
    let task_id_for_lookup = task_id.clone();
    let (mut file, target_meta) = update_download_state(&state, move |persisted| {
        let mut target_file = None;
        let mut target_meta = None;
        persisted.retain_mut(|entry| {
            if let Some(position) = entry
                .files
                .iter()
                .position(|file| file.task_id.as_deref() == Some(task_id_for_lookup.as_str()))
            {
                if target_file.is_none() {
                    target_file = Some(entry.files.remove(position));
                    target_meta = Some((
                        entry.repo_id.clone(),
                        entry.source.clone(),
                        entry.save_dir.clone(),
                        entry.retries,
                        entry.max_retries,
                    ));
                }
                entry.status = derive_entry_status(entry);
            }
            !entry.files.is_empty()
        });
        Ok((
            target_file.ok_or_else(|| "Download task not found".to_string())?,
            target_meta.ok_or_else(|| "Download task metadata is missing".to_string())?,
        ))
    })?;
    clear_control_flags_for_files(&state, &[file.clone()]);

    let (repo_id, source, save_dir, retries, max_retries) = target_meta;
    let identity = refresh_download_file_identity(&mut file);

    let runtime_entry = PersistedQueueEntry {
        id: uuid::Uuid::new_v4().to_string(),
        repo_id,
        source,
        files: vec![file],
        save_dir,
        added_at: now_secs(),
        status: "queued".into(),
        retries,
        max_retries,
        last_error: None,
    };
    let runtime_entry_id = runtime_entry.id.clone();

    {
        let mut runtime = state.download_queue.lock().unwrap();
        runtime.push(runtime_entry);
    }
    if let Err(error) = persist_manager_queue(&state) {
        state
            .download_queue
            .lock()
            .unwrap()
            .retain(|entry| entry.id != runtime_entry_id);
        let restore_result = save_download_state(&previous_persisted, &state);
        return Err(match restore_result {
            Ok(()) => error,
            Err(restore_error) => {
                format!("{error}; failed to restore paused download state: {restore_error}")
            }
        });
    }

    drop(scheduler);
    fill_download_queue_slots(app);

    Ok(ResumeDownloadTaskResult {
        task_id,
        run_id: identity.run_id,
        version: identity.version,
    })
}

pub async fn resume_all_downloads(
    app: tauri::AppHandle,
) -> Result<Vec<ResumeDownloadTaskResult>, String> {
    let state = app.state::<AppState>();
    let scheduler = state
        .download_scheduler_lock
        .lock()
        .map_err(|_| "download scheduler lock is poisoned".to_string())?;
    let queue = load_download_state(&state)?;
    let mut runtime = state.download_queue.lock().unwrap();
    let previous_runtime = runtime.clone();
    let mut identities = Vec::new();
    for entry in &queue {
        if entry.status == "paused" && !runtime.iter().any(|e| e.id == entry.id) {
            let mut entry = entry.clone();
            let resumed = refresh_paused_entry_for_resume(&mut entry);
            if !resumed.is_empty() {
                identities.extend(resumed);
                runtime.push(entry);
            }
        }
    }
    drop(runtime);
    if let Err(error) = persist_manager_queue(&state) {
        *state.download_queue.lock().unwrap() = previous_runtime;
        return Err(error);
    }
    drop(scheduler);
    fill_download_queue_slots(app);
    Ok(identities)
}

pub fn flush_download_manager_state(app: &tauri::AppHandle) {
    let state = app.state::<AppState>();
    state.download_shutting_down.store(true, Ordering::SeqCst);
    let scheduler = state.download_scheduler_lock.lock().unwrap();

    {
        let active = scheduled_run_ids(&state);
        let mut cancel = state.cancel_flags.lock().unwrap();
        let mut pause = state.pause_flags.lock().unwrap();
        for run_id in active.iter() {
            if cancel.insert(run_id.clone(), true).is_none() {
                pause.insert(run_id.clone(), true);
            }
        }
    }

    state.download_slot_notify.notify_waiters();
    drop(scheduler);

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !state.download_active_batches.lock().unwrap().is_empty()
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }

    let _scheduler = state.download_scheduler_lock.lock().unwrap();

    let active_entries: Vec<PersistedQueueEntry> = state
        .download_active_entries
        .lock()
        .unwrap()
        .values()
        .cloned()
        .collect();
    let mut queue = state.download_queue.lock().unwrap().clone();
    for mut entry in active_entries {
        entry.status = "paused".to_string();
        for file in entry.files.iter_mut() {
            if !matches!(file.status.as_deref(), Some("completed" | "cancelled")) {
                file.status = Some("paused".into());
            }
        }
        if let Some(existing) = queue.iter_mut().find(|saved| saved.id == entry.id) {
            *existing = entry;
        } else {
            queue.push(entry);
        }
    }
    match update_download_state(&state, move |persisted| {
        persisted.retain(|entry| !queue.iter().any(|queued| queued.id == entry.id));
        persisted.extend(queue);
        Ok(())
    }) {
        Ok(()) => {
            if let Err(error) = clear_inflight_state(&state) {
                eprintln!("Failed to clear inflight state during shutdown: {error}");
            }
        }
        Err(error) => eprintln!("Failed to flush download manager state: {error}"),
    }
}

#[cfg(test)]
mod audit_remediation_tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn busy_partial_and_destination_recover_without_losing_downloaded_bytes() {
        use std::io::Write;
        use std::os::windows::fs::OpenOptionsExt;

        let base = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("download-busy-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&base).unwrap();
        let dir = DownloadDirectory::open(&base, false).unwrap();
        let partial = base.join("model.part");
        let target = base.join("model.gguf");
        dir.atomic_write(&partial, b"first").unwrap();
        dir.atomic_write(&target, b"old").unwrap();
        let expected = [dir.identity(&partial).unwrap()];
        let lock = |path: &Path| {
            std::fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(path)
                .unwrap()
        };

        let held = lock(&partial);
        assert!(dir.open_owned_file(&partial, true, &expected).is_err());
        drop(held);
        {
            let mut file = dir.open_owned_file(&partial, true, &expected).unwrap();
            file.write_all(b" second").unwrap();
            file.sync_all().unwrap();
        }
        let held = lock(&target);
        assert!(dir.rename(&partial, &target).is_err());
        drop(held);
        assert_eq!(dir.read(&target).unwrap(), "old");
        assert_eq!(dir.identity(&partial).unwrap(), expected[0]);
        dir.rename(&partial, &target).unwrap();
        assert_eq!(dir.read(&target).unwrap(), "first second");
        assert_eq!(dir.identity(&target).unwrap(), expected[0]);
        dir.remove_owned(&target, &expected).unwrap();
        drop(dir);
        std::fs::remove_dir(base).unwrap();
    }

    #[test]
    fn mixed_batch_remains_retryable_until_a_permanent_failure() {
        let failures = BatchFailures::default();
        assert!(!batch_can_retry(&failures.result()));
        failures.record(RetryPolicy::BatchOnly);
        assert!(batch_can_retry(&failures.result()));
        failures.record(RetryPolicy::FileAndBatch);
        assert!(batch_can_retry(&failures.result()));
        failures.record(RetryPolicy::Never);
        failures.record(RetryPolicy::BatchOnly);
        failures.record(RetryPolicy::FileAndBatch);
        assert!(!batch_can_retry(&failures.result()));
        assert!(failures.result().is_err());
    }

    #[test]
    fn failure_persists_one_matching_error_before_notification_even_without_a_listener() {
        let mut file = MsFileEntry {
            name: "model.gguf".into(),
            path: "model.gguf".into(),
            size: 100,
            file_type: "file".into(),
            downloaded: Some(40),
            status: Some("active".into()),
            error: None,
            task_id: Some("task".into()),
            run_id: Some("run".into()),
            version: Some(7),
        };
        let ctx = build_task_context(&file, "test/models", "huggingface");
        for (message, downloaded, retryable) in [
            ("ownership rejected", None, false),
            ("open failed", Some(40), false),
            ("finalize failed", Some(100), false),
            ("range unsatisfied", Some(0), true),
        ] {
            let expected_bytes = downloaded.or(file.downloaded);
            let mut updates = 0;
            let event = ctx.failure_payload(
                message.into(),
                retryable,
                FileStatePatch {
                    downloaded,
                    ..Default::default()
                },
                |patch| {
                    updates += 1;
                    apply_file_patch(&mut file, &patch);
                },
            );
            assert_eq!(updates, 1);
            assert_eq!(file.status.as_deref(), Some("error"));
            assert_eq!(file.version, Some(7));
            assert_eq!(file.downloaded, expected_bytes);
            assert_eq!(file.error.as_deref(), Some(message));
            assert_eq!(event["error"], message);
            assert_eq!(event["retryable"], retryable);
        }
    }

    #[test]
    fn bandwidth_limiter_keeps_partial_credit_until_chunk_is_ready() {
        let mut available = 32.0;
        assert_eq!(
            take_bandwidth_tokens(&mut available, 100, 64),
            Some(std::time::Duration::from_secs_f64(68.0 / 64.0))
        );
        assert_eq!(available, 32.0);
        available += 68.0;
        assert_eq!(take_bandwidth_tokens(&mut available, 100, 64), None);
        assert_eq!(available, 0.0);
    }

    #[test]
    fn restored_legacy_queue_has_stable_removal_identity() {
        let mut entry: PersistedQueueEntry = serde_json::from_value(serde_json::json!({
            "id": "legacy", "repo_id": "a/b", "source": "huggingface",
            "save_dir": "models", "added_at": 0, "status": "queued",
            "files": [{ "name": "a", "path": "a", "size": 100, "file_type": "model" }]
        })).unwrap();
        prepare_restored_entry(&mut entry, false);
        let expected = ResumeDownloadTaskResult {
            task_id: entry.files[0].task_id.clone().unwrap(),
            run_id: entry.files[0].run_id.clone().unwrap(),
            version: 0,
        };
        prepare_restored_entry(&mut entry, false);
        let mut queue = vec![entry];
        assert_eq!(remove_waiting_runs(&mut queue, "legacy", &HashSet::from([expected.clone()])), [expected]);
        assert!(queue.is_empty());
    }

    #[test]
    fn reordering_stale_batches_preserves_current_membership_and_files() {
        let batch = |id: &str, status: &str| -> PersistedQueueEntry {
            serde_json::from_value(serde_json::json!({
                "id": id, "repo_id": "a/b", "source": "huggingface",
                "save_dir": "models", "added_at": 0, "status": status,
                "files": [{ "name": id, "path": id, "size": 100, "file_type": "model",
                    "task_id": id, "run_id": "resumed", "version": 2, "status": status }]
            })).unwrap()
        };
        let mut queue = vec![
            batch("a", "queued"), batch("external", "queued"), batch("active", "active"),
            batch("history", "completed"), batch("b", "queued"),
        ];
        let order = HashMap::from([("removed", 0), ("b", 1), ("active", 2), ("a", 3)]);
        assert!(reorder_waiting_batches(&mut queue, &order));
        assert_eq!(queue.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
            ["b", "external", "active", "history", "a"]);
        assert_eq!(queue[0].files[0].run_id.as_deref(), Some("resumed"));
        assert_eq!(queue[0].files[0].version, Some(2));
        assert!(!reorder_waiting_batches(&mut queue, &order));
        assert!(!reorder_waiting_batches(&mut queue, &HashMap::new()));
    }

    #[test]
    fn queue_removal_only_acknowledges_matching_waiting_runs() {
        let batch = |id: &str, status: &str| -> PersistedQueueEntry {
            serde_json::from_value(serde_json::json!({
                "id": id, "repo_id": "a/b", "source": "huggingface",
                "save_dir": "models", "added_at": 0, "status": status,
                "files": (["waiting", "resumed", "history"].map(|task| serde_json::json!({
                    "name": task, "path": task, "size": 100, "file_type": "model",
                    "task_id": task, "run_id": "current", "version": 2,
                    "status": (if task == "history" { "completed" } else { "queued" })
                })))
            })).unwrap()
        };
        let run = |task: &str, run: &str, version| ResumeDownloadTaskResult {
            task_id: task.into(), run_id: run.into(), version,
        };
        let expected = HashSet::from([
            run("waiting", "current", 2), run("history", "current", 2),
            run("resumed", "old", 2), run("resumed", "current", 1),
        ]);
        let mut queue = vec![batch("one", "queued"), batch("two", "active")];
        assert!(remove_waiting_runs(&mut queue, "missing", &expected).is_empty());
        assert!(remove_waiting_runs(&mut queue, "two", &expected).is_empty());
        assert_eq!(remove_waiting_runs(&mut queue, "one", &expected), [run("waiting", "current", 2)]);
        assert_eq!(queue[0].files.len(), 2);
        assert_eq!(queue[1].files.len(), 3);
        assert!(remove_waiting_runs(&mut queue, "one", &expected).is_empty());
    }

    #[test]
    fn snapshot_preserves_history_and_overlays_resumed_task_identity() {
        let entry = |id: &str, tasks: &[(&str, &str, u64)]| -> PersistedQueueEntry {
            serde_json::from_value(serde_json::json!({
                "id": id, "repo_id": "test/models", "source": "huggingface",
                "save_dir": "models", "added_at": 0, "status": "paused",
                "retries": 0, "max_retries": 3,
                "files": tasks.iter().map(|(task, status, bytes)| serde_json::json!({
                    "name": format!("{task}.gguf"), "path": format!("{task}.gguf"),
                    "size": 100, "file_type": "model", "task_id": task,
                    "status": status, "downloaded": bytes
                })).collect::<Vec<_>>()
            }))
            .unwrap()
        };
        let snapshot = merge_download_snapshot(
            vec![
                entry("original", &[("a", "paused", 10), ("b", "completed", 100)]),
                entry("history", &[("c", "error", 20)]),
            ],
            vec![entry("resumed", &[("a", "active", 60)])],
        );
        let files: Vec<_> = snapshot.iter().flat_map(|entry| &entry.files).collect();
        assert_eq!(files.len(), 3);
        assert_eq!(
            files
                .iter()
                .find(|file| file.task_id.as_deref() == Some("a"))
                .unwrap()
                .downloaded,
            Some(60)
        );
        assert_eq!(
            snapshot
                .iter()
                .find(|entry| entry.id == "original")
                .unwrap()
                .status,
            "completed"
        );
        assert_eq!(
            snapshot
                .iter()
                .find(|entry| entry.id == "resumed")
                .unwrap()
                .status,
            "active"
        );
        let same_batch = merge_download_snapshot(
            vec![entry(
                "same",
                &[("a", "paused", 10), ("b", "completed", 100)],
            )],
            vec![entry("same", &[("a", "active", 70)])],
        );
        assert_eq!(same_batch.len(), 1);
        assert_eq!(same_batch[0].files.len(), 2);
        let mut queued = vec![entry("queued", &[("a", "queued", 0), ("b", "queued", 0)])];
        queued[0].status = "queued".into();
        assert!(take_queued_file_for_pause(&mut queued, "a", Some("stale-run")).is_none());
        let paused = take_queued_file_for_pause(&mut queued, "a", None).unwrap();
        assert_eq!(paused.status, "paused");
        assert_ne!(paused.id, queued[0].id);
        assert_eq!(paused.files[0].task_id.as_deref(), Some("a"));
        assert_eq!(queued[0].files[0].task_id.as_deref(), Some("b"));
        assert_eq!(queued[0].status, "queued");
    }

    #[test]
    fn huggingface_pagination_accepts_only_trusted_next_links() {
        let current = reqwest::Url::parse(
            "https://huggingface.co/api/models/org/model/tree/main?recursive=true",
        )
        .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            LINK,
            reqwest::header::HeaderValue::from_static(
                "<https://huggingface.co/api/models/org/model/tree/main?cursor=next>; rel=\"next\"",
            ),
        );
        assert_eq!(
            huggingface_next_page(&headers, &current)
                .unwrap()
                .unwrap()
                .query(),
            Some("cursor=next")
        );

        headers.insert(
            LINK,
            reqwest::header::HeaderValue::from_static(
                "<https://attacker.invalid/steal>; rel=\"next\"",
            ),
        );
        assert!(huggingface_next_page(&headers, &current).is_err());
    }

    #[tokio::test]
    async fn local_file_checks_are_batched_without_losing_input_order() {
        let dir = std::env::temp_dir().join(format!("lsm-local-check-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let present = dir.join("present.gguf");
        std::fs::write(&present, b"model").unwrap();
        let missing = dir.join("missing.gguf");

        let sizes = check_local_files(vec![
            present.to_string_lossy().to_string(),
            missing.to_string_lossy().to_string(),
        ])
        .await
        .unwrap();
        assert_eq!(sizes, vec![Some(5), None]);

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn crash_recovered_inflight_entry_normalizes_active_file_statuses() {
        let mut entry = PersistedQueueEntry {
            id: "entry-1".into(),
            repo_id: "repo/model".into(),
            source: "huggingface".into(),
            save_dir: "models".into(),
            added_at: 1,
            status: "active".into(),
            retries: 0,
            max_retries: 3,
            last_error: None,
            files: vec![MsFileEntry {
                name: "model.gguf".into(),
                path: "model.gguf".into(),
                size: 100,
                file_type: "file".into(),
                downloaded: Some(12),
                status: Some("active".into()),
                error: None,
                task_id: Some("task-1".into()),
                run_id: Some("run-1".into()),
                version: Some(1),
            }],
        };

        normalize_crash_recovered_entry(&mut entry);

        assert_eq!(entry.status, "paused");
        assert_eq!(entry.files[0].status.as_deref(), Some("paused"));
        assert_eq!(entry.files[0].error, None);
    }

    #[test]
    fn manual_restore_pauses_active_entries_and_excludes_them_from_runtime_queue() {
        let mut entry = PersistedQueueEntry {
            id: "manual-active".into(),
            repo_id: "repo/model".into(),
            source: "huggingface".into(),
            save_dir: "models".into(),
            added_at: 1,
            status: "active".into(),
            retries: 0,
            max_retries: 3,
            last_error: None,
            files: vec![MsFileEntry {
                name: "model.gguf".into(),
                path: "model.gguf".into(),
                size: 100,
                file_type: "file".into(),
                downloaded: Some(12),
                status: None,
                error: None,
                task_id: Some("task-manual".into()),
                run_id: Some("run-manual".into()),
                version: Some(3),
            }],
        };

        prepare_restored_entry(&mut entry, false);

        assert_eq!(entry.status, "paused");
        assert_eq!(entry.files[0].status.as_deref(), Some("paused"));
        assert!(!is_restore_runnable(&entry));
        assert_eq!(entry.files[0].run_id.as_deref(), Some("run-manual"));
        assert_eq!(entry.files[0].version, Some(3));
    }

    #[test]
    fn auto_on_launch_requeues_paused_entries_with_a_fresh_run_identity() {
        let mut entry = PersistedQueueEntry {
            id: "auto-paused".into(),
            repo_id: "repo/model".into(),
            source: "huggingface".into(),
            save_dir: "models".into(),
            added_at: 1,
            status: "paused".into(),
            retries: 0,
            max_retries: 3,
            last_error: None,
            files: vec![MsFileEntry {
                name: "model.gguf".into(),
                path: "model.gguf".into(),
                size: 100,
                file_type: "file".into(),
                downloaded: Some(12),
                status: Some("paused".into()),
                error: Some("interrupted".into()),
                task_id: Some("task-auto".into()),
                run_id: Some("run-auto".into()),
                version: Some(3),
            }],
        };

        prepare_restored_entry(&mut entry, true);

        assert_eq!(entry.status, "queued");
        assert_eq!(entry.files[0].status.as_deref(), Some("queued"));
        assert!(is_restore_runnable(&entry));
        assert_ne!(entry.files[0].run_id.as_deref(), Some("run-auto"));
        assert_eq!(entry.files[0].version, Some(4));
        assert_eq!(entry.files[0].error, None);
    }

    #[test]
    fn auto_on_launch_leaves_retry_exhausted_entries_paused() {
        let mut entry = PersistedQueueEntry {
            id: "auto-exhausted".into(),
            repo_id: "repo/model".into(),
            source: "huggingface".into(),
            save_dir: "models".into(),
            added_at: 1,
            status: "active".into(),
            retries: 3,
            max_retries: 3,
            last_error: Some("retry limit reached".into()),
            files: vec![MsFileEntry {
                name: "model.gguf".into(),
                path: "model.gguf".into(),
                size: 100,
                file_type: "file".into(),
                downloaded: Some(12),
                status: Some("active".into()),
                error: Some("retry limit reached".into()),
                task_id: Some("task-exhausted".into()),
                run_id: Some("run-exhausted".into()),
                version: Some(3),
            }],
        };

        prepare_restored_entry(&mut entry, true);

        assert_eq!(entry.status, "paused");
        assert_eq!(entry.files[0].status.as_deref(), Some("paused"));
        assert!(!is_restore_runnable(&entry));
        assert_eq!(entry.files[0].run_id.as_deref(), Some("run-exhausted"));
        assert_eq!(entry.files[0].version, Some(3));
    }

    #[test]
    fn auto_on_launch_requeues_legacy_active_entry_with_a_queued_file() {
        let mut entry = PersistedQueueEntry {
            id: "auto-legacy-queued".into(),
            repo_id: "repo/model".into(),
            source: "huggingface".into(),
            save_dir: "models".into(),
            added_at: 1,
            status: "active".into(),
            retries: 0,
            max_retries: 3,
            last_error: None,
            files: vec![MsFileEntry {
                name: "model.gguf".into(),
                path: "model.gguf".into(),
                size: 100,
                file_type: "file".into(),
                downloaded: None,
                status: Some("queued".into()),
                error: None,
                task_id: Some("task-legacy".into()),
                run_id: Some("run-legacy".into()),
                version: Some(1),
            }],
        };

        prepare_restored_entry(&mut entry, true);

        assert_eq!(entry.status, "queued");
        assert_eq!(entry.files[0].status.as_deref(), Some("queued"));
        assert!(is_restore_runnable(&entry));
        assert_eq!(entry.files[0].run_id.as_deref(), Some("run-legacy"));
        assert_eq!(entry.files[0].version, Some(1));
    }

    #[test]
    fn refresh_download_file_identity_increments_version_and_clears_error() {
        let mut file = MsFileEntry {
            name: "model.gguf".into(),
            path: "model.gguf".into(),
            size: 100,
            file_type: "file".into(),
            downloaded: Some(12),
            status: Some("paused".into()),
            error: Some("old".into()),
            task_id: Some("task-1".into()),
            run_id: Some("run-1".into()),
            version: Some(7),
        };

        let result = refresh_download_file_identity(&mut file);

        assert_eq!(result.task_id, "task-1");
        assert_eq!(result.version, 8);
        assert_ne!(result.run_id, "run-1");
        assert_eq!(file.status.as_deref(), Some("queued"));
        assert_eq!(file.error, None);
        assert_eq!(file.version, Some(8));
        assert_eq!(file.run_id.as_deref(), Some(result.run_id.as_str()));
    }

    #[test]
    fn trusted_download_cleanup_path_is_derived_from_registered_task() {
        let entry = PersistedQueueEntry {
            id: "entry-1".into(),
            repo_id: "repo/model".into(),
            source: "huggingface".into(),
            save_dir: "models".into(),
            added_at: 1,
            status: "paused".into(),
            retries: 0,
            max_retries: 3,
            last_error: None,
            files: vec![MsFileEntry {
                name: "model.gguf".into(),
                path: "model.gguf".into(),
                size: 100,
                file_type: "file".into(),
                downloaded: None,
                status: Some("paused".into()),
                error: None,
                task_id: Some("task-1".into()),
                run_id: Some("run-1".into()),
                version: Some(1),
            }],
        };
        let base = Path::new("/app-data");

        let (_, final_path, temp_path, metadata_path) =
            trusted_download_cleanup_paths(&[entry], base, "task-1", "model.gguf", Some("run-1"))
                .unwrap();

        assert!(paths_equal(
            &final_path,
            Path::new("/app-data/models/repo/model/model.gguf")
        ));
        assert_eq!(
            temp_path,
            Path::new("/app-data/models/repo/model/model.gguf.part")
        );
        assert_eq!(
            metadata_path,
            Path::new("/app-data/models/repo/model/model.gguf.part.json")
        );
    }

    #[test]
    fn remote_paths_reject_windows_drive_prefixes_on_every_platform() {
        let root = Path::new("/managed/org/model");
        assert!(remote_parent_dir(root, "C:/outside/model.gguf").is_err());
        assert!(remote_parent_dir(root, "nested/D:/outside/model.gguf").is_err());
    }

    #[test]
    fn repository_id_rejects_rooted_and_empty_path_segments() {
        assert!(sanitize_repo_id("/org/model").is_err());
        assert!(sanitize_repo_id("org/model/").is_err());
        assert!(sanitize_repo_id("org//model").is_err());
        assert!(sanitize_repo_id("org/model").is_ok());
    }

    #[test]
    fn remote_paths_preserve_safe_directories_and_encode_url_segments() {
        let root = Path::new("/managed/org/model");
        assert_eq!(
            remote_parent_dir(root, "weights/sub dir/model #1.gguf").unwrap(),
            root.join("weights").join("sub dir")
        );
        assert_eq!(
            percent_encode_path("weights/sub dir/model #1?.gguf").unwrap(),
            "weights/sub%20dir/model%20%231%3F.gguf"
        );
        for unsafe_path in [
            "../model.gguf",
            "weights//model.gguf",
            "/rooted.gguf",
            "a\\b.gguf",
        ] {
            assert!(remote_parent_dir(root, unsafe_path).is_err());
        }
    }

    #[test]
    fn security_regression_remote_parent_rejects_existing_directory_link_escape() {
        let nonce = uuid::Uuid::new_v4();
        let base = std::env::temp_dir().join(format!("lsm-download-link-{nonce}"));
        let root = base.join("managed");
        let outside = base.join("outside");
        let linked = root.join("linked");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &linked).unwrap();
        #[cfg(windows)]
        {
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&linked)
                .arg(&outside)
                .status()
                .unwrap();
            assert!(status.success(), "failed to create test directory junction");
        }

        let result = remote_parent_dir(&root, "linked/model.gguf");

        #[cfg(unix)]
        let _ = std::fs::remove_file(&linked);
        #[cfg(windows)]
        let _ = std::fs::remove_dir(&linked);
        let _ = std::fs::remove_dir_all(&base);

        assert!(
            result.is_err(),
            "an existing directory link must not redirect a managed download outside its root"
        );
    }

    #[test]
    fn security_regression_part_and_final_artifact_links_are_rejected() {
        let base = std::env::temp_dir().join(format!(
            "lsm-download-artifact-link-{}",
            uuid::Uuid::new_v4()
        ));
        let save_dir = base.join("managed");
        let outside = base.join("outside");
        std::fs::create_dir_all(&save_dir).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let (final_path, temp_path, metadata_path) = build_download_paths(&save_dir, "model.gguf");

        #[cfg(unix)]
        {
            let outside_file = outside.join("target");
            std::fs::write(&outside_file, b"outside").unwrap();
            std::os::unix::fs::symlink(&outside_file, &temp_path).unwrap();
        }
        #[cfg(windows)]
        {
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&temp_path)
                .arg(&outside)
                .status()
                .unwrap();
            assert!(status.success(), "failed to create test artifact junction");
        }

        let part_result =
            validate_download_artifact_paths(&save_dir, &final_path, &temp_path, &metadata_path);

        #[cfg(unix)]
        let _ = std::fs::remove_file(&temp_path);
        #[cfg(windows)]
        let _ = std::fs::remove_dir(&temp_path);

        #[cfg(unix)]
        {
            let outside_file = outside.join("target");
            std::os::unix::fs::symlink(&outside_file, &final_path).unwrap();
        }
        #[cfg(windows)]
        {
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&final_path)
                .arg(&outside)
                .status()
                .unwrap();
            assert!(status.success(), "failed to create test final junction");
        }
        let final_result =
            validate_download_artifact_paths(&save_dir, &final_path, &temp_path, &metadata_path);

        #[cfg(unix)]
        let _ = std::fs::remove_file(&final_path);
        #[cfg(windows)]
        let _ = std::fs::remove_dir(&final_path);
        let _ = std::fs::remove_dir_all(&base);

        assert!(part_result.is_err());
        assert!(final_result.is_err());
    }

    #[test]
    fn relative_registered_cleanup_path_is_resolved_from_the_managed_base() {
        let entry = PersistedQueueEntry {
            id: "entry-relative".into(),
            repo_id: "org/model".into(),
            source: "huggingface".into(),
            save_dir: "models".into(),
            added_at: 1,
            status: "paused".into(),
            retries: 0,
            max_retries: 3,
            last_error: None,
            files: vec![MsFileEntry {
                name: "model.gguf".into(),
                path: "weights/model.gguf".into(),
                size: 100,
                file_type: "model".into(),
                downloaded: Some(25),
                status: Some("paused".into()),
                error: None,
                task_id: Some("relative-task".into()),
                run_id: Some("relative-run".into()),
                version: Some(1),
            }],
        };

        let (_, final_path, _, _) = trusted_download_cleanup_paths(
            &[entry],
            Path::new("/app-data"),
            "relative-task",
            "model.gguf",
            Some("relative-run"),
        )
        .unwrap();

        assert!(paths_equal(
            &final_path,
            Path::new("/app-data/models/org/model/weights/model.gguf")
        ));
    }

    #[test]
    fn queue_entry_directory_rejects_save_directory_parent_traversal() {
        let entry = PersistedQueueEntry {
            id: "entry-1".into(),
            repo_id: "org/model".into(),
            source: "huggingface".into(),
            save_dir: "../outside".into(),
            added_at: 1,
            status: "paused".into(),
            retries: 0,
            max_retries: 3,
            last_error: None,
            files: Vec::new(),
        };

        assert!(queue_entry_download_dir(Path::new("/app-data"), &entry).is_err());
    }

    #[test]
    fn absolute_save_directory_requires_an_explicit_native_grant() {
        let root = std::env::temp_dir().join(format!(
            "lsm-absolute-download-root-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let entry = PersistedQueueEntry {
            id: "entry-absolute".into(),
            repo_id: "org/model".into(),
            source: "huggingface".into(),
            save_dir: root.to_string_lossy().into_owned(),
            added_at: 1,
            status: "paused".into(),
            retries: 0,
            max_retries: 3,
            last_error: None,
            files: vec![MsFileEntry {
                name: "model.gguf".into(),
                path: "model.gguf".into(),
                size: 100,
                file_type: "file".into(),
                downloaded: None,
                status: Some("paused".into()),
                error: None,
                task_id: Some("task-absolute".into()),
                run_id: Some("run-absolute".into()),
                version: Some(1),
            }],
        };

        let result = trusted_download_cleanup_paths(
            &[entry],
            Path::new("/ignored-base"),
            "task-absolute",
            "model.gguf",
            Some("run-absolute"),
        );

        assert!(result.unwrap_err().contains("绝对下载目录未获授权"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn managed_cleanup_allows_already_missing_nested_directory() {
        let root =
            std::env::temp_dir().join(format!("lsm-download-cleanup-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let target = root.join("missing").join("nested").join("model.gguf");

        assert_eq!(
            verified_managed_cleanup_path(&root, &target).unwrap(),
            target
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn managed_cleanup_rejects_missing_sibling_with_shared_prefix() {
        let base = std::env::temp_dir().join(format!(
            "lsm-download-cleanup-boundary-{}",
            uuid::Uuid::new_v4()
        ));
        let root = base.join("models");
        let sibling = base.join("models-old").join("model.gguf");
        let _ = std::fs::remove_dir_all(&base);

        assert!(verified_managed_cleanup_path(&root, &sibling).is_err());
    }

    #[test]
    fn batch_slot_waiters_stay_queued_until_admitted_and_recover_paused() {
        let mut entry: PersistedQueueEntry = serde_json::from_value(serde_json::json!({
            "id":"batch","repo_id":"org/model","source":"huggingface","save_dir":"models",
            "added_at":1,"status":"queued",
            "files":([
                "one", "two"
            ]).iter().map(|name| serde_json::json!({
                "name":name,"path":name,"file_type":"model","size":42,"status":"queued"
            })).collect::<Vec<_>>()
        })).unwrap();
        prepare_inflight(&mut entry);
        let mut first = build_task_context(&entry.files[0], &entry.repo_id, &entry.source);
        first.batch_id = Some(entry.id.clone());
        let mut entries = HashMap::from([(entry.id.clone(), entry)]);
        assert_eq!(activate_transfer(&mut entries, &first).as_deref(), Some("batch"));
        assert!(activate_transfer(&mut entries, &first).is_none());
        first.task_id = entries["batch"].files[1].task_id.clone().unwrap();
        assert!(activate_transfer(&mut entries, &first).is_none());
        let files = &entries["batch"].files;
        assert_eq!(files[0].status.as_deref(), Some("active"));
        assert_eq!(files[1].status.as_deref(), Some("queued"));
        let mut restored = Vec::new();
        merge_crash_recovered_inflight(&mut restored, entries.into_values().collect());
        assert!(restored[0].files.iter().all(|f| f.status.as_deref() == Some("paused")));
        assert_eq!(refresh_paused_entry_for_resume(&mut restored[0]).len(), 2);
    }

    #[test]
    fn retry_commit_failure_keeps_active_for_settlement_and_recovery() {
        let mut active: PersistedQueueEntry = serde_json::from_value(serde_json::json!({
            "id":"batch","repo_id":"org/model","source":"huggingface","save_dir":"models",
            "added_at":1,"status":"active","retries":2,"max_retries":3,
            "files":(["paused","error","active","completed"]).iter().map(|s| serde_json::json!({
                "name":s,"path":s,"file_type":"model","size":42,"task_id":s,
                "run_id":format!("run-{s}"),"status":s
            })).collect::<Vec<_>>()
        }))
        .unwrap();
        let inflight = active.clone();
        let mut queue = Vec::new();
        let flags = HashMap::from([("run-error".to_string(), true)]);
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&dir).unwrap();
        let persist = |path: &Path, snapshot| {
            let data = serde_json::to_vec(&DownloadState { queue: snapshot }).unwrap();
            crate::persistence::atomic_write(path, &data, None)
        };
        // A directory is not a replaceable queue file.
        assert!(
            stage_batch_retry(&mut active, &HashMap::new(), &flags, &mut queue, |s| {
                persist(&dir, s)
            })
            .is_err()
        );
        assert!(queue.is_empty());
        assert_eq!(active.retries, 2);
        let mut terminal = active.clone();
        let failures = settle_unfinished_download_files(&mut terminal, Some("offline"));
        assert_eq!(failures.len(), 1);
        assert_eq!(terminal.status, "error");
        assert_eq!(terminal.files[1].status.as_deref(), Some("paused"));
        let path = dir.join("queue.json");
        assert!(
            stage_batch_retry(&mut active, &HashMap::new(), &flags, &mut queue, |s| {
                persist(&path, s)
            })
            .unwrap()
        );
        assert_eq!(queue.len(), 1);
        assert!(is_restore_runnable(&queue[0]));
        let pending = pending_download_files(queue[0].files.clone());
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].name, "active");
        let mut restored: DownloadState =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        merge_crash_recovered_inflight(&mut restored.queue, vec![inflight]);
        assert_eq!(restored.queue.len(), 2);
        assert_eq!(restored.queue[0].files.len(), 2);
        assert_eq!(restored.queue[1].status, "paused");
        assert_eq!(restored.queue[1].files.len(), 2);
        assert!(!stage_batch_retry(
            &mut restored.queue[1],
            &HashMap::new(),
            &flags,
            &mut queue,
            |_| panic!()
        )
        .unwrap());
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn retry_filters_files_that_already_completed() {
        let file = |name: &str, status: &str| MsFileEntry {
            name: name.into(),
            path: name.into(),
            size: 100,
            file_type: "file".into(),
            downloaded: None,
            status: Some(status.into()),
            error: None,
            task_id: None,
            run_id: None,
            version: None,
        };

        let pending = pending_download_files(vec![
            file("finished.gguf", "completed"),
            file("cancelled.gguf", "cancelled"),
            file("manual.gguf", "paused"),
            file("retry.gguf", "error"),
            file("queued.gguf", "queued"),
        ]);

        assert_eq!(
            pending
                .iter()
                .map(|file| file.name.as_str())
                .collect::<Vec<_>>(),
            vec!["retry.gguf", "queued.gguf"]
        );
    }

    #[test]
    fn terminal_entry_status_preserves_cancellation() {
        let file = |status: &str| MsFileEntry {
            name: format!("{status}.gguf"),
            path: format!("{status}.gguf"),
            size: 100,
            file_type: "file".into(),
            downloaded: None,
            status: Some(status.into()),
            error: None,
            task_id: None,
            run_id: None,
            version: None,
        };
        let mut entry = PersistedQueueEntry {
            id: "terminal-entry".into(),
            repo_id: "org/model".into(),
            source: "huggingface".into(),
            save_dir: "models".into(),
            added_at: 1,
            status: "active".into(),
            retries: 0,
            max_retries: 3,
            last_error: None,
            files: vec![file("completed"), file("cancelled")],
        };

        assert_eq!(derive_entry_status(&entry), "cancelled");
        entry
            .files
            .extend([file("active"), file("paused"), file("error")]);
        let failed = settle_unfinished_download_files(&mut entry, Some("destination unavailable"));
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].error.as_deref(), Some("destination unavailable"));
        assert_eq!(
            entry
                .files
                .iter()
                .map(|f| f.status.as_deref().unwrap())
                .collect::<Vec<_>>(),
            ["completed", "cancelled", "error", "paused", "error"]
        );
        assert_eq!(entry.status, "error");
    }

    #[test]
    fn persisted_only_paused_task_is_removed_by_task_id() {
        let mut entries = vec![PersistedQueueEntry {
            id: "paused-entry".into(),
            repo_id: "org/model".into(),
            source: "huggingface".into(),
            save_dir: "models".into(),
            added_at: 1,
            status: "paused".into(),
            retries: 0,
            max_retries: 3,
            last_error: None,
            files: vec![MsFileEntry {
                name: "model.gguf".into(),
                path: "model.gguf".into(),
                size: 100,
                file_type: "model".into(),
                downloaded: Some(25),
                status: Some("paused".into()),
                error: None,
                task_id: Some("paused-task".into()),
                run_id: Some("paused-run".into()),
                version: Some(1),
            }],
        }];

        assert!(remove_task_from_entries(&mut entries, "paused-task"));
        assert!(entries.is_empty());
    }

    #[test]
    fn cleanup_tombstone_does_not_mistake_a_pause_for_cancellation() {
        let file = MsFileEntry {
            name: "model.gguf".into(),
            path: "model.gguf".into(),
            size: 100,
            file_type: "model".into(),
            downloaded: Some(25),
            status: Some("paused".into()),
            error: None,
            task_id: Some("paused-task".into()),
            run_id: Some("paused-run".into()),
            version: Some(1),
        };
        let cancel_flags = HashMap::from([("paused-run".into(), true)]);
        let pause_flags = HashMap::from([("paused-run".into(), true)]);

        assert!(!cleanup_requested(&file, &cancel_flags, &pause_flags));
        assert!(cleanup_requested(&file, &cancel_flags, &HashMap::new()));
    }

    #[test]
    fn corrupt_download_state_is_quarantined_without_overwrite() {
        let dir = std::env::temp_dir().join(format!(
            "lsm-corrupt-download-state-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("downloads.json");
        std::fs::write(&path, "{broken-json").unwrap();

        let quarantine = quarantine_corrupt_state(&path, "downloads").unwrap();

        assert!(!path.exists());
        assert_eq!(std::fs::read_to_string(quarantine).unwrap(), "{broken-json");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn inflight_restore_replaces_same_queue_entry_instead_of_duplicating_it() {
        let entry = |status: &str| PersistedQueueEntry {
            id: "entry-1".into(),
            repo_id: "org/model".into(),
            source: "huggingface".into(),
            save_dir: "models".into(),
            added_at: 1,
            status: status.into(),
            retries: 0,
            max_retries: 3,
            last_error: None,
            files: vec![MsFileEntry {
                name: "model.gguf".into(),
                path: "model.gguf".into(),
                size: 100,
                file_type: "file".into(),
                downloaded: Some(50),
                status: Some(status.into()),
                error: None,
                task_id: Some("task-1".into()),
                run_id: Some("run-1".into()),
                version: Some(1),
            }],
        };
        let mut queue = vec![entry("queued")];

        merge_crash_recovered_inflight(&mut queue, vec![entry("active")]);

        assert_eq!(queue.len(), 1);
        assert_eq!(queue[0].status, "paused");
        assert_eq!(queue[0].files[0].status.as_deref(), Some("paused"));
    }

    #[test]
    fn low_priority_mode_limits_every_download_source_to_one_slot() {
        assert_eq!(apply_download_priority_concurrency(8, true), 1);
        assert_eq!(apply_download_priority_concurrency(4, false), 4);
        assert_eq!(apply_download_priority_concurrency(0, false), 1);
    }

    #[test]
    fn content_range_parser_distinguishes_partial_and_unsatisfied_ranges() {
        assert_eq!(
            parse_content_range("bytes 100-199/1000"),
            Some(ParsedContentRange {
                start: Some(100),
                end: Some(199),
                total: Some(1000),
            })
        );
        assert_eq!(
            parse_content_range("bytes */1000"),
            Some(ParsedContentRange {
                start: None,
                end: None,
                total: Some(1000),
            })
        );
        assert_eq!(parse_content_range("bytes 200-100/1000"), None);
        assert_eq!(parse_content_range("items 0-1/2"), None);
    }

    #[test]
    fn resumed_response_must_start_at_the_local_offset() {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_RANGE, "bytes 10-19/100".parse().unwrap());
        headers.insert(CONTENT_LENGTH, "10".parse().unwrap());

        assert!(validate_partial_response(&headers, 10, 100).is_ok());
        assert!(validate_partial_response(&headers, 11, 100)
            .unwrap_err()
            .contains("starts at byte"));
        assert!(validate_partial_response(&headers, 10, 99)
            .unwrap_err()
            .contains("object size changed"));
    }

    #[test]
    fn resumed_total_prefers_content_range_over_chunk_length() {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_RANGE, "bytes 10-19/100".parse().unwrap());
        headers.insert(CONTENT_LENGTH, "10".parse().unwrap());

        assert_eq!(response_total_size(&headers, 10, 100), 100);
    }

    #[test]
    fn response_size_overrides_stale_catalog_size() {
        assert_eq!(authoritative_download_size(150, 100), 150);
        assert_eq!(authoritative_download_size(0, 100), 100);
    }

    #[test]
    fn repository_browser_accepts_extensions_case_insensitively() {
        assert!(has_supported_download_extension("MODEL.GGUF"));
        assert!(has_supported_download_extension("tokenizer.TXT"));
        assert!(!has_supported_download_extension("model.json"));
    }

    #[test]
    fn range_416_requires_an_authoritative_exact_remote_size() {
        assert!(unsatisfied_range_is_complete(100, 100, Some(100)));
        assert!(!unsatisfied_range_is_complete(100, 100, None));
        assert!(!unsatisfied_range_is_complete(101, 100, Some(100)));
        assert!(!unsatisfied_range_is_complete(0, 0, Some(0)));
    }

    #[test]
    fn artifact_identity_detects_two_entries_targeting_the_same_file() {
        let file = MsFileEntry {
            name: "model.gguf".into(),
            path: "weights/model.gguf".into(),
            size: 100,
            file_type: "file".into(),
            downloaded: None,
            status: Some("queued".into()),
            error: None,
            task_id: Some("task-1".into()),
            run_id: Some("run-1".into()),
            version: Some(1),
        };
        let entry = PersistedQueueEntry {
            id: "entry-1".into(),
            repo_id: "org/model".into(),
            source: "huggingface".into(),
            save_dir: "models".into(),
            added_at: 1,
            status: "queued".into(),
            retries: 0,
            max_retries: 3,
            last_error: None,
            files: vec![file.clone()],
        };
        let mut duplicate = entry.clone();
        duplicate.id = "entry-2".into();
        duplicate.files[0].task_id = Some("task-2".into());
        duplicate.files[0].run_id = Some("run-2".into());

        assert_eq!(
            download_file_identity(Path::new("/app-data"), &entry, &file).unwrap(),
            download_file_identity(Path::new("/app-data"), &duplicate, &duplicate.files[0])
                .unwrap()
        );
        assert!(conflicting_download_identity(
            Path::new("/app-data"),
            &duplicate,
            std::slice::from_ref(&entry),
        )
        .is_some());
    }

    #[cfg(windows)]
    #[test]
    fn artifact_identity_tracks_the_resolved_windows_destination() {
        let file = MsFileEntry {
            name: "Model.gguf".into(),
            path: "Weights/Model.gguf".into(),
            size: 100,
            file_type: "file".into(),
            downloaded: None,
            status: Some("queued".into()),
            error: None,
            task_id: None,
            run_id: None,
            version: None,
        };
        let entry = PersistedQueueEntry {
            id: "entry-1".into(),
            repo_id: "Org/Model".into(),
            source: "huggingface".into(),
            save_dir: "models".into(),
            added_at: 1,
            status: "queued".into(),
            retries: 0,
            max_retries: 3,
            last_error: None,
            files: vec![file.clone()],
        };
        let mut save_dir_alias = entry.clone();
        save_dir_alias.save_dir = "Models".into();
        assert_eq!(
            download_file_identity(Path::new(r"C:\AppData"), &entry, &file).unwrap(),
            download_file_identity(Path::new(r"c:\appdata"), &save_dir_alias, &file).unwrap()
        );

        let mut remote_case_variant = entry.clone();
        remote_case_variant.files[0].path = "weights/Model.gguf".into();
        assert_eq!(
            download_file_identity(Path::new(r"C:\AppData"), &entry, &file).unwrap(),
            download_file_identity(
                Path::new(r"C:\AppData"),
                &remote_case_variant,
                &remote_case_variant.files[0]
            )
            .unwrap()
        );
    }

    #[test]
    fn same_basename_in_different_remote_directories_has_distinct_targets() {
        let file = |path: &str| MsFileEntry {
            name: "model.gguf".into(),
            path: path.into(),
            size: 100,
            file_type: "model".into(),
            downloaded: None,
            status: Some("queued".into()),
            error: None,
            task_id: None,
            run_id: None,
            version: None,
        };
        let entry = |id: &str, file: MsFileEntry| PersistedQueueEntry {
            id: id.into(),
            repo_id: "org/model".into(),
            source: "huggingface".into(),
            save_dir: "models".into(),
            added_at: 1,
            status: "queued".into(),
            retries: 0,
            max_retries: 3,
            last_error: None,
            files: vec![file],
        };
        let first = entry("a", file("a/model.gguf"));
        let second = entry("b", file("b/model.gguf"));

        assert_ne!(
            download_file_identity(Path::new("/app-data"), &first, &first.files[0]).unwrap(),
            download_file_identity(Path::new("/app-data"), &second, &second.files[0]).unwrap()
        );
        assert_ne!(
            remote_parent_dir(Path::new("/managed"), &first.files[0].path).unwrap(),
            remote_parent_dir(Path::new("/managed"), &second.files[0].path).unwrap()
        );
    }

    #[test]
    fn resume_all_only_refreshes_paused_files_in_mixed_entries() {
        let file = |name: &str, status: &str, version: u32| MsFileEntry {
            name: name.into(),
            path: name.into(),
            size: 100,
            file_type: "model".into(),
            downloaded: Some(100),
            status: Some(status.into()),
            error: None,
            task_id: Some(format!("task-{name}")),
            run_id: Some(format!("run-{name}")),
            version: Some(version),
        };
        let mut entry = PersistedQueueEntry {
            id: "mixed".into(),
            repo_id: "org/model".into(),
            source: "huggingface".into(),
            save_dir: "models".into(),
            added_at: 1,
            status: "paused".into(),
            retries: 0,
            max_retries: 3,
            last_error: None,
            files: vec![
                file("done.gguf", "completed", 4),
                file("paused.gguf", "paused", 7),
            ],
        };

        let identities = refresh_paused_entry_for_resume(&mut entry);

        assert_eq!(identities.len(), 1);
        assert_eq!(identities[0].task_id, "task-paused.gguf");
        assert_eq!(entry.files[0].status.as_deref(), Some("completed"));
        assert_eq!(entry.files[0].version, Some(4));
        assert_eq!(entry.files[1].status.as_deref(), Some("queued"));
        assert_eq!(entry.files[1].version, Some(8));
    }

    #[test]
    fn cancel_all_durably_removes_paused_and_queued_files() {
        let file = |name: &str, status: &str| MsFileEntry {
            name: name.into(),
            path: name.into(),
            size: 100,
            file_type: "model".into(),
            downloaded: None,
            status: Some(status.into()),
            error: None,
            task_id: Some(format!("task-{name}")),
            run_id: Some(format!("run-{name}")),
            version: Some(1),
        };
        let mut entries = vec![PersistedQueueEntry {
            id: "mixed".into(),
            repo_id: "org/model".into(),
            source: "huggingface".into(),
            save_dir: "models".into(),
            added_at: 1,
            status: "paused".into(),
            retries: 0,
            max_retries: 3,
            last_error: None,
            files: vec![
                file("paused.gguf", "paused"),
                file("queued.gguf", "queued"),
                file("done.gguf", "completed"),
                file("failed.gguf", "error"),
            ],
        }];

        retain_cancel_all_terminal_entries(&mut entries);

        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0]
                .files
                .iter()
                .map(|file| file.status.as_deref().unwrap())
                .collect::<Vec<_>>(),
            vec!["completed", "error"]
        );
        assert_eq!(entries[0].status, "error");
    }

    #[test]
    fn completed_download_ownership_is_persisted_separately_from_queue_state() {
        let dir =
            std::env::temp_dir().join(format!("lsm-download-ledger-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("download-artifacts-v1.json");
        let entry = PersistedQueueEntry {
            id: "batch-1".into(),
            repo_id: "org/model".into(),
            source: "huggingface".into(),
            save_dir: "models".into(),
            added_at: 1,
            status: "error".into(),
            retries: 0,
            max_retries: 3,
            last_error: Some("one file failed".into()),
            files: vec![
                MsFileEntry {
                    name: "complete.gguf".into(),
                    path: "complete.gguf".into(),
                    size: 100,
                    file_type: "model".into(),
                    task_id: Some("task-complete".into()),
                    run_id: Some("run-complete".into()),
                    downloaded: Some(100),
                    version: Some(1),
                    status: Some("completed".into()),
                    error: None,
                },
                MsFileEntry {
                    name: "failed.gguf".into(),
                    path: "failed.gguf".into(),
                    size: 100,
                    file_type: "model".into(),
                    task_id: Some("task-failed".into()),
                    run_id: Some("run-failed".into()),
                    downloaded: Some(25),
                    version: Some(1),
                    status: Some("error".into()),
                    error: Some("network".into()),
                },
            ],
        };
        let completed = completed_artifact_entry(&entry).unwrap().unwrap();
        assert_eq!(completed.files.len(), 1);
        assert_eq!(completed.files[0].task_id.as_deref(), Some("task-complete"));

        let ledger = DownloadArtifactLedger {
            schema_version: DOWNLOAD_ARTIFACT_LEDGER_SCHEMA_VERSION,
            entries: vec![completed],
        };
        save_download_artifact_ledger_at_path(&path, &ledger).unwrap();
        let restored = load_download_artifact_ledger_at_path(&path).unwrap();
        assert_eq!(restored.entries.len(), 1);
        assert_eq!(restored.entries[0].files.len(), 1);

        save_download_artifact_ledger_at_path(&path, &DownloadArtifactLedger::default()).unwrap();
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn failed_download_cleanup_prunes_only_empty_managed_descendants() {
        let dir = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("lsm-download-empty-dir-{}", uuid::Uuid::new_v4()));
        let nested = dir.join("org").join("model").join("weights");
        std::fs::create_dir_all(&nested).unwrap();
        let sibling = dir.join("keep.txt");
        std::fs::write(&sibling, b"keep").unwrap();

        prune_empty_managed_download_dirs(&dir, &nested);

        assert!(!nested.exists());
        assert!(dir.exists());
        assert_eq!(std::fs::read(&sibling).unwrap(), b"keep");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn deterministic_http_failures_are_not_retried() {
        assert!(!is_retryable_error(Some(400)));
        assert!(!is_retryable_error(Some(403)));
        assert!(!is_retryable_error(Some(404)));
        assert!(is_retryable_error(Some(429)));
        assert!(is_retryable_error(Some(500)));
        assert!(!is_retryable_error(None));
    }
}

// Batch control commands.

fn scheduled_run_ids(state: &AppState) -> HashSet<String> {
    let mut active_run_ids = state.active_downloads.lock().unwrap().clone();
    // A batch in retry backoff has no active network transfer.
    for entry in state.download_active_entries.lock().unwrap().values() {
        active_run_ids.extend(entry.files.iter().filter(|file| is_dispatchable(file))
            .filter_map(|file| file.run_id.clone()));
    }
    active_run_ids
}

pub async fn pause_all_downloads(state: tauri::State<'_, AppState>) -> Result<Vec<String>, String> {
    let _scheduler = state
        .download_scheduler_lock
        .lock()
        .map_err(|_| "download scheduler lock is poisoned".to_string())?;
    let active_run_ids = scheduled_run_ids(&state);
    {
        let mut cancel = state.cancel_flags.lock().unwrap();
        let mut pause = state.pause_flags.lock().unwrap();
        for run_id in &active_run_ids {
            if cancel.insert(run_id.clone(), true).is_none() {
                pause.insert(run_id.clone(), true);
            }
        }
    }

    state.download_slot_notify.notify_waiters();
    let mut affected = Vec::new();
    {
        let mut active_entries = state.download_active_entries.lock().unwrap();
        for entry in active_entries.values_mut() {
            for file in &mut entry.files {
                if is_dispatchable(file)
                    && file
                        .run_id
                        .as_ref()
                        .is_some_and(|run_id| active_run_ids.contains(run_id))
                {
                    file.status = Some("pausing".into());
                    if let Some(task_id) = &file.task_id {
                        affected.push(task_id.clone());
                    }
                }
            }
            entry.status = derive_entry_status(entry);
        }
    }
    persist_active_entries_snapshot(&state, true);

    {
        let mut queue = state.download_queue.lock().unwrap();
        for entry in queue.iter_mut() {
            entry.status = "paused".into();
            for file in &mut entry.files {
                if !is_terminal_download_file(file) {
                    file.status = Some("paused".into());
                    if let Some(task_id) = &file.task_id {
                        affected.push(task_id.clone());
                    }
                }
            }
        }
    }
    persist_manager_queue(&state)?;
    state
        .download_queue
        .lock()
        .unwrap()
        .retain(|entry| entry.status != "paused");
    affected.sort();
    affected.dedup();
    Ok(affected)
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct CancelledRun {
    task_id: String,
    run_id: Option<String>,
    version: u32,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct CancelAllResult {
    cancelled: Vec<CancelledRun>,
}

// Compute both sides of the same transition under the scheduler. The runtime
// copy wins over any older queued copy of a completed or failed sibling.
fn plan_cancel_all(
    previous: Vec<PersistedQueueEntry>,
    mut queued: Vec<PersistedQueueEntry>,
    active: &[PersistedQueueEntry],
) -> (Vec<PersistedQueueEntry>, CancelAllResult) {
    queued.extend_from_slice(active);
    let mut history = merge_download_snapshot(previous, queued);
    let mut cancelled = Vec::new();
    for entry in &history {
        for file in entry.files.iter().filter(|file| should_cancel(file)) {
            let Some(id) = file.task_id.as_ref().filter(|id| !id.is_empty()) else {
                // Never invent a task ID or match by filename for a legacy row.
                continue;
            };
            cancelled.push(CancelledRun {
                task_id: id.clone(),
                run_id: file.run_id.clone(),
                version: file.version.unwrap_or(0),
            });
        }
    }
    cancelled.sort_unstable();
    cancelled.dedup();
    retain_cancel_all_terminal_entries(&mut history);
    (history, CancelAllResult { cancelled })
}

fn detach_cancelled_batches(
    entries: &mut HashMap<String, PersistedQueueEntry>,
    transfers: &HashSet<String>,
    cancel: &mut HashMap<String, bool>,
    pause: &mut HashMap<String, bool>,
) {
    // A paused sibling or a batch in backoff has no live network transfer.
    // Invalidate even those runs before a waiting worker can acquire its slot.
    let runs = entries
        .values()
        .flat_map(|entry| &entry.files)
        .filter(|file| should_cancel(file))
        .filter_map(|file| file.run_id.as_ref());
    for run in transfers.iter().chain(runs) {
        pause.remove(run);
        cancel.insert(run.clone(), true);
    }
    entries.clear();
}

pub async fn cancel_all_downloads(
    _state: tauri::State<'_, AppState>,
    app: tauri::AppHandle,
) -> Result<CancelAllResult, String> {
    // Commit under the scheduler; do not occupy an async executor thread
    // during persistence, path verification, or filesystem cleanup.
    let worker = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = worker.state::<AppState>();
        cancel_all_blocking(&state, &worker)
    }).await.map_err(|error| format!("Download cancellation worker failed: {error}"))?
}

fn cancel_all_blocking(state: &AppState, app: &tauri::AppHandle) -> Result<CancelAllResult, String> {
    let scheduler = state
        .download_scheduler_lock
        .lock()
        .map_err(|_| "download scheduler lock is poisoned".to_string())?;
    let previous = load_download_state(state)?;
    let queued = state.download_queue.lock().unwrap().clone();
    let active_entries: Vec<_> = state
        .download_active_entries
        .lock()
        .unwrap()
        .values()
        .cloned()
        .collect();
    let active_run_ids = state.active_downloads.lock().unwrap().clone();
    let mut affected_entries = previous.clone();
    affected_entries.extend(active_entries.clone());
    affected_entries.extend(queued.clone());

    let (history, receipt) = plan_cancel_all(previous.clone(), queued, &active_entries);
    for entry in &active_entries {
        register_completed_download_artifacts(state, entry)?;
    }
    save_download_state(&history, state)?;
    // Clear the inflight file while excluding new snapshots. Older scheduled
    // snapshots cannot overwrite clear_inflight_state's generation.
    {
        let mut active = state.download_active_entries.lock().unwrap();
        if let Err(error) = clear_inflight_state(state) {
            save_download_state(&previous, state)
                .map_err(|rollback| format!("{error}; failed to restore queue: {rollback}"))?;
            return Err(error);
        }
        let mut cancel = state.cancel_flags.lock().unwrap();
        let mut pause = state.pause_flags.lock().unwrap();
        detach_cancelled_batches(&mut active, &active_run_ids, &mut cancel, &mut pause);
    }
    state.download_queue.lock().unwrap().clear();
    state.download_slot_notify.notify_waiters();

    let _reservation = cleanup::Reservation::new(&affected_entries, &active_run_ids);
    drop(scheduler);

    // Queue cancellation is already durable. Notify connected windows even
    // when removing partials takes a long time or subsequently fails.
    if !receipt.cancelled.is_empty() {
        let _ = app.emit("download-batch-cancelled", &receipt);
    }
    cleanup::remove_partials(state, &affected_entries, &active_run_ids)?;
    Ok(receipt)
}

// Concurrency control commands.

pub async fn set_download_concurrency(
    n: usize,
    state: tauri::State<'_, AppState>,
    app: tauri::AppHandle,
) -> Result<(), String> {
    if !(1..=8).contains(&n) {
        return Err("concurrency must be 1-8".into());
    }
    crate::commands::config::update_and_persist(&state, |global| {
        global.download_max_concurrent = n;
    })?;
    *state.download_max_concurrent.lock().unwrap() = n;
    state.download_slot_notify.notify_waiters();
    fill_download_queue_slots(app);
    Ok(())
}

pub async fn get_download_concurrency(state: tauri::State<'_, AppState>) -> Result<usize, String> {
    Ok(*state.download_max_concurrent.lock().unwrap())
}

// Reset download state for redownload.

pub async fn set_download_bandwidth_limit(
    bytes_per_sec: u64,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    const MAX_LIMIT_BYTES_PER_SEC: u64 = 10 * 1024 * 1024 * 1024;
    if bytes_per_sec > MAX_LIMIT_BYTES_PER_SEC {
        return Err("bandwidth limit must be 0-10 GiB/s".into());
    }
    crate::commands::config::update_and_persist(&state, |global| {
        global.download_bandwidth_limit_bytes_per_sec = bytes_per_sec;
    })?;
    *state.download_bandwidth_limit_bytes_per_sec.lock().unwrap() = bytes_per_sec;
    {
        let mut limiter = state.download_bandwidth_limiter.lock().unwrap();
        limiter.available_bytes = 0.0;
        limiter.last_refill = std::time::Instant::now();
    }
    Ok(())
}

pub async fn get_download_bandwidth_limit(
    state: tauri::State<'_, AppState>,
) -> Result<u64, String> {
    Ok(*state.download_bandwidth_limit_bytes_per_sec.lock().unwrap())
}

pub async fn set_download_low_priority_throttle(
    enabled: bool,
    app: tauri::AppHandle,
) -> Result<(), String> {
    let state = app.state::<AppState>();
    crate::commands::config::update_and_persist(&state, |global| {
        global.download_low_priority_throttle = enabled;
    })?;
    *state.download_low_priority_throttle.lock().unwrap() = enabled;
    {
        let mut limiter = state.download_bandwidth_limiter.lock().unwrap();
        limiter.available_bytes = 0.0;
        limiter.last_refill = std::time::Instant::now();
    }
    state.download_slot_notify.notify_waiters();
    if !enabled {
        fill_download_queue_slots(app);
    }
    Ok(())
}

pub async fn get_download_low_priority_throttle(
    state: tauri::State<'_, AppState>,
) -> Result<bool, String> {
    Ok(*state.download_low_priority_throttle.lock().unwrap())
}

pub async fn reset_download_for_redownload(
    task_id: String,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let mut entries = load_download_state(&state)?;
    entries.extend(state.download_queue.lock().unwrap().clone());
    entries.extend(
        state
            .download_active_entries
            .lock()
            .unwrap()
            .values()
            .cloned(),
    );
    let base_dir = state
        .config_dir
        .lock()
        .unwrap()
        .parent()
        .unwrap_or(Path::new("."))
        .to_path_buf();
    let (root, _, temp_path, metadata_path) =
        registered_download_paths_for_task(&entries, &base_dir, &task_id)?;
    let temp_path = verified_managed_cleanup_path(&root, &temp_path)?;
    let metadata_path = verified_managed_cleanup_path(&root, &metadata_path)?;
    for path in [&temp_path, &metadata_path] {
        match ownership::remove(&state, &task_id, &root, path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("Failed to remove {}: {error}", path.display())),
        }
    }
    Ok(())
}

// Download manager snapshot.

#[derive(serde::Serialize)]
pub struct DownloadManagerSnapshot {
    pub queue: Vec<PersistedQueueEntry>,
    pub active_count: usize,
    pub max_concurrent: usize,
    pub resume_policy: String,
    pub bandwidth_limit_bytes_per_sec: u64,
    pub low_priority_throttle: bool,
}

pub async fn get_download_manager_snapshot(
    state: tauri::State<'_, AppState>,
) -> Result<DownloadManagerSnapshot, String> {
    let (queue, active_count) = {
        let _scheduler = state
            .download_scheduler_lock
            .lock()
            .map_err(|_| "download scheduler lock is poisoned".to_string())?;
        let queue = merge_download_snapshot(
            load_download_state(&state)?,
            collect_manager_entries(&state),
        );
        (queue, state.download_active_batches.lock().unwrap().len())
    };
    let max_concurrent = *state.download_max_concurrent.lock().unwrap();
    let bandwidth_limit_bytes_per_sec =
        *state.download_bandwidth_limit_bytes_per_sec.lock().unwrap();
    let low_priority_throttle = *state.download_low_priority_throttle.lock().unwrap();
    let config_dir = state.config_dir.lock().unwrap().clone();
    let config = crate::commands::config::read_config_from_disk(&config_dir);
    let resume_policy = config.download_resume_policy;
    Ok(DownloadManagerSnapshot {
        queue,
        active_count,
        max_concurrent,
        resume_policy,
        bandwidth_limit_bytes_per_sec,
        low_priority_throttle,
    })
}

// IPC compatibility boundary: legacy command internals keep their existing error flow,
// while every registered command serializes a stable AppError object.
#[allow(dead_code, unused_imports, unused_mut)] // Tauri references adapters through generated macros.
pub mod ipc {
    use super::*;

    #[tauri::command]
    pub async fn browse_modelscope(repo_id: String) -> crate::error::AppResult<Vec<MsFileEntry>> {
        super::browse_modelscope(repo_id)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn download_modelscope_files(
        repo_id: String,
        files: Vec<MsFileEntry>,
        save_dir: String,
        app: tauri::AppHandle,
    ) -> crate::error::AppResult<()> {
        super::download_modelscope_files(repo_id, files, save_dir, app)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn cancel_file_download(
        task_id: String,
        run_id: Option<String>,
        state: tauri::State<'_, AppState>,
    ) -> crate::error::AppResult<()> {
        super::cancel_file_download(task_id, run_id, state)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn pause_file_download(
        task_id: String,
        run_id: Option<String>,
        state: tauri::State<'_, AppState>,
    ) -> crate::error::AppResult<()> {
        super::pause_file_download(task_id, run_id, state)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn cancel_and_cleanup_download(
        task_id: String,
        file_name: String,
        run_id: Option<String>,
        version: Option<u32>,
        state: tauri::State<'_, AppState>,
        app: tauri::AppHandle,
    ) -> crate::error::AppResult<()> {
        super::cancel_and_cleanup_download(task_id, file_name, run_id, version, state, app)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn browse_huggingface(repo_id: String) -> crate::error::AppResult<Vec<MsFileEntry>> {
        super::browse_huggingface(repo_id)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn download_huggingface_files(
        repo_id: String,
        files: Vec<MsFileEntry>,
        save_dir: String,
        app: tauri::AppHandle,
    ) -> crate::error::AppResult<()> {
        super::download_huggingface_files(repo_id, files, save_dir, app)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn check_local_file(path: String) -> crate::error::AppResult<Option<u64>> {
        super::check_local_file(path)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn check_local_files(
        paths: Vec<String>,
    ) -> crate::error::AppResult<Vec<Option<u64>>> {
        super::check_local_files(paths)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn persist_download_queue(
        queue: Vec<PersistedQueueEntry>,
        state: tauri::State<'_, AppState>,
    ) -> crate::error::AppResult<()> {
        super::persist_download_queue(queue, state)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn restore_download_queue(
        state: tauri::State<'_, AppState>,
        app: tauri::AppHandle,
    ) -> crate::error::AppResult<Vec<PersistedQueueEntry>> {
        super::restore_download_queue(state, app)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn enqueue_download_queue(
        mut entry: PersistedQueueEntry,
        state: tauri::State<'_, AppState>,
        app: tauri::AppHandle,
    ) -> crate::error::AppResult<()> {
        super::enqueue_download_queue(entry, state, app)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn remove_download_queue_entry(
        id: String,
        expected: Vec<ResumeDownloadTaskResult>,
        state: tauri::State<'_, AppState>,
    ) -> crate::error::AppResult<Vec<ResumeDownloadTaskResult>> {
        super::remove_download_queue_entry(id, expected, state)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn clear_download_tasks_by_status(
        statuses: Vec<String>,
        cleanup_artifacts: Option<bool>,
        state: tauri::State<'_, AppState>,
    ) -> crate::error::AppResult<()> {
        super::clear_download_tasks_by_status(statuses, cleanup_artifacts, state)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn process_download_queue(app: tauri::AppHandle) -> crate::error::AppResult<()> {
        super::process_download_queue(app)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn get_download_resume_policy(
        state: tauri::State<'_, AppState>,
    ) -> crate::error::AppResult<String> {
        super::get_download_resume_policy(state)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn set_download_resume_policy(
        policy: String,
        state: tauri::State<'_, AppState>,
    ) -> crate::error::AppResult<()> {
        super::set_download_resume_policy(policy, state)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn resume_download_task(
        task_id: String,
        app: tauri::AppHandle,
    ) -> crate::error::AppResult<ResumeDownloadTaskResult> {
        super::resume_download_task(task_id, app)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn resume_all_downloads(
        app: tauri::AppHandle,
    ) -> crate::error::AppResult<Vec<ResumeDownloadTaskResult>> {
        super::resume_all_downloads(app)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn pause_all_downloads(
        state: tauri::State<'_, AppState>,
    ) -> crate::error::AppResult<Vec<String>> {
        super::pause_all_downloads(state)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn cancel_all_downloads(
        state: tauri::State<'_, AppState>,
        app: tauri::AppHandle,
    ) -> crate::error::AppResult<CancelAllResult> {
        super::cancel_all_downloads(state, app)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn set_download_concurrency(
        n: usize,
        state: tauri::State<'_, AppState>,
        app: tauri::AppHandle,
    ) -> crate::error::AppResult<()> {
        super::set_download_concurrency(n, state, app)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn get_download_concurrency(
        state: tauri::State<'_, AppState>,
    ) -> crate::error::AppResult<usize> {
        super::get_download_concurrency(state)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn set_download_bandwidth_limit(
        bytes_per_sec: u64,
        state: tauri::State<'_, AppState>,
    ) -> crate::error::AppResult<()> {
        super::set_download_bandwidth_limit(bytes_per_sec, state)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn get_download_bandwidth_limit(
        state: tauri::State<'_, AppState>,
    ) -> crate::error::AppResult<u64> {
        super::get_download_bandwidth_limit(state)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn set_download_low_priority_throttle(
        enabled: bool,
        app: tauri::AppHandle,
    ) -> crate::error::AppResult<()> {
        super::set_download_low_priority_throttle(enabled, app)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn get_download_low_priority_throttle(
        state: tauri::State<'_, AppState>,
    ) -> crate::error::AppResult<bool> {
        super::get_download_low_priority_throttle(state)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn reset_download_for_redownload(
        task_id: String,
        state: tauri::State<'_, AppState>,
    ) -> crate::error::AppResult<()> {
        super::reset_download_for_redownload(task_id, state)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn get_download_manager_snapshot(
        state: tauri::State<'_, AppState>,
    ) -> crate::error::AppResult<DownloadManagerSnapshot> {
        super::get_download_manager_snapshot(state)
            .await
            .map_err(crate::error::AppError::from)
    }

    #[tauri::command]
    pub async fn delete_managed_local_file(
        task_id: String,
        expected_path: Option<String>,
        state: tauri::State<'_, AppState>,
    ) -> crate::error::AppResult<()> {
        super::delete_managed_local_file(task_id, expected_path, state)
            .await
            .map_err(crate::error::AppError::from)
    }
}
