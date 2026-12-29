//! Sampling and transitions shared by the GUI and the independent supervisor.
//! Callers check process ownership before publication and own checkpoint side effects.
use super::{
    collect_gpu_and_system, parse_llama_metric_sample, probe_status_is_success, InstanceConfig,
    ModelWorkload, SystemMetrics,
};
use crate::commands::{monitoring, telemetry};
use sysinfo::{Pid, ProcessesToUpdate, System};

pub(super) const HEALTH_FAILURE_THRESHOLD: u32 = 3;

pub(crate) fn new_process_sampler() -> System {
    // Refresh only the PIDs belonging to this instance. Keep a private CPU
    // delta baseline so unrelated monitors cannot reset the sampling window.
    System::new()
}

impl InstanceMonitorSample {
    pub(crate) fn publish(
        self,
        instance_id: &str,
        session: Option<&str>,
        workload: ModelWorkload,
        config: &InstanceConfig,
    ) -> Option<Vec<telemetry::SlotSnapshotRecord>> {
        monitoring::update_metrics(
            instance_id,
            session,
            workload,
            self.system.clone(),
            self.llama.clone(),
        );
        if let Some(slots) = self.qwenox_slots.as_deref() {
            monitoring::observe_qwenox_slots(instance_id, session, slots, self.metrics_ts, false);
        }
        monitoring::observe_prefill_counters(
            instance_id,
            session,
            config.engine_kind,
            self.metrics_clock,
            self.metrics_ts,
            self.prefill_counters,
        );
        let _ = telemetry::record_metric_sample(
            session,
            instance_id,
            &self.system,
            self.llama.as_ref(),
        );
        self.slots
    }
}

pub(crate) fn publish_slots(
    instance_id: &str,
    session: Option<&str>,
    workload: ModelWorkload,
    slots: &[telemetry::SlotSnapshotRecord],
) {
    monitoring::update_slots(
        instance_id,
        session,
        workload,
        slots.len() as u64,
        slots.iter().filter(|slot| slot.is_processing).count() as u64,
    );
    let _ = telemetry::record_slot_snapshots(session, instance_id, slots);
}

pub(crate) struct InstanceMonitorSample {
    pub prefill_counters: Option<crate::commands::prefill::CounterTotals>,
    pub qwenox_slots: Option<Vec<crate::commands::inference_metrics::SlotObservation>>,
    pub metrics_clock: std::time::Instant,
    pub metrics_ts: i64,
    pub system: SystemMetrics,
    pub llama: Option<crate::commands::telemetry::LlamaMetricSample>,
    pub slots: Option<Vec<crate::commands::telemetry::SlotSnapshotRecord>>,
}

pub(crate) fn probe_instance_readiness(
    client: &reqwest::blocking::Client,
    endpoint_base: &str,
    api_key: &str,
) -> bool {
    let authenticated_get = |url: &str| {
        let request = client.get(url).timeout(std::time::Duration::from_secs(2));
        if api_key.is_empty() {
            request
        } else {
            request.header("Authorization", format!("Bearer {api_key}"))
        }
    };
    let probe = |path: &str| {
        authenticated_get(&format!("{endpoint_base}{path}"))
            .send()
            .map(|response| response.status())
    };
    probe_status_is_success(&probe("/health").map_err(|error| error.to_string()))
        || probe_status_is_success(&probe("/v1/models").map_err(|error| error.to_string()))
}

fn fetch_engine_metrics(
    client: &reqwest::blocking::Client,
    endpoint: &str,
    api_key: &str,
    timeout: std::time::Duration,
) -> Option<String> {
    let request = client.get(format!("{endpoint}/metrics")).timeout(timeout);
    let request = if api_key.is_empty() {
        request
    } else {
        request.bearer_auth(api_key)
    };
    request.send().ok()?.error_for_status().ok()?.text().ok()
}

pub(super) fn metric_value(body: &str, key: &str) -> Option<f64> {
    let line = body
        .lines()
        .find(|line| line.split_whitespace().next() == Some(key))?;
    line.split_whitespace()
        .nth(1)?
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
}

pub(super) fn prefill_counters(body: &str) -> Option<crate::commands::prefill::CounterTotals> {
    // Older Gufo builds lack queue counters and include cached input in totals.
    // Only the modern live API supplies the comparable per-poll token deltas.
    let counter = |key| {
        let n = metric_value(body, key)?;
        (n.fract() == 0.0 && n < (1u64 << 53) as f64).then_some(n as u64)
    };
    counter("llamacpp:requests_processing")?;
    counter("llamacpp:requests_deferred")?;
    Some(crate::commands::prefill::CounterTotals {
        prompt: counter("llamacpp:prompt_tokens_total")?,
        generated: counter("llamacpp:tokens_predicted_total")?,
        seconds: metric_value(body, "llamacpp:prompt_seconds_total"),
    })
}

