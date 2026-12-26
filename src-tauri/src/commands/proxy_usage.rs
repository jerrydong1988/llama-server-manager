use super::usage_diagnostics::{correlation_id, ContextBudget, UsageFailure};
use super::usage_protocol::{TokenUsage, UsageAccumulator, UsageProtocol};
use axum::{
    body::{Body, Bytes},
    response::Response,
};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UsageRecord {
    pub request_id: String,
    pub key_id: String,
    pub key_name: String,
    pub model: String,
    pub instance_id: String,
    pub endpoint: String,
    pub kind: String,
    pub started_at: i64,
    pub completed_at: i64,
    pub http_status: u16,
    pub forwarded: bool,
    pub outcome: String,
    pub quality: String,
    pub source: String,
    pub tokens: TokenUsage,
    pub duration_ms: u64,
    pub queue_ms: u64,
    #[serde(default)]
    pub queue_entered: bool,
    pub first_output_ms: Option<u64>,
    pub finish_reason: Option<String>,
    pub items: Option<u64>,
    #[serde(default)]
    pub failure: Option<UsageFailure>,
    #[serde(default)]
    pub context_budget: Option<ContextBudget>,
    #[serde(default)]
    pub response_request_id: Option<String>,
    #[serde(default)]
    pub response_x_request_id: Option<String>,
    #[serde(default)]
    pub upstream_request_id: Option<String>,
}

pub(crate) struct QueueTimer {
    usage: UsageHandle,
    started: Instant,
}

impl Drop for QueueTimer {
    fn drop(&mut self) {
        self.usage
            .queue(self.started.elapsed().as_millis().min(u64::MAX as u128) as u64);
    }
}

struct Observation {
    live: Option<super::live_rates::StreamTap>,
    checkpoint: Option<(Arc<crate::checkpoint::CheckpointCoordinator>, u32)>,
    quota: Option<super::usage_quota::QuotaPermit>,
    record: UsageRecord,
    parser: UsageAccumulator,
    started: Instant,
    streaming: bool,
    finished: bool,
    recorded: bool,
}

impl Observation {
    fn sample_timing(&mut self) {
        if let (Some(live), Some(timing)) = (&mut self.live, self.parser.timing.take()) {
            live.update(&self.record.instance_id, timing);
        }
    }

    fn finalize(&mut self) {
        if self.recorded {
            return;
        }
        self.recorded = true;
        self.parser.flush_event();
        self.sample_timing();
        self.record.completed_at = super::telemetry::current_time_ms();
        self.record.duration_ms = self.started.elapsed().as_millis().min(u64::MAX as u128) as u64;
        self.record.outcome = if !self.finished {
            "cancelled"
        } else if self.record.http_status >= 400 && !self.record.forwarded {
            "rejected"
        } else if self.record.http_status >= 400 || self.parser.failed {
            "failed"
        } else if self.streaming && !self.parser.terminal {
            "incomplete"
        } else {
            "success"
        }
        .into();
        if let Some(tap) = self.live.take() {
            tap.finish(&self.record.instance_id, self.record.outcome == "success");
        }
        if self.record.failure.is_none() {
            self.record.failure = match self.record.outcome.as_str() {
                "cancelled" => Some(UsageFailure::new("delivery", "client_cancelled")),
                "incomplete" => Some(UsageFailure::new("stream", "stream_interrupted")),
                "failed" => Some(UsageFailure::new(
                    if self.streaming { "stream" } else { "upstream" },
                    "upstream_error",
                )),
                "rejected" => Some(UsageFailure::local(self.record.http_status, "")),
                _ => None,
            };
        }
        self.record.tokens = self.parser.tokens.clone();
        self.record.quality = self.parser.quality(self.record.forwarded).into();
        if self.streaming && !self.parser.terminal && self.record.quality == "complete" {
            self.record.quality = "partial".into();
        }
        self.record.source = self.parser.source.into();
        self.record.finish_reason = self.parser.finish_reason.clone();
        if self.record.forwarded && self.record.outcome == "success" {
            if let (Some((coordinator, pid)), Some((cached, input))) =
                (self.checkpoint.take(), self.parser.measured_reuse())
            {
                coordinator.observe_restored_response(&self.record.instance_id, pid, cached, input);
            }
        }
        if let Some(permit) = self.quota.take() {
            permit.finish(&self.record);
        }
        super::usage_store::record(self.record.clone());
    }
}

