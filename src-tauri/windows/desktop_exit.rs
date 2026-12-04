//! Ask Restart Manager about the installed desktop image, including hidden
//! tray instances and holders in other sessions. This probe never shuts down
//! a process. The separate model host image is not registered as a resource.
use std::ffi::c_void;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

#[link(name = "rstrtmgr")]
extern "system" {
    fn RmStartSession(session: *mut u32, flags: u32, key: *mut u16) -> u32;
    fn RmRegisterResources(
        session: u32,
        files: u32,
        names: *const *const u16,
        apps: u32,
        processes: *const c_void,
        services: u32,
        service_names: *const *const u16,
    ) -> u32;
    fn RmGetList(
        session: u32,
        needed: *mut u32,
        count: *mut u32,
        list: *mut c_void,
        reboot_reasons: *mut u32,
    ) -> u32;
    fn RmEndSession(session: u32) -> u32;
}

struct Session(u32);
impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            RmEndSession(self.0);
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

pub fn occupied(path: &Path) -> io::Result<bool> {
    if !path.try_exists()? {
        return Ok(false);
    }
    let mut id = 0;
    let mut key = [0u16; 33]; // CCH_RM_SESSION_KEY + NUL
    check(unsafe { RmStartSession(&mut id, 0, key.as_mut_ptr()) })?;
    let session = Session(id);
    let name: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    check(unsafe {
        RmRegisterResources(
            session.0,
            1,
            &name.as_ptr(),
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
        )
    })?;
    let (mut needed, mut count, mut reasons) = (0, 0, 0);
    let result = unsafe {
        RmGetList(
            session.0,
            &mut needed,
            &mut count,
            std::ptr::null_mut(),
            &mut reasons,
        )
    };
    if result == 234 {
        // ERROR_MORE_DATA: at least one holder would be returned.
        return Ok(true);
    }
    check(result)?;
    Ok(needed != 0 || reasons != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_registered_image_blocks_installation() {
        let exe = std::env::current_exe().unwrap();
        assert!(occupied(&exe).unwrap());
        let dir = std::env::temp_dir().join(format!("lsm-desktop-exit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let idle = dir.join("llama-server-manager.exe");
        assert!(!occupied(&idle).unwrap());
        std::fs::write(&idle, b"idle image").unwrap();
        let checked = occupied(&idle);
        std::fs::remove_file(&idle).unwrap();
        std::fs::remove_dir(dir).unwrap();
        assert!(!checked.unwrap());
    }
}
