//! Usage writer. A flush or shutdown is a barrier; never batch across it.
use super::*;
use crate::commands::usage_health::{WriterFault, WriterSession};
use std::{path::Path, time::Instant};

#[derive(Default)]
struct Batch {
    records: Vec<UsageRecord>,
    reply: Option<mpsc::Sender<Result<(), String>>>,
    closing: bool,
}

impl Batch {
    fn receive(receiver: &mpsc::Receiver<Write>) -> Self {
        let mut batch = Self::default();
        let mut pending = match receiver.recv_timeout(Duration::from_secs(2)) {
            Ok(write) => Some(write),
            Err(mpsc::RecvTimeoutError::Timeout) => return batch,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                batch.closing = true;
                return batch;
            }
        };
        while let Some(write) = pending {
            match write {
                Write::Start => {}
                Write::Record(r) => batch.records.push(*r),
                Write::Flush(reply) => {
                    batch.reply = Some(reply);
                    break;
                }
                Write::Shutdown(reply) => {
                    batch.reply = Some(reply);
                    batch.closing = true;
                    break;
                }
            }
            if batch.records.len() == 128 {
                break;
            }
            pending = receiver.try_recv().ok();
        }
        batch
    }
}

#[derive(Default)]
struct Writer {
    conn: Option<Connection>,
    session: Option<WriterSession>,
    fault: WriterFault,
    last_prune: i64,
    next_quota_prune: Option<Instant>,
}

impl Writer {
    fn commit(
        &mut self,
        path: &Path,
        batch: &Batch,
        error: &mut Option<String>,
    ) -> Result<Option<i64>, String> {
        if self.conn.is_none() {
            self.conn = Some(open_path(path)?);
        }
        let conn = self.conn.as_mut().ok_or("Usage storage unavailable")?;
        if self.session.is_none() {
            match WriterSession::start(path) {
                Ok(session) => self.session = Some(session),
                Err(e) => *error = Some(e),
            }
        }
        // Leave a conservative gap warning if interrupted before commit.
        if let Some(session) = &self.session {
            let pending = PENDING
                .load(Ordering::Relaxed)
                .max(batch.records.len() as u64);
            if let Err(e) = session.update(conn, pending, None, None, false) {
                *error = Some(e);
            }
        }
        // Idempotent request IDs make an uncertain commit safe to retry.
        write_batch(conn, &batch.records).or_else(|_| write_batch(conn, &batch.records))
    }

    fn maintain_quota(&mut self, path: &Path) {
        if self
            .next_quota_prune
            .is_some_and(|deadline| Instant::now() < deadline)
        {
            return;
        }
        let more = super::super::usage_quota::maintain(
            &path.with_file_name("router-quota.db"),
            super::super::telemetry::current_time_ms(),
        )
        .unwrap_or_else(|e| {
            eprintln!("Quota history maintenance deferred: {e}");
            false
        });
        self.next_quota_prune =
            Some(Instant::now() + Duration::from_secs(if more { 2 } else { 900 }));
    }

    fn update_health(&mut self, completed: Option<i64>, closing: bool, mut error: Option<String>) {
        let now = super::super::telemetry::current_time_ms();
        let Some(conn) = self.conn.as_mut() else {
            self.fault.observe(error, false, now);
            return;
        };
        if now - self.last_prune > 900_000 {
            if let Err(e) = prune(conn, now) {
                error = Some(e);
            }
            self.last_prune = now;
        }
        if let Some(session) = &self.session {
            let pending = PENDING.load(Ordering::Relaxed);
            let closed = closing && ACTIVE.load(Ordering::Relaxed) == 0 && pending == 0;
            if let Err(e) = session.update(
                conn,
                pending,
                completed.map(|_| now),
                completed.map(|t| now.saturating_sub(t).max(0)),
                closed,
            ) {
                error = Some(e);
            }
        }
        if let Err(e) = health(conn, error.as_deref()) {
            error = Some(e);
        }
        self.fault.observe(error, completed.is_some(), now);
        if let Some(session) = &self.session {
            if let Err(e) = self.fault.persist(conn, session) {
                eprintln!("Failed to persist usage writer diagnostics: {e}");
            }
        }
    }
}

pub(super) fn writer_loop(receiver: mpsc::Receiver<Write>, path: std::path::PathBuf) {
    let mut writer = Writer::default();
    loop {
        let batch = Batch::receive(&receiver);
        let mut error = None;
        let result = writer.commit(&path, &batch, &mut error);
        if let Err(e) = &result {
            DROPPED.fetch_add(batch.records.len() as u64, Ordering::Relaxed);
            WRITE_ERRORS.fetch_add(1, Ordering::Relaxed);
            error = Some(e.clone());
        }
        super::super::atomic_counter::saturating_sub(&PENDING, batch.records.len() as u64);
        writer.update_health(
            result.as_ref().ok().copied().flatten(),
            batch.closing && result.is_ok(),
            error,
        );
        if let Some(reply) = batch.reply {
            let _ = reply.send(result.map(|_| ()));
        }
        if batch.closing {
            break;
        }
        writer.maintain_quota(&path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn flush_and_shutdown_delimit_batches_in_order() {
        let (tx, rx) = mpsc::channel();
        let (a, _) = mpsc::channel();
        let (b, _) = mpsc::channel();
        tx.send(Write::Start).unwrap();
        tx.send(Write::Flush(a)).unwrap();
        tx.send(Write::Shutdown(b)).unwrap();
        let first = Batch::receive(&rx);
        assert!(first.reply.is_some() && !first.closing);
        let last = Batch::receive(&rx);
        assert!(last.reply.is_some() && last.closing);
    }
}
