use super::*;
use std::time::Duration;

fn batch(statuses: &[&str]) -> PersistedQueueEntry {
    let files: Vec<_> = statuses.iter().enumerate().map(|(i,status)| serde_json::json!({
        "name":format!("{i}.gguf"),"path":format!("{i}.gguf"),"size":1024,"file_type":"model",
        "task_id":format!("task-{i}"),"run_id":format!("run-{i}"),"version":3,
        "status":status, "downloaded":if *status=="completed"{1024}else{12}
    })).collect();
    let mut entry: PersistedQueueEntry = serde_json::from_value(serde_json::json!({
        "id":"batch","repo_id":"org/test","source":"huggingface","save_dir":"models",
        "status":"queued","added_at":1,"retries":1,"max_retries":3,"files":files,
    }))
    .unwrap();
    entry.status = derive_entry_status(&entry);
    entry
}

#[test]
fn terminal_queue_beats_equal_attempt_inflight_across_restart_policies() {
    for status in ["completed", "error", "cancelled"] {
        for old in ["active", "queued"] {
            for auto in [false, true] {
                let mut queue = vec![batch(&[status])];
                merge_crash_recovered_inflight(&mut queue, vec![batch(&[old])]);
                prepare_restored_entry(&mut queue[0], auto);
                assert_eq!(queue[0].files[0].status.as_deref(), Some(status));
                assert_eq!(queue[0].status, status);
                assert!(!is_restore_runnable(&queue[0]));
            }
        }
    }
}

#[test]
fn mixed_recovery_preserves_finished_files_and_does_not_reinsert_removed_siblings() {
    let mut queue = vec![batch(&["completed"])];
    merge_crash_recovered_inflight(&mut queue, vec![batch(&["completed", "cancelled"])]);
    assert_eq!(queue[0].files.len(), 1);
    assert_eq!(queue[0].status, "completed");
    let mut queue = vec![batch(&["completed", "queued"])];
    let mut inflight = batch(&["active", "active"]);
    inflight.files[1].downloaded = Some(700);
    merge_crash_recovered_inflight(&mut queue, vec![inflight]);
    assert_eq!(queue[0].files[0].downloaded, Some(1024));
    assert_eq!(queue[0].files[1].downloaded, Some(700));
    assert_eq!(queue[0].files[1].status.as_deref(), Some("paused"));
    assert_eq!(refresh_paused_entry_for_resume(&mut queue[0]).len(), 1);
}

#[test]
fn restore_distinguishes_older_attempts_replaced_runs_and_newer_versions() {
    let mut queue = vec![batch(&["error"])];
    let mut next = batch(&["active"]);
    next.files[0].version = Some(4);
    next.files[0].run_id = Some("resumed".into());
    merge_crash_recovered_inflight(&mut queue, vec![next.clone()]);
    assert_eq!(queue[0].files[0].version, Some(4));
    assert_eq!(queue[0].status, "paused");
    let mut stale = batch(&["completed"]);
    stale.retries = 2;
    merge_crash_recovered_inflight(&mut queue, vec![stale]);
    assert_eq!(queue[0].files[0].run_id.as_deref(), Some("resumed"));
    assert_eq!(queue[0].status, "paused");
    queue[0].files[0].run_id = Some("replacement".into());
    merge_crash_recovered_inflight(&mut queue, vec![next.clone()]);
    assert_eq!(queue[0].files[0].run_id.as_deref(), Some("replacement"));
    queue[0].id = "separate-resume".into();
    merge_crash_recovered_inflight(&mut queue, vec![next]);
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].id, "separate-resume");
}

#[test]
fn cancel_all_during_backoff_detaches_old_workers_and_keeps_only_history() {
    let active = batch(&[
        "completed",
        "error",
        "paused",
        "pausing",
        "active",
        "queued",
        "cancelled",
    ]);
    let mut workers = HashMap::from([(active.id.clone(), active.clone())]);
    let (history, receipt) = plan_cancel_all(
        vec![batch(&["queued"; 7])],
        vec![],
        std::slice::from_ref(&active),
    );
    let mut cancel = HashMap::new();
    let mut pause = HashMap::from([("run-2".to_string(), true), ("run-3".to_string(), true)]);
    let notify: Vec<_> = receipt.cancelled.iter().map(|run| run.task_id.as_str()).collect();
    assert_eq!(notify, ["task-2", "task-3", "task-4", "task-5"]);
    assert_eq!(serde_json::to_value(receipt).unwrap()["cancelled"][0],
        serde_json::json!({"taskId":"task-2","runId":"run-2","version":3}));
    detach_cancelled_batches(
        &mut workers,
        &HashSet::from(["run-4".into()]),
        &mut cancel,
        &mut pause,
    );
    assert!(!workers.contains_key(&active.id));
    assert!(pause.is_empty());
    for run in ["run-2", "run-3", "run-4", "run-5"] {
        assert_eq!(cancel.get(run), Some(&true));
    }
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].files.len(), 2);
    assert_eq!(history[0].files[0].status.as_deref(), Some("completed"));
    assert_eq!(history[0].files[1].status.as_deref(), Some("error"));
    let encoded = serde_json::to_vec(&history).unwrap();
    let mut restored: Vec<PersistedQueueEntry> = serde_json::from_slice(&encoded).unwrap();
    prepare_restored_entry(&mut restored[0], true);
    assert!(!is_restore_runnable(&restored[0]));
}

