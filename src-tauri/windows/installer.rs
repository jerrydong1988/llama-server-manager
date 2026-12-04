//! Read-only slot selection and a watchdog notification. MSI performs its file
//! writes and rollback with standard actions. Neither entry point launches an
//! executable supplied by the installation directory.
#![allow(dead_code)]
#[path = "../src/runtime_service/compatibility.rs"]
mod compatibility;
#[cfg(msi_dll)]
mod desktop_exit;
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
    let desktop = root.join("llama-server-manager.exe");
    let (slot, _desktop_has_host_slot) = host_files::select_slot(root, &desktop)?;
    #[cfg(msi_dll)]
    if !_desktop_has_host_slot {
        // A legacy runtime uses the desktop image itself. Let its user finish
        // work and exit before InstallValidate can ask Windows to close it.
        msi::require_desktop_exit(&desktop, true)?;
    }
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
    #[link(name = "kernel32")]
    extern "system" {
        fn GetUserDefaultUILanguage() -> u16;
    }

    pub(super) fn require_desktop_exit(desktop: &Path, legacy: bool) -> io::Result<()> {
        if !desktop_exit::occupied(desktop)? {
            return Ok(());
        }
        let chinese = unsafe { GetUserDefaultUILanguage() } & 0x3ff == 4;
        let message = match (chinese, legacy) {
            (true, true) => "旧版管理器仍在运行。请等当前回答结束，通过系统托盘选择“退出”，再点“重试”。关闭窗口只会隐藏到托盘。也可以取消安装，稍后升级。",
            (true, false) => "安装目录中的管理器程序仍在使用。若要保留正在运行的模型和回答，请取消安装并在原界面使用应用内更新。任务空闲时，可通过系统托盘选择“退出”后重试。",
            (false, true) => "The previous manager is still running. Let active answers finish, choose Quit from the system tray, then Retry. Closing the window only hides it. Choose Cancel to upgrade later.",
            (false, false) => "The installed manager is still in use. To keep active models and answers, cancel and use the in-app update. When idle, choose Quit from the system tray, then Retry.",
        };
        Err(io::Error::new(io::ErrorKind::WouldBlock, message))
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
    fn retry_if_blocked<T>(h: Handle, mut attempt: impl FnMut() -> io::Result<T>) -> io::Result<T> {
        loop {
            match attempt() {
                Ok(value) => return Ok(value),
                Err(e) if matches!(e.kind(), io::ErrorKind::Unsupported | io::ErrorKind::WouldBlock) => {
                    // Only reduced/full MSI UI can offer an interactive retry.
                    let mut level = [0u16; 8];
                    let mut len = level.len() as u32;
                    check(unsafe {
                        MsiGetPropertyW(h, wide("UILevel").as_ptr(), level.as_mut_ptr(), &mut len)
                    })?;
                    if !matches!(String::from_utf16_lossy(&level[..len as usize]).as_str(), "4" | "5") {
                        return Err(e);
                    }
                    let record = Owned(unsafe { MsiCreateRecord(0) });
                    check(unsafe { MsiRecordSetStringW(record.0, 0, wide(e.to_string()).as_ptr()) })?;
                    // INSTALLMESSAGE_USER | MB_RETRYCANCEL | MB_ICONWARNING.
                    match unsafe { MsiProcessMessage(h, 0x0300_0035, record.0) } {
                        4 => continue,
                        2 => return Err(io::ErrorKind::Interrupted.into()),
                        _ => return Err(e),
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }
    #[no_mangle]
    pub extern "system" fn PrepareLiveRuntime(h: Handle) -> u32 {
        action(h, || {
            let root = location(h, false)?;
            let n = retry_if_blocked(h, || prepare(&root))?;
            target(
                h,
                &root.join(host_files::DIRECTORY).join(format!("slot-{n}")),
            )
        })
    }
    #[no_mangle]
    pub extern "system" fn VerifyDesktopExit(h: Handle) -> u32 {
        action(h, || {
            let root = location(h, false)?;
            let desktop = root.join("llama-server-manager.exe");
            let result = retry_if_blocked(h, || require_desktop_exit(&desktop, false));
            // A cancellation here predates the scheduled MSI rollback action.
            if result.is_err() {
                let _ = host_events::notify(&root, host_events::CANCEL);
            }
            result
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
