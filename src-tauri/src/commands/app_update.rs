use crate::error::{AppError, AppResult};
use serde::Serialize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::{ipc::Channel, Manager, Resource, ResourceId, Url, Webview};
use tauri_plugin_updater::Update;
use tokio::time::Instant;

const SAMPLE_WINDOW: Duration = Duration::from_secs(10);
const MIN_BYTES_PER_SECOND: u64 = 128 * 1024;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(15 * 60);

fn github_asset(primary: &Url, version: &str) -> Option<Url> {
    let path = primary
        .as_str()
        .strip_prefix("https://updates.cnzone.net/releases/")?;
    let (tag, file) = path.split_once('/')?;
    if tag.strip_prefix('v') != Some(version)
        || !file.starts_with("LlamaServerManager_")
        || !file
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
    {
        return None;
    }
    format!("https://github.com/jerrydong1988/llama-server-manager/releases/download/{tag}/{file}")
        .parse()
        .ok()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Source {
    Primary,
    Github,
}

#[derive(Clone, Copy, Serialize)]
pub struct DownloadProgress {
    source: Source,
    downloaded: u64,
    total: Option<u64>,
}

async fn download_from(
    update: &Update,
    source: Source,
    minimum_rate: u64,
    window: Duration,
    progress: &impl Fn(DownloadProgress),
) -> Result<Vec<u8>, String> {
    let received = AtomicU64::new(0);
    progress(DownloadProgress {
        source,
        downloaded: 0,
        total: None,
    });
    let download = update.download(
        |chunk, total| {
            let downloaded = received.fetch_add(chunk as u64, Ordering::Relaxed) + chunk as u64;
            progress(DownloadProgress {
                source,
                downloaded,
                total,
            });
        },
        || {},
    );
    tokio::pin!(download);
    let mut sampled_at = Instant::now();
    let mut sampled_bytes = 0;
    let mut consecutive_slow = 0;
    loop {
        tokio::select! {
            biased;
            result = &mut download => return result.map_err(|err| err.to_string()),
            _ = tokio::time::sleep_until(sampled_at + window) => {
                let now = Instant::now();
                let bytes = received.load(Ordering::Relaxed);
                let delta = bytes - sampled_bytes;
                let elapsed = (now - sampled_at).as_secs_f64();
                let slow = delta == 0 || (delta as f64) < minimum_rate as f64 * elapsed;
                consecutive_slow = if slow { consecutive_slow + 1 } else { 0 };
                if consecutive_slow == 2 {
                    return Err("Download stalled or remained below the minimum speed".into());
                }
                sampled_at = now;
                sampled_bytes = bytes;
            }
        }
    }
}

async fn download_verified(
    mut update: Update,
    mirror: Option<Url>,
    window: Duration,
    progress: impl Fn(DownloadProgress),
) -> Result<Vec<u8>, String> {
    update.timeout = Some(DOWNLOAD_TIMEOUT);
    let minimum_rate = if mirror.is_some() {
        MIN_BYTES_PER_SECOND
    } else {
        0
    };
    let primary_error =
        match download_from(&update, Source::Primary, minimum_rate, window, &progress).await {
            Ok(bytes) => return Ok(bytes),
            Err(error) => error,
        };
    // The primary download future and its partial buffer have been dropped.
    // Change only the URL on the same checked release, retaining its signature and key.
    update.download_url = mirror.ok_or_else(|| primary_error.clone())?;
    download_from(&update, Source::Github, 0, window, &progress)
        .await
        .map_err(|err| format!("Default — {primary_error}\nGitHub — {err}"))
}

struct VerifiedUpdate {
    release: Arc<Update>,
    bytes: Vec<u8>,
}

impl Resource for VerifiedUpdate {}

#[tauri::command]
pub async fn download_app_update(
    webview: Webview,
    rid: ResourceId,
    on_progress: Channel<DownloadProgress>,
) -> AppResult<ResourceId> {
    let release = webview
        .resources_table()
        .get::<Update>(rid)
        .map_err(|err| AppError::new("NOT_FOUND", err.to_string(), false))?;
    let mirror = github_asset(&release.download_url, &release.version);
    let bytes = download_verified((*release).clone(), mirror, SAMPLE_WINDOW, |event| {
        let _ = on_progress.send(event);
    })
    .await?;
    Ok(webview
        .resources_table()
        .add(VerifiedUpdate { release, bytes }))
}

#[tauri::command]
pub async fn install_downloaded_app_update(webview: Webview, rid: ResourceId) -> AppResult<()> {
    let payload = webview
        .resources_table()
        .get::<VerifiedUpdate>(rid)
        .map_err(|err| AppError::new("NOT_FOUND", err.to_string(), false))?;
    payload
        .release
        .install(&payload.bytes)
        .map_err(|err| err.to_string())?;
    let _ = webview.resources_table().close(rid);
    Ok(())
}

#[cfg(test)]
#[path = "app_update_tests.rs"]
mod tests;