/// Keep inference phase sampling independent from the five-second GPU/SQLite
/// cycle. One bounded request at a time; never publish for a replaced process.
#[allow(clippy::too_many_arguments)]
pub(crate) fn wait_with_inference_sampling(
    client: &reqwest::blocking::Client,
    endpoint_base: &str,
    api_key: &str,
    instance_id: &str,
    session_id: Option<&str>,
    workload: ModelWorkload,
    config: &InstanceConfig,
    iteration_started: std::time::Instant,
    owns_process: impl Fn() -> bool,
) {
    let engine_kind = config.engine_kind;
    let interval = std::time::Duration::from_secs(5);
    if workload != ModelWorkload::Inference {
        std::thread::sleep(interval.saturating_sub(iteration_started.elapsed()));
        return;
    }
    if engine_kind == crate::gufo::EngineKind::Qwenox {
        crate::qwenox::throughput::between(
            client,
            config,
            session_id,
            iteration_started,
            owns_process,
        );
        return;
    }
    if engine_kind == crate::gufo::EngineKind::FastFlowLm {
        std::thread::sleep(interval.saturating_sub(iteration_started.elapsed()));
        return;
    }
    let gufo = engine_kind == crate::gufo::EngineKind::Gufo;
    let mut first = true;
    loop {
        let poll_start = std::time::Instant::now();
        if !owns_process() {
            return;
        }
        let mut poll_slots = true;
        // The enclosing five-second system poll already supplied the first reading.
        if gufo && !first {
            let body = fetch_engine_metrics(
                client,
                endpoint_base,
                api_key,
                std::time::Duration::from_millis(750),
            );
            let clock = std::time::Instant::now();
            let ts = crate::commands::telemetry::current_time_ms();
            if !owns_process() {
                return;
            }
            // Idle Gufo still reports cumulative work, while expensive slot
            // payloads are only needed during activity or the normal slow poll.
            poll_slots = body
                .as_deref()
                .and_then(|b| metric_value(b, "llamacpp:requests_processing"))
                .is_none_or(|n| n > 0.0);
            crate::commands::monitoring::observe_prefill_counters(
                instance_id,
                session_id,
                engine_kind,
                clock,
                ts,
                body.as_deref().and_then(prefill_counters),
            );
        }
        first = false;
        let sampled_at = crate::commands::telemetry::current_time_ms();
        let request = client
            .get(format!("{endpoint_base}/slots"))
            .timeout(std::time::Duration::from_secs(2));
        let request = if api_key.is_empty() {
            request
        } else {
            request.bearer_auth(api_key)
        };
        let response = if poll_slots {
            request.send().ok()
        } else {
            None
        };
        // llama.cpp queues this request behind decode work. The response
        // header arrives just after the slot snapshot, before JSON decoding.
        let llama = engine_kind == crate::gufo::EngineKind::LlamaCpp;
        let observed_at = if llama {
            crate::commands::telemetry::current_time_ms()
        } else {
            sampled_at
        };
        let slots = response
            .filter(|response| response.status().is_success())
            .and_then(|response| response.bytes().ok())
            .and_then(|data| crate::commands::live_rates::regular_samples(&data));
        let mut active = false;
        let mut gufo_timed = false;
        if let Some(slots) = slots.filter(|_| owns_process()) {
            active = slots.iter().any(|slot| slot.processing);
            gufo_timed = gufo
                && slots.iter().any(|s| {
                    s.processing
                        && s.task.is_some()
                        && (s.predicted_ms.is_some() || s.prompt_ms.is_some())
                });
            crate::commands::monitoring::observe_inference_slots(
                instance_id,
                session_id,
                &slots,
                observed_at,
            );
        }
        let remaining = interval.saturating_sub(iteration_started.elapsed());
        if remaining.is_zero() {
            break;
        }
        let delay = if active || gufo {
            remaining.min(std::time::Duration::from_secs(1).saturating_sub(poll_start.elapsed()))
        } else {
            remaining
        };
        crate::commands::live_rates::between_polls(
            client,
            endpoint_base,
            api_key,
            instance_id,
            session_id,
            poll_start,
            delay,
            gufo_timed,
            llama,
            &owns_process,
        );
        if iteration_started.elapsed() >= interval {
            break;
        }
    }
}

