//! Bounded native stdio. No untrusted line is allocated before its limit.
//! Reader overflow poisons the connection; outbound local-write waits are finite.
use std::io::{self, BufRead, Write};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

pub const MAX_FRAME_BYTES: usize = 256 * 1024;
pub const MAX_WRITE_BYTES: usize = 64 * 1024;
pub const QUEUE_DEPTH: usize = 32;
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FaultKind {
    FrameTooLarge = 1,
    ReadFailed,
    InvalidJson,
    QueueOverflow,
    WriteTooLarge,
    WriteQueueFull,
    WriteFailed,
    WriteTimedOut,
    WriterClosed,
    ReaderPanicked,
}

impl FaultKind {
    fn from_byte(value: u8) -> Option<Self> {
        Some(match value {
            1 => Self::FrameTooLarge,
            2 => Self::ReadFailed,
            3 => Self::InvalidJson,
            4 => Self::QueueOverflow,
            5 => Self::WriteTooLarge,
            6 => Self::WriteQueueFull,
            7 => Self::WriteFailed,
            8 => Self::WriteTimedOut,
            9 => Self::WriterClosed,
            10 => Self::ReaderPanicked,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct TransportFault {
    pub kind: FaultKind,
    /// Count only. Never a fragment of the rejected native payload.
    pub bytes: usize,
}

impl std::fmt::Display for TransportFault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "native_transport:{:?};bytes={}", self.kind, self.bytes)
    }
}
impl std::error::Error for TransportFault {}

#[derive(Clone, Default)]
pub struct FaultLatch {
    kind: Arc<AtomicU8>,
    bytes: Arc<AtomicUsize>,
}
impl FaultLatch {
    pub fn fail(&self, kind: FaultKind, bytes: usize) -> TransportFault {
        // One producer per transport direction; the first fault seals new writes.
        if self.kind.compare_exchange(0, u8::MAX, Ordering::AcqRel, Ordering::Acquire).is_ok() {
            self.bytes.store(bytes, Ordering::Relaxed);
            self.kind.store(kind as u8, Ordering::Release);
        }
        self.get().unwrap_or(TransportFault { kind, bytes })
    }
    pub fn get(&self) -> Option<TransportFault> {
        let mut kind = self.kind.load(Ordering::Acquire);
        if kind == u8::MAX {
            // Publishing a fixed two-word record: finite, no I/O or lock held.
            for _ in 0..32 {
                std::hint::spin_loop();
                kind = self.kind.load(Ordering::Acquire);
                if kind != u8::MAX { break; }
            }
            if kind == u8::MAX { return Some(TransportFault { kind: FaultKind::ReadFailed, bytes: 0 }); }
        }
        FaultKind::from_byte(kind).map(|kind| TransportFault { kind, bytes: self.bytes.load(Ordering::Relaxed) })
    }
}

/// Stops at the limit, including the newline, instead of draining an unbounded
/// oversized frame. The caller poisons/closes the stream and stops its own child.
pub fn read_frame<R: BufRead>(reader: &mut R, limit: usize) -> Result<Option<Vec<u8>>, TransportFault> {
    let mut frame = Vec::with_capacity(limit);
    loop {
        let available = reader.fill_buf().map_err(|_| TransportFault { kind: FaultKind::ReadFailed, bytes: frame.len() })?;
        if available.is_empty() { return Ok(if frame.is_empty() { None } else { Some(frame) }); }
        let newline = available.iter().position(|b| *b == b'\n');
        let count = newline.map_or(available.len(), |n| n + 1);
        if count > limit.saturating_sub(frame.len()) {
            return Err(TransportFault { kind: FaultKind::FrameTooLarge, bytes: limit.saturating_add(1) });
        }
        frame.extend_from_slice(&available[..count]);
        reader.consume(count);
        if newline.is_some() { return Ok(Some(frame)); }
    }
}

pub struct BoundedReader<T> {
    rx: mpsc::Receiver<T>,
    pub fault: FaultLatch,
    pub done: Arc<AtomicBool>,
}
impl<T: Send + 'static> BoundedReader<T> {
    pub fn spawn<R, F, E>(reader: R, parse: F, eof: E) -> Self
    where R: io::Read + Send + 'static,
          F: FnMut(&[u8]) -> Result<Option<T>, FaultKind> + Send + 'static,
          E: FnOnce() -> T + Send + 'static,
    {
        let (tx, rx) = mpsc::sync_channel(QUEUE_DEPTH);
        let fault = FaultLatch::default();
        let done = Arc::new(AtomicBool::new(false));
        let latch = fault.clone();
        let done_flag = done.clone();
        std::thread::spawn(move || {
            let fault_for_panic = latch.clone();
            let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                let mut reader = io::BufReader::with_capacity(8192, reader);
                let mut parse = parse;
                let mut eof = Some(eof);
                loop {
                    if latch.get().is_some() { break; }
                    let frame = match read_frame(&mut reader, MAX_FRAME_BYTES) {
                        Ok(Some(frame)) => frame,
                        Ok(None) => {
                            if tx.try_send(eof.take().unwrap()()).is_err() { latch.fail(FaultKind::QueueOverflow, 0); }
                            break;
                        }
                        Err(error) => { latch.fail(error.kind, error.bytes); break; }
                    };
                    let item = match parse(&frame) {
                        Ok(Some(item)) => item,
                        Ok(None) => continue,
                        Err(kind) => { latch.fail(kind, frame.len()); break; }
                    };
                    match tx.try_send(item) {
                        Ok(()) => {}
                        Err(mpsc::TrySendError::Full(_)) => { latch.fail(FaultKind::QueueOverflow, frame.len()); break; }
                        Err(mpsc::TrySendError::Disconnected(_)) => break,
                    }
                }
            }));
            if run.is_err() { fault_for_panic.fail(FaultKind::ReaderPanicked, 0); }
            done_flag.store(true, Ordering::Release);
        });
        Self { rx, fault, done }
    }
    pub fn recv(&self, timeout: Duration) -> Result<T, mpsc::RecvTimeoutError> { self.rx.recv_timeout(timeout) }
    pub fn try_recv(&self) -> Result<T, mpsc::TryRecvError> { self.rx.try_recv() }
}

