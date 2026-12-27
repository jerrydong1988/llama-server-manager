pub mod adlx;
pub mod app_update;
mod atomic_counter;
pub mod autostart;
pub mod checkpoint;
pub mod cluster;
pub mod cluster_mdns;
pub mod cluster_network;
pub mod cluster_ssh;
pub mod config;
pub mod download;
pub mod engine_capabilities;
pub(crate) mod gufo_requests;
pub(crate) mod inference_metrics;
pub(crate) mod live_rates;
pub(crate) mod flm_pulse;
pub mod model_inventory;
pub mod monitoring;
pub mod nvml;
pub(crate) mod prefill;
pub mod proxy;
pub(crate) mod proxy_admission;
pub(crate) mod proxy_listener;
mod proxy_protocol;
pub(crate) mod proxy_runtime;
pub(crate) mod proxy_usage;
pub mod scanner;
pub mod server;
pub mod telemetry;
pub(crate) mod usage_budgets;
mod usage_diagnostics;
mod usage_health;
mod usage_histogram;
pub(crate) mod usage_performance;
mod usage_protocol;
mod usage_quota;
pub(crate) mod usage_requests;
pub(crate) mod usage_store;
pub mod vector_metrics;

pub(crate) fn collect_gpu_metrics_guarded<T>(
    tag: &str,
    ensure_loaded: fn() -> bool,
    try_collect: unsafe fn() -> Option<T>,
) -> Option<T> {
    if !ensure_loaded() {
        return None;
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe { try_collect() }));
    match result {
        Ok(r) => r,
        Err(e) => {
            let msg = if let Some(s) = e.downcast_ref::<String>() {
                s.clone()
            } else if let Some(s) = e.downcast_ref::<&str>() {
                s.to_string()
            } else {
                "?".to_string()
            };
            eprintln!("[{tag}] PANIC: {msg}");
            None
        }
    }
}
