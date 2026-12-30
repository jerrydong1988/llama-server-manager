#[allow(dead_code)]
mod catalog;
pub(crate) mod desktop;
mod extended;
mod history;
mod journal;
mod operations;
mod scheduling;
#[allow(dead_code)]
mod transport;
#[allow(dead_code)] // Also compiled into the console client.
pub mod wire;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tauri::{Emitter, Manager};
use wire::{Failure, Request, Response};

impl From<crate::error::AppError> for Failure {
    fn from(error: crate::error::AppError) -> Self {
        Self {
            code: error.code,
            message: error.message,
            retryable: error.retryable,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Task {
    id: String,
    operation: String,
    request_digest: String,
    idempotency_key: Option<String>,
    status: String,
    created_at: i64,
    updated_at: i64,
    result: Option<Value>,
    error: Option<Failure>,
}

struct Host {
    app: tauri::AppHandle,
    token: String,
    directory: PathBuf,
    tasks: Mutex<Vec<Task>>,
    resource_locks: scheduling::ResourceLocks,
    cancellations: Mutex<std::collections::HashMap<String, Arc<tokio::sync::Notify>>>,
    _lock: std::fs::File,
}

fn persist_tasks(directory: &std::path::Path, tasks: &[Task]) -> Result<(), Failure> {
    let value = serde_json::to_vec(tasks).map_err(|e| Failure::new("IO", e.to_string()))?;
    crate::persistence::atomic_write(&directory.join("tasks.json"), &value, None)
        .map_err(Failure::from)
}

fn task_summaries(tasks: &[Task]) -> Value {
    json!(tasks.iter().rev().map(|task| json!({
        "id":task.id,"operation":task.operation,"status":task.status,
        "created_at":task.created_at,"updated_at":task.updated_at
    })).collect::<Vec<_>>())
}

impl Host {
    async fn request(self: Arc<Self>, request: Request) -> Response {
        let id = request.id.clone();
        let result = self.execute(request).await.map_err(safe_error);
        Response::result(id, result)
    }

    async fn execute(self: Arc<Self>, mut request: Request) -> Result<Value, Failure> {
        if request.version != wire::VERSION {
            return Err(Failure::new(
                "VERSION_MISMATCH",
                "management protocol version mismatch",
            ));
        }
        if !wire::secret_equal(&request.token, &self.token) {
            return Err(Failure::new(
                "UNAUTHORIZED",
                "management authentication failed",
            ));
        }
        if let Some(key) = request
            .arguments
            .as_object_mut()
            .and_then(|args| args.remove("idempotency_key"))
        {
            let key = key
                .as_str()
                .ok_or_else(|| Failure::new("VALIDATION", "idempotency_key must be a string"))?
                .to_string();
            if request
                .idempotency_key
                .as_ref()
                .is_some_and(|existing| existing != &key)
            {
                return Err(Failure::new("VALIDATION", "conflicting idempotency keys"));
            }
            request.idempotency_key = Some(key);
        }
        if request.id.len() > 128
            || request
                .idempotency_key
                .as_ref()
                .is_some_and(|key| key.is_empty() || key.len() > 128)
        {
            return Err(Failure::new("VALIDATION", "invalid request identity"));
        }
        let operation = catalog::find(&request.operation)
            .ok_or_else(|| Failure::new("NOT_FOUND", "unknown management operation"))?;
        operation.validate(&request.arguments)?;
        match operation.name {
            "service.capabilities" => return Ok(json!({"protocol":wire::VERSION,"version":env!("CARGO_PKG_VERSION"),"operations":catalog::operations().iter().map(|op| json!({"name":op.name,"description":op.description,"permission":op.permission,"schema":op.schema()})).collect::<Vec<_>>() })),
            "tasks.list" => return Ok(self.list_tasks()),
            "tasks.get" => return self.get_task(request.arguments["id"].as_str().unwrap_or("")),
            "tasks.cancel" => return self.cancel_task(request.arguments["id"].as_str().unwrap_or("")),
            "tasks.delete" | "tasks.clear" => {
                if request.idempotency_key.is_some() {
                    return Err(Failure::new("VALIDATION", "task history cleanup does not accept idempotency keys"));
                }
                return if operation.name == "tasks.delete" {
                    self.delete_task(request.arguments["id"].as_str().unwrap_or(""))
                } else {
                    let statuses: Option<Vec<String>> = request.arguments.get("statuses")
                        .map(|value| serde_json::from_value(value.clone()).expect("validated status array"));
                    self.clear_tasks(statuses.as_deref())
                };
            }
            _ => {},
        }
        if operation.permission == "read" {
            let mut result =
                operations::dispatch(&self.app, operation.name, &request.arguments).await?;
            wire::redact(&mut result);
            return Ok(result);
        }
        let task_id = {
            let mut tasks = self.tasks.lock().unwrap();
            let digest = wire::digest(
                json!({"operation":request.operation,"arguments":request.arguments})
                    .to_string()
                    .as_bytes(),
            );
            if let Some(key) = &request.idempotency_key {
                if let Some(task) = tasks
                    .iter()
                    .find(|task| task.idempotency_key.as_ref() == Some(key))
                {
                    if task.request_digest != digest {
                        return Err(Failure::new(
                            "IDEMPOTENCY_CONFLICT",
                            "idempotency key was used with different arguments",
                        ));
                    }
                    return Ok(json!({"task_id":task.id,"status":task.status,"replayed":true}));
                }
            }
            if tasks
                .iter()
                .filter(|task| task.status == "queued" || task.status == "running")
                .count()
                >= 32
            {
                return Err(Failure::new("BUSY", "management task queue is full"));
            }
            let id = uuid::Uuid::new_v4().to_string();
            let now = crate::commands::telemetry::current_time_ms();
            journal::enqueue(&self.directory, &mut tasks, Task {
                id: id.clone(),
                operation: request.operation.clone(),
                request_digest: digest,
                idempotency_key: request.idempotency_key.clone(),
                status: "queued".into(),
                created_at: now,
                updated_at: now,
                result: None,
                error: None,
            })?;
            id
        };
        self.notify_tasks_changed(&task_id);
        let host = self.clone();
        let task_copy = task_id.clone();
        let cancellation = Arc::new(tokio::sync::Notify::new());
        self.cancellations.lock().unwrap().insert(task_id.clone(), cancellation.clone());
        tauri::async_runtime::spawn(async move {
            if !host.tasks.lock().unwrap().iter().any(|task| task.id == task_copy && task.status == "queued") {
                host.cancellations.lock().unwrap().remove(&task_copy);
                return;
            }
            let pending = async {
                let prepared = operations::prepare(&request.operation, &request.arguments).await?;
                let guard = host.resource_locks.acquire(&request.operation, &request.arguments).await;
                Ok::<_, Failure>((prepared, guard))
            };
            let preparation = tokio::select! {
                _ = cancellation.notified() => { host.cancellations.lock().unwrap().remove(&task_copy); return; },
                result = pending => result,
            };
            // Cancellation and the queued -> running transition share the task
            // lock. Once running, side effects are never aborted mid-transaction.
            match host.begin_task(&task_copy) {
                Ok(true) => {},
                Ok(false) => { host.cancellations.lock().unwrap().remove(&task_copy); return; },
                Err(error) => {
                    eprintln!("management task persistence failed: {}", error.message);
                    // No side effect has begun. Release queue capacity and tell
                    // clients why this task will not run, even if storage is
                    // still unavailable. A later journal write persists it;
                    // restart recovery never replays the older queued record.
                    let failure = safe_error(Failure::new("TASK_START_PERSIST_FAILED",
                        format!("operation was not executed: {}", error.message)));
                    if let Err(error) = host.update_task(&task_copy, "failed", Some(Err(failure))) {
                        eprintln!("management task failure persistence failed: {}", error.message);
                    }
                    host.cancellations.lock().unwrap().remove(&task_copy);
                    return;
                }
            }
            let result = match preparation {
                Ok((mut prepared, _guard)) => {
                    if request.operation == "checkpoints.validate" { prepared["_validation_id"] = json!(task_copy); }
                    operations::dispatch(&host.app, &request.operation, &prepared).await
                },
                Err(error) => Err(error),
            }
                .map(|mut value| {
                    wire::redact(&mut value);
                    value
                })
                .map_err(safe_error);
            let status = if result.is_ok() {
                "succeeded"
            } else if result.as_ref().is_err_and(|error| error.code == "CANCELLED") {
                "cancelled"
            } else {
                "failed"
            };
            // Copy the exact cancellation receipt before the bounded task
            // journal can omit an oversized result.
            let download_effect = match (request.operation.as_str(), &result) {
                ("downloads.clear", Ok(_)) => json!({"clear_statuses":request.arguments["statuses"]}),
                ("downloads.cancel_all", Ok(receipt)) => receipt.clone(),
                ("downloads.delete_file", Ok(_)) => json!({"deleted_file":request.arguments["id"]}),
                _ => Value::Null,
            };
            if let Err(error) = host.update_task(&task_copy, status, Some(result)) {
                eprintln!("management task persistence failed: {}", error.message);
            }
            host.cancellations.lock().unwrap().remove(&task_copy);
            let _ = host.app.emit("management-config-changed", json!({"operation":request.operation,"revision":crate::commands::config::management_revision(),"download_effect":download_effect,"status":status,"resource_id":request.arguments.get("id")}));
        });
        Ok(json!({"task_id":task_id,"status":"queued"}))
    }

    fn list_tasks(&self) -> Value {
        // Return the entire bounded journal, including older tasks still queued
        // behind a slow operation. A latest-100 slice can hide cancellable work.
        task_summaries(&self.tasks.lock().unwrap())
    }

    fn get_task(&self, id: &str) -> Result<Value, Failure> {
        self.tasks.lock().unwrap().iter().find(|task| task.id == id)
            .map(|task| json!(task)).ok_or_else(|| Failure::new("NOT_FOUND", "task not found"))
    }

    fn delete_task(&self, id: &str) -> Result<Value, Failure> {
        self.remove_task_history(history::Selection::One(id))
    }

    fn clear_tasks(&self, statuses: Option<&[String]>) -> Result<Value, Failure> {
        self.remove_task_history(history::Selection::Finished(statuses))
    }

    fn remove_task_history(&self, selection: history::Selection<'_>) -> Result<Value, Failure> {
        let result = history::remove(&self.directory, &mut self.tasks.lock().unwrap(), selection)?;
        if result["deleted_count"].as_u64().unwrap_or(0) > 0 {
            self.notify_tasks_changed("");
        }
        Ok(result)
    }

    fn notify_tasks_changed(&self, id: &str) {
        let _ = self.app.emit("management-task-changed", json!({"id":id}));
    }

    fn begin_task(&self, id: &str) -> Result<bool, Failure> {
        let mut tasks = self.tasks.lock().unwrap();
        if !journal::begin(&self.directory, &mut tasks, id)? { return Ok(false); }
        drop(tasks);
        self.notify_tasks_changed(id);
        Ok(true)
    }

    fn cancel_task(&self, id: &str) -> Result<Value, Failure> {
        let mut tasks = self.tasks.lock().unwrap();
        let index = tasks.iter().position(|task| task.id == id).ok_or_else(|| Failure::new("NOT_FOUND", "task not found"))?;
        if tasks[index].status == "running" && tasks[index].operation == "checkpoints.validate" {
            if !crate::checkpoint_qualification::cancel(id) {
                return Err(Failure::new("VALIDATION_NOT_RUNNING", "validation is preparing or has already finished; query tasks.get and retry cancellation if still running"));
            }
            return Ok(json!({"id":id,"status":"cancellation_requested"}));
        }
        if tasks[index].status == "running" {
            return Err(Failure::new("TASK_RUNNING", "operation has started; use the resource stop/pause command and query tasks.get"));
        }
        if tasks[index].status == "queued" {
            let previous = tasks[index].clone();
            tasks[index].status = "cancelled".into();
            tasks[index].updated_at = crate::commands::telemetry::current_time_ms();
            tasks[index].error = Some(Failure::new("CANCELLED", "cancelled before side effects started"));
            if let Err(error) = persist_tasks(&self.directory, &tasks) { tasks[index] = previous; return Err(error); }
            if let Some(cancellation) = self.cancellations.lock().unwrap().get(id) { cancellation.notify_one(); }
        }
        let result = json!({"id":id,"status":tasks[index].status});
        drop(tasks);
        self.notify_tasks_changed(id);
        Ok(result)
    }

    fn update_task(
        &self,
        id: &str,
        status: &str,
        result: Option<Result<Value, Failure>>,
    ) -> Result<(), Failure> {
        let mut tasks = self.tasks.lock().unwrap();
        let task = tasks
            .iter_mut()
            .find(|task| task.id == id)
            .ok_or_else(|| Failure::new("NOT_FOUND", "task disappeared"))?;
        task.status = status.into();
        task.updated_at = crate::commands::telemetry::current_time_ms();
        match result {
            Some(Ok(value)) => {
                // Completion remains successful even when the full resource snapshot is too large.
                // Keep audit storage bounded; clients can query the resource separately.
                task.result = Some(if value.to_string().len() > 128 * 1024 {
                    json!({"result_omitted":true,"reason":"task snapshot exceeds 128 KiB; query the resource"})
                } else {
                    value
                });
            }
            Some(Err(error)) => task.error = Some(error),
            None => {}
        }
        // Completion describes what actually happened, even when the journal
        // cannot record it. Publish that result instead of hiding it from GUI
        // listeners; never roll back a completed side effect to running.
        let persisted = persist_tasks(&self.directory, &tasks);
        drop(tasks);
        self.notify_tasks_changed(id);
        persisted
    }
}

pub fn start(app: tauri::AppHandle) -> Result<(), String> {
    use fs2::FileExt;
    let data = crate::utils::get_data_dir();
    let directory = transport::ensure_private_dir(&data)?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(directory.join("host.lock"))
        .map_err(|e| e.to_string())?;
    lock.try_lock_exclusive()
        .map_err(|_| "another management host owns this data directory".to_string())?;
    let token = transport::initialize_token(&data)?;
    let mut tasks: Vec<Task> = match std::fs::read(directory.join("tasks.json")) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|e| format!("cannot recover management tasks: {e}"))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e.to_string()),
    };
    for task in &mut tasks {
        if task.status == "running" || task.status == "queued" {
            task.status = "interrupted".into();
            task.updated_at = crate::commands::telemetry::current_time_ms();
            task.error = Some(Failure::new(
                "INTERRUPTED",
                "host exited before recording completion; inspect resource state before retrying",
            ));
        }
    }
    persist_tasks(&directory, &tasks).map_err(|e| e.message)?;
    let host = Arc::new(Host {
        app: app.clone(),
        token: token.clone(),
        directory,
        tasks: Mutex::new(tasks),
        resource_locks: scheduling::ResourceLocks::default(),
        cancellations: Mutex::new(std::collections::HashMap::new()),
        _lock: lock,
    });
    app.manage(host.clone());
    tauri::async_runtime::spawn(async move {
        if hidden_start() {
            let state = app.state::<crate::models::AppState>();
            if let Err(error) = crate::commands::scanner::get_cached_scan(state.clone()).await {
                eprintln!("Management inventory restore failed: {error}");
            }
            if let Err(error) =
                crate::commands::download::restore_download_queue(state, app.clone()).await
            {
                eprintln!("Management download restore failed: {error}");
            }
        }
        if let Err(error) =
            transport::serve(data, token, move |request| host.clone().request(request)).await
        {
            eprintln!("Management listener failed: {error}");
        }
    });
    Ok(())
}

pub fn hidden_start() -> bool {
    std::env::args_os().any(|arg| arg == "--management-service")
}

fn safe_error(mut error: Failure) -> Failure {
    error.message = crate::commands::server::redact_command_secrets(&error.message);
    error.message = error.message.chars().take(4096).collect();
    error
}

#[cfg(test)]
mod task_tests {
    use super::*;

    #[test]
    fn journal_listing_keeps_old_active_tasks_visible_and_omits_heavy_details() {
        let tasks: Vec<_> = (0..200).map(|index| Task {
            id: index.to_string(), operation: "engines.probe_all".into(),
            request_digest: "digest".into(), idempotency_key: None,
            status: if index == 0 { "queued" } else { "succeeded" }.into(),
            created_at: index, updated_at: index, result: Some(json!({"large":"snapshot"})), error: None,
        }).collect();
        let value = task_summaries(&tasks);
        let rows = value.as_array().unwrap();
        assert_eq!(rows.len(), 200);
        assert_eq!(rows[0]["id"], "199");
        assert_eq!(rows[199]["status"], "queued");
        assert!(rows.iter().all(|row| row.get("result").is_none() && row.get("request_digest").is_none()));
    }
}
