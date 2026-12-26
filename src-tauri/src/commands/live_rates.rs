//! A bounded, read-only projection. No request text, GPU sampling, history
//! allocation or database work on the interactive path.
use super::inference_metrics::{InferenceThroughput, InferenceTracker, SlotObservation};
use super::monitoring;
use super::telemetry::current_time_ms;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const STEP: Duration = Duration::from_millis(500);
const FAST_STEP: Duration = Duration::from_millis(250);
const GUFO_SLOW: Duration = Duration::from_millis(20);
// llama-server serves slot reads on the inference queue. A single decode
// step can take tens of milliseconds even when the response is cheap.
const LLAMA_SLOW: Duration = Duration::from_millis(65);
const LIMIT: u64 = 256 * 1024;
const TIMEOUT: Duration = Duration::from_millis(200);
const LEASE_MS: i64 = 2_500;
static UNTIL: AtomicI64 = AtomicI64::new(0);
static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);

pub fn watching() -> bool {
    let left = UNTIL.load(Ordering::Relaxed) - current_time_ms();
    (1..=LEASE_MS).contains(&left)
}

pub fn observe(running: &[(String, u32)]) -> Vec<LiveView> {
    UNTIL.store(current_time_ms() + LEASE_MS, Ordering::Relaxed);
    monitoring::live_views(running)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Completion {
    pub ts: i64,
    pub decode: Option<f64>,
    pub prefill: Option<f64>,
}

fn positive(x: f64) -> Option<f64> {
    (x.is_finite() && x > 0.0).then_some(x)
}

impl Completion {
    pub fn new(decode: Option<f64>, prefill: Option<f64>) -> Option<Self> {
        let decode = decode.and_then(positive);
        let prefill = prefill.and_then(positive);
        (decode.is_some() || prefill.is_some()).then(|| Self {
            ts: current_time_ms(),
            decode,
            prefill,
        })
    }

    // FLM's native completion line uses *uncached* prompt work. Only accept
    // the structured terminal event, not the engine's lifetime profiler.
    pub fn flm(line: &str) -> Option<Self> {
        let (prefix, body) = line.split_once("Request done: prompt ")?;
        if !(prefix.trim().is_empty() || prefix.contains("FLM")) || !body.contains(", finish ") {
            return None;
        }
        let (prompt, generated) = body.split_once("), generated ")?;
        let read = |part: &str, tag: &str| {
            let timing = part.split_once(tag)?.1;
            let (seconds, rate) = timing.split_once(" s, ")?;
            positive(seconds.parse().ok()?)?;
            rate.split_once(" tok/s")?.0.parse().ok()
        };
        Self::new(read(generated, "(decode "), read(prompt, "(prefill "))
    }

    pub fn gufo(line: &str) -> Option<Self> {
        let (prefix, body) = line.split_once("] [http] request=r")?;
        if !(prefix.ends_with("[INFO") || prefix.ends_with("[DEBUG")) {
            return None;
        }
        let (id, fields) = body.split_once(" event=completed method=POST ")?;
        id.parse::<u64>().ok()?;
        let field = |key: &str| {
            fields
                .split_ascii_whitespace()
                .find_map(|f| f.strip_prefix(key))
        };
        if !(200..300).contains(&field("status=")?.parse::<u16>().ok()?)
            || !matches!(field("finish=")?, "stop" | "length" | "stop_sequence")
            || field("outcome=").is_some_and(|v| v != "completed")
        {
            return None;
        }
        Self::new(
            field("decode_tps=").and_then(|v| v.parse().ok()),
            field("prefill_tps=").and_then(|v| v.parse().ok()),
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveView {
    pub instance_id: String,
    pub pid: u32,
    pub session_id: Option<String>,
    pub ts: i64,
    pub inference: InferenceThroughput,
    pub last: Option<Completion>,
    pub streams: Vec<RoutedRate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flm: Option<FlmPhase>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GpuOutput {
    pub ts: i64,
    pub rate: f64,
    pub average: f64,
    pub window_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlmPhase {
    pub generating: bool,
    pub since: i64,
    pub prompt_tokens: Option<u64>,
    pub prefill_estimate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<GpuOutput>,
}

pub enum FlmEvent {
    Begin,
    Input(u64),
    GpuInput { prefix: u64, appended: u64 },
    Generate,
    End(Option<Completion>),
}

impl FlmEvent {
    pub fn parse(line: &str) -> Option<Self> {
        let line = line.trim();
        if let Some(summary) = Completion::flm(line) {
            return Some(Self::End(Some(summary)));
        }
        if line.ends_with("Prefill Cancelled!")
            || line.ends_with("Generation Cancelled!")
            || line.starts_with("[ERROR]") && line.contains("failed")
        {
            return Some(Self::End(None));
        }
        let body = line.strip_prefix("[FLM]")?.trim();
        match body {
            "Start prefill..." => Some(Self::Begin),
            "Start generating..." => Some(Self::Generate),
            _ if body.starts_with("Request done: prompt ") => Some(Self::End(None)),
            _ if body.starts_with("OGA generator: ") => {
                let text = body.strip_prefix("OGA generator: ")?;
                let number = |s: &str| s.split_ascii_whitespace().next()?.parse::<u64>().ok();
                let (prefix, appended) = if let Some(rest) = text.strip_prefix("replaying all ") {
                    (0, rest.split_once(" tokens")?.0.parse().ok()?)
                } else if let Some(rest) = text
                    .strip_prefix("reusing ")
                    .or_else(|| text.strip_prefix("rewound to "))
                {
                    let (reused, new) = rest.split_once(" tokens, appending ")?;
                    (reused.parse().ok()?, number(new)?)
                } else {
                    let rest = text.strip_prefix("image prompt of ")?;
                    let total = number(rest)?;
                    if let Some((_, new)) = rest.split_once(", appending ") {
                        let append = number(new)?;
                        (total.checked_sub(append)?, append)
                    } else {
                        (0, total)
                    }
                };
                Some(Self::GpuInput { prefix, appended })
            }
            _ if body.starts_with("No saved prefix matches:") => {
                let count = body
                    .rsplit_once("; prefilling ")?
                    .1
                    .strip_suffix(" tokens")?
                    .parse()
                    .ok()?;
                Some(Self::Input(count))
            }
            _ => None,
        }
    }
}

#[derive(Default)]
pub struct LiveMeter {
    pub tracker: InferenceTracker,
    pub completed: Option<Completion>,
    streams: std::collections::BTreeMap<u64, RoutedRate>,
    flm: Option<FlmPhase>,
    // Prefix already present before this request's first OGA chunk.
    oga_cached: Option<u64>,
}

impl LiveMeter {
    pub fn gpu_output(&mut self, started: i64, sample: GpuOutput) {
        if let Some(phase) = self
            .flm
            .as_mut()
            .filter(|p| p.generating && started >= p.since.saturating_sub(200))
        {
            phase.output = Some(sample);
        }
    }

    pub fn flm_event(&mut self, event: FlmEvent, now: i64) {
        // Native log boundaries are observed on the existing reader. A resumed
        // prefix without a measured new-token count must not use the KV length.
        match event {
            FlmEvent::Begin => {
                self.oga_cached = None;
                self.flm = Some(FlmPhase {
                    output: None,
                    generating: false,
                    since: now,
                    prompt_tokens: None,
                    prefill_estimate: None,
                })
            }
            FlmEvent::Input(n) => {
                if let Some(row) = self.flm.as_mut().filter(|row| !row.generating && n > 0) {
                    row.prompt_tokens = Some(n);
                    row.since = now;
                }
            }
            FlmEvent::GpuInput { prefix, appended } => {
                if let Some(row) = self.flm.as_mut().filter(|p| !p.generating) {
                    // Reuse within a chunked prompt is not a cross-request hit.
                    // A full replay or rewind can only lower the original reuse.
                    let cached = self.oga_cached.map_or(prefix, |n| n.min(prefix));
                    self.oga_cached = Some(cached);
                    row.prompt_tokens = (prefix - cached).checked_add(appended).filter(|n| *n > 0);
                }
            }
            FlmEvent::Generate => {
                let input = self
                    .flm
                    .as_ref()
                    .filter(|p| !p.generating && (0..=300_000).contains(&(now - p.since)));
                let estimate = input.and_then(|p| {
                    let ms = now - p.since;
                    (ms >= 1000).then_some(p.prompt_tokens? as f64 * 1000.0 / ms as f64)
                });
                self.flm = Some(FlmPhase {
                    generating: true,
                    output: None,
                    since: now,
                    prompt_tokens: input.and_then(|p| p.prompt_tokens),
                    prefill_estimate: estimate,
                });
            }
            FlmEvent::End(completion) => {
                self.flm = None;
                if let Some(completion) = completion {
                    self.completed = Some(completion);
                }
            }
        }
    }

    pub fn needs_slot_sample(&self, now: i64) -> bool {
        let count = self.tracker.active_count(now);
        // Keep regular polling intact. A single routed request with fresh
        // engine deltas needs no supplemental /slots calls. Do not infer
        // a mapping between slot IDs and concurrent routed requests.
        count > 1
            || (count == 1
                && !self.streams.values().any(|s| {
                    (0..=750).contains(&(now - s.ts)) && (s.decode.is_some() || s.prefill.is_some())
                }))
    }

    pub fn view(
        &self,
        id: &str,
        pid: u32,
        session: Option<&str>,
        now: i64,
        hint: Option<u64>,
    ) -> Option<LiveView> {
        let mut inference = self.tracker.live_snapshot(now, hint);
        // Aggregate all tasks, but bound the number of per-request rows on IPC.
        inference.tasks.truncate(64);
        let last = self
            .completed
            .as_ref()
            .filter(|c| (0..=300_000).contains(&(now - c.ts)))
            .cloned();
        let streams: Vec<_> = self
            .streams
            .values()
            .filter(|s| (0..=1_750).contains(&(now - s.ts)))
            .cloned()
            .collect();
        let mut flm = self
            .flm
            .as_ref()
            .filter(|p| (0..=300_000).contains(&(now - p.since)))
            .cloned();
        if let Some(phase) = flm.as_mut() {
            phase.output = phase
                .output
                .take()
                .filter(|s| (0..=1750).contains(&(now - s.ts)));
            if let Some(s) = phase.output.as_ref() {
                inference.decode = super::inference_metrics::RateReading {
                    value: Some(s.rate),
                    state: "live".into(),
                    source: "flm".into(),
                    sampled_at: Some(s.ts),
                    window_ms: Some(s.window_ms),
                    covered: 1,
                    expected: 1,
                };
            }
        }
        if flm.is_none()
            && inference.tasks.is_empty()
            && last.is_none()
            && streams.is_empty()
            && inference.decode.state == "unavailable"
        {
            return None;
        }
        Some(LiveView {
            instance_id: id.to_string(),
            pid,
            session_id: session.map(str::to_owned),
            ts: now,
            inference,
            last,
            streams,
            flm,
        })
    }
}

// Deserialize the numeric subset only; some builds include prompt or model
// strings in /slots. Never store, log or send those fields to the webview.
#[derive(Deserialize)]
struct Sample {
    id: u32,
    // Gufo reports -1 for unused slots in the same response as active slots.
    id_task: Option<i64>,
    is_processing: bool,
    n_prompt_tokens_processed: Option<u64>,
    n_prompt_tokens_cache: Option<u64>,
    n_prompt_tokens: Option<u64>,
    n_ctx: Option<u64>,
    prompt_ms: Option<f64>,
    predicted_ms: Option<f64>,
    predicted_per_second: Option<f64>,
    timings: Option<SlotTimings>,
    draft_proposed: Option<u64>,
    draft_accepted: Option<u64>,
    next_token: Option<Vec<Token>>,
}

#[derive(Deserialize)]
struct Token {
    n_decoded: Option<u64>,
}

#[derive(Deserialize, Default)]
struct SlotTimings {
    prompt_n: Option<u64>,
    prompt_ms: Option<f64>,
    predicted_n: Option<u64>,
    predicted_ms: Option<f64>,
    predicted_per_second: Option<f64>,
    cache_n: Option<u64>,
    draft_n: Option<u64>,
    draft_n_accepted: Option<u64>,
}

impl From<Sample> for SlotObservation {
    fn from(s: Sample) -> Self {
        let t = s.timings.unwrap_or_default();
        let generated = s
            .next_token
            .as_deref()
            .and_then(|v| v.first()?.n_decoded)
            .or(t.predicted_n);
        let processed = s.n_prompt_tokens_processed.or(t.prompt_n);
        // Never pair the duration of an older snapshot with a newer counter.
        let same_decode = t.predicted_n.is_some() && t.predicted_n == generated;
        let same_prompt = t.prompt_n.is_some() && t.prompt_n == processed;
        Self {
            slot: s.id,
            task: s.id_task.and_then(|id| u64::try_from(id).ok()),
            processing: s.is_processing,
            processed,
            generated,
            cached: s.n_prompt_tokens_cache.or(t.cache_n),
            prompt: s.n_prompt_tokens,
            context: s.n_ctx,
            predicted_ms: if same_decode {
                t.predicted_ms.or(s.predicted_ms)
            } else {
                s.predicted_ms
            },
            predicted_per_second: if same_decode {
                t.predicted_per_second.or(s.predicted_per_second)
            } else {
                s.predicted_per_second
            },
            prompt_ms: if same_prompt {
                t.prompt_ms.or(s.prompt_ms)
            } else {
                s.prompt_ms
            },
            draft: s
                .draft_proposed
                .zip(s.draft_accepted)
                .or_else(|| t.draft_n.zip(t.draft_n_accepted).filter(|_| same_decode)),
        }
    }
}

pub(super) fn regular_samples(data: &[u8]) -> Option<Vec<SlotObservation>> {
    let samples: Vec<Sample> = serde_json::from_slice(data).ok()?;
    Some(samples.into_iter().map(Into::into).collect())
}

fn parse_samples(data: &[u8]) -> Option<Vec<SlotObservation>> {
    let samples = regular_samples(data)?;
    if samples.is_empty() || samples.len() > 512 {
        return None;
    }
    Some(samples)
}

struct Permit;
impl Drop for Permit {
    fn drop(&mut self) {
        IN_FLIGHT.fetch_sub(1, Ordering::Relaxed);
    }
}

fn probe(
    client: &reqwest::blocking::Client,
    endpoint: &str,
    key: &str,
) -> Option<(Vec<SlotObservation>, i64)> {
    if !super::atomic_counter::reserve(&IN_FLIGHT, 1, 2) {
        return None;
    }
    let _permit = Permit;
    let req = client.get(format!("{endpoint}/slots")).timeout(TIMEOUT);
    let req = if key.is_empty() {
        req
    } else {
        req.bearer_auth(key)
    };
    let res = req.send().ok()?;
    let received = current_time_ms();
    if !res.status().is_success() || res.content_length().is_some_and(|size| size > LIMIT) {
        return None;
    }
    let mut data = Vec::with_capacity(4096);
    res.take(LIMIT + 1).read_to_end(&mut data).ok()?;
    if data.len() as u64 > LIMIT {
        return None;
    }
    Some((parse_samples(&data)?, received))
}

// Per-instance sampler thread. Keep the compatibility cap available when
// running on a busy host without changing any model launch arguments.
fn sampling_step(timed: bool, elapsed: Duration, capped: bool, threshold: Duration) -> Duration {
    if timed && elapsed < threshold && !capped {
        FAST_STEP
    } else {
        STEP
    }
}

// Runs on the existing instance sampler thread, never on the inference,
// proxy or UI thread. Only use slack before the *original* next deadline.
#[allow(clippy::too_many_arguments)]
pub fn between_polls(
    client: &reqwest::blocking::Client,
    endpoint: &str,
    key: &str,
    id: &str,
    session: Option<&str>,
    started: Instant,
    delay: Duration,
    gufo_timed: bool,
    llama: bool,
    owns: &impl Fn() -> bool,
) {
    let deadline = Instant::now() + delay;
    if !can_accelerate() || started.elapsed() >= Duration::from_millis(100) {
        std::thread::sleep(delay);
        return;
    }
    static GUFO_CAP: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    static LLAMA_CAP: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let (cap, key_name, threshold) = if llama {
        (&LLAMA_CAP, "LSM_LLAMA_LIVE_INTERVAL_MS", LLAMA_SLOW)
    } else {
        (&GUFO_CAP, "LSM_GUFO_LIVE_INTERVAL_MS", GUFO_SLOW)
    };
    let capped = *cap.get_or_init(|| std::env::var(key_name).as_deref() == Ok("500"))
        || FAST_HOLD.get().is_some_and(|until| Instant::now() < until);
    let step = sampling_step(
        (llama || gufo_timed) && watching(),
        started.elapsed(),
        capped,
        threshold,
    );
    let mut next = started + step;
    while next + TIMEOUT < deadline {
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
        if Instant::now() + TIMEOUT >= deadline {
            break;
        }
        next = Instant::now() + step;
        if !monitoring::needs_fast_sample(id, session) {
            continue;
        }
        if !owns() {
            return;
        }
        let stamp = current_time_ms();
        let sent = Instant::now();
        let Some((slots, received)) = probe(client, endpoint, key) else {
            cool_down();
            break;
        };
        if !owns() {
            return;
        }
        monitoring::live_slot_sample(id, session, &slots, if llama { received } else { stamp });
        let elapsed = sent.elapsed();
        if elapsed >= Duration::from_millis(80) {
            cool_down();
            break;
        }
        if step == FAST_STEP && elapsed >= threshold {
            FAST_HOLD.set(Some(Instant::now() + Duration::from_secs(10)));
            break;
        }
    }
    std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
}

thread_local! {
    static BACKOFF: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
    static FAST_HOLD: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

fn cool_down() {
    BACKOFF.set(Some(Instant::now() + Duration::from_secs(15)));
}

pub fn can_accelerate() -> bool {
    BACKOFF.get().is_none_or(|until| Instant::now() >= until)
}

// Read only counters already present in the protocol parser. No changes to
// request flags, downstream events, quota accounting or tokenization.
#[derive(Debug, Clone, Copy, Default)]
pub struct StreamTiming {
    estimated: bool,
    decode: Option<(u64, f64)>,
    reported_decode: Option<f64>,
    prefill: Option<(u64, f64)>,
    final_usage: bool,
}

impl StreamTiming {
    fn decode_average(&self) -> Option<f64> {
        // llama.cpp can exclude the first (prompt-logit) token, whereas Gufo
        // counts all generated tokens. Respect a reported zero for the first
        // token rather than dividing it by the clamped one-microsecond clock.
        match self.reported_decode {
            Some(rate) => positive(rate),
            None => average(self.decode),
        }
    }

    pub fn read(data: &serde_json::Value) -> Option<Self> {
        let pair = |value: &serde_json::Value, count: &str, elapsed: &str| {
            let n = value.get(count)?.as_u64()?;
            let ms = positive(value.get(elapsed)?.as_f64()?)?;
            (n > 0).then_some((n, ms))
        };
        let metrics = data.get("timings");
        let mut decode = metrics.and_then(|t| pair(t, "predicted_n", "predicted_ms"));
        let mut prefill = metrics
            .and_then(|t| pair(t, "prompt_n", "prompt_ms"))
            .or_else(|| {
                // Both llama.cpp and Gufo include cache hits in progress.processed.
                // Their timings.prompt_n and slot counters already exclude them.
                let progress = data.get("prompt_progress")?;
                let (all, ms) = pair(progress, "processed", "time_ms")?;
                let work = all.checked_sub(progress.get("cache")?.as_u64()?)?;
                (work > 0).then_some((work, ms))
            });
        let mut final_usage = false;
        if let Some(usage) = data
            .get("usage")
            .filter(|v| v.get("decoding_duration").is_some())
        {
            final_usage = true;
            decode =
                pair(usage, "completion_tokens", "decoding_duration").map(|(n, t)| (n, t * 1000.0));
            prefill = pair(usage, "prompt_tokens", "prefill_duration_ttft").and_then(|(n, t)| {
                let cached = usage
                    .pointer("/prompt_tokens_details/cached_tokens")?
                    .as_u64()?;
                Some((n.checked_sub(cached)?, t * 1000.0))
            });
        }
        (decode.is_some() || prefill.is_some()).then_some(Self {
            estimated: false,
            decode,
            reported_decode: decode.and_then(|_| metrics?.get("predicted_per_second")?.as_f64()),
            prefill,
            final_usage,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutedRate {
    pub id: u64,
    pub ts: i64,
    pub decode: Option<f64>,
    pub prefill: Option<f64>,
    pub decode_average: Option<f64>,
    pub prefill_average: Option<f64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub estimated: bool,
}

/// The optional logprobs array is the only per-token signal on FLM's
/// streamed OpenAI chat endpoint. Never count chunks or tokenize user text.
#[derive(Default, Debug)]
pub struct FlmOutput {
    first: Option<Instant>,
    count: u64,
    incomplete: bool,
}

impl FlmOutput {
    pub fn observe(&mut self, data: &serde_json::Value) -> Option<StreamTiming> {
        if self.incomplete {
            return None;
        }
        let choices = data.get("choices")?.as_array()?;
        let choice = choices.first()?;
        let delta = choice.get("delta")?;
        let content = delta
            .get("content")
            .and_then(|v| v.as_str())
            .is_some_and(|v| !v.is_empty());
        let unsupported = choices.len() != 1
            || [
                "tool_calls",
                "reasoning",
                "reasoning_content",
                "function_call",
            ]
            .iter()
            .any(|key| {
                delta
                    .get(*key)
                    .is_some_and(|v| !v.is_null() && v.as_str() != Some(""))
            });
        if !content && !unsupported {
            return None;
        }
        let n = choice
            .pointer("/logprobs/content")
            .and_then(|v| v.as_array())
            .map_or(0, Vec::len);
        if unsupported || n == 0 {
            self.incomplete = true;
            return self.first.map(|_| StreamTiming {
                estimated: true,
                ..Default::default()
            });
        }
        let Some(first) = self.first else {
            self.first = Some(Instant::now());
            return None;
        };
        self.count = self.count.saturating_add(n as u64);
        let elapsed = first.elapsed().as_secs_f64() * 1000.0;
        (elapsed >= 500.0).then_some(StreamTiming {
            estimated: true,
            decode: Some((self.count, elapsed)),
            ..Default::default()
        })
    }
}

fn average(sample: Option<(u64, f64)>) -> Option<f64> {
    let (n, ms) = sample?;
    positive(n as f64 * 1000.0 / ms)
}

fn delta(first: Option<(u64, f64)>, latest: Option<(u64, f64)>) -> Option<f64> {
    let (n, start) = first?;
    let (m, end) = latest?;
    let dt = end - start;
    (100.0..=1_750.0)
        .contains(&dt)
        .then_some(m.checked_sub(n)? as f64 * 1000.0 / dt)
}

pub struct StreamTap {
    id: u64,
    session: String,
    published: Option<Instant>,
    previous: StreamTiming,
    latest: StreamTiming,
}

impl StreamTap {
    pub fn new(session: &str) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            session: session.to_string(),
            published: None,
            previous: StreamTiming::default(),
            latest: StreamTiming::default(),
        }
    }

    pub fn update(&mut self, instance: &str, sample: StreamTiming) {
        self.latest = sample;
        if sample.estimated && sample.decode.is_none() {
            monitoring::try_live_stream(instance, &self.session, |m| {
                m.streams.remove(&self.id);
            });
            return;
        }
        let interval = if sample.estimated { 500 } else { 250 };
        if sample.final_usage
            || self
                .published
                .is_some_and(|t| t.elapsed() < Duration::from_millis(interval))
            || !watching()
        {
            return;
        }
        let ts = current_time_ms();
        let entry = RoutedRate {
            id: self.id,
            ts,
            estimated: sample.estimated,
            decode: if sample.estimated && self.published.is_none() {
                delta(Some((0, 0.0)), sample.decode)
            } else if sample.estimated == self.previous.estimated {
                delta(self.previous.decode, sample.decode)
            } else {
                None
            },
            prefill: if sample.decode.is_none() {
                delta(self.previous.prefill, sample.prefill)
            } else {
                None
            },
            decode_average: sample.decode_average(),
            prefill_average: average(sample.prefill),
        };
        self.published = Some(Instant::now());
        self.previous = sample;
        monitoring::try_live_stream(instance, &self.session, |meter| {
            meter
                .streams
                .retain(|_, v| (0..=1750).contains(&(ts - v.ts)));
            if meter.streams.len() < 64 || meter.streams.contains_key(&self.id) {
                meter.streams.insert(self.id, entry);
            }
        });
    }

    pub fn finish(self, instance: &str, success: bool) {
        let completed = Completion::new(self.latest.decode_average(), average(self.latest.prefill));
        if self.published.is_none() && completed.is_none() {
            return;
        }
        monitoring::try_live_stream(instance, &self.session, |meter| {
            meter.streams.remove(&self.id);
            if success && !self.latest.estimated && completed.is_some() {
                meter.completed = completed;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn oga_prefill_tracks_full_replay_new_chunks_and_reused_prefix() {
        let mut meter = LiveMeter::default();
        let line = |s: &str| FlmEvent::parse(s).unwrap();
        meter.flm_event(FlmEvent::Begin, 1000);
        meter.flm_event(
            line("[FLM]  OGA generator: replaying all 4096 tokens (slot 1 of 3, new)"),
            1010,
        );
        meter.flm_event(
            line("[FLM]  OGA generator: reusing 4096 tokens, appending 1059 (slot 1 of 3)"),
            3240,
        );
        meter.flm_event(FlmEvent::Generate, 4000);
        let p = meter.flm.as_ref().unwrap();
        assert_eq!(p.prompt_tokens, Some(5155));
        assert_eq!(p.prefill_estimate, Some(5155.0 / 3.0));
        meter.flm_event(FlmEvent::End(None), 4100);
        meter.flm_event(FlmEvent::Begin, 5000);
        meter.flm_event(
            line("[FLM]  OGA generator: reusing 4096 tokens, appending 1059 (slot 2 of 3)"),
            5020,
        );
        meter.flm_event(
            line("[FLM]  OGA generator: reusing 5155 tokens, appending 45 (slot 2 of 3)"),
            5060,
        );
        meter.flm_event(FlmEvent::Generate, 7000);
        assert_eq!(meter.flm.as_ref().unwrap().prefill_estimate, Some(552.0));
        let sample = GpuOutput {
            ts: 8000,
            rate: 43.0,
            average: 40.0,
            window_ms: 1010,
        };
        meter.gpu_output(4000, sample.clone());
        assert!(meter.flm.as_ref().unwrap().output.is_none());
        meter.gpu_output(7000, sample);
        assert_eq!(
            meter
                .view("id", 1, None, 8001, None)
                .unwrap()
                .inference
                .decode
                .value,
            Some(43.0)
        );
        assert!(meter
            .view("id", 1, None, 10000, None)
            .unwrap()
            .flm
            .unwrap()
            .output
            .is_none());
        meter.flm_event(FlmEvent::End(None), 11000);
        assert!(meter.view("id", 1, None, 11001, None).is_none());
        assert!(FlmEvent::parse("[FLM]  OGA generator: replaying all bad tokens").is_none());
    }

    #[test]
    fn oga_image_input_counts_only_appended_tokens_and_rejects_invalid_totals() {
        let parse = |text: &str| FlmEvent::parse(&format!("[FLM] OGA generator: {text}"));
        assert!(matches!(
            parse("image prompt of 512 tokens, appending 127"),
            Some(FlmEvent::GpuInput {
                prefix: 385,
                appended: 127
            })
        ));
        assert!(matches!(
            parse("image prompt of 512 tokens"),
            Some(FlmEvent::GpuInput {
                prefix: 0,
                appended: 512
            })
        ));
        assert!(parse("image prompt of 127 tokens, appending 512").is_none());
        assert!(parse("unknown prompt of 512 tokens").is_none());
    }

    #[test]
    fn responsive_llama_and_timed_gufo_use_quarter_second_steps() {
        assert_eq!(
            sampling_step(true, Duration::from_millis(4), false, GUFO_SLOW),
            FAST_STEP
        );
        assert_eq!(sampling_step(true, GUFO_SLOW, false, GUFO_SLOW), STEP);
        assert_eq!(sampling_step(false, Duration::ZERO, false, GUFO_SLOW), STEP);
        assert_eq!(sampling_step(true, Duration::ZERO, true, GUFO_SLOW), STEP);
        assert_eq!(
            sampling_step(true, Duration::from_millis(40), false, LLAMA_SLOW),
            FAST_STEP
        );
        assert_eq!(sampling_step(true, LLAMA_SLOW, false, LLAMA_SLOW), STEP);
    }

    #[test]
    fn flm_phase_never_uses_old_results_or_cached_context_as_input() {
        let mut meter = LiveMeter::default();
        meter.flm_event(FlmEvent::parse("[FLM]  Start prefill...").unwrap(), 100);
        meter.flm_event(
            FlmEvent::parse(
                "[FLM]  No saved prefix matches: no snapshots saved yet; prefilling 5151 tokens",
            )
            .unwrap(),
            130,
        );
        assert!(
            FlmEvent::parse("[FLM]  Reading state at context length 5151, K/V rows from 0")
                .is_none()
        );
        meter.flm_event(FlmEvent::parse("[FLM]  Start generating...").unwrap(), 4130);
        let view = meter.view("test", 1, None, 4200, None).unwrap();
        assert_eq!(view.flm.unwrap().prefill_estimate, Some(1287.75));
        assert_eq!(view.inference.decode.value, None);
        meter.flm_event(FlmEvent::End(None), 4500);
        assert!(meter.view("test", 1, None, 4600, None).is_none());
        meter.flm_event(FlmEvent::Begin, 5000);
        meter.flm_event(FlmEvent::Generate, 9000);
        assert!(meter.flm.as_ref().unwrap().prefill_estimate.is_none());
        assert!(meter.view("test", 1, None, 310000, None).is_none());
        meter.flm_event(
            FlmEvent::parse("[❌ ] Generation Cancelled!").unwrap(),
            9100,
        );
        assert!(meter.flm.is_none());
    }

    #[test]
    fn passive_flm_counts_token_entries_and_drops_incomplete_coverage() {
        let plain = json!({"choices":[{"delta":{"content":"plain text"}}]});
        let first = json!({"choices":[{"delta":{"content":"ab"},"logprobs":{"content":[{},{}]}}]});
        let next =
            json!({"choices":[{"delta":{"content":"cde"},"logprobs":{"content":[{},{},{}]}}]});
        let mut clock = FlmOutput::default();
        assert!(clock.observe(&first).is_none());
        clock.first = Some(Instant::now() - Duration::from_secs(1));
        let value = clock.observe(&next).unwrap();
        assert!(value.estimated);
        assert_eq!(value.decode.unwrap().0, 3);
        assert!(clock.observe(&plain).unwrap().decode.is_none());
        assert!(clock.observe(&next).is_none());
        let mut missing = FlmOutput::default();
        assert!(missing.observe(&plain).is_none());
        assert!(missing.observe(&first).is_none());
        assert!(missing.incomplete);
    }

    #[test]
    fn native_llama_totals_are_not_inflated_by_the_first_prompt_token() {
        let mut tracker = InferenceTracker::default();
        for (wall, n, ms, rate) in [
            (1000, 1, 0.001, 0.0),
            (1500, 11, 250.001, 40.0),
            (2000, 26, 500.001, 50.0),
        ] {
            let data = json!([{"id":0,"id_task":22,"is_processing":true,
                "next_token":[{"n_decoded":n}],"n_prompt_tokens_processed":320,
                "timings":{"cache_n":2048,"prompt_n":320,"prompt_ms":200,
                "draft_n":30,"draft_n_accepted":12,
                "predicted_n":n,"predicted_ms":ms,"predicted_per_second":rate}}]);
            let slots = parse_samples(data.to_string().as_bytes()).unwrap();
            assert_eq!(slots[0].draft, Some((30, 12)));
            tracker.slots(&slots, wall);
            let now = tracker.live_snapshot(wall, None);
            assert_eq!(now.tasks[0].prefill_average, Some(1600.0));
            assert_eq!(now.tasks[0].cached_tokens, Some(2048));
            assert_eq!(now.tasks[0].decode_average, (n > 1).then_some(rate));
            if n == 26 {
                assert_eq!(now.decode.source, "engine");
                assert!((now.decode.value.unwrap() - 50.0).abs() < 1e-5);
                assert_eq!(tracker.snapshot(wall, None).decode.value, Some(25.0));
            }
        }
    }

    #[test]
    fn conflicting_llama_timing_counters_are_not_combined() {
        let bytes = br#"[{"id":0,"id_task":22,"is_processing":true,
          "next_token":[{"n_decoded":31}],"n_prompt_tokens_processed":320,
          "timings":{"prompt_n":308,"prompt_ms":200,"predicted_n":12,
          "predicted_ms":200,"predicted_per_second":55}}]"#;
        let slots = regular_samples(bytes).unwrap();
        assert_eq!(slots[0].generated, Some(31));
        assert_eq!(slots[0].prompt_ms, None);
        assert_eq!(slots[0].predicted_ms, None);
        assert_eq!(slots[0].predicted_per_second, None);
    }

    #[test]
    fn samples_are_numeric_only_and_gufo_clocks_are_preserved() {
        let data = br#"[{"id":7,"is_processing":true,"id_task":45,"n_prompt_tokens_processed":500,
            "n_prompt_tokens_cache":4000,"next_token":[{"n_decoded":12}],
            "prompt_ms":200,"predicted_ms":400,"prompt":"excluded input","generated":"excluded output"},
            {"id":8,"id_task":-1,"is_processing":false}]"#;
        let slots = parse_samples(data).unwrap();
        assert_eq!(slots[1].task, None);
        let mut live = LiveMeter::default();
        live.tracker.slots(&slots, 2000);
        let view = live
            .view("demo", 42, Some("session-a"), 2100, None)
            .unwrap();
        assert_eq!(view.inference.tasks[0].decode_average, Some(30.0));
        assert_eq!(view.inference.tasks[0].prefill_average, Some(2500.0));
        assert_eq!(view.inference.decode.value, None);
        let encoded = serde_json::to_string(&view).unwrap();
        assert!(!encoded.contains("excluded"));
        assert!(parse_samples(br#"[{"is_processing":true}]"#).is_none());
        assert!(parse_samples(b"[]").is_none());
    }

    #[test]
    fn supplemental_work_stops_on_idle_or_fresh_stream_and_backs_off_on_slow_calls() {
        let slots = parse_samples(
            br#"[{"id":0,"id_task":3,"is_processing":true},
            {"id":1,"id_task":4,"is_processing":true}]"#,
        )
        .unwrap();
        let mut meter = LiveMeter::default();
        assert!(!meter.needs_slot_sample(1000));
        meter.tracker.slots(&slots[..1], 1000);
        assert!(meter.needs_slot_sample(1000));
        meter.streams.insert(
            1,
            RoutedRate {
                id: 1,
                estimated: false,
                ts: 1000,
                decode: Some(24.5),
                decode_average: Some(24.8),
                prefill: None,
                prefill_average: None,
            },
        );
        assert!(!meter.needs_slot_sample(1100));
        assert!(meter.needs_slot_sample(1800));
        meter.tracker.slots(&slots, 1300);
        assert!(meter.needs_slot_sample(1300));
        assert!(!meter.needs_slot_sample(6500));
        cool_down();
        assert!(!can_accelerate());
        BACKOFF.set(Some(Instant::now()));
        assert!(can_accelerate());
    }

    #[test]
    fn engine_summaries_are_not_instantaneous_or_carried_across_sessions() {
        let gufo = "time [INFO] [http] request=r123 event=completed method=POST status=200 outcome=completed prefill_tokens=0 finish=length prefill_tps=0 decode_tps=31.09";
        assert_eq!(Completion::gufo(gufo).unwrap().decode, Some(31.09));
        assert!(Completion::gufo(&gufo.replace("200", "500")).is_none());
        let flm = "[FLM] Request done: prompt 2304 tokens (2048 cached) (prefill 0.250 s, 1024.00 tok/s), generated 60 tokens (decode 2.000 s, 30.00 tok/s), kv 2364/8192, finish stop";
        let complete = Completion::flm(flm).unwrap();
        assert_eq!(complete.decode, Some(30.0));
        assert_eq!(complete.prefill, Some(1024.0));
        assert!(Completion::flm("Average decoding speed: 40.0 tokens/s").is_none());
        let now = complete.ts;
        let meter = LiveMeter {
            completed: Some(complete),
            ..Default::default()
        };
        let view = meter.view("flm", 7, Some("s"), now, None).unwrap();
        assert!(view.inference.decode.value.is_none());
        assert_eq!(view.last.unwrap().decode, Some(30.0));
        assert!(meter
            .view("flm", 7, Some("s"), now + 300_001, None)
            .is_none());
    }

    #[test]
    fn passive_stream_uses_timing_counters_not_message_chunks() {
        let first = StreamTiming::read(&json!({"timings":{
            "predicted_n":1,"predicted_ms":0.001,"predicted_per_second":0.0
        }}))
        .unwrap();
        assert_eq!(first.decode_average(), None);
        let native = StreamTiming::read(&json!({"timings":{
            "predicted_n":1050,"predicted_ms":17460.34,"predicted_per_second":60.07902711608757
        }}))
        .unwrap();
        assert_eq!(native.decode_average(), Some(60.07902711608757));
        let early = StreamTiming::read(
            &json!({"prompt_progress":{"cache":4000,"processed":4080,"time_ms":200}}),
        )
        .unwrap();
        assert_eq!(average(early.prefill), Some(400.0));
        for processed in [80, 4000] {
            assert!(StreamTiming::read(
                &json!({"prompt_progress":{"cache":4000,"processed":processed,"time_ms":200}}),
            )
            .is_none());
        }
        let next_progress = StreamTiming::read(
            &json!({"prompt_progress":{"cache":4000,"processed":4280,"time_ms":700}}),
        )
        .unwrap();
        assert_eq!(delta(early.prefill, next_progress.prefill), Some(400.0));
        let timed =
            StreamTiming::read(&json!({"timings":{"cache_n":4000,"prompt_n":80,"prompt_ms":200}}))
                .unwrap();
        assert_eq!(average(timed.prefill), Some(400.0));
        let sample =
            StreamTiming::read(&json!({"timings":{"predicted_n":100,"predicted_ms":4000}}))
                .unwrap();
        let next = StreamTiming::read(&json!({"timings":{"predicted_n":120,"predicted_ms":4500}}))
            .unwrap();
        assert_eq!(sample.decode_average(), Some(25.0));
        assert_eq!(delta(sample.decode, next.decode), Some(40.0));
        assert_eq!(delta(next.decode, sample.decode), None);
        assert!(
            StreamTiming::read(&json!({"choices":[{"delta":{"content":"some words"}}]})).is_none()
        );
        assert!(
            StreamTiming::read(&json!({"timings":{"predicted_n":7,"predicted_ms":0}})).is_none()
        );
        let last = StreamTiming::read(&json!({"usage":{
            "prompt_tokens":1000,"prompt_tokens_details":{"cached_tokens":920},"completion_tokens":120,
            "decoding_duration":4.0,"prefill_duration_ttft":0.2
        }})).unwrap();
        assert!(last.final_usage);
        assert_eq!(average(last.decode), Some(30.0));
        assert_eq!(average(last.prefill), Some(400.0));
    }

    #[test]
    fn extra_ticks_never_rewrite_the_canonical_timeline() {
        let id = "quick-rate-split-test";
        let now = current_time_ms();
        let slots = |n| {
            parse_samples(format!(
            r#"[{{"id":0,"id_task":1,"is_processing":true,"next_token":[{{"n_decoded":{n}}}]}}]"#
        ).as_bytes()).unwrap()
        };
        monitoring::observe_inference_slots(id, Some("session"), &slots(10), now - 500);
        monitoring::live_slot_sample(id, Some("old"), &slots(7000), now - 200);
        monitoring::live_slot_sample(id, Some("session"), &slots(30), now);
        let views = observe(&[(id.to_owned(), 7)]);
        assert_eq!(views[0].inference.decode.value, Some(40.0));
        assert!(monitoring::get_monitoring_series(Some(id.into()), None).is_empty());
        let stored = monitoring::capture_frame(id).unwrap();
        assert_eq!(stored.inference.unwrap().decode.value, None);
        let mut tap = StreamTap::new("session");
        tap.update(
            id,
            StreamTiming {
                decode: Some((123, 4000.0)),
                ..Default::default()
            },
        );
        let reading = observe(&[(id.to_owned(), 7)]);
        assert_eq!(reading[0].inference.decode.value, Some(40.0));
        assert_eq!(reading[0].streams[0].decode_average, Some(30.75));
        tap.finish(id, true);
        assert!(observe(&[(id.to_owned(), 7)])[0].streams.is_empty());
        monitoring::remove_instance(id);
        assert!(observe(&[(id.to_owned(), 7)]).is_empty());
    }
}