impl Drop for Observation {
    fn drop(&mut self) {
        self.finalize();
    }
}

#[derive(Clone)]
pub(crate) struct UsageHandle(Arc<Mutex<Observation>>);

impl UsageHandle {
    pub fn new(endpoint: &str) -> Option<Self> {
        let protocol = UsageProtocol::from_path(endpoint)?;
        super::usage_store::begin_recording();
        let started_at = super::telemetry::current_time_ms();
        Some(Self(Arc::new(Mutex::new(Observation {
            live: None,
            checkpoint: None,
            quota: None,
            record: UsageRecord {
                request_id: format!("usage_{}", uuid::Uuid::new_v4().simple()),
                key_id: "unauthenticated".into(),
                key_name: "unauthenticated".into(),
                model: String::new(),
                instance_id: String::new(),
                endpoint: endpoint.into(),
                kind: protocol.kind().into(),
                started_at,
                completed_at: started_at,
                http_status: 0,
                forwarded: false,
                outcome: String::new(),
                quality: "unknown".into(),
                source: "none".into(),
                tokens: TokenUsage::default(),
                duration_ms: 0,
                queue_ms: 0,
                queue_entered: false,
                first_output_ms: None,
                finish_reason: None,
                items: None,
                failure: None,
                context_budget: None,
                response_request_id: None,
                response_x_request_id: None,
                upstream_request_id: None,
            },
            parser: UsageAccumulator::new(protocol),
            started: Instant::now(),
            streaming: false,
            finished: false,
            recorded: false,
        }))))
    }

    pub fn identity(&self, id: &str, name: &str) {
        let mut state = self.0.lock().unwrap();
        state.record.key_id = id.into();
        state.record.key_name = name.chars().take(256).collect();
    }
    pub fn request(&self, body: &[u8]) {
        if let Ok(value) = serde_json::from_slice::<Value>(body) {
            let mut s = self.0.lock().unwrap();
            // Client selectors become a metric dimension only after resolving
            // an actual configured target. Rejected arbitrary names share one bucket.
            s.record.model.clear();
            let items = if s.parser.protocol == UsageProtocol::Embedding {
                value.get("input").or_else(|| value.get("content"))
            } else if s.parser.protocol == UsageProtocol::Rerank {
                value.get("documents").or_else(|| value.get("texts"))
            } else {
                None
            };
            s.record.items = items.map(|v| match v.as_array() {
                Some(a)
                    if s.parser.protocol == UsageProtocol::Embedding
                        && a.first().is_some_and(Value::is_number) =>
                {
                    1
                }
                Some(a) => a.len() as u64,
                None => 1,
            });
        }
    }
    pub fn target(&self, instance: &str, public_model: &str) {
        let mut s = self.0.lock().unwrap();
        s.record.instance_id = instance.into();
        // Never persist upstream file paths or undeclared client model selectors.
        s.record.model = public_model.chars().take(512).collect();
    }
    pub fn track_checkpoint(&self, coordinator: Arc<crate::checkpoint::CheckpointCoordinator>, pid: u32) {
        self.0.lock().unwrap().checkpoint = Some((coordinator, pid));
    }
    pub fn queue(&self, ms: u64) {
        let mut observation = self.0.lock().unwrap();
        observation.record.queue_ms = ms;
        observation.record.queue_entered = true;
    }

