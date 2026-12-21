//! Keep the supervisor (and therefore its engine pipes and HTTP response
//! bodies) alive while a compatible desktop is being replaced.
#[cfg(not(test))]
use std::time::Instant;
use std::{sync::Mutex, time::Duration};
#[cfg(test)]
use tokio::time::Instant;

pub(super) use super::compatibility::LIVE_UPGRADE_CAPABILITY as CAPABILITY;
pub(super) const RETIRING: &str = "idle runtime is being replaced";
use super::supervisor::{gui_owner_is_alive, GuiOwner};

struct Hold {
    owner: Option<GuiOwner>,
    started: Instant,
    committed: bool,
}

#[derive(Default)]
pub(super) struct LiveUpgrade {
    hold: Mutex<Option<Hold>>,
    supported: bool,
    #[cfg(windows)]
    signals: Option<WindowsSignals>,
}

#[cfg(windows)]
struct WindowsSignals {
    _image: std::fs::File,
    _marker: std::os::windows::io::OwnedHandle,
    _contract: std::os::windows::io::OwnedHandle,
    prepare: std::os::windows::io::OwnedHandle,
    commit: std::os::windows::io::OwnedHandle,
    cancel: std::os::windows::io::OwnedHandle,
}

impl LiveUpgrade {
    pub(super) fn new() -> Result<Self, String> {
        #[cfg(windows)]
        {
            use super::{host_events as events, host_files};
            use std::os::windows::fs::OpenOptionsExt;
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let install = exe.ancestors().nth(3);
            if !install.is_some_and(|root| host_files::belongs_to(root, &exe)) {
                return Ok(Self::default());
            }
            let signals = (|| -> std::io::Result<WindowsSignals> {
                Ok(WindowsSignals {
                    _image: std::fs::OpenOptions::new()
                        .read(true)
                        .share_mode(1)
                        .open(&exe)?,
                    prepare: events::create(events::PREPARE)?,
                    commit: events::create(events::COMMIT)?,
                    cancel: events::create(events::CANCEL)?,
                    _contract: events::create(&super::compatibility::installer_epoch())?,
                    _marker: events::create("host")?,
                })
            })()
            .map_err(|e| format!("cannot protect installed runtime host: {e}"))?;
            Ok(Self {
                signals: Some(signals),
                supported: true,
                ..Self::default()
            })
        }
        #[cfg(not(windows))]
        {
            Ok(Self {
                supported: true,
                ..Self::default()
            })
        }
    }

    pub(super) fn supported(&self) -> bool {
        self.supported
    }
    pub(super) fn pending(&self) -> bool {
        self.hold.lock().unwrap().is_some()
    }

    pub(super) fn prepare(&self, owner: Option<&GuiOwner>) -> Result<(), String> {
        if !self.supported {
            return Err("runtime is not installed for live updates".into());
        }
        let mut guard = self.hold.lock().unwrap();
        if let Some(h) = guard.as_mut() {
            h.started = Instant::now();
        } else {
            *guard = Some(Hold {
                owner: owner.cloned(),
                started: Instant::now(),
                committed: false,
            });
        }
        Ok(())
    }

    pub(super) fn cancel(&self) {
        let mut hold = self.hold.lock().unwrap();
        if hold.as_ref().is_some_and(|h| !h.committed) {
            hold.take();
        }
    }
    pub(super) fn poll_installer(&self, _owner: Option<&GuiOwner>) {
        #[cfg(windows)]
        if let Some(s) = &self.signals {
            use super::host_events::take;
            if take(&s.prepare) {
                let _ = self.prepare(_owner);
            }
            if take(&s.cancel) {
                // Windows Installer can roll back after Restart Manager has
                // already closed the old GUI. Leave live work attachable in
                // that case; clearing the hold would let the watchdog kill it.
                let old_gui_alive = self
                    .hold
                    .lock()
                    .unwrap()
                    .as_ref()
                    .and_then(|h| h.owner.as_ref())
                    .is_some_and(gui_owner_is_alive);
                if old_gui_alive {
                    self.cancel();
                }
            }
            if take(&s.commit) {
                if let Some(h) = self.hold.lock().unwrap().as_mut() {
                    h.committed = true;
                }
            }
        }
    }

