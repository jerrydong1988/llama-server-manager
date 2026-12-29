use super::inference_metrics::{
    InferenceThroughput, InferenceTracker, LogObservation, SlotObservation,
};
use crate::commands::telemetry::LlamaMetricSample;
use crate::models::{AppState, SystemMetrics};
use crate::vector_policy::ModelWorkload;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tauri::{Emitter, Manager};

const FRAME_INTERVAL_MS: i64 = 1_000;
const FRAME_RETENTION: usize = 3_600;
const MAX_VECTOR_EVENTS: usize = 10_000;
// llama-server emits rolling task timings roughly every three seconds, while the
// detached runtime bridge also reports on a three-second cadence. Keep the last
// task sample alive across both schedules so an unlucky phase offset cannot make
// an active request fall back to the zero-valued /metrics gauge.
const TASK_FRESHNESS_MS: i64 = 5_000;
const METRIC_FRESHNESS_MS: i64 = 8_000;
const SYSTEM_FRESHNESS_MS: i64 = 15_000;
const VECTOR_WINDOW_MS: i64 = 3_000;
const VECTOR_MATCH_TIME_BUCKET_MS: i64 = 500;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitoringFrame {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine_interval: Option<EngineInterval>,
    #[serde(default)]
    pub inference: Option<InferenceThroughput>,
    pub instance_id: String,
    pub session_id: Option<String>,
    pub session_started_at: i64,
    pub ts: i64,
    pub workload: String,
    pub state: String,
    pub throughput: Option<f64>,
    pub throughput_unit: String,
    pub output_tokens_per_second: Option<f64>,
    pub input_tokens_per_second: Option<f64>,
    pub items_per_second: Option<f64>,
    pub active_requests: u64,
    pub queued_requests: u64,
    pub slot_capacity: Option<u64>,
    pub busy_slots: Option<u64>,
    pub average_latency_ms: Option<f64>,
    pub success_rate: Option<f64>,
    pub source: String,
    pub data_age_ms: u64,
    pub system: Option<SystemMetrics>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineInterval {
    proposed: Option<u64>,
    accepted: Option<u64>,
    rounds: Option<u64>,
    queue_ms: Option<f64>,
    device_lost: Option<u64>,
}

impl EngineInterval {
    fn between(old: &LlamaMetricSample, new: &LlamaMetricSample) -> Option<Self> {
        let before = old.engine_counters;
        let after = new.engine_counters;
        let delta = |a: Option<u64>, b: Option<u64>| b?.checked_sub(a?);
        let queue_ms = delta(before.engine_queue_count, after.engine_queue_count)
            .filter(|count| *count > 0).and_then(|count| {
                let elapsed = after.engine_queue_seconds_total? - before.engine_queue_seconds_total?;
                (elapsed >= 0.0).then_some(1000.0 * elapsed / count as f64)
            });
        let window = Self {
            proposed: delta(before.draft_proposed_total, after.draft_proposed_total),
            accepted: delta(before.draft_accepted_total, after.draft_accepted_total),
            rounds: delta(before.draft_rounds_total, after.draft_rounds_total),
            device_lost: delta(before.device_lost_total, after.device_lost_total),
            queue_ms,
        };
        (window.proposed.is_some() || window.device_lost.is_some() || queue_ms.is_some()).then_some(window)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VectorMetricSource {
    Log,
    Proxy,
}

#[derive(Debug, Clone)]
struct Timed<T> {
    value: T,
    ts: i64,
}

#[derive(Debug, Clone, Copy)]
struct TaskSnapshot {
    active: u64,
    throughput: f64,
}

#[derive(Debug, Clone, Copy)]
struct SlotSnapshot {
    capacity: u64,
    busy: u64,
}

#[derive(Debug, Clone)]
struct VectorLiveEvent {
    source: VectorMetricSource,
    completed_at: i64,
    item_count: u64,
    input_tokens: Option<u64>,
    duration_ms: f64,
    succeeded: bool,
}

fn aggregate_completed_input_tps(events: &[&VectorLiveEvent]) -> Option<f64> {
    let mut input_tokens = 0_u64;
    let mut earliest_start = i64::MAX;
    let mut latest_end = i64::MIN;
    for event in events {
        let Some(tokens) = event.input_tokens.filter(|tokens| *tokens > 0) else {
            continue;
        };
        if !event.duration_ms.is_finite() || event.duration_ms <= 0.0 {
            continue;
        }
        let duration_ms = event.duration_ms.ceil().min(i64::MAX as f64) as i64;
        let started_at = event.completed_at.saturating_sub(duration_ms);
        input_tokens = input_tokens.saturating_add(tokens);
        earliest_start = earliest_start.min(started_at);
        latest_end = latest_end.max(event.completed_at);
    }
    let observed_ms = latest_end.saturating_sub(earliest_start);
    (input_tokens > 0 && observed_ms > 0)
        .then_some(input_tokens as f64 / (observed_ms as f64 / 1_000.0))
}

fn vector_duration_bucket(duration_ms: f64) -> i32 {
    let normalized = if duration_ms.is_finite() {
        duration_ms.max(0.0) + 200.0
    } else {
        200.0
    };
    (normalized.ln() / 1.25_f64.ln()).floor() as i32
}

fn deduplicated_vector_rate_events<'a>(
    proxy_events: &[&'a VectorLiveEvent],
    log_events: &[&'a VectorLiveEvent],
) -> Vec<&'a VectorLiveEvent> {
    let mut candidates = HashMap::<(u64, i64, i32), Vec<usize>>::new();
    for (index, event) in proxy_events.iter().enumerate() {
        candidates
            .entry((
                event.item_count,
                event.completed_at.div_euclid(VECTOR_MATCH_TIME_BUCKET_MS),
                vector_duration_bucket(event.duration_ms),
            ))
            .or_default()
            .push(index);
    }

    let mut rate_events = proxy_events.to_vec();
    for log_event in log_events {
        let time_bucket = log_event
            .completed_at
            .div_euclid(VECTOR_MATCH_TIME_BUCKET_MS);
        let duration_bucket = vector_duration_bucket(log_event.duration_ms);
        let mut duplicate: Option<((u64, i64, i32), usize, usize)> = None;
        for candidate_time in (time_bucket - 4)..=(time_bucket + 4) {
            for candidate_duration in (duration_bucket - 2)..=(duration_bucket + 2) {
                let key = (log_event.item_count, candidate_time, candidate_duration);
                let Some(indices) = candidates.get(&key) else {
                    continue;
                };
                for (position, index) in indices.iter().copied().enumerate() {
                    let proxy_event = proxy_events[index];
                    let matches = proxy_event.completed_at.abs_diff(log_event.completed_at)
                        <= 2_000
                        && (proxy_event.duration_ms - log_event.duration_ms).abs()
                            <= proxy_event.duration_ms.abs().max(1.0) * 0.25 + 50.0;
                    let is_earlier = match duplicate.as_ref() {
                        Some((_, _, best_index)) => index < *best_index,
                        None => true,
                    };
                    if matches && is_earlier {
                        duplicate = Some((key, position, index));
                    }
                }
            }
        }
        if let Some((key, position, _)) = duplicate {
            candidates.get_mut(&key).unwrap().remove(position);
        } else {
            rate_events.push(*log_event);
        }
    }
    rate_events
}

struct InstanceMonitoringState {
    inference: InferenceTracker,
    qwenox_slot_ids: std::collections::BTreeMap<u64,u32>,
    // Display-only observations never enter the timeline or SQLite.
    live: super::live_rates::LiveMeter,
    prefill_counters: super::prefill::PrefillCounters,
    instance_id: String,
    session_id: Option<String>,
    workload: ModelWorkload,
    registered_at: i64,
    frame_loop_owner: Option<Arc<crate::models::InstanceProcess>>,
    system: Option<Timed<SystemMetrics>>,
    llama: Option<Timed<LlamaMetricSample>>,
    engine_interval: Option<EngineInterval>,
    tasks: Option<Timed<TaskSnapshot>>,
    slots: Option<Timed<SlotSnapshot>>,
    vector_events: VecDeque<VectorLiveEvent>,
    timeline: VecDeque<MonitoringFrame>,
}

impl InstanceMonitoringState {
    fn new(instance_id: &str, session_id: Option<&str>, workload: ModelWorkload, now: i64) -> Self {
        Self {
            inference: InferenceTracker::default(),
            qwenox_slot_ids: Default::default(),
            live: Default::default(),
            prefill_counters: Default::default(),
            instance_id: instance_id.to_string(),
            session_id: session_id.map(ToString::to_string),
            workload,
            registered_at: now,
            frame_loop_owner: None,
            system: None,
            llama: None,
            engine_interval: None,
            tasks: None,
            slots: None,
            vector_events: VecDeque::new(),
            timeline: VecDeque::with_capacity(FRAME_RETENTION),
        }
    }

    fn reset_session(
        &mut self,
        session_id: Option<&str>,
        workload: ModelWorkload,
        now: i64,
        force: bool,
    ) {
        let next_session = session_id.map(ToString::to_string);
        if !force && self.session_id == next_session && self.workload == workload {
            return;
        }
        self.session_id = next_session;
        self.workload = workload;
        self.registered_at = now.max(self.registered_at.saturating_add(1));
        self.system = None;
        self.inference = InferenceTracker::default();
        self.qwenox_slot_ids.clear();
        self.live = Default::default();
        self.prefill_counters = Default::default();
        self.llama = None;
        self.engine_interval = None;
        self.tasks = None;
        self.slots = None;
        self.vector_events.clear();
        self.timeline.clear();
    }

    fn push_frame(&mut self, mut frame: MonitoringFrame) {
        if self.timeline.back().map(|item| item.ts) == Some(frame.ts) {
            // A later observation in the same canonical second can already have
            // aged a pulse out of its short bridge buffer. Preserve that prefix.
            let old = self.timeline.pop_back().and_then(|f| f.inference);
            if let (Some(mut old), Some(new)) = (old, frame.inference.as_mut()) {
                if let Some(first) = new.instance_prefill.first() {
                    old.instance_prefill
                        .retain(|p| p.ts < first.ts && p.basis == first.basis);
                    old.instance_prefill.append(&mut new.instance_prefill);
                    new.instance_prefill = old.instance_prefill;
                }
            }
        }
        // Keep current task details for hydration, but not thousands of copies.
        if let Some(inference) = self
            .timeline
            .back_mut()
            .and_then(|frame| frame.inference.as_mut())
        {
            inference.tasks.clear();
            // Consecutive bridge frames overlap so the slower GUI never skips
            // a one-second Gufo pulse. Keep each interval once in retained history.
            if let Some(next) = frame
                .inference
                .as_ref()
                .and_then(|i| i.instance_prefill.first())
            {
                inference
                    .instance_prefill
                    .retain(|point| point.ts < next.ts);
            }
        }
        self.timeline.push_back(frame);
        while self.timeline.len() > FRAME_RETENTION {
            self.timeline.pop_front();
        }
    }

    fn trim_vector_events(&mut self, now: i64) {
        let oldest = now.saturating_sub(60_000);
        while self
            .vector_events
            .front()
            .is_some_and(|event| event.completed_at < oldest)
        {
            self.vector_events.pop_front();
        }
    }

    fn build_frame(&mut self, now: i64) -> MonitoringFrame {
        self.trim_vector_events(now);
        let frame_ts = now - now.rem_euclid(FRAME_INTERVAL_MS);
        let task_fresh = self
            .tasks
            .as_ref()
            .filter(|item| is_fresh(item.ts, now, TASK_FRESHNESS_MS));
        let llama_fresh = self
            .llama
            .as_ref()
            .filter(|item| is_fresh(item.ts, now, METRIC_FRESHNESS_MS));
        let slots_fresh = self
            .slots
            .as_ref()
            .filter(|item| is_fresh(item.ts, now, METRIC_FRESHNESS_MS));
        let system_fresh = self
            .system
            .as_ref()
            .filter(|item| is_fresh(item.ts, now, SYSTEM_FRESHNESS_MS));

        let active_requests = task_fresh
            .map(|item| item.value.active)
            .or_else(|| llama_fresh.map(|item| item.value.requests_processing))
            .unwrap_or(0);
        let queued_requests = llama_fresh
            .map(|item| item.value.requests_deferred)
            .unwrap_or(0);
        let slot_capacity = slots_fresh.map(|item| item.value.capacity);
        let busy_slots = slots_fresh.map(|item| item.value.busy);

        let recent_events = self
            .vector_events
            .iter()
            .filter(|event| event.completed_at >= now.saturating_sub(VECTOR_WINDOW_MS))
            .collect::<Vec<_>>();
        let proxy_events = recent_events
            .iter()
            .copied()
            .filter(|event| event.source == VectorMetricSource::Proxy)
            .collect::<Vec<_>>();
        let log_events = recent_events
            .iter()
            .copied()
            .filter(|event| event.source == VectorMetricSource::Log)
            .collect::<Vec<_>>();
        let rate_events = deduplicated_vector_rate_events(&proxy_events, &log_events);

        let items_per_second = self.workload.is_vector().then(|| {
            rate_events
                .iter()
                .map(|event| event.item_count as f64)
                .sum::<f64>()
                / (VECTOR_WINDOW_MS as f64 / 1_000.0)
        });
        let average_latency_ms = average_value(
            rate_events
                .iter()
                .map(|event| event.duration_ms)
                .filter(|value| value.is_finite() && *value >= 0.0),
        );
        let success_rate = (!rate_events.is_empty()).then(|| {
            rate_events.iter().filter(|event| event.succeeded).count() as f64
                / rate_events.len() as f64
                * 100.0
        });
        let completed_input_tps = aggregate_completed_input_tps(&log_events);

        let mut source = "unavailable";
        let output_tokens_per_second = if self.workload == ModelWorkload::Inference {
            if active_requests == 0 {
                source = "idle";
                Some(0.0)
            } else if let Some(tasks) = task_fresh.filter(|item| item.value.throughput > 0.0) {
                source = "task";
                Some(tasks.value.throughput)
            } else if let Some(llama) = llama_fresh {
                source = "llama";
                Some(llama.value.tokens_per_sec.max(0.0))
            } else {
                None
            }
        } else {
            None
        };
        let input_tokens_per_second = if self.workload.is_vector() {
            if active_requests > 0 {
                if let Some(llama) = llama_fresh {
                    source = "llama";
                    Some(llama.value.prompt_tokens_per_sec.max(0.0))
                } else if let Some(tasks) = task_fresh.filter(|item| item.value.throughput > 0.0) {
                    source = "task";
                    Some(tasks.value.throughput)
                } else {
                    None
                }
            } else if let Some(value) = completed_input_tps {
                source = "vector-log";
                Some(value)
            } else {
                source = "idle";
                Some(0.0)
            }
        } else {
            llama_fresh.map(|item| item.value.prompt_tokens_per_sec.max(0.0))
        };

        let throughput = if self.workload == ModelWorkload::Inference {
            output_tokens_per_second
        } else {
            input_tokens_per_second
        };
        let vector_activity = self.workload.is_vector()
            && (items_per_second.unwrap_or(0.0) > 0.0
                || input_tokens_per_second.unwrap_or(0.0) > 0.0);
        let has_fresh_data = task_fresh.is_some()
            || llama_fresh.is_some()
            || slots_fresh.is_some()
            || system_fresh.is_some();
        let state = if active_requests > 0 || vector_activity {
            "active"
        } else if has_fresh_data {
            "idle"
        } else if now.saturating_sub(self.registered_at) < SYSTEM_FRESHNESS_MS {
            "warming"
        } else {
            "unavailable"
        };
        let newest_ts = [
            self.system.as_ref().map(|item| item.ts),
            self.llama.as_ref().map(|item| item.ts),
            self.tasks.as_ref().map(|item| item.ts),
            self.slots.as_ref().map(|item| item.ts),
        ]
        .into_iter()
        .flatten()
        .max();

        MonitoringFrame {
            engine_interval: llama_fresh.and(self.engine_interval.clone()),
            inference: (self.workload == ModelWorkload::Inference).then(|| {
                let mut inference = self.inference.snapshot(
                    now,
                    slots_fresh
                        .map(|item| item.value.busy)
                        .or_else(|| task_fresh.map(|item| item.value.active))
                        .or_else(|| llama_fresh.map(|item| item.value.requests_processing)),
                );
                inference.instance_prefill = self.prefill_counters.recent(now);
                inference
            }),
            instance_id: self.instance_id.clone(),
            session_id: self.session_id.clone(),
            session_started_at: self.registered_at,
            ts: frame_ts,
            workload: self.workload.as_str().to_string(),
            state: state.to_string(),
            throughput,
            throughput_unit: if self.workload == ModelWorkload::Inference {
                "tok/s"
            } else {
                "input tok/s"
            }
            .to_string(),
            output_tokens_per_second,
            input_tokens_per_second,
            items_per_second,
            active_requests,
            queued_requests,
            slot_capacity,
            busy_slots,
            average_latency_ms,
            success_rate,
            source: source.to_string(),
            data_age_ms: newest_ts
                .map(|timestamp| now.saturating_sub(timestamp) as u64)
                .unwrap_or_else(|| now.saturating_sub(self.registered_at) as u64),
            system: system_fresh.map(|item| item.value.clone()),
        }
    }
}

type SharedMonitoringState = Arc<Mutex<InstanceMonitoringState>>;

static MONITORING: LazyLock<Mutex<HashMap<String, SharedMonitoringState>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn is_fresh(timestamp: i64, now: i64, maximum_age: i64) -> bool {
    timestamp <= now && now.saturating_sub(timestamp) <= maximum_age
}

fn average_value(values: impl Iterator<Item = f64>) -> Option<f64> {
    let (total, count) = values.fold((0.0, 0_u64), |(total, count), value| {
        (total + value, count + 1)
    });
    (count > 0).then_some(total / count as f64)
}

fn current_time_ms() -> i64 {
    crate::commands::telemetry::current_time_ms()
}

fn with_state(
    instance_id: &str,
    session_id: Option<&str>,
    workload: ModelWorkload,
    update: impl FnOnce(&mut InstanceMonitoringState),
) {
    let now = current_time_ms();
    let shared = {
        let mut registry = MONITORING.lock().unwrap();
        registry
            .entry(instance_id.to_string())
            .or_insert_with(|| {
                Arc::new(Mutex::new(InstanceMonitoringState::new(
                    instance_id,
                    session_id,
                    workload,
                    now,
                )))
            })
            .clone()
    };
    let mut state = shared.lock().unwrap();
    if session_id.is_some() || state.session_id.is_none() {
        state.reset_session(session_id, workload, now, false);
    } else if state.workload != workload {
        let existing_session = state.session_id.clone();
        state.reset_session(existing_session.as_deref(), workload, now, false);
    }
    update(&mut state);
}

pub(crate) fn observe_inference_log(
    instance_id: &str,
    session_id: Option<&str>,
    slot: u32,
    task: u64,
    observation: LogObservation,
) {
    with_inference_state(instance_id, session_id, |state| {
        let now = current_time_ms();
        state.live.tracker.log(slot, task, observation.clone(), now);
        state.inference.log(slot, task, observation, now);
    });
}

pub(crate) fn observe_qwenox_slots(
    id: &str, session: Option<&str>, slots: &[SlotObservation], sampled_at: i64, live_only: bool,
) {
    with_inference_state(id, session, |state| {
        for slot in slots {
            if let Some(task) = slot.task {
                state.qwenox_slot_ids.insert(task, slot.slot);
            }
        }
        while state.qwenox_slot_ids.len() > 64 { state.qwenox_slot_ids.pop_first(); }
        state.live.tracker.qwenox_slots(slots, sampled_at);
        if !live_only { state.inference.qwenox_slots(slots, sampled_at); }
    });
}

pub(crate) fn qwenox_task_slot(id: &str, session: Option<&str>, task: u32) -> Option<u32> {
    let shared = MONITORING.lock().ok()?.get(id)?.clone();
    let state = shared.lock().ok()?;
    if state.session_id.as_deref() != session { return None; }
    state.qwenox_slot_ids.get(&u64::from(task)).copied()
}

pub(crate) fn observe_inference_slots(
    instance_id: &str,
    session_id: Option<&str>,
    slots: &[SlotObservation],
    sampled_at: i64,
) {
    with_inference_state(instance_id, session_id, |state| {
        state.live.tracker.slots(slots, sampled_at);
        state.inference.slots(slots, sampled_at);
    });
}

pub(crate) fn live_slot_sample(
    instance_id: &str,
    session_id: Option<&str>,
    slots: &[SlotObservation],
    at: i64,
) {
    with_inference_state(instance_id, session_id, |state| state.live.tracker.slots(slots, at));
}

pub(crate) fn live_completion(
    instance_id: &str, session_id: Option<&str>, completion: super::live_rates::Completion,
) {
    with_inference_state(instance_id, session_id, |state| state.live.completed = Some(completion));
}

pub(crate) fn observe_flm_phase(id: &str, session: Option<&str>, event: super::live_rates::FlmEvent) {
    with_inference_state(id, session, |state| state.live.flm_event(event, current_time_ms()));
}

// A busy sampler must never stall a streaming response. Missing a display
// sample is harmless: the next event carries cumulative counts.
pub(crate) fn try_live_stream(id: &str, session: &str, update: impl FnOnce(&mut super::live_rates::LiveMeter)) {
    let Some(shared) = MONITORING.try_lock().ok().and_then(|m| m.get(id).cloned()) else { return; };
    let Ok(mut state) = shared.try_lock() else { return };
    if state.session_id.as_deref() == Some(session) && state.workload == ModelWorkload::Inference {
        update(&mut state.live);
    }
}
pub(crate) fn needs_fast_sample(instance_id: &str, session_id: Option<&str>) -> bool {
    if !super::live_rates::watching() {
        return false;
    }
    let Some(shared) = MONITORING.lock().unwrap().get(instance_id).cloned() else { return false };
    let state = shared.lock().unwrap();
    state.session_id.as_deref() == session_id && state.live.needs_slot_sample(current_time_ms())
}

pub(crate) fn live_views(running: &[(String, u32)]) -> Vec<super::live_rates::LiveView> {
    let now = current_time_ms();
    running.iter().filter_map(|(id, pid)| {
        let shared = MONITORING.lock().unwrap().get(id).cloned()?;
        let state = shared.lock().unwrap();
        if state.workload != ModelWorkload::Inference {
            return None;
        }
        let hint = state.slots.as_ref().filter(|s| is_fresh(s.ts, now, METRIC_FRESHNESS_MS))
            .map(|s| s.value.busy)
            .or_else(|| state.tasks.as_ref().filter(|s| is_fresh(s.ts, now, TASK_FRESHNESS_MS))
                .map(|s| s.value.active));
        state.live.view(id, *pid, state.session_id.as_deref(), now, hint)
    }).collect()
}

fn with_inference_state(
    instance_id: &str,
    session_id: Option<&str>,
    update: impl FnOnce(&mut InstanceMonitoringState),
) {
    let shared = MONITORING
        .lock()
        .unwrap()
        .entry(instance_id.to_string())
        .or_insert_with(|| {
            Arc::new(Mutex::new(InstanceMonitoringState::new(
                instance_id,
                session_id,
                ModelWorkload::Inference,
                current_time_ms(),
            )))
        })
        .clone();
    let mut state = shared.lock().unwrap();
    // Delayed observations may not reset a replacement process's session.
    if state.session_id.as_deref() == session_id && state.workload == ModelWorkload::Inference {
        update(&mut state);
    }
}

pub(crate) fn observe_prefill_counters(
    instance_id: &str,
    session_id: Option<&str>,
    kind: crate::gufo::EngineKind,
    clock: std::time::Instant,
    ts: i64,
    counters: Option<super::prefill::CounterTotals>,
) {
    let Some(shared) = MONITORING.lock().unwrap().get(instance_id).cloned() else {
        return;
    };
    let mut state = shared.lock().unwrap();
    if state.session_id.as_deref() == session_id && state.workload == ModelWorkload::Inference {
        state.prefill_counters.observe(kind, clock, ts, counters);
    }
}

pub fn update_metrics(
    instance_id: &str,
    session_id: Option<&str>,
    workload: ModelWorkload,
    system: SystemMetrics,
    llama: Option<LlamaMetricSample>,
) {
    let now = current_time_ms();
    with_state(instance_id, session_id, workload, |state| {
        state.system = Some(Timed {
            value: system,
            ts: now,
        });
        state.engine_interval = state.llama.as_ref().filter(|prev| is_fresh(prev.ts, now, METRIC_FRESHNESS_MS))
            .zip(llama.as_ref()).and_then(|(prev, next)| EngineInterval::between(&prev.value, next));
        state.llama = llama.map(|value| Timed { value, ts: now });
    });
}

pub fn update_tasks(
    instance_id: &str,
    session_id: Option<&str>,
    workload: ModelWorkload,
    active: u64,
    throughput: f64,
) {
    let now = current_time_ms();
    with_state(instance_id, session_id, workload, |state| {
        state.tasks = Some(Timed {
            value: TaskSnapshot {
                active,
                throughput: throughput.max(0.0),
            },
            ts: now,
        });
    });
}

pub fn update_slots(
    instance_id: &str,
    session_id: Option<&str>,
    workload: ModelWorkload,
    capacity: u64,
    busy: u64,
) {
    let now = current_time_ms();
    with_state(instance_id, session_id, workload, |state| {
        state.slots = Some(Timed {
            value: SlotSnapshot { capacity, busy },
            ts: now,
        });
    });
}

#[allow(clippy::too_many_arguments)]
pub fn record_vector_activity(
    instance_id: &str,
    session_id: Option<&str>,
    workload: ModelWorkload,
    source: VectorMetricSource,
    completed_at: i64,
    item_count: u64,
    input_tokens: Option<u64>,
    duration_ms: f64,
    succeeded: bool,
) {
    if !workload.is_vector() {
        return;
    }
    with_state(instance_id, session_id, workload, |state| {
        state.vector_events.push_back(VectorLiveEvent {
            source,
            completed_at,
            item_count,
            input_tokens,
            duration_ms,
            succeeded,
        });
        while state.vector_events.len() > MAX_VECTOR_EVENTS {
            state.vector_events.pop_front();
        }
        state.trim_vector_events(current_time_ms());
    });
}

fn sample_frame(instance_id: &str, now: i64) -> Option<MonitoringFrame> {
    let shared = MONITORING.lock().unwrap().get(instance_id).cloned()?;
    let mut state = shared.lock().unwrap();
    let frame = state.build_frame(now);
    state.push_frame(frame.clone());
    Some(frame)
}

pub(crate) fn capture_frame(instance_id: &str) -> Option<MonitoringFrame> {
    sample_frame(instance_id, current_time_ms())
}

/// A status read can observe a whole phase between two three-second
/// heartbeats. Retain its canonical frame, but never let a delayed read
/// establish a session, replace a session or take over a GUI-owned timeline.
pub(crate) fn record_status_frame(frame: &MonitoringFrame) -> bool {
    let Some(session) = &frame.session_id else { return false };
    let Some(shared) = MONITORING.lock().unwrap().get(&frame.instance_id).cloned() else {
        return false;
    };
    let mut state = shared.lock().unwrap();
    if state.frame_loop_owner.is_some() || state.session_id.as_ref() != Some(session)
        || state.timeline.back().is_some_and(|latest| latest.ts >= frame.ts)
    {
        return false;
    }
    state.push_frame(frame.clone());
    true
}

pub(crate) fn ingest_external_frame(frame: MonitoringFrame) -> bool {
    let workload = ModelWorkload::from_storage(&frame.workload);
    let shared = {
        let mut registry = MONITORING.lock().unwrap();
        registry
            .entry(frame.instance_id.clone())
            .or_insert_with(|| {
                Arc::new(Mutex::new(InstanceMonitoringState::new(
                    &frame.instance_id,
                    frame.session_id.as_deref(),
                    workload,
                    frame.session_started_at,
                )))
            })
            .clone()
    };
    let mut state = shared.lock().unwrap();
    if state.session_id != frame.session_id {
        state.reset_session(
            frame.session_id.as_deref(),
            workload,
            frame.session_started_at,
            true,
        );
    }
    if state
        .timeline
        .back()
        .is_none_or(|latest| latest.ts < frame.ts)
    {
        state.push_frame(frame);
        true
    } else {
        false
    }
}

pub(crate) fn remove_instance(instance_id: &str) {
    MONITORING.lock().unwrap().remove(instance_id);
}

pub fn start_frame_loop(
    instance_id: String,
    owner: Arc<crate::models::InstanceProcess>,
    session_id: Option<String>,
    workload: ModelWorkload,
    app: tauri::AppHandle,
) {
    let should_start = {
        let now = current_time_ms();
        let shared = {
            let mut registry = MONITORING.lock().unwrap();
            registry
                .entry(instance_id.clone())
                .or_insert_with(|| {
                    Arc::new(Mutex::new(InstanceMonitoringState::new(
                        &instance_id,
                        session_id.as_deref(),
                        workload,
                        now,
                    )))
                })
                .clone()
        };
        let mut state = shared.lock().unwrap();
        let same_process = state.frame_loop_owner.as_deref() == Some(owner.as_ref());
        state.reset_session(session_id.as_deref(), workload, now, !same_process);
        if same_process {
            false
        } else {
            state.frame_loop_owner = Some(Arc::clone(&owner));
            true
        }
    };
    if !should_start {
        return;
    }

    std::thread::spawn(move || loop {
        let iteration_started = std::time::Instant::now();
        let is_current_process = {
            let state = app.state::<AppState>();
            let running = state.running.lock().unwrap();
            running
                .get(&instance_id)
                .is_some_and(|instance| owner.matches(instance))
        };
        if !is_current_process {
            let mut registry = MONITORING.lock().unwrap();
            let owns_state = registry
                .get(&instance_id)
                .is_some_and(|state| state.lock().unwrap().frame_loop_owner.as_deref() == Some(owner.as_ref()));
            if owns_state {
                registry.remove(&instance_id);
            }
            break;
        }

        if let Some(frame) = sample_frame(&instance_id, current_time_ms()) {
            let _ = app.emit("monitoring-frame", frame);
        }
        std::thread::sleep(
            Duration::from_millis(FRAME_INTERVAL_MS as u64)
                .saturating_sub(iteration_started.elapsed()),
        );
    });
}

#[tauri::command]
pub fn get_monitoring_series(
    instance_id: Option<String>,
    range_ms: Option<u64>,
) -> Vec<MonitoringFrame> {
    let now = current_time_ms();
    let range = range_ms.unwrap_or(3_600_000).clamp(1_000, 3_600_000) as i64;
    let start = now.saturating_sub(range);
    let states = MONITORING
        .lock()
        .unwrap()
        .values()
        .cloned()
        .collect::<Vec<_>>();
    let mut frames = Vec::new();
    for shared in states {
        let state = shared.lock().unwrap();
        if instance_id
            .as_deref()
            .is_some_and(|expected| state.instance_id != expected)
        {
            continue;
        }
        frames.extend(
            state
                .timeline
                .iter()
                .filter(|frame| frame.ts >= start)
                .cloned(),
        );
    }
    frames.sort_by(|left, right| {
        left.ts
            .cmp(&right.ts)
            .then_with(|| left.instance_id.cmp(&right.instance_id))
    });
    frames
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_interval_uses_counter_differences_and_handles_resets() {
        let mut first = llama(1, 0.0, 0.0);
        first.engine_counters.draft_proposed_total = Some(30);
        first.engine_counters.engine_queue_count = Some(4);
        first.engine_counters.engine_queue_seconds_total = Some(1.0);
        let mut second = first.clone();
        second.engine_counters.draft_proposed_total = Some(34);
        second.engine_counters.engine_queue_count = Some(6);
        second.engine_counters.engine_queue_seconds_total = Some(1.5);
        let sample = EngineInterval::between(&first, &second).unwrap();
        assert_eq!(sample.proposed, Some(4));
        assert_eq!(sample.queue_ms, Some(250.0));
        assert!(sample.accepted.is_none());
        assert!(EngineInterval::between(&second, &first).is_none());
    }

    fn llama(processing: u64, output_tps: f64, input_tps: f64) -> LlamaMetricSample {
        LlamaMetricSample {
            engine_counters: Default::default(),
            tokens_per_sec: output_tps,
            prompt_tokens: 0,
            gen_tokens: 0,
            decode_calls_total: Some(0),
            max_tokens_observed: 0,
            prompt_tokens_per_sec: input_tps,
            prompt_seconds_total: None,
            requests_processing: processing,
            requests_deferred: 0,
            busy_slots_per_decode: Some(0.0),
        }
    }

    #[test]
    fn observed_status_fills_heartbeat_gaps_without_replacing_sessions() {
        let id = "runtime-status-gap";
        with_state(id, Some("current"), ModelWorkload::Inference, |_| {});
        let mut frame = capture_frame(id).unwrap();
        assert!(!record_status_frame(&frame));
        frame.ts += 1000;
        assert!(record_status_frame(&frame));
        assert!(!record_status_frame(&frame));
        frame.ts += 1000;
        frame.session_id = Some("old".into());
        assert!(!record_status_frame(&frame));
        frame.session_id = None;
        assert!(!record_status_frame(&frame));
        frame.session_id = Some("current".into());
        assert!(ingest_external_frame(frame.clone()));
        assert_eq!(get_monitoring_series(Some(id.into()), None).len(), 3);
        remove_instance(id);
        frame.ts += 1000;
        assert!(!record_status_frame(&frame));
    }

    #[test]
    fn inference_session_guard_and_history_preserve_only_current_task_details() {
        let id = "inference-session-guard-test";
        with_state(id, Some("new"), ModelWorkload::Inference, |_| {});
        observe_inference_log(id, Some("old"), 0, 1, LogObservation::Start);
        let frame = capture_frame(id).unwrap();
        assert_eq!(frame.session_id.as_deref(), Some("new"));
        assert!(frame.inference.unwrap().tasks.is_empty());
        observe_inference_log(id, Some("new"), 0, 2, LogObservation::Start);
        let now = current_time_ms();
        sample_frame(id, now);
        sample_frame(id, now + 1000);
        let history = get_monitoring_series(Some(id.into()), None);
        assert_eq!(
            history
                .last()
                .unwrap()
                .inference
                .as_ref()
                .unwrap()
                .tasks
                .len(),
            1
        );
        assert!(history[..history.len() - 1].iter().all(|frame| frame
            .inference
            .as_ref()
            .unwrap()
            .tasks
            .is_empty()));
        remove_instance(id);
    }

    #[test]
    fn inference_prefers_fresh_task_throughput() {
        let now = 20_000;
        let mut state = InstanceMonitoringState::new(
            "instance",
            Some("session"),
            ModelWorkload::Inference,
            now,
        );
        state.llama = Some(Timed {
            value: llama(1, 30.0, 0.0),
            ts: now,
        });
        state.tasks = Some(Timed {
            value: TaskSnapshot {
                active: 1,
                throughput: 60.0,
            },
            ts: now,
        });

        let frame = state.build_frame(now);

        assert_eq!(frame.throughput, Some(60.0));
        assert_eq!(frame.source, "task");
        assert_eq!(frame.throughput_unit, "tok/s");
    }

    #[test]
    fn inference_task_sample_survives_runtime_bridge_phase_offset() {
        let now = 20_000;
        let mut state = InstanceMonitoringState::new(
            "instance",
            Some("session"),
            ModelWorkload::Inference,
            now,
        );
        state.llama = Some(Timed {
            value: llama(1, 0.0, 0.0),
            ts: now,
        });
        state.tasks = Some(Timed {
            value: TaskSnapshot {
                active: 1,
                throughput: 25.8,
            },
            ts: now.saturating_sub(3_500),
        });

        let frame = state.build_frame(now);

        assert_eq!(frame.active_requests, 1);
        assert_eq!(frame.throughput, Some(25.8));
        assert_eq!(frame.source, "task");
    }

    #[test]
    fn idle_inference_is_zero_instead_of_reusing_last_rate() {
        let now = 20_000;
        let mut state = InstanceMonitoringState::new(
            "instance",
            Some("session"),
            ModelWorkload::Inference,
            now,
        );
        state.llama = Some(Timed {
            value: llama(0, 72.0, 0.0),
            ts: now,
        });

        let frame = state.build_frame(now);

        assert_eq!(frame.throughput, Some(0.0));
        assert_eq!(frame.state, "idle");
        assert_eq!(frame.source, "idle");
    }

    #[test]
    fn fresh_task_completion_overrides_slower_metrics_polling() {
        let now = 20_000;
        let mut state = InstanceMonitoringState::new(
            "instance",
            Some("session"),
            ModelWorkload::Inference,
            now,
        );
        state.llama = Some(Timed {
            value: llama(1, 72.0, 0.0),
            ts: now.saturating_sub(1_000),
        });
        state.tasks = Some(Timed {
            value: TaskSnapshot {
                active: 0,
                throughput: 0.0,
            },
            ts: now,
        });

        let frame = state.build_frame(now);

        assert_eq!(frame.active_requests, 0);
        assert_eq!(frame.throughput, Some(0.0));
        assert_eq!(frame.state, "idle");
    }

    #[test]
    fn vector_frame_keeps_input_and_item_rates_separate() {
        let now = 20_000;
        let mut state = InstanceMonitoringState::new(
            "instance",
            Some("session"),
            ModelWorkload::Embedding,
            now,
        );
        state.llama = Some(Timed {
            value: llama(1, 99.0, 240.0),
            ts: now,
        });
        state.vector_events.push_back(VectorLiveEvent {
            source: VectorMetricSource::Proxy,
            completed_at: now,
            item_count: 6,
            input_tokens: None,
            duration_ms: 120.0,
            succeeded: true,
        });

        let frame = state.build_frame(now);

        assert_eq!(frame.throughput, Some(240.0));
        assert_eq!(frame.input_tokens_per_second, Some(240.0));
        assert_eq!(frame.items_per_second, Some(2.0));
        assert_eq!(frame.output_tokens_per_second, None);
        assert_eq!(frame.success_rate, Some(100.0));
        assert_eq!(frame.throughput_unit, "input tok/s");
    }

    #[test]
    fn mixed_proxy_and_direct_vector_events_deduplicate_only_matching_requests() {
        let now = 20_000;
        let mut state = InstanceMonitoringState::new(
            "instance",
            Some("session"),
            ModelWorkload::Embedding,
            now,
        );
        state.vector_events.extend([
            VectorLiveEvent {
                source: VectorMetricSource::Proxy,
                completed_at: now - 20,
                item_count: 1,
                input_tokens: Some(100),
                duration_ms: 100.0,
                succeeded: true,
            },
            VectorLiveEvent {
                source: VectorMetricSource::Log,
                completed_at: now - 10,
                item_count: 1,
                input_tokens: Some(100),
                duration_ms: 100.0,
                succeeded: true,
            },
            VectorLiveEvent {
                source: VectorMetricSource::Log,
                completed_at: now,
                item_count: 2,
                input_tokens: Some(200),
                duration_ms: 200.0,
                succeeded: false,
            },
        ]);

        let frame = state.build_frame(now);

        assert_eq!(frame.items_per_second, Some(1.0));
        assert_eq!(frame.average_latency_ms, Some(150.0));
        assert_eq!(frame.success_rate, Some(50.0));
    }

    #[test]
    fn vector_deduplication_scales_across_dense_event_windows() {
        let proxy_events = (0..5_000)
            .map(|index| VectorLiveEvent {
                source: VectorMetricSource::Proxy,
                completed_at: 20_000 + (index % 3_000) as i64,
                item_count: (index % 64 + 1) as u64,
                input_tokens: Some(100),
                duration_ms: 75.0 + (index % 20) as f64,
                succeeded: true,
            })
            .collect::<Vec<_>>();
        let log_events = proxy_events
            .iter()
            .cloned()
            .map(|mut event| {
                event.source = VectorMetricSource::Log;
                event.completed_at += 10;
                event
            })
            .collect::<Vec<_>>();
        let proxy_refs = proxy_events.iter().collect::<Vec<_>>();
        let log_refs = log_events.iter().collect::<Vec<_>>();

        let deduplicated = deduplicated_vector_rate_events(&proxy_refs, &log_refs);

        assert_eq!(deduplicated.len(), proxy_events.len());
    }

    #[test]
    fn concurrent_vector_completions_use_wall_clock_throughput() {
        let now = 20_000;
        let events = [
            VectorLiveEvent {
                source: VectorMetricSource::Log,
                completed_at: now,
                item_count: 1,
                input_tokens: Some(100),
                duration_ms: 1_000.0,
                succeeded: true,
            },
            VectorLiveEvent {
                source: VectorMetricSource::Log,
                completed_at: now,
                item_count: 1,
                input_tokens: Some(100),
                duration_ms: 1_000.0,
                succeeded: true,
            },
        ];
        let refs = events.iter().collect::<Vec<_>>();

        assert_eq!(aggregate_completed_input_tps(&refs), Some(200.0));
    }

    #[test]
    fn sequential_vector_completions_include_the_observed_work_span() {
        let now = 20_000;
        let events = [
            VectorLiveEvent {
                source: VectorMetricSource::Log,
                completed_at: now - 1_000,
                item_count: 1,
                input_tokens: Some(100),
                duration_ms: 1_000.0,
                succeeded: true,
            },
            VectorLiveEvent {
                source: VectorMetricSource::Log,
                completed_at: now,
                item_count: 1,
                input_tokens: Some(100),
                duration_ms: 1_000.0,
                succeeded: true,
            },
        ];
        let refs = events.iter().collect::<Vec<_>>();

        assert_eq!(aggregate_completed_input_tps(&refs), Some(100.0));
    }
}
