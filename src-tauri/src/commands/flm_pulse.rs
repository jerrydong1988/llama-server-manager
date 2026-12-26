//! FLM's optional producer trace reports the monotonic time of a nonempty
//! decoder flush before UTF-8 buffering and SSE framing. Special tokens may
//! be silent, so these rates are estimates and never enter usage or history.
use super::{live_rates::GpuOutput, monitoring, telemetry::current_time_ms};
use crate::models::InstanceConfig;
use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Read};

pub(crate) fn supported(config: &InstanceConfig) -> bool {
    let f = &config.fastflowlm;
    cfg!(windows)
        && crate::fastflowlm::is_flm(config)
        && f.primary_role == "chat"
        // The FLM streaming chat producer is shared by the native NPU and
        // OGA HIP EP backends. A fixed, single tag keeps attribution unambiguous.
        && !f.primary_tag.is_empty()
        && !f.auto_model
        && f.max_loaded_models == 1
        && std::env::var_os("FLM_TEST_TRACE_DECODE").is_none()
}

#[derive(Default)]
struct Clock {
    start: Option<u64>,
    last: u64,
    steps: u64,
    // Only publication boundaries are retained, not individual outputs.
    recent: VecDeque<(u64, u64)>,
}

impl Clock {
    fn push(&mut self, us: u64) -> Option<GpuOutput> {
        if us < self.last {
            *self = Self::default();
        }
        self.last = us;
        let Some(start) = self.start else {
            self.start = Some(us);
            self.recent.push_back((us, 0));
            return None;
        };
        self.steps += 1;
        if us - self.recent.back()?.0 < 250_000 {
            return None;
        }
        while self.recent.len() > 1 && us - self.recent[1].0 >= 1_000_000 {
            self.recent.pop_front();
        }
        let (from, before) = *self.recent.front()?;
        self.recent.push_back((us, self.steps));
        let dt = us - from;
        if us - start < 500_000 || self.steps < 2 || dt > 1_750_000 {
            return None;
        }
        Some(GpuOutput {
            ts: current_time_ms(),
            window_ms: dt / 1000,
            rate: (self.steps - before) as f64 * 1e6 / dt as f64,
            average: self.steps as f64 * 1e6 / (us - start) as f64,
        })
    }
}

/// Strip numeric telemetry from the pipe before disk writes and normal log parsing.
pub(crate) struct Reader<R> {
    input: BufReader<R>,
    line: Vec<u8>,
    offset: usize,
    id: String,
    session: Option<String>,
    tag: String,
    clock: Clock,
    started: i64,
}

impl<R: Read> Reader<R> {
    pub(crate) fn new(input: R, id: &str, session: Option<String>, tag: &str) -> Self {
        Self {
            input: BufReader::new(input),
            line: Vec::with_capacity(128),
            offset: 0,
            id: id.into(),
            session,
            tag: tag.into(),
            clock: Clock::default(),
            started: 0,
        }
    }

    fn consume_trace(&mut self) -> bool {
        let Ok(line) = std::str::from_utf8(&self.line) else {
            return false;
        };
        let line = line.trim_end();
        if line.is_empty() {
            return true;
        }
        if line.starts_with("flm.test_decode_end model=") {
            self.clock = Clock::default();
            return true;
        }
        let Some(body) = line.strip_prefix("flm.test_decode model=") else {
            return false;
        };
        let Some((model, timestamp)) = body.rsplit_once(" us=") else {
            return true;
        };
        let Ok(us) = timestamp.parse::<u64>() else {
            return true;
        };
        if model != self.tag || self.session.is_none() {
            return true;
        }
        if self.clock.start.is_none() || us < self.clock.last {
            self.started = current_time_ms();
        }
        if let (Some(sample), Some(session)) = (self.clock.push(us), &self.session) {
            monitoring::try_live_stream(&self.id, session, |meter| {
                meter.gpu_output(self.started, sample)
            });
        }
        true
    }
}

impl<R: Read> Read for Reader<R> {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        if dst.is_empty() {
            return Ok(0);
        }
        while self.offset == self.line.len() {
            self.offset = 0;
            self.line.clear();
            if self
                .input
                .by_ref()
                .take(256 * 1024)
                .read_until(b'\n', &mut self.line)?
                == 0
            {
                return Ok(0);
            }
            if self.consume_trace() {
                self.line.clear();
            }
        }
        let n = dst.len().min(self.line.len() - self.offset);
        dst[..n].copy_from_slice(&self.line[self.offset..self.offset + n]);
        self.offset += n;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    #[cfg(windows)]
    fn fixed_npu_and_gpu_chat_are_eligible_but_not_automatic_selection() {
        let mut config = InstanceConfig {
            engine_kind: crate::gufo::EngineKind::FastFlowLm,
            ..Default::default()
        };
        for tag in ["gemma4-it:e4b", "gemma4-it-oga-hipep:26b-a4b"] {
            config.fastflowlm.primary_tag = tag.into();
            assert_eq!(
                supported(&config),
                std::env::var_os("FLM_TEST_TRACE_DECODE").is_none()
            );
        }
        config.fastflowlm.auto_model = true;
        assert!(!supported(&config));
        config.fastflowlm.auto_model = false;
        config.fastflowlm.max_loaded_models = 2;
        assert!(!supported(&config));
    }

    #[test]
    fn estimate_tracks_window_and_request_independently() {
        let mut clock = Clock::default();
        assert!(clock.push(1_000_000).is_none());
        let mut rate = None;
        for i in 1..=40 {
            rate = clock.push(1_000_000 + 25_000 * i);
        }
        let initial = rate.take().unwrap();
        assert_eq!(initial.rate, 40.0);
        assert_eq!(initial.average, 40.0);
        for i in 1..=20 {
            rate = clock.push(2_000_000 + 50_000 * i);
        }
        let later = rate.unwrap();
        assert_eq!(later.rate, 20.0);
        assert_eq!(later.average, 30.0);
        assert!(clock.push(7_000_000).is_none());
        assert!(clock.push(999).is_none());
        assert_eq!(clock.steps, 0);
    }

    #[test]
    fn fragmented_markers_do_not_reach_log_or_survive_cancel() {
        let bytes=b"diagnostic\r\n\nflm.test_decode model=gpu us=12\r\n\nflm.test_decode model=gpu us=13\nflm.test_decode_end model=gpu tokens=2 cancelled=1\nflm.test_decode model=other us=25\nwarning without newline";
        let mut reader = Reader::new(
            BufReader::with_capacity(3, Cursor::new(bytes)),
            "demo",
            Some("trial".into()),
            "gpu",
        );
        let mut text = String::new();
        reader.read_to_string(&mut text).unwrap();
        assert_eq!(text, "diagnostic\r\nwarning without newline");
        assert!(reader.clock.start.is_none());
    }
}
