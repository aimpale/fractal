//! Nonblocking, bounded native lanes with a reserved terminal fault slot.
//! Overflow seals admission and is observed before queued lifecycle records.
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::sync::mpsc::{SendError, TryRecvError, RecvTimeoutError};
use std::time::{Duration, Instant};

struct State<T> {
    queue: VecDeque<(T, usize)>, bytes: usize, senders: usize,
    receiver: bool, sealed: bool, fault: Option<T>,
}
struct Shared<T> {
    state: Mutex<State<T>>, ready: Condvar,
    records: usize, bytes: usize, cost: fn(&T) -> usize, overflow: fn(&T) -> T,
}
pub struct Sender<T>(Arc<Shared<T>>);
pub struct Receiver<T>(Arc<Shared<T>>);

pub fn channel<T>(records: usize, bytes: usize, cost: fn(&T) -> usize,
    overflow: fn(&T) -> T) -> (Sender<T>, Receiver<T>) {
    let shared = Arc::new(Shared { state: Mutex::new(State {
        queue: VecDeque::new(), bytes: 0, senders: 1, receiver: true,
        sealed: false, fault: None,
    }), ready: Condvar::new(), records, bytes, cost, overflow });
    (Sender(shared.clone()), Receiver(shared))
}
impl<T> Clone for Sender<T> {
    fn clone(&self) -> Self {
        self.0.state.lock().unwrap_or_else(|e| e.into_inner()).senders += 1;
        Self(self.0.clone())
    }
}
impl<T> Drop for Sender<T> {
    fn drop(&mut self) {
        self.0.state.lock().unwrap_or_else(|e| e.into_inner()).senders -= 1;
        self.0.ready.notify_all();
    }
}
impl<T> Sender<T> {
    pub fn is_closed(&self) -> bool {
        let state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        !state.receiver || state.sealed
    }
    pub fn send(&self, value: T) -> Result<(), SendError<T>> {
        let cost = (self.0.cost)(&value);
        let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        if !state.receiver || state.sealed { return Err(SendError(value)); }
        if state.queue.len() >= self.0.records || cost > self.0.bytes.saturating_sub(state.bytes) {
            state.sealed = true;
            state.fault = Some((self.0.overflow)(&value));
            self.0.ready.notify_all();
            return Err(SendError(value));
        }
        state.bytes += cost;
        state.queue.push_back((value, cost));
        self.0.ready.notify_one();
        Ok(())
    }
}
impl<T> Receiver<T> {
    pub fn try_recv(&self) -> Result<T, TryRecvError> {
        let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(fault) = state.fault.take() { return Ok(fault); }
        if let Some((value, cost)) = state.queue.pop_front() {
            state.bytes -= cost;
            return Ok(value);
        }
        if state.senders == 0 || state.sealed { Err(TryRecvError::Disconnected) }
        else { Err(TryRecvError::Empty) }
    }
    pub fn recv_timeout(&self, timeout: Duration) -> Result<T, RecvTimeoutError> {
        let deadline = Instant::now() + timeout;
        loop {
            match self.try_recv() {
                Ok(value) => return Ok(value),
                Err(TryRecvError::Disconnected) => return Err(RecvTimeoutError::Disconnected),
                Err(TryRecvError::Empty) => {}
            }
            let state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
            if !state.queue.is_empty() || state.fault.is_some() || state.senders == 0 || state.sealed { continue; }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() { return Err(RecvTimeoutError::Timeout); }
            drop(self.0.ready.wait_timeout(state, remaining).unwrap_or_else(|e| e.into_inner()));
        }
    }
    pub fn try_iter(&self) -> impl Iterator<Item = T> + '_ { std::iter::from_fn(|| self.try_recv().ok()) }
}
impl<T> Drop for Receiver<T> {
    fn drop(&mut self) {
        let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        state.receiver = false;
        state.queue.clear();
        state.fault = None;
        state.bytes = 0;
    }
}

pub fn serialized_cost<T: serde::Serialize>(value: &T) -> usize {
    struct Counter(usize);
    impl std::io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(bytes.len()); Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
    }
    let mut count = Counter(0);
    if serde_json::to_writer(&mut count, value).is_err() { return usize::MAX; }
    count.0.saturating_add(std::mem::size_of::<T>())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overflow_is_terminal_and_precedes_queued_completion() {
        let (tx, rx) = channel(2, 10, |v: &String| v.len(), |_| "overflow".into());
        tx.send("done".into()).unwrap();
        tx.send("done".into()).unwrap();
        assert!(tx.send("more".into()).is_err());
        assert_eq!(rx.try_recv().unwrap(), "overflow");
        assert!(tx.send("retry".into()).is_err());
    }
}