    pub fn queue_timer(&self) -> QueueTimer {
        QueueTimer {
            usage: self.clone(),
            started: Instant::now(),
        }
    }
    pub fn forwarded(&self) {
        let mut state = self.0.lock().unwrap();
        state.record.forwarded = true;
        if let Some(permit) = &mut state.quota {
            permit.forwarded();
        }
    }
    pub fn was_forwarded(&self) -> bool {
        self.0.lock().unwrap().record.forwarded
    }
    pub fn quota_identity(&self) -> (String, String) {
        let state = self.0.lock().unwrap();
        (state.record.key_id.clone(), state.record.request_id.clone())
    }
    pub fn quota(&self, permit: super::usage_quota::QuotaPermit) {
        self.0.lock().unwrap().quota = Some(permit);
    }
    pub fn failure(&self, stage: &str, code: &str) {
        let mut s = self.0.lock().unwrap();
        if s.record.failure.is_none() {
            s.record.failure = Some(UsageFailure::new(stage, code));
        }
    }
    pub fn budget(&self, input: Option<u64>, output: u64, window: u64, source: &str) {
        self.0.lock().unwrap().record.context_budget =
            Some(ContextBudget::new(input, output, window, source));
    }
    pub fn upstream_id(&self, headers: &axum::http::HeaderMap) {
        self.0.lock().unwrap().record.upstream_request_id = header_request_id(headers);
    }
    pub fn start_stream(&self) {
        self.0.lock().unwrap().streaming = true;
    }
    pub fn watch_timings(&self, session: Option<&str>, flm: bool) {
        if let Some(session) = session {
            let mut state = self.0.lock().unwrap();
            state.live = Some(super::live_rates::StreamTap::new(session));
            if flm && state.parser.protocol == super::usage_protocol::UsageProtocol::Chat {
                state.parser.flm_output = Some(Default::default());
            }
        }
    }
    pub fn json(&self, body: &[u8]) {
        let mut s = self.0.lock().unwrap();
        if let Ok(value) = serde_json::from_slice::<Value>(body) {
            s.parser.observe_json(&value);
            s.sample_timing();
        } else {
            s.parser.malformed = true;
        }
    }
    pub fn sse(&self, line: &str) {
        let mut s = self.0.lock().unwrap();
        s.streaming = true;
        if s.parser.sse_line(line) && s.record.first_output_ms.is_none() {
            s.record.first_output_ms =
                Some(s.started.elapsed().as_millis().min(u64::MAX as u128) as u64);
        }
        s.sample_timing();
    }
    pub fn finish(&self, status: u16, success: bool) {
        let mut s = self.0.lock().unwrap();
        s.record.http_status = status;
        s.finished = true;
        if !success {
            s.parser.failed = true;
        }
        s.finalize();
    }
    pub fn wrap(self, response: Response) -> Response {
        let (mut parts, body) = response.into_parts();
        let status = parts.status.as_u16();
        {
            let mut s = self.0.lock().unwrap();
            s.record.http_status = status;
            s.record.response_request_id = header_request_id(&parts.headers);
            s.record.response_x_request_id = parts
                .headers
                .get("x-request-id")
                .and_then(|v| v.to_str().ok())
                .and_then(correlation_id);
            if s.record.failure.is_none() {
                s.record.failure = parts.extensions.get::<UsageFailure>().cloned();
            }
            if let Ok(id) = axum::http::HeaderValue::from_str(&s.record.request_id) {
                parts.headers.insert("x-lsm-request-id", id);
            }
        }
        let stream = futures_util::stream::unfold(
            (body.into_data_stream(), self, false),
            move |(mut stream, usage, ended)| async move {
                if ended {
                    return None;
                }
                match stream.next().await {
                    Some(Ok(bytes)) => Some((Ok(bytes), (stream, usage, false))),
                    Some(Err(e)) => {
                        usage.failure("delivery", "stream_interrupted");
                        usage.finish(status, false);
                        Some((Err(e), (stream, usage, true)))
                    }
                    None => {
                        usage.finish(status, true);
                        None
                    }
                }
            },
        );
        Response::from_parts(parts, Body::from_stream(stream))
    }
}

fn header_request_id(headers: &axum::http::HeaderMap) -> Option<String> {
    ["request-id", "x-request-id"]
        .iter()
        .find_map(|name| headers.get(*name)?.to_str().ok().and_then(correlation_id))
}