#[test]
fn cancel_receipt_covers_persisted_and_queued_runs_without_duplicates() {
    let mut paused = batch(&["paused", "queued"]);
    paused.files[0].run_id = None;
    paused.files[0].version = None;
    let mut queued = paused.clone();
    queued.files.remove(0);
    queued.files[0].version = Some(4);
    queued.files[0].run_id = Some("replacement".into());
    let (history, receipt) = plan_cancel_all(vec![paused], vec![queued], &[]);
    assert!(history.is_empty());
    assert_eq!(serde_json::to_value(receipt).unwrap(), serde_json::json!({
        "cancelled":[
            {"taskId":"task-0","runId":null,"version":0},
            {"taskId":"task-1","runId":"replacement","version":4},
        ]
    }));
    let (_, empty) = plan_cancel_all(vec![batch(&["completed","error","cancelled"])], vec![], &[]);
    assert!(empty.cancelled.is_empty());
}

#[test]
fn cancelled_run_never_reenters_retry_queue_even_with_retryable_siblings() {
    let cancel = HashMap::from([("run-0".into(), true), ("run-1".into(), true)]);
    let pause = HashMap::from([("run-1".into(), true)]);
    let mut queue = Vec::new();
    assert!(!stage_batch_retry(
        &mut batch(&["error"]),
        &cancel,
        &pause,
        &mut queue,
        |_| panic!()
    )
    .unwrap());
    let mut active = batch(&["error", "paused", "error"]);
    let mut saved = Vec::new();
    assert!(
        stage_batch_retry(&mut active, &cancel, &pause, &mut queue, |data| {
            saved = data;
            Ok(())
        })
        .unwrap()
    );
    assert_eq!(saved.len(), 2);
    assert_eq!(saved[1].status, "paused");
    assert_eq!(saved[1].files[0].run_id.as_deref(), Some("run-1"));
    assert_eq!(queue[0].files.len(), 1);
    assert_eq!(queue[0].files[0].run_id.as_deref(), Some("run-2"));
}

#[test]
fn stop_between_slot_admission_and_activation_prevents_start_and_dispatch() {
    let entry = batch(&["queued"]);
    let mut ctx = build_task_context(&entry.files[0], "org/test", "huggingface");
    ctx.batch_id = Some(entry.id.clone());
    let active = Mutex::new(HashMap::from([(entry.id.clone(), entry)]));
    let cancel = Mutex::new(HashMap::new());
    let scheduler = Mutex::new(());
    assert!(!cancel.lock().unwrap().contains_key(&ctx.run_id));
    {
        let _control = scheduler.lock().unwrap();
        cancel.lock().unwrap().insert(ctx.run_id.clone(), true);
    }
    let started = begin_transfer(&scheduler, &cancel, &active, &ctx, |_| {
        panic!("stopped run started")
    });
    assert!(started.is_none());
    assert_eq!(
        active.lock().unwrap()["batch"].files[0].status.as_deref(),
        Some("queued")
    );
}

#[test]
fn detached_or_stale_worker_cannot_fall_through_to_direct_http() {
    let entry = batch(&["queued"]);
    let mut ctx = build_task_context(&entry.files[0], "org/test", "huggingface");
    let active = Mutex::new(HashMap::from([(entry.id.clone(), entry)]));
    let cancel = Mutex::new(HashMap::new());
    let scheduler = Mutex::new(());
    assert_eq!(
        begin_transfer(&scheduler, &cancel, &active, &ctx, |queue| queue),
        Some(None)
    );
    ctx.batch_id = Some("batch".into());
    ctx.version += 1;
    assert!(begin_transfer(&scheduler, &cancel, &active, &ctx, |_| panic!()).is_none());
    ctx.version -= 1;
    active.lock().unwrap().clear();
    assert!(begin_transfer(&scheduler, &cancel, &active, &ctx, |_| panic!()).is_none());
}

#[tokio::test]
async fn cancellation_interrupts_real_http_header_wait_and_backoff() {
    use tokio::io::AsyncReadExt;
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = socket.local_addr().unwrap();
    let notify = tokio::sync::Notify::new();
    let stopped = AtomicBool::new(false);
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let response = until_stopped(
        &notify,
        || stopped.load(Ordering::Acquire),
        client.get(format!("http://{address}/stall")).send(),
    );
    let backoff = until_stopped(
        &notify,
        || stopped.load(Ordering::Acquire),
        tokio::time::sleep(Duration::from_secs(60)),
    );
    let fixture = async {
        let (mut peer, _) = socket.accept().await.unwrap();
        let mut request = [0u8; 4];
        peer.read_exact(&mut request).await.unwrap();
        assert_eq!(&request, b"GET ");
        notify.notify_waiters();
        tokio::task::yield_now().await;
        stopped.store(true, Ordering::Release);
        notify.notify_waiters();
        peer
    };
    let (response, delay, _peer) = tokio::time::timeout(Duration::from_secs(4), async {
        tokio::join!(response, backoff, fixture)
    })
    .await
    .expect("stop did not wake pending requests");
    assert!(response.is_none());
    assert!(delay.is_none());
}
