//! Qwenox separates the engine's per-slot KV cursor from API generation counters.
//! Correlate by request sequence, never by array order or a recycled slot index.
use super::{status, InstanceConfig, Value};
use crate::commands::{inference_metrics::SlotObservation, monitoring, telemetry::current_time_ms};
use reqwest::blocking::Client;
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

pub fn observations(kv: &Value, live: &Value) -> Option<Vec<SlotObservation>> {
    let active = live["active"].as_array()?;
    let slots = kv["slots"].as_array()?;
    if slots.len() > 8 || slots.len() != kv["nslots"].as_u64()? as usize {
        return None;
    }
    slots
        .iter()
        .map(|s| {
            let slot = u32::try_from(s["slot"].as_u64()?).ok()?;
            let processing = s["busy"].as_bool()?;
            let task = s["req"].as_u64().filter(|n| *n > 0 && processing);
            let row = active
                .iter()
                .find(|r| task.is_some() && r["req_seq"].as_u64() == task);
            let prompt = row
                .and_then(|r| r["prompt_tokens"].as_u64())
                .or_else(|| s["prompt_tokens"].as_u64());
            let prefill = s["stage"] == "prefill";
            let decoding = s["stage"] == "decode";
            let cursor = s["tokens"].as_u64();
            let progress = row.filter(|r| r["prefill_reported"] == true);
            // Older paired engines accept PROGRESS but publish only the per-layer
            // cursor during prefill. That cursor is not a generated-token counter.
            let processed = progress
                .and_then(|r| r["prefill_completed_tokens"].as_u64())
                .or_else(|| {
                    if prefill {
                        cursor.zip(prompt).map(|(v, limit)| v.min(limit))
                    } else {
                        None
                    }
                });
            let generated = row.and_then(|r| r["output_tokens"].as_u64()).or_else(|| {
                if prefill {
                    Some(0)
                } else if decoding {
                    cursor.zip(prompt).and_then(|(v, n)| v.checked_sub(n))
                } else {
                    None
                }
            });
            let prompt_ms = progress.and_then(|r| r["prefill_ms"].as_f64());
            Some(SlotObservation {
                slot,
                task,
                processing,
                processed,
                generated,
                prompt_ms,
                // elapsed_ms in /metrics/live includes queue and prompt. Only
                // consecutive output samples define the observed decode interval.
                predicted_ms: None,
                predicted_per_second: None,
                cached: progress.and_then(|r| r["cached_tokens"].as_u64()),
                draft: None,
                context: kv["slot_ctx"].as_u64(),
                prompt,
            })
        })
        .collect()
}

/// Moving deltas are reset on task switches and discontinuities. Never count
/// a cached prefix, the first observed cursor or a switch to decode as work.
#[derive(Default, Clone)]
pub struct Prefill {
    cursors: BTreeMap<(u32, u64), u64>,
    fallback: u64,
}
impl Prefill {
    pub fn observe(&mut self, kv: &Value, live: &Value) -> Option<u64> {
        let native = live["prefill_completed_tokens_total"].as_u64()?;
        let slots = observations(kv, live)?;
        let mut next = BTreeMap::new();
        for s in slots {
            let (Some(req), Some(tokens), Some(0)) = (s.task, s.processed, s.generated) else {
                continue;
            };
            if s.prompt_ms.is_some() {
                continue;
            }
            let id = (s.slot, req);
            if let Some(last) = self.cursors.get(&id) {
                self.fallback = self.fallback.saturating_add(tokens.saturating_sub(*last));
            }
            next.insert(id, tokens);
        }
        self.cursors = next;
        Some(native.saturating_add(self.fallback))
    }
}

pub fn observe(c: &InstanceConfig, kv: &Value, live: &Value, session: Option<&str>, ts: i64) {
    if let Some(slots) = observations(kv, live) {
        monitoring::observe_qwenox_slots(&c.id, session, &slots, ts, true);
    }
}

