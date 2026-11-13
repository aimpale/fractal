//! Durable command deduplication independent of the bounded viewer receipt cache.
//! A presend record is fsynced before admission. A crash gap stays unknown.
use crate::model::ReceiptRecord;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;

const HEADER: &[u8] = b"fractal-command-journal-v1\n";
const MAX_BYTES: u64 = 64 * 1024 * 1024;
// Ordinary admissions leave space for durable intervention. A true IO failure
// still uses the host's exact-target emergency Stop/revoke/shutdown path.
const CRITICAL_RESERVE: u64 = 64 * 1024;
const MAX_RECORD: usize = 64 * 1024;

pub struct Journal {
    file: File,
    records: HashMap<String, ReceiptRecord>,
    bytes: u64,
    failed: bool,
}

impl Journal {
    fn records(home: &Path, initialized_authority: bool) -> std::io::Result<(HashMap<String, ReceiptRecord>, u64)> {
        let path = home.join("command-journal-v1.jsonl");
        let mut records = HashMap::new();
        let bytes = if path.try_exists()? {
            if std::fs::metadata(&path)?.len() > MAX_BYTES { return Err(invalid("command journal exceeds its durable budget")); }
            let bytes = std::fs::read(&path)?;
            if !bytes.starts_with(HEADER) || !bytes.ends_with(b"\n") { return Err(invalid("command journal incomplete/foreign; effects refused")); }
            for line in bytes[HEADER.len()..].split(|byte| *byte == b'\n').filter(|line| !line.is_empty()) {
                if line.len() > MAX_RECORD { return Err(invalid("command journal record exceeds budget")); }
                let record: ReceiptRecord = serde_json::from_slice(line).map_err(|_| invalid("command journal corrupt; effects refused"))?;
                if record.request_id.is_empty() || record.target_hash.len() != 64 || record.payload_hash.len() != 64 {
                    return Err(invalid("command journal identity is invalid"));
                }
                if let Some(previous) = records.get(&record.request_id) {
                    let previous: &ReceiptRecord = previous;
                    if previous.op != record.op || previous.target_hash != record.target_hash || previous.payload_hash != record.payload_hash {
                        return Err(invalid("command journal request identity changed; effects refused"));
                    }
                }
                records.insert(record.request_id.clone(), record);
            }
            bytes.len() as u64
        } else {
            if initialized_authority { return Err(invalid("initialized state2 without durable journal is inspect-only; use a fresh home")); }
            0
        };
        Ok((records, bytes))
    }

    pub fn preflight(home: &Path, initialized_authority: bool) -> std::io::Result<()> {
        Self::records(home, initialized_authority).map(|_| ())
    }

    pub fn open(home: &Path, initialized_authority: bool) -> std::io::Result<Self> {
        let (records, bytes) = Self::records(home, initialized_authority)?;
        let mut file = OpenOptions::new().create(true).append(true).open(home.join("command-journal-v1.jsonl"))?;
        let bytes = if bytes == 0 { file.write_all(HEADER)?; file.sync_all()?; HEADER.len() as u64 } else { bytes };
        Ok(Self { file, records, bytes, failed: false })
    }

    pub fn lookup(&self, id: &str) -> Option<&ReceiptRecord> { self.records.get(id) }

    pub fn append(&mut self, record: ReceiptRecord) -> std::io::Result<()> {
        self.append_with_limits(record, MAX_BYTES, CRITICAL_RESERVE)
    }

    fn append_with_limits(&mut self, record: ReceiptRecord, total_limit: u64, critical_reserve: u64) -> std::io::Result<()> {
        if self.failed { return Err(invalid("command journal unavailable; no further effects admitted")); }
        let mut bytes = serde_json::to_vec(&record).map_err(|_| invalid("command journal encoding failed"))?;
        let critical = matches!(record.op.as_str(), "chat.stop" | "work.stop" | "work.revoke" | "host.shutdown");
        let limit = if critical { total_limit } else { total_limit.saturating_sub(critical_reserve) };
        if bytes.len() > MAX_RECORD || self.bytes.saturating_add(bytes.len() as u64 + 1) > limit {
            return Err(invalid("command journal budget exhausted; no effects admitted"));
        }
        bytes.push(b'\n');
        if let Err(error) = self.file.write_all(&bytes).and_then(|_| self.file.sync_all()) {
            self.failed = true;
            return Err(error);
        }
        self.bytes += bytes.len() as u64;
        self.records.insert(record.request_id.clone(), record);
        Ok(())
    }
}

fn invalid(text: &str) -> std::io::Error { std::io::Error::new(std::io::ErrorKind::InvalidData, text) }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn durable_presend_survives_cache_loss_and_truncated_tail_refuses_replay() {
        let dir = tempfile::tempdir().unwrap();
        let mut record = ReceiptRecord { request_id:"original".into(), op:"chat.send".into(),
            target_hash:"a".repeat(64), payload_hash:"b".repeat(64), outcome:"unknown".into(),
            code:"presend".into(), ..Default::default() };
        let mut journal = Journal::open(dir.path(), false).unwrap();
        journal.append(record.clone()).unwrap();
        drop(journal);
        let mut journal = Journal::open(dir.path(), false).unwrap();
        assert_eq!(journal.lookup("original").unwrap().outcome, "unknown");
        record.outcome = "accepted".into();
        journal.append(record).unwrap();
        drop(journal);
        let journal = Journal::open(dir.path(), false).unwrap();
        assert_eq!(journal.lookup("original").unwrap().outcome, "accepted");
        drop(journal);
        OpenOptions::new().append(true).open(dir.path().join("command-journal-v1.jsonl")).unwrap().write_all(b"{partial").unwrap();
        assert!(Journal::open(dir.path(), false).is_err());
    }

    #[test]
    fn full_ordinary_budget_preserves_durable_stop_presend_and_final_after_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let mut journal = Journal::open(dir.path(), false).unwrap();
        // Exercise real file writes/fsync/reopen with the same admission path
        // and small finite budgets, without constructing a 64MiB test journal.
        let total = 8192;
        let reserve = 2048;
        let mut fill = ReceiptRecord { request_id: "fill-0".into(), op: "chat.send".into(),
            target_hash: "a".repeat(64), payload_hash: "b".repeat(64), outcome: "accepted".into(),
            message: "owned-pressure-fixture ".repeat(20), ..Default::default() };
        let mut count = 0;
        loop {
            fill.request_id = format!("fill-{count}");
            if journal.append_with_limits(fill.clone(), total, reserve).is_err() { break; }
            count += 1;
            assert!(count < 100);
        }
        assert!(count > 0);
        let mut stop = ReceiptRecord { request_id: "stop-exact-attempt".into(), op: "chat.stop".into(),
            target_hash: "c".repeat(64), payload_hash: "d".repeat(64), outcome: "unknown".into(),
            code: "presend".into(), ..Default::default() };
        journal.append_with_limits(stop.clone(), total, reserve).unwrap();
        stop.outcome = "accepted".into(); stop.code = "ok".into();
        journal.append_with_limits(stop, total, reserve).unwrap();
        assert!(journal.append_with_limits(fill, total, reserve).is_err());
        drop(journal);
        assert!(std::fs::metadata(dir.path().join("command-journal-v1.jsonl")).unwrap().len() <= total);
        let journal = Journal::open(dir.path(), true).unwrap();
        assert_eq!(journal.lookup("stop-exact-attempt").unwrap().outcome, "accepted");
        for n in 0..count { assert!(journal.lookup(&format!("fill-{n}")).is_some()); }
    }
}
