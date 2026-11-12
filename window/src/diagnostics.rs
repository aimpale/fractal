//! Bounded, allowlisted diagnostics for the native CLI transports.
//!
//! The native CLIs are external processes. Their stdout/stderr and protocol
//! payloads are untrusted: they may contain credentials, file paths, prompts or
//! arbitrary service text. This module therefore has no field for a raw
//! line/message. A diagnostic is built from a fixed enum vocabulary, the
//! provider/stage/source enums, a small set of numeric codes, counters, and a
//! measured duration. Truncation and regex redaction are not used as a safety
//! boundary; unsupported text simply never reaches this representation.
//!
//! The UI keeps a fixed-size history and writes one bounded snapshot
//! (`home/diagnostics/recent.json`) so a later failure can be inspected without
//! enabling the opt-in raw debug log. Snapshot writes are best effort and never
//! block native work.

use serde::Serialize;
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::Path;

pub const SCHEMA: &str = "fractal.window.diagnostics.v1";
pub const HISTORY_CAP: usize = 32;
pub const STAGE_CAP: usize = 8;
pub const SNAPSHOT_MAX_BYTES: usize = 24 * 1024;
pub const SNAPSHOT_DIR: &str = "diagnostics";
pub const SNAPSHOT_FILE: &str = "recent.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Spawn,
    Handshake,
    Catalog,
    Session,
    Turn,
    Unknown,
}

impl Stage {
    pub fn label(self) -> &'static str {
        match self {
            Stage::Spawn => "spawn",
            Stage::Handshake => "handshake",
            Stage::Catalog => "catalog",
            Stage::Session => "session",
            Stage::Turn => "turn",
            Stage::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Spawn,
    Stdin,
    Stdout,
    Stderr,
    Rpc,
    NativeEvent,
    Eof,
    Exit,
    Unknown,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::Spawn => "spawn",
            Source::Stdin => "stdin",
            Source::Stdout => "stdout",
            Source::Stderr => "stderr",
            Source::Rpc => "rpc",
            Source::NativeEvent => "native event",
            Source::Eof => "eof",
            Source::Exit => "exit",
            Source::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    SpawnFailed,
    WriteFailed,
    ReadFailed,
    ProtocolInvalid,
    ServiceOutput,
    AuthError,
    AccessDenied,
    Retry,
    RpcError,
    Eof,
    Exit,
    QueueLoss,
    Stage,
    Unknown,
}

impl Kind {
    pub fn severity(self) -> Severity {
        match self {
            Kind::SpawnFailed
            | Kind::WriteFailed
            | Kind::ReadFailed
            | Kind::ProtocolInvalid
            | Kind::AuthError
            | Kind::AccessDenied
            | Kind::RpcError => Severity::Error,
            Kind::Retry => Severity::Service,
            Kind::Eof | Kind::Exit | Kind::Unknown => Severity::Unknown,
            Kind::ServiceOutput | Kind::QueueLoss | Kind::Stage => Severity::Info,
        }
    }