/// Keep the canonical one-second resource sample. Only collect extra numeric
/// observations while a live panel is visible; keep the system poll cadence.
pub fn between(
    client: &Client,
    c: &InstanceConfig,
    session: Option<&str>,
    start: Instant,
    owns: impl Fn() -> bool,
) {
    let interval = Duration::from_secs(1);
    loop {
        let remaining = interval.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            break;
        }
        if !crate::commands::live_rates::watching() {
            std::thread::sleep(remaining);
            break;
        }
        std::thread::sleep(remaining.min(Duration::from_millis(250)));
        if start.elapsed() >= interval || !owns() {
            break;
        }
        let at = current_time_ms();
        let Some(kv) = status::get(client, c, "/kv") else {
            break;
        };
        let Some(live) = status::get(client, c, "/metrics/live") else {
            break;
        };
        if !owns() {
            break;
        }
        observe(c, &kv, &live, session, at);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn kv(id: u64, tokens: u64, phase: &str) -> Value {
        json!({"slot_ctx":1048576,"nslots":1,"slots":[{"busy":true,"slot":0,"req":id,"tokens":tokens,"prompt_tokens":133882,"stage":phase}]})
    }
    fn live(id: u64, n: u64) -> Value {
        json!({"active":[{"req_seq":id,"prompt_tokens":133882,"output_tokens":n,"prefill_reported":false}],"prefill_completed_tokens_total":0})
    }
    #[test]
    fn native_without_progress_still_publishes_both_phases() {
        let mut tracker = crate::commands::inference_metrics::InferenceTracker::default();
        for (at, cursor, n, phase) in [
            (1000, 11200, 0, "prefill"),
            (2000, 14100, 0, "prefill"),
            (3000, 133920, 38, "decode"),
            (4000, 134008, 126, "decode"),
        ] {
            let samples = observations(&kv(5, cursor, phase), &live(5, n)).unwrap();
            tracker.qwenox_slots(&samples, at);
            if at == 2000 {
                assert_eq!(
                    tracker.live_snapshot(at, Some(1)).prefill.value,
                    Some(2900.0)
                );
                assert_eq!(tracker.snapshot(at, Some(1)).prefill.value, Some(2900.0));
            }
        }
        assert_eq!(
            tracker.snapshot(4000, Some(1)).tasks[0].decode_average,
            Some(88.0)
        );
        assert!(tracker.snapshot(4000, Some(1)).tasks[0].decode_average_estimated);
        let view = tracker.live_snapshot(4000, Some(1));
        assert_eq!(view.decode.value, Some(88.0));
        assert_eq!(view.tasks[0].decode_average, Some(88.0));
        assert_eq!(tracker.snapshot(4000, Some(1)).decode.value, Some(88.0));
        assert_ne!(tracker.live_snapshot(12000, Some(1)).decode.state, "live");
    }
    #[test]
    fn retain_only_progress_inside_one_request() {
        let mut p = Prefill::default();
        assert_eq!(p.observe(&kv(1, 10000, "prefill"), &live(1, 0)), Some(0));
        assert_eq!(p.observe(&kv(1, 10200, "prefill"), &live(1, 0)), Some(200));
        assert_eq!(p.observe(&kv(1, 133900, "decode"), &live(1, 18)), Some(200));
        assert_eq!(p.observe(&kv(2, 80000, "prefill"), &live(2, 0)), Some(200));
        let mut native = live(2, 0);
        native["active"][0]["prefill_reported"] = json!(true);
        native["active"][0]["prefill_completed_tokens"] = json!(1024);
        native["active"][0]["prefill_ms"] = json!(500);
        native["prefill_completed_tokens_total"] = json!(1024);
        assert_eq!(p.observe(&kv(2, 82000, "prefill"), &native), Some(1224));
    }
    #[test]
    fn match_slots_by_sequence_and_ignore_idle_cache() {
        let mut k = kv(8, 133908, "decode");
        k["slots"]
            .as_array_mut()
            .unwrap()
            .push(json!({"busy":true,"slot":1,"req":9,"stage":"decode","tokens":134220}));
        k["nslots"] = json!(2);
        let mut l = live(9, 316);
        l["active"]
            .as_array_mut()
            .unwrap()
            .push(live(8, 24)["active"][0].clone());
        let obs = observations(&k, &l).unwrap();
        assert_eq!(obs[0].generated, Some(24));
        assert_eq!(obs[1].generated, Some(316));
        k["slots"][0]["busy"] = json!(false);
        assert_eq!(observations(&k, &l).unwrap()[0].task, None);
    }
}
