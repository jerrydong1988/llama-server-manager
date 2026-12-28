//! One API end record is the authoritative completion for direct and routed requests.
//! Engine summaries can arrive on a different pipe and must not create a second row.
use super::TaskPerfState;
use std::collections::HashMap;

fn field<'a>(values: &'a str, name: &str) -> Option<&'a str> {
    values.split_ascii_whitespace().find_map(|v| {
        v.split_once('=')
            .filter(|(k, _)| *k == name)
            .map(|(_, v)| v)
    })
}
fn number(values: &str, name: &str) -> Option<u64> {
    field(values, name)?.parse::<u32>().ok().map(u64::from)
}
fn duration(values: &str, name: &str) -> Option<f64> {
    field(values, name)?
        .strip_suffix("ms")?
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && *n >= 0.0)
}
fn speed(n: u64, ms: f64) -> Option<f64> {
    if n == 0 || ms <= 0.0 || !ms.is_finite() {
        return None;
    }
    let rate = 1000.0 * n as f64 / ms;
    rate.is_finite().then_some(rate)
}

/// No request IDs, text or arguments from the user payload are retained.
pub(super) fn parse(
    line: &str,
    tasks: &mut HashMap<u32, TaskPerfState>,
    last: &mut Option<TaskPerfState>,
) -> bool {
    let Some(rest) = line.trim_start().strip_prefix("REQ ") else {
        return false;
    };
    let Some((n, tail)) = rest.split_once(' ') else {
        return false;
    };
    let Ok(id) = n.parse::<u32>() else {
        return false;
    };
    let now = crate::commands::telemetry::current_time_ms();
    if let Some(values) = tail.strip_prefix("start ") {
        let Some(prompt) = number(values, "prompt") else {
            return false;
        };
        if tasks.len() >= super::MAX_TRACKED_PERF_TASKS {
            if let Some(old) = tasks
                .values()
                .min_by_key(|t| t.updated_at_ms)
                .map(|t| t.task_id)
            {
                tasks.remove(&old);
            }
        }
        tasks.insert(
            id,
            TaskPerfState {
                task_id: id,
                started_at_ms: now,
                updated_at_ms: now,
                input_tokens: Some(prompt),
                ..Default::default()
            },
        );
        return true;
    }
    let Some(values) = tail.strip_prefix("end ") else {
        return false;
    };
    let Some(mut task) = tasks.remove(&id) else {
        return false;
    };
    if values.contains("(client gone)")
        || !matches!(
            field(values, "finish"),
            Some("stop" | "length" | "tool_calls" | "stop_sequence")
        )
    {
        return true;
    }
    let (Some(prompt), Some(generated), Some(cached), Some(prefill), Some(decode)) = (
        number(values, "prompt"),
        number(values, "gen"),
        number(values, "cached"),
        duration(values, "prefill"),
        duration(values, "decode"),
    ) else {
        return true;
    };
    let Some(processed) = prompt.checked_sub(cached) else {
        return true;
    };
    task.updated_at_ms = now;
    task.completed = true;
    task.input_tokens = Some(prompt);
    task.prompt_tokens = Some(prompt);
    task.cached_tokens = Some(cached);
    task.prompt_time_ms = Some(prefill);
    task.prompt_tps = speed(processed, prefill);
    task.n_decoded = generated;
    task.gen_tokens = Some(generated);
    task.gen_time_ms = Some(decode);
    task.gen_tps = speed(generated, decode);
    task.tg = task.gen_tps.unwrap_or_default();
    task.total_tokens = prompt.checked_add(generated);
    task.total_time_ms = Some(duration(values, "ttft").unwrap_or_default().max(prefill) + decode);
    *last = Some(task);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_requires_work_and_a_finite_positive_interval() {
        assert_eq!(speed(0, 100.0), None);
        for ms in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::MIN_POSITIVE] {
            assert_eq!(speed(1, ms), None);
        }
        assert_eq!(speed(3, 12.5), Some(240.0));
    }

    #[test]
    fn concurrent_summaries_count_only_uncached_work() {
        let mut tasks = HashMap::new();
        let mut last = None;
        for id in [4, 5] {
            assert!(parse(
                &format!("REQ {id} start x prompt=133882 max=32768 greedy"),
                &mut tasks,
                &mut last
            ));
        }
        let end="REQ 5 end finish=stop prompt=133882 gen=411 ttft=320ms prefill=293ms decode=4688ms cached=133742";
        assert!(parse(end, &mut tasks, &mut last));
        assert!(!parse(end, &mut tasks, &mut last));
        assert!(tasks.contains_key(&4));
        let v = last.unwrap();
        assert_eq!(v.prompt_tokens, Some(133882));
        assert_eq!(v.gen_tokens, Some(411));
        assert_eq!(v.cached_tokens, Some(133742));
        assert!((v.prompt_tps.unwrap() - 140000. / 293.).abs() < 0.001);
        assert!((v.gen_tps.unwrap() - 87.67).abs() < 0.01);
    }
    #[test]
    fn ignore_incomplete_cancelled_and_zero_time_measurements() {
        let mut tasks = HashMap::new();
        let mut last = None;
        for terminal in [
            "end finish=stop prompt=9",
            "end finish=stop prompt=9 gen=2 ttft=5ms prefill=3ms decode=2ms cached=10",
            "end finish=stop prompt=9 gen=2 ttft=5ms prefill=3ms decode=2ms cached=1 (client gone)",
        ] {
            parse("REQ 1 start x prompt=9", &mut tasks, &mut last);
            parse(&format!("REQ 1 {terminal}"), &mut tasks, &mut last);
            assert!(last.is_none() && tasks.is_empty());
        }
        parse("REQ 2 start x prompt=9", &mut tasks, &mut last);
        parse(
            "REQ 2 end finish=length prompt=9 gen=1 ttft=5ms prefill=0ms decode=0ms cached=9",
            &mut tasks,
            &mut last,
        );
        let task = last.unwrap();
        assert!(task.prompt_tps.is_none() && task.gen_tps.is_none());
    }
}
