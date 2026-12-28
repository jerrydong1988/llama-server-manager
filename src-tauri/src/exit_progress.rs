//! Only the lifecycle thread stopping all instances may publish progress.
//! Readers never take the lifecycle lock and never receive a cache path.
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
    thread::{self, ThreadId},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Stage {
    Draining,
    CheckingPrevious,
    Writing,
    Hashing,
    Syncing,
    Verifying,
    Publishing,
    Storage,
    Stopping,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    instance_id: String,
    index: usize,
    count: usize,
    stage: Stage,
    slot: Option<u32>,
    bytes: u64,
    total: Option<u64>,
}

struct Active {
    owner: ThreadId,
    progress: Progress,
    writing: Option<PathBuf>,
}

static ACTIVE: Mutex<Option<Active>> = Mutex::new(None);

pub struct Scope;

pub fn begin(id: &str, index: usize, count: usize) -> Scope {
    // The supervisor serializes these scopes with its instance lifecycle lock.
    *ACTIVE.lock().unwrap() = Some(Active {
        owner: thread::current().id(),
        progress: Progress {
            instance_id: id.to_owned(),
            index,
            count,
            stage: Stage::Draining,
            slot: None,
            bytes: 0,
            total: None,
        },
        writing: None,
    });
    Scope
}

impl Drop for Scope {
    fn drop(&mut self) {
        let mut active = ACTIVE.lock().unwrap();
        if active
            .as_ref()
            .is_some_and(|a| a.owner == thread::current().id())
        {
            *active = None;
        }
    }
}

fn update(edit: impl FnOnce(&mut Active)) {
    if let Some(a) = ACTIVE
        .lock()
        .unwrap()
        .as_mut()
        .filter(|a| a.owner == thread::current().id())
    {
        edit(a)
    }
}

pub fn stage(stage: Stage) {
    update(|a| {
        a.progress.stage = stage;
        a.progress.bytes = 0;
        a.progress.total = None;
        a.progress.slot = None;
        a.writing = None;
    });
}

pub fn writing(slot: u32, path: &Path) {
    update(|a| {
        a.progress.stage = Stage::Writing;
        a.progress.bytes = 0;
        a.progress.total = None;
        a.progress.slot = Some(slot);
        a.writing = Some(path.to_owned());
    });
}

pub fn file(stage: Stage, slot: u32, total: u64) {
    update(|a| {
        a.progress.stage = stage;
        a.progress.slot = Some(slot);
        a.progress.bytes = 0;
        a.progress.total = Some(total);
        a.writing = None;
    });
}

pub fn bytes(done: u64, total: u64) {
    update(|a| {
        a.progress.bytes = done;
        a.progress.total = Some(total);
    });
}

pub fn snapshot() -> Option<Progress> {
    let (mut progress, writing) = {
        let guard = ACTIVE.lock().unwrap();
        let a = guard.as_ref()?;
        (a.progress.clone(), a.writing.clone())
    };
    if let Some(path) = writing {
        if let Ok(info) = path.symlink_metadata() {
            if info.is_file() {
                progress.bytes = info.len();
            }
        }
    }
    Some(progress)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_owner_can_publish_and_scope_clears_progress() {
        let scope = begin("abc", 2, 3);
        writing(0, Path::new("not-exposed.bin"));
        assert!(!serde_json::to_string(&snapshot())
            .unwrap()
            .contains("not-exposed"));
        file(Stage::Verifying, 0, 1024);
        bytes(512, 1024);
        thread::spawn(|| stage(Stage::Stopping)).join().unwrap();
        let state = snapshot().unwrap();
        assert_eq!(state.stage, Stage::Verifying);
        assert_eq!((state.bytes, state.total), (512, Some(1024)));
        drop(scope);
        assert!(snapshot().is_none());
    }
}
