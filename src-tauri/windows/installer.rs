//! Read-only slot selection, verification and watchdog notifications. MSI performs
//! its file writes and rollback with standard actions. No entry point launches an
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

fn slot_path(root: &Path, n: u32) -> PathBuf {
    root.join(host_files::DIRECTORY).join(format!("slot-{n}"))
}

fn prepare(root: &Path, costed_slot: Option<&Path>) -> io::Result<u32> {
    if !root.is_absolute() || root.parent().is_none() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let desktop = root.join("llama-server-manager.exe");
    let (slot, _desktop_has_host_slot) = host_files::select_slot(root, &desktop)?;
    if costed_slot.is_some_and(|target| target != slot_path(root, slot)) {
        return Err(io::Error::new(io::ErrorKind::InvalidData,
            "The selected runtime location changed during setup. Cancel and restart the installer."));
    }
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
        Some("prepare") => prepare(&root, None).map(|slot| print!("slot-{slot}")),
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
    use std::{ffi::OsString, os::windows::{ffi::OsStringExt, fs::OpenOptionsExt}};
    type Handle = u32;
    const FAILURE: u32 = 1603;
    #[link(name = "msi")]
    extern "system" {
        fn MsiGetPropertyW(h: Handle, id: *const u16, value: *mut u16, len: *mut u32) -> u32;
        fn MsiGetProductInfoW(
            product: *const u16, field: *const u16, value: *mut u16, len: *mut u32,
        ) -> u32;
        fn MsiGetTargetPathW(h: Handle, id: *const u16, value: *mut u16, len: *mut u32) -> u32;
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
    fn session_path(h: Handle, id: &str, costed: bool) -> io::Result<OsString> {
        let mut buf = vec![0; 32768];
        let mut n = buf.len() as u32;
        let code = unsafe {
            if !costed {
                MsiGetPropertyW(
                    h,
                    wide(id).as_ptr(),
                    buf.as_mut_ptr(),
                    &mut n,
                )
            } else {
                MsiGetTargetPathW(h, wide(id).as_ptr(), buf.as_mut_ptr(), &mut n)
            }
        };
        check(code)?;
        Ok(OsString::from_wide(&buf[..n as usize]))
    }
    fn checked_root(root: PathBuf) -> io::Result<PathBuf> {
        if !root.is_absolute() || root.parent().is_none() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(root)
    }
    fn product_info(product: &str, field: &str) -> io::Result<OsString> {
        let mut buf = vec![0u16; 32768];
        let mut n = buf.len() as u32;
        let code = unsafe {
            MsiGetProductInfoW(wide(product).as_ptr(), wide(field).as_ptr(), buf.as_mut_ptr(), &mut n)
        };
        if code == 1605 || code == 1608 {
            return Ok(OsString::new());
        }
        check(code)?;
        Ok(OsString::from_wide(&buf[..n as usize]))
    }
    fn check_legacy_cleanup(h: Handle, root: &Path) -> io::Result<()> {
        let related = session_path(h, "WIX_UPGRADE_DETECTED", false)?;
        for product in related.to_string_lossy().split(';').filter(|s| !s.is_empty()) {
            let version = product_info(product, "VersionString")?;
            if !matches!(version.to_str(), Some("2.9.63" | "2.9.64" | "2.9.65")) {
                continue;
            }
            let previous = product_info(product, "InstallLocation")?;
            let install = if previous.is_empty() { root } else { Path::new(&previous) };
            let hosts = install.join(host_files::DIRECTORY);
            let parent = if hosts.try_exists()? { hosts.as_path() } else { install };
            // Old cached MSIs call MsiSetTargetPath as the initiating user.
            // Query the relevant directory right without creating a probe file.
            match std::fs::OpenOptions::new().access_mode(4) // FILE_ADD_SUBDIRECTORY
                .custom_flags(0x0200_0000) // FILE_FLAG_BACKUP_SEMANTICS
                .open(parent) {
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                    let message = if unsafe { GetUserDefaultUILanguage() } & 0x3ff == 4 {
                        "从此旧版迁移需要一次 Windows 管理员授权。请使用应用内更新或本版的 Windows MSI 升级助手，或在管理员终端中运行本 MSI。"
                    } else {
                        "This older MSI requires administrator approval for migration. Use the in-app update, the Windows MSI upgrade helper for this release, or run this MSI from an elevated terminal."
                    };
                    return Err(io::Error::new(io::ErrorKind::PermissionDenied, message));
                }
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        Ok(())
    }
    fn location(h: Handle, rollback: bool) -> io::Result<PathBuf> {
        let path = if rollback { session_path(h, "CustomActionData", false)? }
            else { session_path(h, "INSTALLDIR", true)? };
        checked_root(path.into())
    }
    fn set_directory_property(h: Handle, name: &str, path: &Path) -> io::Result<()> {
        let mut value = path.as_os_str().to_owned();
        value.push("\\");
        check(unsafe { MsiSetPropertyW(h, wide(name).as_ptr(), wide(value).as_ptr()) })
    }
    fn root_before_cost(h: Handle) -> io::Result<PathBuf> {
        let configured = session_path(h, "INSTALLDIR", false)?;
        if !configured.is_empty() {
            return checked_root(configured.into());
        }
        // An elevated migration may use a different HKCU from the original
        // desktop. Preserve the registered machine location in that case.
        let related = session_path(h, "WIX_UPGRADE_DETECTED", false)?;
        for product in related.to_string_lossy().split(';').filter(|s| !s.is_empty()) {
            let previous = product_info(product, "InstallLocation")?;
            if !previous.is_empty() {
                let root = checked_root(previous.into())?;
                set_directory_property(h, "INSTALLDIR", &root)?;
                return Ok(root);
            }
        }
        let folder = if cfg!(target_pointer_width = "64") { "ProgramFiles64Folder" } else { "ProgramFilesFolder" };
        checked_root(PathBuf::from(session_path(h, folder, false)?).join(session_path(h, "ProductName", false)?))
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
    #[no_mangle]
    pub extern "system" fn SelectRuntimeSlot(h: Handle) -> u32 {
        action(h, || {
            let root = root_before_cost(h)?;
            let (n, _) = host_files::select_slot(&root, &root.join("llama-server-manager.exe"))?;
            // CostFinalize resolves this private Directory property. RemoveFiles,
            // CreateFolders and DuplicateFiles use the same verified idle slot.
            set_directory_property(h, "LsmRuntimeSlot", &slot_path(&root, n))
        })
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
            check_legacy_cleanup(h, &root)?;
            let costed = PathBuf::from(session_path(h, "LsmRuntimeSlot", true)?);
            retry_if_blocked(h, || prepare(&root, Some(&costed)).map(|_| ()))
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
    pub extern "system" fn VerifyRuntimeImage(h: Handle) -> u32 {
        action(h, || {
            // Run on the installation script after DuplicateFiles, while MSI
            // can still roll back. Another slot may legitimately be in use.
            let slot = PathBuf::from(session_path(h, "CustomActionData", false)?);
            let root = slot
                .parent()
                .and_then(Path::parent)
                .filter(|root| root.is_absolute() && root.parent().is_some())
                .ok_or(io::ErrorKind::InvalidInput)?;
            let image = slot.join(host_files::IMAGE);
            if !host_files::belongs_to(root, &image)
                || !host_files::same_bytes(&root.join("llama-server-manager.exe"), &image)?
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "The staged runtime host is missing or does not match the installed desktop.",
                ));
            }
            Ok(())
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