/// Request usage only on llama.cpp's supported Chat streaming contract. Filtering
/// the added usage-only frame preserves clients that did not opt in to it.
pub(crate) fn request_stream_usage(body: Bytes, path: &str) -> (Bytes, bool) {
    if path != "/v1/chat/completions" {
        return (body, false);
    }
    let Ok(mut value) = serde_json::from_slice::<Value>(&body) else {
        return (body, false);
    };
    if value.get("stream").and_then(Value::as_bool) != Some(true) {
        return (body, false);
    }
    if value
        .pointer("/stream_options/include_usage")
        .and_then(Value::as_bool)
        == Some(true)
    {
        return (body, false);
    }
    let Some(object) = value.as_object_mut() else {
        return (body, false);
    };
    let options = object
        .entry("stream_options")
        .or_insert_with(|| serde_json::json!({}));
    if options.is_null() {
        *options = serde_json::json!({});
    }
    let Some(options) = options.as_object_mut() else {
        return (body, false);
    };
    options.insert("include_usage".into(), Value::Bool(true));
    (
        serde_json::to_vec(&value).map(Bytes::from).unwrap_or(body),
        true,
    )
}

pub(crate) fn is_usage_only_line(line: &str) -> bool {
    let Some(data) = line.strip_prefix("data:") else {
        return false;
    };
    serde_json::from_str::<Value>(data.trim())
        .ok()
        .is_some_and(|v| {
            v.get("usage").is_some_and(Value::is_object)
                && v.get("choices")
                    .and_then(Value::as_array)
                    .is_some_and(Vec::is_empty)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn arbitrary_rejected_selectors_cannot_create_persistent_model_groups() {
        let key = uuid::Uuid::new_v4().to_string();
        for i in 0..100 {
            let handle = UsageHandle::new("/v1/chat/completions").unwrap();
            handle.identity(&key, "group-test");
            handle.request(format!("{{\"model\":\"unknown-{i}\"}}").as_bytes());
            handle.finish(404, false);
        }
        let records = super::super::usage_store::TEST_RECORDS.lock().unwrap();
        let matching: Vec<_> = records.iter().filter(|r| r.key_id == key).collect();
        assert_eq!(matching.len(), 100);
        assert!(matching.iter().all(|r| r.model.is_empty()));
    }
    #[test]
    fn cancellation_retains_partial_usage_and_identity_once() {
        let key = uuid::Uuid::new_v4().to_string();
        let h = UsageHandle::new("/v1/messages").unwrap();
        h.identity(&key, "Application");
        h.forwarded();
        h.sse("data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":5,\"output_tokens\":0}}}");
        h.sse("");
        let second = h.clone();
        drop(h);
        drop(second);
        let records = super::super::usage_store::TEST_RECORDS.lock().unwrap();
        let matching = records
            .iter()
            .filter(|r| r.key_id == key)
            .collect::<Vec<_>>();
        assert_eq!(matching.len(), 1);
        assert_eq!(matching[0].outcome, "cancelled");
        assert_eq!(matching[0].quality, "partial");
        assert_eq!(matching[0].tokens.input, Some(5));
    }
    #[test]
    fn injected_usage_preserves_other_stream_options() {
        let (body, hide) = request_stream_usage(
            Bytes::from_static(
                br#"{"stream":true,"stream_options":{"include_usage":false,"other":42}}"#,
            ),
            "/v1/chat/completions",
        );
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert!(hide);
        assert_eq!(value["stream_options"]["other"], 42);
        assert_eq!(value["stream_options"]["include_usage"], true);
        assert!(is_usage_only_line(
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":5}}"
        ));
        assert!(!is_usage_only_line("data: [DONE]"));
    }
    #[test]
    fn explicit_terminal_and_transport_outcome_are_independent() {
        let key = uuid::Uuid::new_v4().to_string();
        let h = UsageHandle::new("/v1/chat/completions").unwrap();
        h.identity(&key, "app");
        h.forwarded();
        h.sse("data: {\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":2}}");
        h.sse("");
        h.sse("data: [DONE]");
        h.sse("");
        h.finish(200, true);
        h.finish(200, true);
        drop(h);
        let records = super::super::usage_store::TEST_RECORDS.lock().unwrap();
        let found = records
            .iter()
            .filter(|r| r.key_id == key)
            .collect::<Vec<_>>();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].outcome, "success");
        assert_eq!(found[0].quality, "complete");
    }
}
