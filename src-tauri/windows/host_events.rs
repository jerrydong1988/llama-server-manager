//! Installer hints only delay the missing-GUI watchdog. All control commands,
//! including attachment, still use the authenticated runtime transport.
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::{
    ffi::{c_void, OsStr},
    io,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::Path,
};

const QUERY_PROCESS: u32 = 0x1000;
const SYNCHRONIZE: u32 = 0x0010_0000;
const MODIFY_EVENT: u32 = 2;
const FILE_NOT_FOUND: i32 = 2;

pub const PREPARE: &str = "prepare";
pub const COMMIT: &str = "commit";
pub const CANCEL: &str = "cancel";

#[link(name = "kernel32")]
extern "system" {
    fn CreateEventW(sa: *const c_void, manual: i32, initial: i32, name: *const u16) -> *mut c_void;
    fn OpenEventW(access: u32, inherit: i32, name: *const u16) -> *mut c_void;
    fn SetEvent(event: *mut c_void) -> i32;
    fn WaitForSingleObject(handle: *mut c_void, millis: u32) -> u32;
    fn K32EnumProcesses(buffer: *mut u32, size: u32, written: *mut u32) -> i32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
    fn QueryFullProcessImageNameW(
        process: *mut c_void,
        flags: u32,
        name: *mut u16,
        size: *mut u32,
    ) -> i32;
}

pub fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(Some(0)).collect()
}

fn event_name(pid: u32, action: &str) -> Vec<u16> {
    wide(format!(
        r"Global\LlamaServerManager.LiveUpgrade.v1.{pid}.{action}"
    ))
}

fn owned(handle: *mut c_void) -> io::Result<OwnedHandle> {
    if handle.is_null() {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }
}

pub fn create(action: &str) -> io::Result<OwnedHandle> {
    let n = event_name(std::process::id(), action);
    owned(unsafe { CreateEventW(std::ptr::null(), 0, 0, n.as_ptr()) })
}

pub fn take(event: &OwnedHandle) -> bool {
    unsafe { WaitForSingleObject(event.as_raw_handle(), 0) == 0 }
}

pub fn notify(install: &Path, action: &str) -> io::Result<()> {
    let mut ids = vec![0u32; 1024];
    loop {
        let mut used = 0;
        let capacity = (ids.len() * 4) as u32;
        if unsafe { K32EnumProcesses(ids.as_mut_ptr(), capacity, &mut used) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if used < capacity {
            ids.truncate(used as usize / 4);
            break;
        }
        ids.resize(ids.len() * 2, 0);
    }
    let mut buffer = vec![0u16; 32768];
    let mut recipients = Vec::new();
    for pid in ids {
        let Ok(process) = owned(unsafe { OpenProcess(QUERY_PROCESS, 0, pid) }) else {
            continue;
        };
        let mut size = buffer.len() as u32;
        if unsafe {
            QueryFullProcessImageNameW(process.as_raw_handle(), 0, buffer.as_mut_ptr(), &mut size)
        } == 0
        {
            continue;
        }
        let image =
            std::path::PathBuf::from(std::ffi::OsString::from_wide(&buffer[..size as usize]));
        if !super::host_files::belongs_to(install, &image) {
            continue;
        }
        // Console helpers have the same executable path but do not own a runtime.
        let marker = event_name(pid, "host");
        let _host = match owned(unsafe { OpenEventW(SYNCHRONIZE, 0, marker.as_ptr()) }) {
            Ok(handle) => handle,
            Err(error) if error.raw_os_error() == Some(FILE_NOT_FOUND) => continue,
            Err(error) => return Err(error),
        };
        if action == PREPARE {
            let contract = event_name(pid, &super::compatibility::installer_epoch());
            if let Err(error) = owned(unsafe { OpenEventW(SYNCHRONIZE, 0, contract.as_ptr()) }) {
                if error.raw_os_error() != Some(FILE_NOT_FOUND) {
                    return Err(error);
                }
                return Err(io::Error::new(io::ErrorKind::Unsupported,
                    "The running model host is incompatible. Cancel to postpone this update, or finish requests, stop workloads and exit the previous manager before retrying."));
            }
        }
        let name = event_name(pid, action);
        match owned(unsafe { OpenEventW(MODIFY_EVENT, 0, name.as_ptr()) }) {
            Ok(event) => recipients.push(event),
            Err(error) if error.raw_os_error() == Some(FILE_NOT_FOUND) => continue,
            Err(error) => return Err(error),
        }
    }
    // Check every identified host before arming any of them.
    for event in recipients {
        if unsafe { SetEvent(event.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}