    /// A service/stderr fact or a bookkeeping entry is not a user-visible
    /// alarm. Everything else is a real current cause until a recovery event
    /// clears it.
    pub fn is_cause(self) -> bool {
        !matches!(
            self,
            Kind::ServiceOutput | Kind::QueueLoss | Kind::Stage
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Service,
    Error,
    Unknown,
}

#[derive(Clone, Debug, Serialize)]
pub struct Diagnostic {
    pub schema: &'static str,
    pub seq: u64,
    /// Monotonic milliseconds since the backend thread started.
    pub at_ms: u64,
    pub provider: String,
    pub epoch: u64,
    /// Only set when the request/notification context proves the attempt.
    pub attempt: Option<String>,
    pub stage: Stage,
    pub source: Source,
    pub kind: Kind,
    pub severity: Severity,
    /// A known numeric protocol/HTTP/process code. Never text.
    pub code: Option<i32>,
    /// True only when the native protocol explicitly declared a retry.
    pub retrying: bool,
    /// Measured adapter boundary for `Kind::Stage`.
    pub duration_ms: Option<u64>,
    /// Whether the measured stage boundary was reached (`false` for a failed
    /// attempt) for `Kind::Stage`.
    pub completed: Option<bool>,
    /// Count of affected lines/records, when the category has a count.
    pub lines: Option<u64>,
    /// Count of discarded bytes, when the category has a byte count.
    pub bytes: Option<u64>,
    /// Honest loss counter for dropped queue/history records.
    pub lost: Option<u64>,
}

impl Diagnostic {
    pub fn new(provider: &str, epoch: u64) -> Self {
        let provider = safe_provider(provider);
        Self {
            schema: SCHEMA,
            seq: 0,
            at_ms: 0,
            provider,
            epoch,
            attempt: None,
            stage: Stage::Unknown,
            source: Source::Unknown,
            kind: Kind::Unknown,
            severity: Severity::Unknown,
            code: None,
            retrying: false,
            duration_ms: None,
            completed: None,
            lines: None,
            bytes: None,
            lost: None,
        }
    }

    pub fn set_kind(&mut self, kind: Kind) -> &mut Self {
        self.kind = kind;
        self.severity = kind.severity();
        self
    }

    /// User-facing safe summary. It contains only fixed labels and numeric
    /// counters; no native text can enter this string.
    pub fn summary(&self) -> String {
        let provider = provider_label(&self.provider);
        let mut out = String::new();
        let _ = write!(out, "{provider}: ");
        match self.kind {
            Kind::SpawnFailed => {
                let _ = write!(out, "не удалось запустить native CLI · этап {}", self.stage.label());
            }
            Kind::WriteFailed => {
                let _ = write!(
                    out,
                    "не удалось записать в stdin native CLI · этап {}",
                    self.stage.label()
                );
            }
            Kind::ReadFailed => {
                let _ = write!(
                    out,
                    "ошибка чтения {} native CLI · этап {}",
                    self.source.label(),
                    self.stage.label()
                );
            }
            Kind::ProtocolInvalid => {
                let _ = write!(
                    out,
                    "некорректный вывод native CLI · {} · детали исключены",
                    self.source.label()
                );
                if self.lines.unwrap_or(0) > 0 {
                    let _ = write!(out, " · строк: {}", self.lines.unwrap_or(0));
                }
                if self.bytes.unwrap_or(0) > 0 {
                    let _ = write!(out, " · отброшено байт: {}", self.bytes.unwrap_or(0));
                }
            }
            Kind::ServiceOutput => {
                let _ = write!(
                    out,
                    "служебный вывод · {} · детали исключены (не ошибка)",
                    self.source.label()
                );
                if self.lines.unwrap_or(0) > 0 {
                    let _ = write!(out, " · строк: {}", self.lines.unwrap_or(0));
                }
                if self.bytes.unwrap_or(0) > 0 {
                    let _ = write!(out, " · байт: {}", self.bytes.unwrap_or(0));
                }
            }
            Kind::AuthError => {
                let _ = write!(
                    out,
                    "auth error{} · этап {} · повтор: {}",
                    code_suffix(self.code),
                    self.stage.label(),
                    if self.retrying { "заявлен" } else { "не подтверждён" }
                );
            }
            Kind::AccessDenied => {
                let _ = write!(
                    out,
                    "доступ отклонён{} · этап {}",
                    code_suffix(self.code),
                    self.stage.label()
                );
            }
            Kind::Retry => {
                let _ = write!(
                    out,
                    "native CLI заявил повтор · этап {} · причина не раскрыта",
                    self.stage.label()
                );
            }
            Kind::RpcError => {
                let _ = write!(
                    out,
                    "ошибка протокола native CLI{} · этап {} · детали исключены",
                    code_suffix(self.code),
                    self.stage.label()
                );
            }
            Kind::Eof => {
                let _ = write!(
                    out,
                    "поток native CLI завершился (EOF) · этап {} · исход хода неизвестен",
                    self.stage.label()
                );
            }
            Kind::Exit => {
                if let Some(code) = self.code {
                    let _ = write!(out, "процесс native CLI завершился · код {code}");
                } else {
                    let _ = write!(out, "процесс native CLI завершился · код неизвестен");
                }
            }
            Kind::QueueLoss => {
                let _ = write!(
                    out,
                    "диагностическая очередь переполнена · потеряно записей: {}",
                    self.lost.unwrap_or(0)
                );
            }
            Kind::Stage => {
                let _ = write!(
                    out,
                    "этап {}{}",
                    self.stage.label(),
                    if let Some(ms) = self.duration_ms {
                        format!(": {ms} мс")
                    } else {
                        String::new()
                    }
                );
                if self.completed == Some(false) {
                    let _ = write!(out, " · граница не завершена");
                } else {
                    let _ = write!(out, " · измеренная граница адаптера");
                }
            }
            Kind::Unknown => {
                let _ = write!(
                    out,
                    "неизвестное состояние native CLI · {} · этап {} · детали исключены",
                    self.source.label(),
                    self.stage.label()
                );
            }
        }
        out
    }
}

fn code_suffix(code: Option<i32>) -> String {
    match code {
        Some(code) => format!(" (код {code})"),
        None => String::new(),
    }
}

/// The provider is part of the safe allowlist too; an unexpected value is not
/// stored.
pub fn safe_provider(provider: &str) -> String {
    match provider {
        "codex" | "grok" | "dsh" => provider.to_string(),
        _ => "native".to_string(),
    }
}

fn provider_label(provider: &str) -> &'static str {
    match provider {
        "codex" => "Codex",
        "grok" => "Grok",
        "dsh" => "dsh",
        _ => "Native CLI",
    }
}

/// A stage sample is a measured adapter interval between two real received
/// boundaries. It is not a provider/network latency measurement and the
/// intervals are not additive across providers.
pub fn stage_sample(
    provider: &str,
    epoch: u64,
    stage: Stage,
    duration: std::time::Duration,
    attempt: Option<String>,
    completed: bool,
) -> Diagnostic {
    let mut d = Diagnostic::new(provider, epoch);
    d.stage = stage;
    d.source = Source::NativeEvent;
    d.set_kind(Kind::Stage);
    d.attempt = attempt;
    d.duration_ms = Some(duration.as_millis().min(u64::MAX as u128) as u64);
    d.completed = Some(completed);
    d
}

#[derive(Serialize)]
struct Snapshot<'a> {
    schema: &'static str,
    saved_at_ms: u64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    events: Vec<&'a Diagnostic>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    stages: Vec<&'a Diagnostic>,
    history_dropped: u64,
    queue_lost: u64,
}

/// Write the single bounded diagnostics snapshot. The newest entries are kept;
/// if the serialized object would still exceed the cap (it normally cannot with
/// the fixed field vocabulary), the oldest entries are dropped. I/O failure is
/// returned to the caller and is never announced as a successful save.
pub fn save_snapshot(
    home: &Path,
    events: &VecDeque<Diagnostic>,
    stages: &VecDeque<Diagnostic>,
    history_dropped: u64,
    queue_lost: u64,
    saved_at_ms: u64,
) -> io::Result<()> {
    let mut keep = events.len();
    let mut stages_keep = stages.len();
    loop {
        let snap = Snapshot {
            schema: SCHEMA,
            saved_at_ms,
            events: events.iter().skip(events.len() - keep).collect(),
            stages: stages.iter().skip(stages.len() - stages_keep).collect(),
            history_dropped,
            queue_lost,
        };
        let bytes = serde_json::to_vec_pretty(&snap).map_err(io::Error::other)?;
        if bytes.len() <= SNAPSHOT_MAX_BYTES || (keep == 0 && stages_keep == 0) {
            let dir = home.join(SNAPSHOT_DIR);
            fs::create_dir_all(&dir)?;
            let path = dir.join(SNAPSHOT_FILE);
            let tmp = dir.join(format!("{SNAPSHOT_FILE}.tmp"));
            fs::write(&tmp, &bytes)?;
            if let Err(err) = fs::rename(&tmp, &path) {
                let _ = fs::remove_file(&tmp);
                return Err(err);
            }
            return Ok(());
        }
        if keep > 0 {
            keep -= 1;
        } else if stages_keep > 0 {
            stages_keep -= 1;
        }
        // The loop is bounded: keep/stages_keep only decrease and the terminal
        // condition above always fires.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_uses_only_allowlisted_vocabulary_and_counts() {
        let mut d = Diagnostic::new("codex", 2);
        d.stage = Stage::Turn;
        d.source = Source::NativeEvent;
        d.set_kind(Kind::AuthError);
        d.code = Some(401);
        d.retrying = true;
        let text = d.summary();
        assert!(text.contains("auth error"));
        assert!(text.contains("401"));
        assert!(text.contains("повтор: заявлен"));
        assert!(text.contains("turn"));
        assert!(!text.contains("http"));
    }

    #[test]
    fn service_output_is_not_an_error() {
        let mut d = Diagnostic::new("dsh", 1);
        d.stage = Stage::Unknown;
        d.source = Source::Stderr;
        d.set_kind(Kind::ServiceOutput);
        d.lines = Some(3);
        assert_eq!(d.severity, Severity::Info);
        assert!(!d.kind.is_cause());
        assert!(d.summary().contains("не ошибка"));
    }

    #[test]
    fn unexpected_provider_is_not_stored() {
        assert_eq!(safe_provider("codex"), "codex");
        assert_eq!(safe_provider("secret-provider"), "native");
    }

    #[test]
    fn snapshot_io_failure_is_returned_not_hidden() {
        let home = std::env::temp_dir().join(crate::model::new_id("diag-io"));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join(SNAPSHOT_DIR), b"blocked").unwrap();
        let events = VecDeque::new();
        let stages = VecDeque::new();
        assert!(save_snapshot(&home, &events, &stages, 0, 0, 1).is_err());
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn snapshot_keeps_the_newest_bounded_history() {
        let home = std::env::temp_dir().join(crate::model::new_id("diag-bound"));
        std::fs::create_dir_all(&home).unwrap();
        let mut events = VecDeque::new();
        for i in 0..(HISTORY_CAP + 8) {
            let mut event = Diagnostic::new("codex", 1);
            event.seq = i as u64;
            event.stage = Stage::Turn;
            event.source = Source::Rpc;
            event.attempt = Some("a".repeat(2000));
            event.set_kind(Kind::RpcError);
            event.code = Some(-32601);
            events.push_back(event);
        }
        let stages = VecDeque::new();
        save_snapshot(&home, &events, &stages, 8, 3, 1).unwrap();
        let bytes = std::fs::read(home.join(SNAPSHOT_DIR).join(SNAPSHOT_FILE)).unwrap();
        assert!(bytes.len() <= SNAPSHOT_MAX_BYTES);
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let kept = value["events"].as_array().unwrap();
        assert!(!kept.is_empty());
        assert!(kept.len() < HISTORY_CAP + 8);
        let _ = std::fs::remove_dir_all(home);
    }
}
