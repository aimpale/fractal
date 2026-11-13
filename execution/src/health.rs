//! Retained diagnostic snapshot consumer. Only allowlisted typed metadata
//! reaches this bounded/coalesced writer; native bodies never enter it.
use crate::diagnostics::{self, Diagnostic, SnapshotWorker, SnapNote};
use std::collections::VecDeque;
use std::path::Path;

pub(crate) struct Health {
    pub history: VecDeque<Diagnostic>,
    stages: VecDeque<Diagnostic>,
    dropped: u64,
    pub lost: u64,
    pub fault: bool,
    worker: SnapshotWorker,
}
impl Health {
    pub fn new(home: &Path) -> Self {
        Self { history:VecDeque::new(), stages:VecDeque::new(), dropped:0, lost:0,
            fault:false, worker:SnapshotWorker::fs(home.to_path_buf()) }
    }
    pub fn record(&mut self, event: Diagnostic) {
        if event.kind == diagnostics::Kind::Stage {
            while self.stages.len() >= diagnostics::STAGE_CAP { self.stages.pop_front(); self.dropped = self.dropped.saturating_add(1); }
            self.stages.push_back(event.clone());
        }
        while self.history.len() >= diagnostics::HISTORY_CAP { self.history.pop_front(); self.dropped = self.dropped.saturating_add(1); }
        self.history.push_back(event);
    }
    pub fn submit(&mut self) {
        match diagnostics::render_snapshot(&self.history, &self.stages, self.dropped, self.lost, crate::model::now_ms()) {
            Ok(bytes) => self.worker.submit(bytes),
            Err(_) => self.fault = true,
        }
    }
    pub fn poll(&mut self) -> bool {
        let before = self.fault;
        match self.worker.poll_note() { Some(SnapNote::Saved) => self.fault = false, Some(SnapNote::Failed) => self.fault = true, None => {} }
        before != self.fault
    }
}
