//! Inference observations are separate from engine/request averages. Counters are
//! scoped to a process session, slot and task; replayed logs never enter this path.
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};

const WINDOW_MS: i64 = 3_000;
const FRESH_MS: i64 = 5_000;
const MAX_TASKS: usize = 512;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RateReading {
    pub value: Option<f64>,
    pub state: String,
    pub source: String,
    pub sampled_at: Option<i64>,
    pub window_ms: Option<u64>,
    pub covered: usize,
    pub expected: usize,
}

impl RateReading {
    fn empty(state: &str) -> Self {
        Self {
            value: None,
            state: state.into(),
            source: "none".into(),
            sampled_at: None,
            window_ms: None,
            covered: 0,
            expected: 1,
        }
    }
    fn idle() -> Self {
        Self {
            value: Some(0.0),
            state: "idle".into(),
            expected: 0,
            ..Self::empty("idle")
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InferenceTask {
    pub slot_id: u32,
    pub task_id: u64,
    pub phase: String,
    pub started_at: i64,
    pub processed_tokens: Option<u64>,
    pub generated_tokens: Option<u64>,
    pub cached_tokens: Option<u64>,
    pub draft_proposed: Option<u64>,
    pub draft_accepted: Option<u64>,
    pub context_size: Option<u64>,
    pub prompt_tokens: Option<u64>,
    pub progress: Option<f64>,
    pub prefill_average: Option<f64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub prefill_average_estimated: bool,
    pub decode_average: Option<f64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub decode_average_estimated: bool,
    pub prefill: RateReading,
    pub decode: RateReading,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InferenceThroughput {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub instance_prefill: Vec<super::prefill::InstancePrefill>,
    pub prefill: RateReading,
    pub decode: RateReading,
    pub tasks: Vec<InferenceTask>,
}

#[derive(Debug, Clone)]
pub struct SlotObservation {
    pub slot: u32,
    pub task: Option<u64>,
    pub processing: bool,
    pub processed: Option<u64>,
    pub generated: Option<u64>,
    pub prompt_ms: Option<f64>,
    pub predicted_ms: Option<f64>,
    pub predicted_per_second: Option<f64>,
    pub cached: Option<u64>,
    pub draft: Option<(u64, u64)>,
    pub context: Option<u64>,
    pub prompt: Option<u64>,
}

#[derive(Clone)]
pub enum LogObservation {
    Start,
    TimedStart(u64),
    Prefill {
        tokens: u64,
        elapsed_ms: f64,
        average: f64,
        progress: Option<f64>,
    },
    Decode {
        tokens: u64,
        average: f64,
        recent: Option<f64>,
        engine_us: Option<u64>,
    },
    Finish,
}

#[derive(Default)]
struct CounterWindow(VecDeque<(f64, u64)>);

impl CounterWindow {
    fn push(&mut self, time: f64, count: u64) -> bool {
        if !time.is_finite() || time < 0.0 {
            return false;
        }
        if let Some(&(previous_time, previous_count)) = self.0.back() {
            if time == previous_time && count == previous_count {
                return false;
            }
            if time <= previous_time
                || count < previous_count
                || time - previous_time > FRESH_MS as f64
            {
                self.0.clear();
            }
        }
        self.0.push_back((time, count));
        while self.0.len() > 2 && self.0[1].0 < time - WINDOW_MS as f64 {
            self.0.pop_front();
        }
        while self.0.len() > 128 {
            self.0.pop_front();
        }
        true
    }
    fn rate(&self) -> Option<(f64, u64)> {
        let (first_time, first_count) = *self.0.front()?;
        let (last_time, last_count) = *self.0.back()?;
        let ms = last_time - first_time;
        // Long gaps are not recent samples, and rounded log clocks can repeat.
        (ms >= 100.0 && ms <= FRESH_MS as f64).then(|| {
            (
                (last_count - first_count) as f64 * 1_000.0 / ms,
                ms.round() as u64,
            )
        })
    }
}

#[derive(Default)]
struct Signal {
    samples: CounterWindow,
    origin: Option<(f64, u64)>,
    advanced: Option<(f64, u64)>,
    updated: Option<i64>,
    direct: Option<(f64, u64)>,
}

impl Signal {
    // Engine time and poll time have independent baselines. A Gufo slot
    // can repeat a clock, or omit it altogether on older builds.
    fn push_engine(&mut self, at: i64, clock: Option<f64>, count: Option<u64>) {
        let Some((ms, n)) = clock.zip(count).filter(|(ms, n)| {
            ms.is_finite() && (*ms > 0.0 || (*ms == 0.0 && *n == 0))
        }) else {
            *self = Self::default();
            return;
        };
        if self.updated.is_some_and(|ts| !(0..=FRESH_MS).contains(&(at - ts))) {
            *self = Self::default();
        }
        self.push(at, ms, n);
    }

    // The live readout uses about one second of work. A second observation is
    // mandatory; a late first poll must not imply a burst from a zero baseline.
    fn live(&self, now: i64) -> Option<RateReading> {
        let ts = self.updated?;
        if !(0..=1_750).contains(&(now - ts)) {
            return None;
        }
        let &(end, count) = self.samples.0.back()?;
        let &(start, first) = self.samples.0.iter().rev()
            .find(|(t, _)| end - t >= 950.0).or_else(|| self.samples.0.front())?;
        let elapsed = end - start;
        if !(100.0..=1_750.0).contains(&elapsed) {
            return None;
        }
        Some(RateReading {
            value: Some(count.checked_sub(first)? as f64 * 1000.0 / elapsed),
            state: "live".into(), source: "slots".into(), sampled_at: Some(ts),
            window_ms: Some(elapsed.round() as u64), covered: 1, expected: 1,
        })
    }

    fn observed_average(&self) -> Option<f64> {
        let (start, first) = self.origin?;
        let (end, count) = self.advanced?;
        // A stalled counter is useful for the window rate, but it does not
        // advance the engine's last-token clock. Hold the cumulative estimate.
        (end - start >= 950.0 && count > first)
            .then(|| (count - first) as f64 * 1000.0 / (end - start))
    }

    fn reading(&self, now: i64, source: &str) -> RateReading {
        let Some(ts) = self.updated else {
            return RateReading::empty("sampling");
        };
        if now < ts || now - ts > FRESH_MS {
            return RateReading::empty("stale");
        }
        let value = self.direct.or_else(|| self.samples.rate());
        let Some((rate, window)) = value else {
            return RateReading::empty("sampling");
        };
        RateReading {
            value: Some(rate),
            state: "live".into(),
            source: source.into(),
            sampled_at: Some(ts),
            window_ms: Some(window),
            covered: 1,
            expected: 1,
        }
    }
    fn push(&mut self, now: i64, clock: f64, count: u64) {
        if self.samples.push(clock, count) {
            if self.samples.0.len() == 1 {
                self.origin = Some((clock, count));
                self.advanced = self.origin;
            } else if self.advanced.is_none_or(|(_, previous)| count > previous) {
                self.advanced = Some((clock, count));
            }
            self.updated = Some(now);
        }
    }
}

struct Task {
    slot: u32,
    id: u64,
    started: i64,
    observed: i64,
    phase: &'static str,
    processed: Option<u64>,
    generated: Option<u64>,
    cached: Option<u64>,
    draft: Option<(u64, u64)>,
    context: Option<u64>,
    prompt: Option<u64>,
    slot_sample: Option<i64>,
    progress: Option<f64>,
    prefill_average: Option<f64>,
    decode_average: Option<f64>,
    decode_log_tokens: Option<u64>,
    launch_us: Option<u64>,
    first_from_prompt: bool,
    prompt_duration_estimate: Option<f64>,
    // A progress log can arrive between slot polls. Keep the engine average
    // and the generated count it describes in the same snapshot.
    slot_average: Option<(u64, f64)>,
    slot_prefill_average: Option<f64>,
    slots_available: Option<bool>,
    prefill_log: Signal,
    decode_log: Signal,
    prefill_slots: Signal,
    decode_slots: Signal,
    prefill_engine: Signal,
    decode_engine: Signal,
}

impl Task {
    fn new(slot: u32, id: u64, now: i64) -> Self {
        Self {
            slot,
            id,
            started: now,
            observed: now,
            phase: "unknown",
            processed: None,
            generated: None,
            cached: None,
            draft: None,
            context: None,
            prompt: None,
            slot_sample: None,
            progress: None,
            prefill_average: None,
            decode_average: None,
            decode_log_tokens: None,
            launch_us: None,
            first_from_prompt: false,
            prompt_duration_estimate: None,
            slot_average: None,
            slot_prefill_average: None,
            slots_available: None,
            prefill_log: Signal::default(),
            decode_log: Signal::default(),
            prefill_slots: Signal::default(),
            decode_slots: Signal::default(),
            prefill_engine: Signal::default(),
            decode_engine: Signal::default(),
        }
    }
    fn snapshot(&self, now: i64, live: bool, qwenox: bool) -> InferenceTask {
        let fresh = now >= self.observed && now - self.observed <= FRESH_MS;
        let phase = if fresh { self.phase } else { "unknown" };
        let slot_fresh = self.slot_sample.is_some_and(|ts| now >= ts && now - ts <= FRESH_MS);
        let draft = self.draft.filter(|_| slot_fresh);
        let reading = |wanted: &str, log: &Signal, slots: &Signal| {
            if !fresh {
                return RateReading::empty("stale");
            }
            if phase == "unknown" {
                return RateReading::empty(if self.slots_available == Some(false) {
                    "unavailable"
                } else {
                    "sampling"
                });
            }
            if phase != wanted {
                return RateReading::idle();
            }
            if live {
                let engine = if wanted == "decode" { &self.decode_engine } else { &self.prefill_engine };
                if let Some(mut rate) = engine.live(now) {
                    rate.source = "engine".into();
                    return rate;
                }
                if let Some(rate) = slots.live(now) {
                    return rate;
                }
            }
            let from_log = log.reading(now, "log");
            let from_slots = slots.reading(now, "slots");
            if from_log.value.is_some() {
                from_log
            } else if live && slots.updated.is_some_and(|ts| now - ts > 1750) {
                RateReading::empty("stale")
            } else if from_slots.value.is_some() {
                from_slots
            } else if from_log.state == "stale"
                && (from_slots.state != "sampling" || slots.updated.is_none())
            {
                from_log
            } else {
                from_slots
            }
        };
        let mut average = self.decode_average;
        let mut generated = self.generated;
        // Progress may show 1.00 after rounding, before the last prompt batch.
        // Never present that as a finished phase average.
        let mut prefill_average = if live && phase == "decode" { None } else { self.prefill_average };
        let mut prefill_estimated = false;
        let mut estimated = false;
        if (live || qwenox) && slot_fresh {
            prefill_average = self.slot_prefill_average.or(prefill_average);
            if phase == "decode" && prefill_average.is_none() {
                if let (Some(ms), Some(tokens)) = (self.prompt_duration_estimate, self.processed) {
                    if tokens > 0 && self.decode_slots.advanced.is_some() {
                        prefill_average = Some(tokens as f64 * 1000.0 / ms);
                        prefill_estimated = true;
                    }
                }
            }
            if qwenox && phase == "decode" && prefill_average.is_none() {
                prefill_average = self.prefill_slots.observed_average();
                prefill_estimated = prefill_average.is_some();
            }
            if let Some((tokens, exact)) = self.slot_average {
                generated = Some(tokens);
                average = Some(exact);
            } else if let Some((clock, count)) = self.decode_slots.advanced {
                // Anchor to the engine's cumulative tg whenever it is available.
                // Between two log lines, use the elapsed time and the additional
                // tokens, never time spent on prompt evaluation or queueing.
                let offset = u64::from(self.first_from_prompt);
                match (self.decode_log.updated, self.decode_log_tokens, average) {
                    (Some(log_at), Some(n), Some(tps)) if tps > 0.0 && n > offset => {
                        if clock > log_at as f64 && count > n {
                            let ms = (n - offset) as f64 * 1000.0 / tps + (clock - log_at as f64);
                            average = Some((count - offset) as f64 * 1000.0 / ms);
                            estimated = true;
                        }
                    }
                    _ => {
                        average = self.decode_slots.observed_average();
                        estimated = average.is_some();
                    }
                }
            }
        }
        InferenceTask {
            slot_id: self.slot,
            task_id: self.id,
            phase: phase.into(),
            started_at: self.started,
            processed_tokens: self.processed,
            generated_tokens: generated,
            cached_tokens: self.cached,
            draft_proposed: draft.map(|pair| pair.0),
            draft_accepted: draft.map(|pair| pair.1),
            context_size: self.context.filter(|_| slot_fresh),
            prompt_tokens: self.prompt.filter(|_| slot_fresh),
            progress: self.progress,
            prefill_average,
            prefill_average_estimated: prefill_estimated,
            decode_average: average,
            decode_average_estimated: estimated,
            prefill: reading("prefill", &self.prefill_log, &self.prefill_slots),
            decode: reading("decode", &self.decode_log, &self.decode_slots),
        }
    }
}

#[derive(Default)]
pub struct InferenceTracker {
    qwenox: bool,
    tasks: HashMap<(u32, u64), Task>,
    finished: HashMap<(u32, u64), i64>,
    slots_at: Option<i64>,
    unidentified_slots: HashSet<u32>,
    last_log: Option<i64>,
}

impl InferenceTracker {
    fn task(&mut self, slot: u32, id: u64, now: i64) -> &mut Task {
        self.tasks.retain(|(other_slot, other_id), task| {
            (*other_slot != slot || *other_id == id) && now - task.observed <= 60_000
        });
        if self.tasks.len() >= MAX_TASKS && !self.tasks.contains_key(&(slot, id)) {
            if let Some(key) = self
                .tasks
                .iter()
                .min_by_key(|(_, task)| task.observed)
                .map(|(key, _)| *key)
            {
                self.tasks.remove(&key);
            }
        }
        self.tasks
            .entry((slot, id))
            .or_insert_with(|| Task::new(slot, id, now))
    }

    pub fn log(&mut self, slot: u32, id: u64, observation: LogObservation, now: i64) {
        self.last_log = Some(now);
        self.finished.retain(|_, ts| now - *ts <= 30_000);
        if matches!(observation, LogObservation::Finish) {
            // An unidentified busy slot may already belong to the next task.
            // Only a fresh slot observation or identified task can resolve it.
            self.tasks.remove(&(slot, id));
            self.finished.insert((slot, id), now);
            return;
        }
        // A late log cannot resurrect a released task.
        if self.finished.contains_key(&(slot, id)) {
            return;
        }
        self.unidentified_slots.remove(&slot);
        let task = self.task(slot, id, now);
        task.observed = now;
        match observation {
            LogObservation::Start => {}
            LogObservation::TimedStart(us) => task.launch_us = Some(us),
            LogObservation::Prefill {
                tokens,
                elapsed_ms,
                average,
                progress,
            } => {
                if task.phase == "decode" {
                    return;
                }
                task.phase = "prefill";
                task.processed = Some(tokens);
                task.progress =
                    progress.filter(|value| value.is_finite() && (0.0..=1.0).contains(value));
                task.prefill_average = valid_rate(average);
                task.prefill_log.push(now, elapsed_ms, tokens);
            }
            LogObservation::Decode {
                tokens,
                average,
                recent,
                engine_us,
            } => {
                // Modern llama.cpp counts the first token in prompt logits.
                // A log timestamp is monotonic engine time, independent of log
                // reader latency. Use only the first reliable phase boundary.
                task.first_from_prompt = engine_us.is_some();
                if let (Some(start), Some(end)) = (task.launch_us, engine_us) {
                    if average > 0.0 && tokens > 1 && end > start && task.prompt_duration_estimate.is_none() {
                        let total_ms = (end - start) as f64 / 1000.0;
                        let decode_ms = (tokens - 1) as f64 * 1000.0 / average;
                        let ms = total_ms - decode_ms;
                        // Rounded tg and launch overhead dominate short inputs.
                        if ms >= 500.0 && ms >= decode_ms * 0.005 / average * 20.0 {
                            task.prompt_duration_estimate = Some(ms);
                        }
                    }
                }
                task.phase = "decode";
                task.generated = Some(tokens);
                task.decode_average = valid_rate(average);
                let previous = task.decode_log_tokens.replace(tokens).unwrap_or(0);
                if tokens != previous {
                    // Upstream's first tg_3s line waits for 100 tokens, so its
                    // actual interval can greatly exceed three seconds. Infer
                    // the interval from that line's token delta and rate. A
                    // restored log reader waits for a second line if needed.
                    task.decode_log.direct = recent.and_then(valid_rate).and_then(|rate| {
                        let delta = tokens.checked_sub(previous)?;
                        let ms = delta as f64 * 1000.0 / rate;
                        (rate > 0.0 && ms >= 100.0 && ms <= FRESH_MS as f64)
                            .then_some((rate, ms.round() as u64))
                    });
                    task.decode_log.updated = Some(now);
                }
            }
            LogObservation::Finish => unreachable!(),
        }
    }

    pub fn qwenox_slots(&mut self, slots: &[SlotObservation], sampled_at: i64) {
        self.qwenox = true;
        self.slots(slots, sampled_at);
    }

    pub fn slots(&mut self, slots: &[SlotObservation], sampled_at: i64) {
        if self.slots_at.is_some_and(|ts| sampled_at <= ts) {
            return;
        }
        self.slots_at = Some(sampled_at);
        self.unidentified_slots = slots
            .iter()
            .filter(|slot| slot.processing && slot.task.is_none())
            .map(|slot| slot.slot)
            .collect();
        self.tasks.retain(|(slot, id), task| {
            task.observed > sampled_at
                || slots
                    .iter()
                    .any(|value| value.slot == *slot && value.processing && value.task == Some(*id))
        });
        for slot in slots.iter().filter(|slot| slot.processing) {
            let Some(id) = slot.task else {
                continue;
            };
            if self
                .tasks
                .values()
                .any(|task| task.slot == slot.slot && task.observed > sampled_at)
            {
                continue;
            }
            if self
                .finished
                .get(&(slot.slot, id))
                .is_some_and(|ts| *ts >= sampled_at)
            {
                continue;
            }
            let task = self.task(slot.slot, id, sampled_at);
            if sampled_at < task.observed {
                continue;
            }
            // A reused task ID must not carry a previous log's average across
            // a counter reset. Compare consecutive slot samples, not a log
            // that may have been written just ahead of the HTTP response.
            if let (Some(count), Some(&(_, previous))) =
                (slot.generated, task.decode_slots.samples.0.back())
            {
                if count < previous {
                    *task = Task::new(slot.slot, id, sampled_at);
                }
            }
            task.observed = sampled_at;
            task.cached = slot.cached;
            task.slot_sample = Some(sampled_at);
            task.draft = slot.draft.filter(|&(n, accepted)| n > 0 && accepted <= n);
            task.context = slot.context.filter(|&ctx| ctx > 0);
            task.prompt = slot.prompt;
            task.slots_available = Some(
                slot.generated.is_some()
                    && (slot.generated.is_some_and(|count| count > 0) || slot.processed.is_some()),
            );
            if task.slots_available == Some(false)
                && ![task.prefill_log.updated, task.decode_log.updated]
                    .iter()
                    .flatten()
                    .any(|ts| sampled_at - *ts <= FRESH_MS)
            {
                task.phase = "unknown";
            }
            let phase_rate = |count: Option<u64>, ms: Option<f64>| {
                let n = count.filter(|n| *n > 0)?;
                let elapsed = ms.filter(|t| t.is_finite() && *t > 0.0)?;
                valid_rate(n as f64 * 1000.0 / elapsed)
            };
            // Gufo's first token can be stamped a few microseconds after
            // prefill. There is no meaningful decode measurement at that point.
            let by_elapsed = phase_rate(
                slot.generated.filter(|n| *n > 1),
                slot.predicted_ms.filter(|t| *t >= 100.0),
            );
            // Some engines exclude the first token (prompt logits) from the
            // decode step count. Keep the engine's own convention if supplied.
            task.slot_average = slot.generated.zip(by_elapsed.and_then(|rate| {
                valid_rate(slot.predicted_per_second.unwrap_or(rate)).filter(|v| *v > 0.0)
            }));
            task.slot_prefill_average = phase_rate(slot.processed, slot.prompt_ms);
            // Count only new prompt work. A zero decode counter while the
            // prompt is still being ingested is not a decode time origin.
            if slot.generated == Some(0) {
                task.prefill_engine.push_engine(sampled_at, slot.prompt_ms, slot.processed);
            }
            task.decode_engine.push_engine(sampled_at, slot.predicted_ms, slot.generated.filter(|n| *n > 0));
            if let Some(count) = slot.generated {
                task.generated = Some(count);
                if count > 0 {
                    task.phase = "decode";
                    // Do not dilute Decode with the preceding Prefill interval.
                    task.decode_slots.push(sampled_at, sampled_at as f64, count);
                }
            }
            if let Some(count) = slot.processed {
                task.processed = Some(count);
                task.prefill_slots
                    .push(sampled_at, sampled_at as f64, count);
                if task.phase != "decode" && count > 0 && slot.generated == Some(0) {
                    task.phase = "prefill";
                }
            }
        }
    }

    pub fn snapshot(&self, now: i64, active_hint: Option<u64>) -> InferenceThroughput {
        self.read(now, active_hint, false)
    }

    pub fn live_snapshot(&self, now: i64, active_hint: Option<u64>) -> InferenceThroughput {
        self.read(now, active_hint, true)
    }

    pub fn active_count(&self, now: i64) -> usize {
        self.tasks.values().filter(|task| (0..=FRESH_MS).contains(&(now - task.observed))).count()
    }

    fn read(&self, now: i64, active_hint: Option<u64>, live: bool) -> InferenceThroughput {
        let fresh_slots = self
            .slots_at
            .is_some_and(|ts| now >= ts && now - ts <= FRESH_MS);
        let log_after_slots = self
            .last_log
            .is_some_and(|ts| Some(ts) > self.slots_at && now - ts <= FRESH_MS);
        let expected = if fresh_slots {
            Some(
                self.tasks.len()
                    + self
                        .unidentified_slots
                        .iter()
                        .filter(|slot| !self.tasks.values().any(|task| task.slot == **slot))
                        .count(),
            )
        } else if log_after_slots {
            Some(self.tasks.len())
        } else {
            active_hint.map(|n| n as usize)
        };
        let mut tasks: Vec<_> = self.tasks.values()
            .filter(|task| !live || (0..=FRESH_MS).contains(&(now - task.observed)))
            .map(|task| task.snapshot(now, live, self.qwenox)).collect();
        tasks.sort_by_key(|task| (task.slot_id, task.task_id));
        if expected == Some(0) {
            tasks.clear();
        }
        let aggregate = |prefill: bool| {
            if expected == Some(0) {
                return RateReading::idle();
            }
            let expected = expected.unwrap_or(tasks.len()).max(tasks.len());
            if expected == 0 {
                return RateReading::empty("unavailable");
            }
            let readings: Vec<_> = tasks
                .iter()
                .map(|task| if prefill { &task.prefill } else { &task.decode })
                .collect();
            let covered = readings.iter().filter(|r| r.value.is_some()).count();
            let mut result = RateReading::empty("sampling");
            result.expected = expected;
            result.covered = covered;
            if covered > 0 {
                result.value = Some(readings.iter().filter_map(|r| r.value).sum());
                result.state = if covered < expected {
                    "partial"
                } else if readings.iter().all(|r| r.state == "idle") {
                    "idle"
                } else {
                    "live"
                }
                .into();
                let sources: Vec<_> = readings
                    .iter()
                    .filter(|r| r.state == "live")
                    .map(|r| r.source.as_str())
                    .collect();
                result.source = if sources.iter().all(|s| *s == "log") {
                    "log"
                } else if sources.iter().all(|s| *s == "slots") {
                    "slots"
                } else if sources.iter().all(|s| *s == "engine") {
                    "engine"
                } else {
                    "mixed"
                }
                .into();
                result.sampled_at = readings.iter().filter_map(|r| r.sampled_at).min();
                result.window_ms = readings.iter().filter_map(|r| r.window_ms).max();
            } else if readings.iter().any(|r| r.state == "stale") {
                result.state = "stale".into();
            } else if readings.is_empty() || readings.iter().any(|r| r.state == "unavailable") {
                result.state = "unavailable".into();
            }
            result
        };
        InferenceThroughput {
            instance_prefill: Vec::new(),
            prefill: aggregate(true),
            decode: aggregate(false),
            tasks,
        }
    }
}

fn valid_rate(value: f64) -> Option<f64> {
    (value.is_finite() && value >= 0.0).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_drafts_are_live_and_bound_to_the_task() {
        let mut tracker = InferenceTracker::default();
        let mut row = slot(1, 7, 2);
        row.draft = Some((10, 8));
        row.context = Some(4096);
        row.prompt = Some(14);
        tracker.slots(&[row.clone()], 1000);
        let view = tracker.snapshot(1000, None);
        assert_eq!(view.tasks[0].draft_accepted, Some(8));
        assert_eq!(view.tasks[0].context_size, Some(4096));
        assert_eq!(view.tasks[0].prompt_tokens, Some(14));
        assert!(tracker.snapshot(1001 + FRESH_MS, None).tasks.iter().all(|t| t.draft_proposed.is_none()));
        row.task = Some(2);
        row.draft = Some((2, 3));
        tracker.slots(&[row], 2000);
        assert!(tracker.snapshot(2000, None).tasks.iter().all(|t| t.draft_accepted.is_none()));
    }

    fn slot(id: u64, processed: u64, generated: u64) -> SlotObservation {
        SlotObservation {
            slot: id as u32,
            task: Some(id),
            processing: true,
            processed: Some(processed),
            generated: Some(generated),
            prompt_ms: None,
            predicted_ms: None,
            predicted_per_second: None,
            cached: Some(100_000),
            draft: None,
            context: None,
            prompt: None,
        }
    }

    #[test]
    fn slot_rate_precedes_the_cumulative_decode_estimate() {
        let mut tracker = InferenceTracker::default();
        tracker.slots(&[slot(1, 1000, 0)], 500);
        tracker.slots(&[slot(1, 1000, 1)], 1000);
        tracker.slots(&[slot(1, 1000, 6)], 1250);
        let early = tracker.live_snapshot(1250, None);
        assert_eq!(early.decode.value, Some(20.0));
        assert_eq!(early.tasks[0].decode_average, None);
        assert!(!early.tasks[0].decode_average_estimated);

        tracker.slots(&[slot(1, 1000, 20)], 1950);
        let ready = tracker.live_snapshot(1950, None);
        assert_eq!(ready.decode.value, Some(20.0));
        assert_eq!(ready.tasks[0].decode_average, Some(20.0));
        assert!(ready.tasks[0].decode_average_estimated);
    }

    #[test]
    fn live_prefers_fresh_slots_while_canonical_history_retains_its_log_window() {
        let mut tracker = InferenceTracker::default();
        tracker.slots(&[slot(6, 1000, 100)], 3000);
        tracker.log(6, 6, LogObservation::Decode {
            engine_us: None,
            tokens: 100, average: 25.0, recent: Some(30.0),
        }, 3000);
        tracker.slots(&[slot(6, 1000, 120)], 3500);
        let fast = tracker.live_snapshot(3500, None);
        assert_eq!(fast.decode.value, Some(40.0));
        assert_eq!(fast.decode.source, "slots");
        assert_eq!(fast.decode.window_ms, Some(500));
        assert!(fast.tasks[0].decode_average_estimated);
        assert!((fast.tasks[0].decode_average.unwrap() - 120.0/4.5).abs() < 1e-6);
        assert_eq!(tracker.snapshot(3500,None).decode.value, Some(30.0));
        tracker.slots(&[slot(6, 1000, 125)], 4000);
        tracker.slots(&[slot(6, 1000, 130)], 4500);
        assert_eq!(tracker.live_snapshot(4500,None).decode.value, Some(10.0));
        tracker.log(6, 6, LogObservation::Finish, 4600);
        tracker.slots(&[slot(6, 1000, 140)], 4550);
        assert!(tracker.live_snapshot(4700,None).tasks.is_empty());
    }

    #[test]
    fn first_token_and_last_progress_are_not_completed_phase_averages() {
        let mut tracker = InferenceTracker::default();
        tracker.slots(&[SlotObservation {
            prompt_ms: Some(2012.9007),
            predicted_ms: Some(0.1157),
            ..slot(1, 5166, 1)
        }], 1000);
        let first = tracker.live_snapshot(1000, None);
        assert_eq!(first.tasks[0].decode_average, None);
        assert_eq!(first.tasks[0].prefill_average.unwrap().round(), 2566.0);
        tracker.slots(&[SlotObservation {
            prompt_ms: Some(2012.9007),
            predicted_ms: Some(528.15),
            ..slot(1, 5166, 32)
        }], 1500);
        let second = tracker.live_snapshot(1500, None);
        assert!((second.tasks[0].decode_average.unwrap() - 60.59).abs() < 0.01);
        assert_eq!(second.decode.source, "engine");
        assert!((second.decode.value.unwrap() - 31_000.0 / (528.15 - 0.1157)).abs() < 1e-8);

        let mut llama = InferenceTracker::default();
        llama.log(1, 1, LogObservation::TimedStart(1_000_000), 1000);
        llama.log(1, 1, prompt(5162, 4718.0), 5720);
        llama.slots(&[slot(1, 5166, 7)], 6450);
        assert!(llama.live_snapshot(6450, None).tasks[0].prefill_average.is_none());
        llama.log(1, 1, LogObservation::Decode {
            tokens: 151, average: 50.0, recent: Some(50.0), engine_us: Some(9_252_083),
        }, 9260);
        let calibrated = llama.live_snapshot(9261, None);
        assert!(calibrated.tasks[0].prefill_average_estimated);
        assert!((calibrated.tasks[0].prefill_average.unwrap() - 983.61).abs() < 0.01);
        llama.slots(&[slot(1, 5166, 176)], 9760);
        assert_eq!(llama.live_snapshot(9760, None).tasks[0].decode_average, Some(50.0));
        llama.slots(&[slot(1, 5166, 176)], 10_260);
        assert_eq!(llama.live_snapshot(10_260, None).tasks[0].decode_average, Some(50.0));
    }

    #[test]
    fn native_average_and_count_stay_paired_between_polls() {
        let mut t = InferenceTracker::default();
        let tick = |n, ms| SlotObservation { predicted_ms: Some(ms),
            predicted_per_second: Some((n - 1) as f64 * 1000.0 / ms), ..slot(1, 300, n) };
        t.slots(&[tick(41, 800.0)], 1000);
        t.log(1, 1, LogObservation::Decode {
            tokens: 47, average: 51.11, recent: None, engine_us: Some(1_100_000),
        }, 1100);
        let live = t.live_snapshot(1150, None);
        assert_eq!(live.tasks[0].generated_tokens, Some(41));
        assert_eq!(live.tasks[0].decode_average, Some(50.0));
        t.slots(&[tick(56, 1000.0)], 1250);
        let live = t.live_snapshot(1250, None);
        assert_eq!(live.tasks[0].generated_tokens, Some(56));
        assert_eq!(live.tasks[0].decode_average, Some(55.0));
        assert_eq!(live.decode.value, Some(75.0));
    }

    #[test]
    fn native_intervals_use_task_time_and_reset_on_missing_or_regressed_clocks() {
        let mut t = InferenceTracker::default();
        let tick = |n, ms| SlotObservation { predicted_ms: ms, ..slot(1, 300, n) };
        t.slots(&[tick(4, Some(100.0))], 1000);
        t.slots(&[tick(14, Some(300.0))], 1500);
        let d = t.live_snapshot(1500, None).decode;
        assert_eq!(d.source, "engine");
        assert_eq!(d.window_ms, Some(200));
        assert_eq!(d.value, Some(50.0));
        assert_eq!(t.snapshot(1500, None).decode.value, Some(20.0));
        t.slots(&[tick(14, Some(300.0))], 1750);
        assert_eq!(t.live_snapshot(1750,None).decode.sampled_at,Some(1500));
        t.slots(&[tick(16, None)], 2000);
        assert_eq!(t.live_snapshot(2000, None).decode.source, "slots");
        t.slots(&[tick(21, Some(500.0))], 2250);
        assert_eq!(t.live_snapshot(2250, None).decode.source, "slots");
        t.slots(&[tick(25, Some(100.0))], 2500);
        assert_eq!(t.live_snapshot(2500, None).decode.source, "slots");
        t.slots(&[tick(27, Some(300.0))], 2750);
        assert_eq!(t.live_snapshot(2750, None).decode.value, Some(10.0));
        t.slots(&[tick(2, Some(400.0))], 3000);
        assert!(t.live_snapshot(3000, None).decode.value.is_none());
    }

    #[test]
    fn native_prefill_uses_processed_work_and_keeps_concurrent_clocks_separate() {
        let mut t = InferenceTracker::default();
        let input = |id, n, ms| SlotObservation { prompt_ms: Some(ms), ..slot(id, n, 0) };
        t.slots(&[input(1, 0, 0.0), input(2, 100, 100.0)], 1000);
        t.slots(&[input(1, 300, 200.0), input(2, 500, 500.0)], 1500);
        let v = t.live_snapshot(1500, None);
        assert_eq!(v.prefill.source, "engine");
        assert_eq!(v.prefill.value, Some(2500.0));
        assert_eq!(v.tasks[1].prefill_average, Some(1000.0));
        assert_eq!(v.decode.state, "idle");
    }

    #[test]
    fn observed_decode_estimate_holds_during_mtp_stalls_but_window_can_read_zero() {
        let mut tracker = InferenceTracker::default();
        for (ts, n) in [(1000, 9), (1500, 31), (2000, 31)] {
            tracker.slots(&[slot(1, 5166, n)], ts);
            assert!(tracker.live_snapshot(ts, None).tasks[0].decode_average.is_none());
        }
        for ts in [2500, 3000, 3500] {
            tracker.slots(&[slot(1, 5166, 54)], ts);
            assert_eq!(tracker.live_snapshot(ts, None).tasks[0].decode_average, Some(30.0));
        }
        assert_eq!(tracker.live_snapshot(3500, None).decode.value, Some(0.0));
    }

    #[test]
    fn live_gufo_phase_clocks_exclude_cache_and_concurrent_request_averages_stay_individual() {
        let mut tracker = InferenceTracker::default();
        tracker.slots(&[slot(1, 0, 0), slot(2, 20, 1)], 1000);
        tracker.slots(&[SlotObservation { prompt_ms:Some(400.0), ..slot(1, 400, 0) },
                        SlotObservation { predicted_ms:Some(250.0), ..slot(2,20,11) }], 1500);
        let fast=tracker.live_snapshot(1500,None);
        assert_eq!(fast.prefill.value,Some(800.0));
        assert_eq!(fast.tasks[0].prefill_average,Some(1000.0));
        assert_eq!(fast.tasks[1].decode_average,Some(44.0));
        assert!(!fast.tasks[1].decode_average_estimated);
        assert_eq!(fast.decode.value,Some(20.0));
        tracker.slots(&[slot(1, 400, 20), slot(2, 20, 50)], 2000);
        let transition=tracker.live_snapshot(2000,None);
        assert_eq!(transition.tasks[0].decode.value,None);
        assert_eq!(transition.decode.state,"partial");
        tracker.slots(&[slot(1,400,30),slot(2,20,80)],2500);
        let both=tracker.live_snapshot(2500,None);
        assert_eq!(both.decode.value, Some(89.0));
        assert_eq!(both.tasks[0].decode_average, None);
        assert_ne!(both.tasks[0].decode_average,both.tasks[1].decode_average);
    }

    #[test]
    fn live_observed_averages_reset_after_counter_reset_or_idle_period() {
        let mut tracker=InferenceTracker::default();
        tracker.slots(&[slot(1,0,10)],1000);
        tracker.slots(&[slot(1,0,19)],1500);
        assert_eq!(tracker.live_snapshot(1500,None).tasks[0].decode_average, None);
        tracker.log(1, 1, LogObservation::Decode {
            engine_us: None,
            tokens: 19, average: 17.0, recent: Some(17.0),
        }, 1500);
        tracker.slots(&[slot(1,0,1)],2000);
        assert_eq!(tracker.live_snapshot(2000,None).tasks[0].decode_average, None);
        assert_eq!(tracker.live_snapshot(2000,None).decode.value, None);
        tracker.slots(&[slot(1,0,500)],14000);
        let fresh=tracker.live_snapshot(14000,None);
        assert_eq!(fresh.decode.value,None);
        assert_eq!(fresh.tasks[0].decode_average,None);
        assert_eq!(tracker.live_snapshot(20000,None).decode.value,None);
        assert!(tracker.live_snapshot(20000, None).tasks.is_empty());
    }
    fn prompt(tokens: u64, ms: f64) -> LogObservation {
        LogObservation::Prefill {
            tokens,
            elapsed_ms: ms,
            average: tokens as f64 * 1000.0 / ms,
            progress: Some(0.5),
        }
    }

    #[test]
    fn prefill_deltas_are_distinct_from_phase_average_and_arrival_time() {
        let mut tracker = InferenceTracker::default();
        tracker.log(0, 1, prompt(3_000, 3_000.0), 10_000);
        assert_eq!(tracker.snapshot(10_000, None).prefill.state, "sampling");
        // Buffered lines arrive together, but the engine elapsed clock is authoritative.
        tracker.log(0, 1, prompt(9_000, 6_000.0), 10_001);
        let snapshot = tracker.snapshot(10_001, None);
        assert_eq!(snapshot.prefill.value, Some(2_000.0));
        assert_eq!(snapshot.tasks[0].prefill_average, Some(1_500.0));
        assert_eq!(snapshot.decode.value, Some(0.0));
        assert_eq!(snapshot.prefill.window_ms, Some(3_000));
    }

    #[test]
    fn slots_restore_requires_new_samples_and_excludes_cached_tokens() {
        let mut tracker = InferenceTracker::default();
        tracker.slots(&[slot(1, 4_000, 0)], 1000);
        assert_eq!(tracker.snapshot(1000, None).prefill.value, None);
        tracker.slots(&[slot(1, 5_000, 0)], 2000);
        assert_eq!(tracker.snapshot(2000, None).prefill.value, Some(1000.0));
        assert_eq!(
            tracker.snapshot(2000, None).tasks[0].cached_tokens,
            Some(100_000)
        );
        tracker.slots(&[slot(1, 5_100, 4)], 3000);
        let snapshot = tracker.snapshot(3000, None);
        assert_eq!(snapshot.prefill.state, "idle");
        assert_eq!(snapshot.tasks[0].phase, "decode");
        assert_eq!(snapshot.decode.value, None);
        tracker.slots(&[slot(1, 5_100, 14)], 4000);
        assert_eq!(tracker.snapshot(4000, None).decode.value, Some(10.0));
        // A second manager session cannot reuse the previous session's counter baseline.
        let mut restored = InferenceTracker::default();
        restored.slots(&[slot(1, 5_100, 400)], 10_000);
        assert_eq!(restored.snapshot(10_000, None).decode.value, None);
        restored.slots(&[slot(1, 5_100, 410)], 11_000);
        assert_eq!(restored.snapshot(11_000, None).decode.value, Some(10.0));
    }

    #[test]
    fn stale_unknown_and_idle_are_different() {
        let mut tracker = InferenceTracker::default();
        assert_eq!(tracker.snapshot(0, None).prefill.state, "unavailable");
        tracker.slots(&[slot(1, 100, 0)], 1000);
        tracker.slots(&[slot(1, 200, 0)], 2000);
        let stale = tracker.snapshot(8000, Some(1));
        assert_eq!(stale.prefill.state, "stale");
        assert_eq!(stale.prefill.value, None);
        assert_eq!(stale.decode.value, None);
        tracker.slots(&[], 9000);
        assert_eq!(tracker.snapshot(9000, None).prefill.value, Some(0.0));
        assert!(tracker.snapshot(9000, None).tasks.is_empty());
    }

    #[test]
    fn missing_slot_phase_counters_do_not_invent_zero_decode() {
        let mut tracker = InferenceTracker::default();
        assert_eq!(tracker.snapshot(1000, Some(1)).prefill.state, "unavailable");
        let missing = SlotObservation {
            generated: None,
            ..slot(1, 1000, 0)
        };
        tracker.slots(std::slice::from_ref(&missing), 1000);
        tracker.slots(&[missing], 2000);
        let snapshot = tracker.snapshot(2000, None);
        assert_eq!(snapshot.prefill.state, "unavailable");
        assert_eq!(snapshot.decode.value, None);
    }

    #[test]
    fn concurrent_phases_and_missing_tasks_keep_coverage_visible() {
        let mut tracker = InferenceTracker::default();
        tracker.slots(&[slot(1, 1000, 0), slot(2, 5000, 100)], 1000);
        tracker.slots(&[slot(1, 3000, 0), slot(2, 5000, 140)], 2000);
        let complete = tracker.snapshot(2000, None);
        assert_eq!(complete.prefill.value, Some(2000.0));
        assert_eq!(complete.decode.value, Some(40.0));
        let unknown = SlotObservation {
            task: None,
            ..slot(3, 0, 0)
        };
        tracker.slots(&[slot(1, 5000, 0), slot(2, 5000, 180), unknown], 3000);
        let partial = tracker.snapshot(3000, None);
        assert_eq!(partial.prefill.state, "partial");
        assert_eq!(partial.decode.covered, 2);
        assert_eq!(partial.decode.expected, 3);
        tracker.log(1, 1, prompt(6000, 3000.0), 3500);
        assert_eq!(
            tracker.snapshot(3500, None).prefill.expected,
            3,
            "a log update must not hide an unidentified busy slot"
        );
    }

    #[test]
    fn completion_and_replacement_reject_inflight_old_slot_samples() {
        let mut tracker = InferenceTracker::default();
        tracker.log(1, 1, LogObservation::Start, 1000);
        tracker.log(1, 1, LogObservation::Finish, 3000);
        tracker.slots(&[slot(1, 1000, 10)], 2000);
        assert!(tracker.snapshot(3000, None).tasks.is_empty());
        tracker.log(1, 2, LogObservation::Start, 4000);
        tracker.slots(&[slot(1, 1000, 10)], 3500);
        let snapshot = tracker.snapshot(4000, None);
        assert_eq!(snapshot.tasks.len(), 1);
        assert_eq!(snapshot.tasks[0].task_id, 2);
        assert_eq!(snapshot.prefill.value, None);
    }

    #[test]
    fn old_task_release_cannot_clear_an_unidentified_replacement() {
        let mut tracker = InferenceTracker::default();
        tracker.log(1, 1, LogObservation::Start, 1000);
        tracker.slots(
            &[SlotObservation {
                task: None,
                ..slot(1, 0, 0)
            }],
            2000,
        );
        tracker.log(1, 1, LogObservation::Finish, 2500);
        let snapshot = tracker.snapshot(2500, None);
        assert_eq!(snapshot.prefill.value, None);
        assert_eq!(snapshot.decode.expected, 1);
        tracker.slots(&[], 3000);
        assert_eq!(tracker.snapshot(3000, None).decode.value, Some(0.0));
    }

    #[test]
    fn counter_reset_and_long_gaps_never_create_spikes() {
        let mut signal = Signal::default();
        signal.push(1000, 1000.0, 10000);
        signal.push(2000, 2000.0, 10);
        assert_eq!(signal.reading(2000, "slots").value, None);
        signal.push(3000, 3000.0, 20);
        assert_eq!(signal.reading(3000, "slots").value, Some(10.0));
        signal.push(20_000, 20_000.0, 2000);
        assert_eq!(signal.reading(20_000, "slots").value, None);
        signal.push(21_000, 21_000.0, 2010);
        assert_eq!(signal.reading(21_000, "slots").value, Some(10.0));
        signal.push(25_000, 21_000.0, 2010);
        assert_eq!(
            signal.reading(27_000, "log").state,
            "stale",
            "duplicate log samples must not extend freshness"
        );
    }

    #[test]
    fn average_decode_without_recent_timing_is_not_live() {
        let mut tracker = InferenceTracker::default();
        tracker.log(
            1,
            2,
            LogObservation::Decode {
                engine_us: None,
                tokens: 200,
                average: 42.0,
                recent: None,
            },
            1000,
        );
        let snapshot = tracker.snapshot(1000, None);
        assert_eq!(snapshot.decode.value, None);
        assert_eq!(snapshot.tasks[0].decode_average, Some(42.0));
        tracker.log(
            1,
            2,
            LogObservation::Decode {
                engine_us: None,
                tokens: 300,
                average: 40.0,
                recent: Some(35.0),
            },
            4000,
        );
        assert_eq!(tracker.snapshot(4000, None).decode.value, Some(35.0));
    }

    #[test]
    fn first_decode_log_may_cover_more_than_three_seconds() {
        let mut tracker = InferenceTracker::default();
        tracker.log(
            0,
            1,
            LogObservation::Decode {
                engine_us: None,
                tokens: 100,
                average: 10.0,
                recent: Some(10.0),
            },
            10_000,
        );
        assert_eq!(
            tracker.snapshot(10_000, None).decode.value,
            None,
            "a ten-second first generation interval is not a recent three-second rate"
        );
        tracker.log(
            0,
            1,
            LogObservation::Decode {
                engine_us: None,
                tokens: 130,
                average: 10.0,
                recent: Some(10.0),
            },
            13_000,
        );
        assert_eq!(tracker.snapshot(13_000, None).decode.window_ms, Some(3000));
        tracker.log(
            0,
            1,
            LogObservation::Decode {
                engine_us: None,
                tokens: 130,
                average: 10.0,
                recent: Some(10.0),
            },
            18_000,
        );
        assert_eq!(
            tracker.snapshot(19_000, None).decode.value,
            None,
            "duplicate generation logs must not keep a rate fresh"
        );
    }
}
