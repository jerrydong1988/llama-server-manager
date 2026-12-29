//! Fence cancelled partials while removing them outside the scheduler.
//! Multiple cancel operations can overlap, so each reservation has its own
//! channel. Dropping it releases all waiters, including on early errors.
use super::*;
use tokio::sync::watch;

struct Pending {
    tasks: HashSet<String>,
    names: HashSet<String>,
    done: watch::Receiver<()>,
}

static PENDING: Mutex<Vec<Pending>> = Mutex::new(Vec::new());

pub(super) struct Reservation(watch::Sender<()>);

impl Reservation {
    pub(super) fn new(entries: &[PersistedQueueEntry], live: &HashSet<String>) -> Self {
        let (tx, done) = watch::channel(());
        let mut item = Pending {
            tasks: HashSet::new(),
            names: HashSet::new(),
            done,
        };
        for file in entries.iter().flat_map(|entry| &entry.files) {
            if !needs_cleanup(file, live) {
                continue;
            }
            if let Some(id) = &file.task_id {
                item.tasks.insert(id.clone());
            }
            // A new download may have a different ID at the same destination.
            // Use the leaf as a conservative match without canonicalizing under lock.
            item.names.insert(file.name.to_lowercase());
        }
        PENDING.lock().unwrap().push(item);
        Self(tx)
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let receiver = self.0.subscribe();
        PENDING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|item| !item.done.same_channel(&receiver));
    }
}

pub(super) fn pending(task: &str, name: &str) -> Option<watch::Receiver<()>> {
    let name = name.to_lowercase();
    PENDING
        .lock()
        .unwrap()
        .iter()
        .find(|p| p.tasks.contains(task) || p.names.contains(&name))
        .map(|p| p.done.clone())
}

fn needs_cleanup(file: &MsFileEntry, live: &HashSet<String>) -> bool {
    !matches!(file.status.as_deref(), Some("completed" | "error"))
        && !file.run_id.as_ref().is_some_and(|id| live.contains(id))
}

pub(super) fn remove_partials(
    state: &AppState,
    affected_entries: &[PersistedQueueEntry],
    active_run_ids: &HashSet<String>,
) -> Result<(), String> {
    let base_dir = state
        .config_dir
        .lock()
        .unwrap()
        .parent()
        .unwrap_or(Path::new("."))
        .to_path_buf();
    for entry in affected_entries {
        if validate_queue_entry(&base_dir, entry).is_err() {
            continue;
        }
        let managed_root = match queue_entry_managed_root(&base_dir, entry) {
            Ok(root) => root,
            Err(_) => continue,
        };
        let repo_dir = match queue_entry_download_dir(&base_dir, entry) {
            Ok(path) => path,
            Err(_) => continue,
        };
        for file in &entry.files {
            if !needs_cleanup(file, active_run_ids) {
                continue;
            }
            let Ok(dir) = remote_parent_dir(&repo_dir, &file.path) else {
                continue;
            };
            let Ok(_) = sanitize_file_name(&file.name) else {
                continue;
            };
            let (_, temp_path, metadata_path) = build_download_paths(&dir, &file.name);
            {
                let Ok(temp_path) = verified_managed_cleanup_path(&managed_root, &temp_path) else {
                    continue;
                };
                let Ok(metadata_path) =
                    verified_managed_cleanup_path(&managed_root, &metadata_path)
                else {
                    continue;
                };
                for path in [&temp_path, &metadata_path] {
                    match ownership::remove(
                        state,
                        file.task_id.as_deref().unwrap_or_default(),
                        &managed_root,
                        path,
                    ) {
                        Ok(()) => {}
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                        Err(error) => {
                            return Err(format!("Failed to remove {}: {error}", path.display()))
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn old_cleanup_blocks_reuse_but_not_unrelated_downloads() {
        let entry: PersistedQueueEntry = serde_json::from_value(serde_json::json!({
            "id":"cancelled","repo_id":"org/test","source":"huggingface","added_at":0,"save_dir":"models",
            "files":[{"name":"old.gguf","path":"old.gguf","file_type":"model","size":3,"task_id":"old","status":"paused"}]
        })).unwrap();
        let entries = [entry];
        let first = Reservation::new(&entries, &HashSet::new());
        let second = Reservation::new(&entries, &HashSet::new());
        let mut wait = pending("new", "OLD.gguf").unwrap();
        assert!(pending("old", "renamed.gguf").is_some());
        assert!(pending("unrelated", "other.gguf").is_none());
        drop(first);
        assert!(wait.changed().await.is_err());
        assert!(pending("new", "old.gguf").is_some());
        drop(second);
        assert!(pending("old", "old.gguf").is_none());
    }
}
