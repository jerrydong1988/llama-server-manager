//! The installer owns these slots alongside the desktop executable. The daemon
//! keeps its slot open; installers can reuse idle slots without replacing a
//! mapped image or trusting an executable in the user's runtime data.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub const DIRECTORY: &str = "runtime-hosts";
pub const IMAGE: &str = "lsm-runtime-host.exe";
const REPARSE_POINT: u32 = 0x400;

fn regular(path: &Path, directory: bool) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_attributes() & REPARSE_POINT == 0 && m.is_dir() == directory => Ok(true),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid runtime host path",
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn slot_number(name: &std::ffi::OsStr) -> Option<u32> {
    let digits = name.to_str()?.strip_prefix("slot-")?;
    let index: u32 = digits.parse().ok()?;
    (index.to_string() == digits).then_some(index)
}

pub fn slots(install: &Path) -> io::Result<Vec<(u32, PathBuf)>> {
    let root = install.join(DIRECTORY);
    if !regular(&root, true)? {
        return Ok(Vec::new());
    }
    let mut result = Vec::new();
    for item in fs::read_dir(root)? {
        let item = item?;
        if let Some(index) = slot_number(&item.file_name()) {
            if regular(&item.path(), true)? {
                let file = item.path().join(IMAGE);
                if regular(&file, false)? {
                    result.push((index, file));
                }
            }
        }
    }
    result.sort_by_key(|item| item.0);
    Ok(result)
}

pub fn same_bytes(a: &Path, b: &Path) -> io::Result<bool> {
    let mut a = File::open(a)?;
    let mut b = File::open(b)?;
    let size = a.metadata()?.len();
    if size != b.metadata()?.len() {
        return Ok(false);
    }
    let mut remaining = size;
    let (mut left, mut right) = (vec![0; 65536], vec![0; 65536]);
    while remaining > 0 {
        let n = remaining.min(left.len() as u64) as usize;
        a.read_exact(&mut left[..n])?;
        b.read_exact(&mut right[..n])?;
        if left[..n] != right[..n] {
            return Ok(false);
        }
        remaining -= n as u64;
    }
    Ok(true)
}

/// Never stage into the currently launchable slot, even when it has no host
/// yet. A concurrent old desktop may still be starting it during CostFinalize.
pub fn select_slot(install: &Path, desktop: &Path) -> io::Result<(u32, bool)> {
    let mut launchable = false;
    let mut next = 0;
    let mut idle = None;
    for (index, file) in slots(install)? {
        next = index.checked_add(1).ok_or(io::ErrorKind::InvalidData)?;
        if !launchable && desktop.is_file() && same_bytes(&file, desktop)? {
            launchable = true;
            continue;
        }
        if idle.is_none()
            && OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(file)
                .is_ok()
        {
            idle = Some(index);
        }
    }
    Ok((idle.unwrap_or(next), launchable))
}

pub fn belongs_to(install: &Path, image: &Path) -> bool {
    let Some(slot) = image.parent() else {
        return false;
    };
    if image.file_name() != Some(std::ffi::OsStr::new(IMAGE))
        || slot.file_name().and_then(slot_number).is_none()
    {
        return false;
    }
    let Some(parent) = slot.parent() else {
        return false;
    };
    let root = install.join(DIRECTORY);
    if regular(&root, true).ok() != Some(true)
        || regular(slot, true).ok() != Some(true)
        || regular(image, false).ok() != Some(true)
    {
        return false;
    }
    match (fs::canonicalize(root), fs::canonicalize(parent)) {
        (Ok(expected), Ok(actual)) => expected == actual,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staging_skips_the_installed_desktop_image_and_locked_older_hosts() {
        let root = std::env::temp_dir().join(format!("lsm-slots-{}", uuid::Uuid::new_v4()));
        struct Directory(PathBuf);
        impl Drop for Directory {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _tmp = Directory(root.clone());
        fs::create_dir_all(&root).unwrap();
        let desktop = root.join("llama-server-manager.exe");
        fs::write(&desktop, b"current desktop").unwrap();
        assert_eq!(select_slot(&root, &desktop).unwrap(), (0, false));
        let slot = |index| {
            root.join(DIRECTORY)
                .join(format!("slot-{index}"))
                .join(IMAGE)
        };
        for (i, bytes) in [(0, &b"current desktop"[..]), (1, &b"active older host"[..])] {
            fs::create_dir_all(slot(i).parent().unwrap()).unwrap();
            fs::write(slot(i), bytes).unwrap();
        }
        assert!(belongs_to(&root, &slot(1)));
        assert!(!belongs_to(&root.join("other-install"), &slot(1)));
        assert_eq!(select_slot(&root, &desktop).unwrap(), (1, true));
        let guard = OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(slot(1))
            .unwrap();
        assert_eq!(select_slot(&root, &desktop).unwrap(), (2, true));
        drop(guard);
        assert_eq!(select_slot(&root, &desktop).unwrap(), (1, true));
    }
}
