//! A completed native request is not necessarily a positive speed sample.
use super::prefill::{self, GufoCompletion};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NativeRequest {
    pub request: String,
    pub status: u16,
    pub outcome: String,
    pub prompt: Option<u64>,
    pub generated: Option<u64>,
    pub prefill: Option<u64>,
    pub cached: Option<u64>,
    pub cache: Option<String>,
    pub miss: Option<String>,
    pub prefix: Option<u64>,
    pub nearest: Option<u64>,
    pub proposed: Option<u64>,
    pub accepted: Option<u64>,
    pub queue_ms: Option<f64>,
    pub ttft_ms: Option<f64>,
    pub restore_ms: Option<f64>,
    pub prefill_tps: Option<f64>,
    pub decode_tps: Option<f64>,
    pub duration_ms: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct Completed {
    pub detail: NativeRequest,
    pub work: Option<GufoCompletion>,
}

pub fn parse(line: &str) -> Option<Completed> {
    let (source, tail) = line.split_once("] [http] request=r")?;
    if !source.ends_with("[INFO") && !source.ends_with("[DEBUG") {
        return None;
    }
    let (id, data) = tail.split_once(" event=completed method=POST ")?;
    if !id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let id = id.parse::<i64>().ok()?;
    // Never persist the line, request body, paths or arbitrary textual fields.
    let mut fields = std::collections::HashMap::new();
    for (key, value) in data
        .split_ascii_whitespace()
        .filter_map(|f| f.split_once('='))
    {
        fields.entry(key).or_insert(value);
    }
    let get = |key: &str| fields.get(key).copied();
    let count = |key: &str| {
        get(key)?
            .parse::<u64>()
            .ok()
            .filter(|n| *n <= 9_007_199_254_740_991)
    };
    let time = |key: &str| {
        get(key)?
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite() && *n >= 0.)
    };
    let status = get("status")?.parse::<u16>().ok()?;
    let outcome = match (status, get("outcome"), get("finish")) {
        (_, Some("aborted" | "cancelled"), _) | (_, _, Some("cancelled")) => "cancelled",
        (200..=299, Some("completed") | None, Some("stop" | "length" | "stop_sequence")) => {
            "completed"
        }
        (400..=599, _, _) | (_, Some("failed" | "error"), _) => "failed",
        _ => "unknown",
    };
    let (proposed, accepted) = (count("draft_proposed"), count("draft_accepted"));
    let detail = NativeRequest {
        request: format!("r{id}"),
        status,
        outcome: outcome.into(),
        prompt: count("prompt_tokens"),
        generated: count("generated_tokens"),
        prefill: count("prefill_tokens"),
        cached: count("cached_tokens"),
        cache: get("cache")
            .filter(|s| matches!(*s, "disk" | "memory" | "miss"))
            .map(str::to_owned),
        miss: get("cache_miss_reason").map(|s| {
            match s {
                "no_match"
                | "no_prefix"
                | "prefix_mismatch"
                | "no_checkpoint"
                | "prefix_too_short"
                | "no_common_prefix"
                | "disabled"
                | "empty"
                | "cold"
                | "not_found"
                | "no_reusable_checkpoint"
                | "checkpoint_too_far"
                | "checkpoint_mismatch"
                | "evicted" => s,
                _ => "other",
            }
            .to_owned()
        }),
        prefix: count("common_prefix_tokens"),
        nearest: count("nearest_checkpoint_tokens"),
        proposed,
        accepted: accepted.filter(|a| proposed.is_some_and(|p| p >= *a)),
        queue_ms: time("queue_ms"),
        ttft_ms: time("ttft_ms"),
        restore_ms: time("cache_restore_ms"),
        prefill_tps: time("prefill_tps").filter(|n| *n > 0. && count("prefill_tokens") != Some(0)),
        decode_tps: time("decode_tps").filter(|n| *n > 0.),
        duration_ms: time("duration_ms"),
    };
    Some(Completed {
        detail,
        work: GufoCompletion::parse(line),
    })
}