struct WriteJob {
    bytes: Vec<u8>,
    ack: mpsc::SyncSender<Result<(), FaultKind>>,
}
/// A submitted frame has one writer and one completion. Polling observes the
/// original write; it never enqueues the bytes again.
pub struct WriteReceipt {
    ack: mpsc::Receiver<Result<(), FaultKind>>,
    fault: FaultLatch,
    bytes: usize,
    submitted: std::time::Instant,
}
impl WriteReceipt {
    pub fn poll(&self, timeout: Duration) -> Option<Result<(), TransportFault>> {
        match self.ack.try_recv() {
            Ok(Ok(())) => Some(Ok(())),
            Ok(Err(kind)) => Some(Err(self.fault.fail(kind, self.bytes))),
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(self.fault.fail(FaultKind::WriterClosed, self.bytes))),
            Err(mpsc::TryRecvError::Empty) if self.submitted.elapsed() >= timeout =>
                Some(Err(self.fault.fail(FaultKind::WriteTimedOut, self.bytes))),
            Err(mpsc::TryRecvError::Empty) => None,
        }
    }
}

pub struct BoundedWriter {
    tx: Option<mpsc::SyncSender<WriteJob>>,
    pub fault: FaultLatch,
    max_write_bytes: usize,
}
impl BoundedWriter {
    pub fn spawn<W: Write + Send + 'static>(writer: W) -> Self {
        Self::spawn_with_limit(writer, MAX_WRITE_BYTES)
    }
    /// Adapter-specific finite bound; callers may preserve a larger existing
    /// native prompt contract without changing the coordination wire limit.
    pub fn spawn_with_limit<W: Write + Send + 'static>(mut writer: W, max_write_bytes: usize) -> Self {
        let (tx, rx) = mpsc::sync_channel::<WriteJob>(QUEUE_DEPTH);
        let fault = FaultLatch::default();
        let latch = fault.clone();
        std::thread::spawn(move || {
            while let Ok(job) = rx.recv() {
                if latch.get().is_some() { let _ = job.ack.try_send(Err(FaultKind::WriterClosed)); break; }
                let result = writer.write_all(&job.bytes).and_then(|_| writer.flush()).map_err(|_| FaultKind::WriteFailed);
                if let Err(kind) = result { latch.fail(kind, job.bytes.len()); }
                let failed = result.is_err();
                let _ = job.ack.try_send(result);
                if failed { break; }
            }
            // Owned native stdin closes here. A timed-out write is unblocked by
            // terminating the private owned process scope, never by retrying.
        });
        Self { tx: Some(tx), fault, max_write_bytes }
    }
    pub fn begin_write(&self, bytes: Vec<u8>) -> Result<WriteReceipt, TransportFault> {
        if let Some(error) = self.fault.get() { return Err(error); }
        let count = bytes.len();
        if count > self.max_write_bytes { return Err(self.fault.fail(FaultKind::WriteTooLarge, count)); }
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        let tx = self.tx.as_ref().ok_or_else(|| self.fault.fail(FaultKind::WriterClosed, count))?;
        match tx.try_send(WriteJob { bytes, ack: ack_tx }) {
            Ok(()) => {}
            Err(mpsc::TrySendError::Full(_)) => return Err(self.fault.fail(FaultKind::WriteQueueFull, count)),
            Err(mpsc::TrySendError::Disconnected(_)) => return Err(self.fault.fail(FaultKind::WriterClosed, count)),
        }
        Ok(WriteReceipt { ack: ack_rx, fault: self.fault.clone(), bytes: count, submitted: std::time::Instant::now() })
    }
    pub fn write(&self, bytes: Vec<u8>, timeout: Duration) -> Result<(), TransportFault> {
        let receipt = self.begin_write(bytes)?;
        let count = receipt.bytes;
        match receipt.ack.recv_timeout(timeout) {
            Ok(Ok(())) => self.fault.get().map_or(Ok(()), Err),
            Ok(Err(kind)) => Err(self.fault.fail(kind, count)),
            Err(mpsc::RecvTimeoutError::Timeout) => Err(self.fault.fail(FaultKind::WriteTimedOut, count)),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(self.fault.fail(FaultKind::WriterClosed, count)),
        }
    }
    pub fn close(&mut self) { self.tx.take(); }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::sync::{Condvar, Mutex};
    #[test]
    fn newline_and_eof_frames_preserve_exact_bytes() {
        let mut r = Cursor::new(b"one\ntwo".to_vec());
        assert_eq!(read_frame(&mut r, 8).unwrap().unwrap(), b"one\n");
        assert_eq!(read_frame(&mut r, 8).unwrap().unwrap(), b"two");
        assert!(read_frame(&mut r, 8).unwrap().is_none());
    }
    #[test]
    fn huge_frame_stops_before_reading_unbounded_payload() {
        let mut r = Cursor::new(vec![b'x'; 1024 * 1024]);
        let error = read_frame(&mut r, 1024).unwrap_err();
        assert_eq!(error.kind, FaultKind::FrameTooLarge);
        assert!(r.position() <= 1024);
    }
    #[test]
    fn queue_flood_is_a_reported_terminal_fault() {
        let mut input = Vec::new();
        for _ in 0..QUEUE_DEPTH + 3 { input.extend_from_slice(b"data\n"); }
        let reader = BoundedReader::spawn(Cursor::new(input), |b| Ok(Some(b.to_vec())), Vec::new);
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !reader.done.load(Ordering::Acquire) && std::time::Instant::now() < deadline { std::thread::yield_now(); }
        assert_eq!(reader.fault.get().unwrap().kind, FaultKind::QueueOverflow);
    }
    struct BlockingWrite(Arc<(Mutex<bool>, Condvar)>);
    impl Write for BlockingWrite {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            let (lock, changed) = &*self.0;
            let mut released = lock.lock().unwrap();
            while !*released { released = changed.wait(released).unwrap(); }
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> { Ok(()) }
    }
    #[test]
    fn blocked_native_input_has_a_finite_wait_and_no_retry() {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let mut writer = BoundedWriter::spawn(BlockingWrite(gate.clone()));
        let started = std::time::Instant::now();
        let error = writer.write(b"first".to_vec(), Duration::from_millis(25)).unwrap_err();
        assert_eq!(error.kind, FaultKind::WriteTimedOut);
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(writer.write(b"retry".to_vec(), Duration::from_millis(25)).unwrap_err().kind, FaultKind::WriteTimedOut);
        writer.close();
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
    }
}