    pub(super) fn attach(&self, owner: &GuiOwner) {
        let mut hold = self.hold.lock().unwrap();
        if hold.as_ref().is_some_and(|h| {
            if h.owner.as_ref() == Some(owner) {
                // Abandoned preparation with the original desktop still alive.
                !h.committed
                    && h.started.elapsed() >= Duration::from_secs(15 * 60)
                    && !installation_in_progress()
            } else {
                h.committed || !h.owner.as_ref().is_some_and(gui_owner_is_alive)
            }
        }) {
            hold.take();
        }
    }

    pub(super) fn keeping_work(&self, busy: bool, streaming: bool) -> bool {
        let mut hold = self.hold.lock().unwrap();
        // Called only after the authenticated GUI owner is gone. A user can
        // leave the MSI finish screen open, or relaunch long after rollback.
        if !busy && !streaming {
            hold.take();
        }
        hold.is_some()
    }
}

#[cfg(windows)]
fn installation_in_progress() -> bool {
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenMutexW(access: u32, inherit: i32, name: *const u16) -> *mut std::ffi::c_void;
    }
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    let name = super::host_events::wide(r"Global\_MSIExecute");
    let h = unsafe { OpenMutexW(0x00100000, 0, name.as_ptr()) };
    if h.is_null() {
        return std::io::Error::last_os_error().raw_os_error() == Some(5);
    }
    drop(unsafe { OwnedHandle::from_raw_handle(h) });
    true
}
#[cfg(not(windows))]
fn installation_in_progress() -> bool {
    false
}

#[cfg(windows)]
pub(super) fn launch_image(desktop: &std::path::Path) -> Result<std::path::PathBuf, String> {
    let root = desktop.parent().ok_or("desktop executable has no parent")?;
    if !root.join(super::host_files::DIRECTORY).exists() {
        return Ok(desktop.to_owned());
    }
    for (_, candidate) in super::host_files::slots(root).map_err(|e| e.to_string())? {
        if super::host_files::same_bytes(desktop, &candidate).map_err(|e| e.to_string())? {
            return Ok(candidate);
        }
    }
    Err("installed runtime host does not match this desktop; repair the installation".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn owner(pid: u32, start_time: u64) -> GuiOwner {
        GuiOwner {
            pid,
            start_time,
            executable_path: "test-desktop".into(),
        }
    }
    #[test]
    fn only_a_new_owner_completes_an_active_handoff() {
        let lease = LiveUpgrade {
            supported: true,
            ..Default::default()
        };
        lease.prepare(Some(&owner(17, 100))).unwrap();
        lease.attach(&owner(17, 100));
        assert!(lease.keeping_work(true, false));
        lease.attach(&owner(17, 101));
        assert!(!lease.pending());
        lease.prepare(Some(&owner(18, 100))).unwrap();
        lease.cancel();
        assert!(!lease.pending());
    }
    #[tokio::test(start_paused = true)]
    async fn expired_preparation_never_cuts_a_stream_and_committed_work_can_wait_for_the_gui() {
        let lease = LiveUpgrade {
            supported: true,
            ..Default::default()
        };
        lease.prepare(None).unwrap();
        // Backdating an Instant by two hours can underflow on a freshly booted PC.
        tokio::time::advance(Duration::from_secs(7200)).await;
        assert!(
            lease
                .hold
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .started
                .elapsed()
                >= Duration::from_secs(7200)
        );
        assert!(lease.keeping_work(true, true));
        lease.hold.lock().unwrap().as_mut().unwrap().committed = true;
        lease.cancel(); // a later installer rollback does not revoke the prior handoff
        assert!(lease.keeping_work(true, false));
        assert!(!lease.keeping_work(false, false));
    }
}
