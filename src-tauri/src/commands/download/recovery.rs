//! Reconcile the queue and inflight files after an interrupted handoff.
use super::{
    derive_entry_status, normalize_crash_recovered_entry, MsFileEntry, PersistedQueueEntry,
};
use std::collections::HashMap;

fn settled(status: &str) -> bool {
    matches!(status, "completed" | "cancelled" | "error" | "paused")
}

fn prefer_snapshot(
    saved: &MsFileEntry,
    next: &MsFileEntry,
    newer_retry: bool,
    batch: &str,
) -> bool {
    use std::cmp::Ordering;
    match next.version.unwrap_or(0).cmp(&saved.version.unwrap_or(0)) {
        Ordering::Greater => return true,
        Ordering::Less => return false,
        Ordering::Equal => {}
    }
    // Resume changes version and run ID. A different run with no newer
    // version cannot supersede an identified durable attempt.
    if saved.run_id.is_some() && saved.run_id != next.run_id {
        return false;
    }
    let status = saved.status.as_deref().unwrap_or(batch);
    !settled(status) || (newer_retry && status == "error")
}

fn reconcile_batch(saved: &mut PersistedQueueEntry, snapshot: PersistedQueueEntry) {
    if saved.retries > snapshot.retries {
        return;
    }
    let newer_retry = saved.retries < snapshot.retries;
    let closed = settled(&saved.status);
    let ids: HashMap<_, _> = saved
        .files
        .iter()
        .enumerate()
        .filter_map(|(i, f)| f.task_id.clone().map(|id| (id, i)))
        .collect();
    let mut changed = false;
    for file in snapshot.files {
        let at = file
            .task_id
            .as_ref()
            .and_then(|id| ids.get(id).copied())
            .or_else(|| {
                saved.files.iter().position(|f| {
                    (f.task_id.is_none() || file.task_id.is_none())
                        && f.path == file.path
                        && f.name == file.name
                })
            });
        if let Some(i) = at {
            if !prefer_snapshot(&saved.files[i], &file, newer_retry, &saved.status) {
                continue;
            }
            saved.files[i] = file;
        } else if !closed {
            saved.files.push(file);
        } else {
            // Settlement deliberately omits cancelled siblings.
            continue;
        }
        changed = true;
    }
    if changed {
        saved.retries = snapshot.retries;
        saved.status = derive_entry_status(saved);
    }
}

pub(super) fn merge_crash_recovered_inflight(
    queue: &mut Vec<PersistedQueueEntry>,
    inflight: Vec<PersistedQueueEntry>,
) {
    let mut positions = HashMap::new();
    let mut owners = HashMap::new();
    for (index, entry) in queue.iter().enumerate() {
        positions.insert(entry.id.clone(), index);
        for task in entry.files.iter().filter_map(|f| f.task_id.as_ref()) {
            owners.insert(task.clone(), index);
        }
    }
    for mut entry in inflight {
        let position = positions.get(&entry.id).copied();
        // A manual resume or a separated paused sibling can own a new batch ID.
        entry.files.retain(|f| {
            f.task_id
                .as_ref()
                .and_then(|id| owners.get(id))
                .is_none_or(|owner| Some(*owner) == position)
        });
        if entry.files.is_empty() {
            continue;
        }
        for file in &mut entry.files {
            if file.status.as_deref() == Some("queued") {
                file.status = Some("paused".into());
                entry.status = "paused".into();
            }
        }
        normalize_crash_recovered_entry(&mut entry);
        if let Some(index) = position {
            reconcile_batch(&mut queue[index], entry);
        } else {
            positions.insert(entry.id.clone(), queue.len());
            queue.push(entry);
        }
    }
}