pub(crate) fn collect_instance_monitor_sample(
    client: &reqwest::blocking::Client,
    endpoint_base: &str,
    api_key: &str,
    process_system: &mut System,
    pid: u32,
    uptime_secs: u64,
    config: &InstanceConfig,
) -> InstanceMonitorSample {
    let authenticated_get = |url: &str| {
        let request = client.get(url).timeout(std::time::Duration::from_secs(2));
        if api_key.is_empty() {
            request
        } else {
            request.header("Authorization", format!("Bearer {api_key}"))
        }
    };

    let gpu_system = collect_gpu_and_system();
    let companion = (crate::qwenox::enabled(config) && crate::qwenox::status::owned(config))
        .then_some(config.qwenox.api_pid);
    let (process_cpu, process_memory) = sample_processes(process_system, pid, companion);
    let cpu_percent = gpu_system.cpu_percent.unwrap_or(process_cpu);
    let memory_mb = if gpu_system.cpu_percent.is_some() {
        gpu_system.memory_mb.unwrap_or(process_memory)
    } else {
        (process_memory * 10.0).round() / 10.0
    };
    let system = SystemMetrics {
        cpu_percent,
        memory_mb,
        uptime_secs,
        gpu_percent: gpu_system.gpu_percent,
        gpu_temperature_c: gpu_system.gpu_temperature_c,
        gpu_power_w: gpu_system.gpu_power_w,
        gpu_board_power_w: gpu_system.gpu_board_power_w,
        vram_used_mb: gpu_system.vram_used_mb,
        vram_total_mb: gpu_system.vram_total_mb,
        system_cpu_percent: gpu_system.system_cpu_percent,
        system_memory_total_mb: gpu_system.system_memory_total_mb,
        system_memory_used_mb: gpu_system.system_memory_used_mb,
        gpu_vendor: gpu_system.gpu_vendor,
        gpu_name: gpu_system.gpu_name,
    };

    if crate::qwenox::enabled(config) {
        use crate::qwenox::{status, throughput};
        let metrics_ts = crate::commands::telemetry::current_time_ms();
        let health = status::get(client, config, "/health");
        let kv = status::get(client, config, "/kv");
        let live = status::get(client, config, "/metrics/live");
        let pair = kv.as_ref().zip(live.as_ref());
        let qwenox_slots = pair.and_then(|(kv, live)| throughput::observations(kv, live));
        let sample = pair
            .zip(health.as_ref())
            .and_then(|((kv, live), health)| status::measure(config, live, health, kv));
        let slots = kv.as_ref().map(|kv| {
            status::slots(kv)
                .iter()
                .map(|v| {
                    let slot_id = v["id"].as_u64().unwrap_or(0) as u32;
                    let observation = qwenox_slots
                        .as_ref()
                        .and_then(|all| all.iter().find(|s| s.slot == slot_id));
                    crate::commands::telemetry::SlotSnapshotRecord {
                        slot_id,
                        is_processing: v["is_processing"] == true,
                        n_ctx: config.ctx_size,
                        n_past: v["n_past"].as_u64().map(|n| n as u32),
                        task_id: observation.and_then(|s| s.task),
                        cached_tokens: observation.and_then(|s| s.cached),
                        processed_tokens: observation.and_then(|s| s.processed),
                    }
                })
                .collect()
        });
        return InstanceMonitorSample {
            prefill_counters: sample
                .as_ref()
                .map(|v| crate::commands::prefill::CounterTotals {
                    prompt: v.prompt_tokens,
                    generated: v.gen_tokens,
                    seconds: None,
                }),
            metrics_clock: std::time::Instant::now(),
            metrics_ts,
            system,
            llama: sample,
            slots,
            qwenox_slots,
        };
    }

    let body = fetch_engine_metrics(
        client,
        endpoint_base,
        api_key,
        std::time::Duration::from_secs(2),
    );
    let metrics_clock = std::time::Instant::now();
    let metrics_ts = crate::commands::telemetry::current_time_ms();
    let counters = body.as_deref().and_then(prefill_counters);
    let llama = body
        .as_deref()
        .and_then(|body| parse_llama_metric_sample(body).ok());
    let slots = authenticated_get(&format!("{endpoint_base}/slots"))
        .send()
        .ok()
        .filter(|response| response.status().is_success())
        .and_then(|response| response.json::<Vec<serde_json::Value>>().ok())
        .map(|values| {
            values
                .iter()
                .enumerate()
                .map(
                    |(index, value)| crate::commands::telemetry::SlotSnapshotRecord {
                        slot_id: value
                            .get("id")
                            .and_then(|item| item.as_u64())
                            .unwrap_or(index as u64) as u32,
                        is_processing: value
                            .get("is_processing")
                            .and_then(|item| item.as_bool())
                            .unwrap_or(false),
                        n_ctx: value
                            .get("n_ctx")
                            .and_then(|item| item.as_u64())
                            .unwrap_or(0) as u32,
                        n_past: value
                            .get("n_past")
                            .and_then(|item| item.as_u64())
                            .map(|item| item as u32),
                        task_id: value.get("id_task").and_then(|item| item.as_u64()),
                        cached_tokens: value
                            .get("n_prompt_tokens_cache")
                            .and_then(|item| item.as_u64()),
                        processed_tokens: value
                            .get("n_prompt_tokens_processed")
                            .and_then(|item| item.as_u64()),
                    },
                )
                .collect()
        });

    InstanceMonitorSample {
        prefill_counters: counters,
        metrics_clock,
        metrics_ts,
        qwenox_slots: None,
        system,
        llama,
        slots,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HealthTransition {
    None,
    Ready,
    Failed,
}

pub(crate) fn advance_health_state(
    ready: bool,
    initial_grace_expired: bool,
    health_failures: &mut u32,
    last_health_ready: &mut Option<bool>,
) -> HealthTransition {
    if ready {
        *health_failures = 0;
        if *last_health_ready != Some(true) {
            *last_health_ready = Some(true);
            return HealthTransition::Ready;
        }
        return HealthTransition::None;
    }

    *health_failures = health_failures.saturating_add(1);
    let recovered_service_failed = *last_health_ready == Some(true);
    if *health_failures >= HEALTH_FAILURE_THRESHOLD
        && (recovered_service_failed || (*last_health_ready).is_none() && initial_grace_expired)
    {
        *last_health_ready = Some(false);
        *health_failures = 0;
        return HealthTransition::Failed;
    }
    HealthTransition::None
}

pub(super) fn get_process_metrics(sys: &mut System, pid: u32) -> (f32, f64) {
    sample_processes(sys, pid, None)
}

fn sample_processes(sys: &mut System, pid: u32, companion: Option<u32>) -> (f32, f64) {
    let pids = [
        Pid::from_u32(pid),
        Pid::from_u32(companion.unwrap_or_default()),
    ];
    let count = if companion.is_some_and(|other| other != 0 && other != pid) {
        2
    } else {
        1
    };
    let targets = &pids[..count];
    sys.refresh_processes(ProcessesToUpdate::Some(targets), true);
    // Initialize the core inventory once per sampler. Host CPU load is
    // already measured by the shared system sampler.
    if sys.cpus().is_empty() {
        sys.refresh_cpu_all();
    }
    let cores = sys.cpus().len();
    targets
        .iter()
        .filter_map(|id| sys.process(*id))
        .fold((0.0, 0.0), |(cpu, memory), process| {
            let normalized = if cores == 0 {
                0.0
            } else {
                process.cpu_usage() / cores as f32
            };
            (
                cpu + normalized,
                memory + process.memory() as f64 / (1024.0 * 1024.0),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paired_sampling_counts_distinct_processes_once() {
        let pid = std::process::id();
        let mut sampler = new_process_sampler();
        for extra in [Some(pid), Some(0), None] {
            let (_, memory) = sample_processes(&mut sampler, pid, extra);
            assert_eq!(sampler.processes().len(), 1);
            assert_eq!(
                memory,
                sampler.process(Pid::from_u32(pid)).unwrap().memory() as f64 / 1048576.0
            );
        }
        #[cfg(windows)]
        let mut child = std::process::Command::new("ping")
            .args(["-n", "6", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        #[cfg(not(windows))]
        let mut child = std::process::Command::new("sleep")
            .arg("6")
            .spawn()
            .unwrap();
        let (cpu, memory) = sample_processes(&mut sampler, pid, Some(child.id()));
        let _ = child.kill();
        let _ = child.wait();
        assert!(cpu.is_finite());
        assert_eq!(sampler.processes().len(), 2);
        let bytes: u64 = sampler.processes().values().map(|p| p.memory()).sum();
        assert_eq!(memory, bytes as f64 / 1048576.0);
    }

    #[test]
    fn process_sampler_does_not_inventory_unrelated_processes() {
        let mut sampler = new_process_sampler();
        assert!(sampler.processes().is_empty());
        let (cpu, memory) = get_process_metrics(&mut sampler, std::process::id());
        assert!(cpu.is_finite() && memory > 0.0);
        assert_eq!(sampler.processes().len(), 1);
        assert!(!sampler.cpus().is_empty());
    }
}
