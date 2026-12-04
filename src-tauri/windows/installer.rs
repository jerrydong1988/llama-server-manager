//! Read-only slot selection and a watchdog notification. MSI performs its file
//! writes and rollback with standard actions. Neither entry point launches an
//! executable supplied by the installation directory.
#![allow(dead_code)]
#[path = "../src/runtime_service/compatibility.rs"]
mod compatibility;
mod host_events;
mod host_files;
use std::{
    io,
    path::{Path, PathBuf},
};

fn prepare(root: &Path) -> io::Result<u32> {
    if !root.is_absolute() || root.parent().is_none() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let slot = host_files::select_slot(root, &root.join("llama-server-manager.exe"))?;
    host_events::notify(root, host_events::PREPARE)?;
    Ok(slot)
}

#[cfg(not(msi_dll))]
fn main() {
    let mut args = std::env::args_os().skip(1);
    let Some(action) = args.next() else {
        std::process::exit(2)
    };
    if action == "contract" {
        println!("{}", compatibility::installer_epoch());
        return;
    }
    let Some(root) = args.next() else {
        std::process::exit(2)
    };
    let root = PathBuf::from(root);
    let result = match action.to_str() {
        Some("prepare") => prepare(&root).map(|slot| print!("slot-{slot}")),
        Some("commit") => host_events::notify(&root, host_events::COMMIT),
        Some("cancel") => host_events::notify(&root, host_events::CANCEL),
        Some("slots") => host_files::slots(&root).map(|slots| {
            print!(
                "{}",
                slots
                    .iter()
                    .map(|(i, _)| format!("slot-{i}"))
                    .collect::<Vec<_>>()
                    .join("|")
            )
        }),
        _ => Err(io::ErrorKind::InvalidInput.into()),
    };
    if let Err(error) = result {
        eprintln!("Runtime installation handoff: {error}");
        std::process::exit(1);
    }
}

