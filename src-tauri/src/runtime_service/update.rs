//! Pause desktop mutations while the installer replaces the desktop. A live
//! host keeps the runtime lock, the engine children and the HTTP listener.
use super::{protocol::RuntimeCommand, protocol::RuntimeReply, transport};
use std::fs::File;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::sync::{RwLock, RwLockReadGuard};

pub(super) enum UpdateLease {
    Drained { _lock: File },
    Live { service_pid: u32 },
}
static UPDATE_LEASE: RwLock<Option<UpdateLease>> = RwLock::const_new(None);
const UPDATE_PENDING: &str = "runtime is paused for application update";

pub(super) async fn request_permit() -> Result<RwLockReadGuard<'static, Option<UpdateLease>>, String>
{
    let permit = UPDATE_LEASE.read().await;
    if permit.is_some() {
        return Err(UPDATE_PENDING.into());
    }
    Ok(permit)
}

pub(super) fn is_update_pause(error: &str) -> bool {
    error == UPDATE_PENDING
}

#[derive(Debug, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UpdatePreparation {
    Ready,
    RequiresRestart,
}

async fn prepare_existing_host(
    target_contract: Option<&str>,
    confirmed: bool,
) -> Result<Option<UpdateLease>, String> {
    let token = super::load_control_token()?;
    let status = super::runtime_status_unchecked().await?;
    let busy = super::has_live_work(&status) || status.proxy.running;
    let capable = status
        .capabilities
        .iter()
        .any(|c| c == super::live_upgrade::CAPABILITY);
    let compatible = capable
        && super::has_required_runtime_capabilities(&status)
        && target_contract == Some(super::compatibility::installer_epoch().as_str());
    let drained = if capable && !(compatible && busy) && !(confirmed && busy) {
        match super::call_with_token(token.clone(), RuntimeCommand::RetireIfIdle).await? {
            RuntimeReply::Ack => true,
            RuntimeReply::Status(_) => false, // work arrived after the snapshot
            _ => return Err("unexpected idle retirement response".into()),
        }
    } else {
        false
    };
    if !drained && compatible {
        return match super::call_with_token(token, RuntimeCommand::PrepareLiveUpgrade).await? {
            RuntimeReply::Ack => Ok(Some(UpdateLease::Live {
                service_pid: status.service_pid,
            })),
            _ => Err("unexpected live upgrade handoff response".into()),
        };
    }
    if !drained {
        if !confirmed && (busy || capable) {
            return Ok(None);
        }
        let reply = tokio::time::timeout(
            Duration::from_secs(60),
            super::call_with_token(
                token,
                RuntimeCommand::Shutdown {
                    stop_instances: false,
                },
            ),
        )
        .await
        .map_err(|_| "timed out stopping runtime before update".to_string())??;
        if !matches!(reply, RuntimeReply::Ack) {
            return Err("runtime returned an unexpected shutdown response".into());
        }
    }
    let lock = transport::wait_for_runtime_lock(Duration::from_secs(10)).await?;
    Ok(Some(UpdateLease::Drained { _lock: lock }))
}

#[tauri::command]
pub async fn prepare_app_update(
    target_contract: Option<String>,
    allow_restart: Option<bool>,
) -> crate::error::AppResult<UpdatePreparation> {
    let mut lease = tokio::time::timeout(Duration::from_secs(30), UPDATE_LEASE.write())
        .await
        .map_err(|_| {
            crate::error::AppError::new(
                "TIMEOUT",
                "timed out waiting for runtime operations before update",
                true,
            )
        })?;
    if lease.is_some() {
        return Ok(UpdatePreparation::Ready);
    }
    *lease = match transport::acquire_runtime_lock()? {
        Some(lock) => Some(UpdateLease::Drained { _lock: lock }),
        None => {
            prepare_existing_host(target_contract.as_deref(), allow_restart.unwrap_or(false))
                .await?
        }
    };
    if lease.is_none() {
        return Ok(UpdatePreparation::RequiresRestart);
    }
    super::RUNTIME_READY.store(false, Ordering::Release);
    Ok(UpdatePreparation::Ready)
}

#[tauri::command]
pub async fn resume_app_after_update() -> crate::error::AppResult<()> {
    let mut lease = UPDATE_LEASE.write().await;
    let resumed = async {
        if let Some(UpdateLease::Live { service_pid }) = lease.as_ref() {
            let status = super::runtime_status_unchecked().await?;
            if status.service_pid == *service_pid {
                super::call_unchecked(RuntimeCommand::CancelLiveUpgrade).await?;
            }
        }
        Ok::<(), String>(())
    }
    .await;
    lease.take();
    super::mark_config_sync_pending();
    Ok(resumed?)
}

#[cfg(test)]
#[path = "update_tests.rs"]
mod tests;