pub fn init(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch("CREATE TABLE IF NOT EXISTS gufo_request_details(
        session_id TEXT NOT NULL REFERENCES run_sessions(id) ON DELETE CASCADE,
        request_id TEXT NOT NULL, completed_at INTEGER NOT NULL, detail TEXT NOT NULL,
        PRIMARY KEY(session_id,request_id));
        CREATE INDEX IF NOT EXISTS gufo_detail_time ON gufo_request_details(session_id,completed_at);")
}

pub fn insert(
    conn: &Connection,
    session: &str,
    ts: i64,
    record: &Completed,
) -> rusqlite::Result<()> {
    let value = serde_json::to_string(&record.detail)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    let added = conn.execute(
        "INSERT INTO gufo_request_details VALUES(?1,?2,?3,?4)
        ON CONFLICT(session_id,request_id) DO NOTHING",
        params![session, record.detail.request, ts, value],
    )?;
    if let (1, Some(work)) = (added, &record.work) {
        prefill::insert_gufo(conn, session, ts, work)?;
    }
    Ok(())
}

pub fn recent(
    conn: &Connection,
    session: &str,
    limit: u32,
) -> rusqlite::Result<Vec<NativeRequest>> {
    let mut stmt=conn.prepare("SELECT detail FROM gufo_request_details WHERE session_id=?1 ORDER BY completed_at DESC,rowid DESC LIMIT ?2")?;
    let rows = stmt.query_map(params![session, limit.min(200)], |r| r.get::<_, String>(0))?;
    let mut out = Vec::new();
    for row in rows {
        if let Ok(item) = serde_json::from_str(&row?) {
            out.push(item);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_detail_does_not_turn_hits_or_failures_into_speed_samples() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("PRAGMA foreign_keys=ON; CREATE TABLE run_sessions(id TEXT PRIMARY KEY); INSERT INTO run_sessions VALUES ('a'),('b');").unwrap();
        init(&db).unwrap();
        prefill::init_schema(&db).unwrap();
        let raw="time [INFO] [http] request=r71 event=completed method=POST status=200 outcome=completed finish=stop prompt_tokens=20 cached_tokens=20 prefill_tokens=0 prefill_tps=0 decode_tps=32.5 queue_ms=38.5 ttft_ms=NaN cache_miss_reason=PRIVATE";
        let hit = parse(raw).unwrap();
        assert!(hit.work.is_none());
        assert_eq!(
            (
                hit.detail.ttft_ms,
                hit.detail.queue_ms,
                hit.detail.cache.clone()
            ),
            (None, Some(38.5), None)
        );
        assert!(!serde_json::to_string(&hit.detail)
            .unwrap()
            .contains("PRIVATE"));
        let sample = parse(
            &raw.replace(
                "prefill_tokens=0 prefill_tps=0",
                "prefill_tokens=10 prefill_tps=120",
            )
            .replace("cached_tokens=20", "cached_tokens=10"),
        )
        .unwrap();
        let failed = parse(
            &raw.replace("status=200", "status=500")
                .replace("r71", "r72"),
        )
        .unwrap();
        assert_eq!(failed.detail.outcome, "failed");
        for record in [&hit, &hit, &failed] {
            insert(&db, "a", 3, record).unwrap();
        }
        insert(&db, "b", 4, &sample).unwrap();
        assert_eq!(recent(&db, "a", 5).unwrap().len(), 2);
        assert_eq!(recent(&db, "b", 5).unwrap()[0].prefill, Some(10));
        assert_eq!(
            db.query_row("SELECT COUNT(*) FROM gufo_prefill_requests", [], |row| row
                .get::<_, u32>(
                0
            ))
            .unwrap(),
            1
        );
        db.execute("DELETE FROM run_sessions WHERE id='a'", [])
            .unwrap();
        assert!(recent(&db, "a", 1).unwrap().is_empty());
    }
}