#[cfg(msi_dll)]
mod msi {
    use super::*;
    use host_events::wide;
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    type Handle = u32;
    const FAILURE: u32 = 1603;
    #[link(name = "msi")]
    extern "system" {
        fn MsiGetPropertyW(h: Handle, id: *const u16, value: *mut u16, len: *mut u32) -> u32;
        fn MsiGetTargetPathW(h: Handle, id: *const u16, value: *mut u16, len: *mut u32) -> u32;
        fn MsiSetTargetPathW(h: Handle, id: *const u16, value: *const u16) -> u32;
        fn MsiSetPropertyW(h: Handle, id: *const u16, value: *const u16) -> u32;
        fn MsiGetActiveDatabase(h: Handle) -> Handle;
        fn MsiDatabaseOpenViewW(h: Handle, sql: *const u16, view: *mut Handle) -> u32;
        fn MsiViewExecute(h: Handle, record: Handle) -> u32;
        fn MsiCreateRecord(n: u32) -> Handle;
        fn MsiRecordSetStringW(h: Handle, n: u32, value: *const u16) -> u32;
        fn MsiRecordSetInteger(h: Handle, n: u32, value: i32) -> u32;
        fn MsiProcessMessage(h: Handle, kind: u32, record: Handle) -> i32;
        fn MsiCloseHandle(h: Handle) -> u32;
    }
    struct Owned(Handle);
    impl Drop for Owned {
        fn drop(&mut self) {
            unsafe {
                MsiCloseHandle(self.0);
            }
        }
    }
    fn check(code: u32) -> io::Result<()> {
        if code == 0 {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(code as i32))
        }
    }
    fn location(h: Handle, rollback: bool) -> io::Result<PathBuf> {
        let mut buf = vec![0; 32768];
        let mut n = buf.len() as u32;
        let code = unsafe {
            if rollback {
                MsiGetPropertyW(
                    h,
                    wide("CustomActionData").as_ptr(),
                    buf.as_mut_ptr(),
                    &mut n,
                )
            } else {
                MsiGetTargetPathW(h, wide("INSTALLDIR").as_ptr(), buf.as_mut_ptr(), &mut n)
            }
        };
        check(code)?;
        let root = PathBuf::from(OsString::from_wide(&buf[..n as usize]));
        if !root.is_absolute() || root.parent().is_none() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(root)
    }
    fn action(h: Handle, op: impl FnOnce() -> io::Result<()>) -> u32 {
        match op() {
            Ok(()) => 0,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => 1602,
            Err(e) => {
                let r = Owned(unsafe { MsiCreateRecord(0) });
                unsafe {
                    MsiRecordSetStringW(
                        r.0,
                        0,
                        wide(format!("Model runtime upgrade could not be prepared: {e}")).as_ptr(),
                    );
                    MsiProcessMessage(h, 0x0100_0000, r.0);
                }
                FAILURE
            }
        }
    }
    fn target(h: Handle, p: &Path) -> io::Result<()> {
        let value = wide(p.as_os_str());
        check(unsafe { MsiSetTargetPathW(h, wide("LsmRuntimeSlot").as_ptr(), value.as_ptr()) })
    }
    #[no_mangle]
    pub extern "system" fn PrepareLiveRuntime(h: Handle) -> u32 {
        action(h, || {
            let root = location(h, false)?;
            let n = loop {
                match prepare(&root) {
                    Ok(n) => break n,
                    Err(e) if e.kind() == io::ErrorKind::Unsupported => {
                        let record = Owned(unsafe { MsiCreateRecord(0) });
                        check(unsafe {
                            MsiRecordSetStringW(record.0, 0, wide(e.to_string()).as_ptr())
                        })?;
                        // INSTALLMESSAGE_USER | MB_RETRYCANCEL | MB_ICONWARNING.
                        // Silent installation fails closed; no process is stopped.
                        let answer = unsafe { MsiProcessMessage(h, 0x0300_0035, record.0) };
                        if answer == 2 { return Err(io::ErrorKind::Interrupted.into()); }
                        if answer != 4 {
                            return Err(e);
                        }
                    }
                    Err(e) => return Err(e),
                }
            };
            target(
                h,
                &root.join(host_files::DIRECTORY).join(format!("slot-{n}")),
            )
        })
    }
    #[no_mangle]
    pub extern "system" fn CommitLiveRuntime(h: Handle) -> u32 {
        action(h, || {
            host_events::notify(&location(h, false)?, host_events::COMMIT)
        })
    }
    #[no_mangle]
    pub extern "system" fn CancelLiveRuntime(h: Handle) -> u32 {
        action(h, || {
            host_events::notify(&location(h, true)?, host_events::CANCEL)
        })
    }
    #[no_mangle]
    pub extern "system" fn RetainLiveRuntime(h: Handle) -> u32 {
        action(h, || {
            // RemoveDuplicateFiles in the outgoing product must never claim an old
            // slot. Only the full uninstaller schedules removal of known slot files.
            target(
                h,
                &location(h, false)?
                    .join(host_files::DIRECTORY)
                    .join("uninstall"),
            )
        })
    }
    #[no_mangle]
    pub extern "system" fn UninstallRuntimeSlots(h: Handle) -> u32 {
        action(h, || {
            let root = location(h, false)?;
            let db = Owned(unsafe { MsiGetActiveDatabase(h) });
            let mut view = 0;
            let sql = wide(concat!(
                "INSERT INTO `RemoveFile` ",
                "(`FileKey`, `Component_`, `FileName`, `DirProperty`, `InstallMode`) ",
                "VALUES (?, ?, ?, ?, ?) TEMPORARY"
            ));
            check(unsafe { MsiDatabaseOpenViewW(db.0, sql.as_ptr(), &mut view) })?;
            let view = Owned(view);
            for (n, image) in host_files::slots(&root)? {
                let property = format!("LsmRemoveSlot{n}");
                let mut directory = image.parent().unwrap().as_os_str().to_owned();
                directory.push("\\");
                let folder = wide(directory);
                check(unsafe { MsiSetPropertyW(h, wide(&property).as_ptr(), folder.as_ptr()) })?;
                for (suffix, name) in [("Image", Some(host_files::IMAGE)), ("Directory", None)] {
                    let rec = Owned(unsafe { MsiCreateRecord(5) });
                    check(unsafe {
                        MsiRecordSetStringW(rec.0, 1, wide(format!("Lsm{suffix}{n}")).as_ptr())
                    })?;
                    check(unsafe { MsiRecordSetStringW(rec.0, 2, wide("Path").as_ptr()) })?;
                    if let Some(name) = name {
                        check(unsafe { MsiRecordSetStringW(rec.0, 3, wide(name).as_ptr()) })?;
                    }
                    check(unsafe { MsiRecordSetStringW(rec.0, 4, wide(&property).as_ptr()) })?;
                    check(unsafe { MsiRecordSetInteger(rec.0, 5, 2) })?;
                    check(unsafe { MsiViewExecute(view.0, rec.0) })?;
                }
            }
            Ok(())
        })
    }
}
