//! Bounded nonblocking host facade for a dedicated transport worker.
//! Transport must enforce the supplied absolute deadline, including cancellation.
use crate::{Frame, MAX_PAYLOAD};
use std::{
    io,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError},
        Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub connection: u64,
    pub revision: u64,
    pub generation: u64,
}

struct Job {
    frame: Frame,
    deadline: Instant,
}
struct Pending {
    stamp: Stamp,
    id: u64,
    deadline: Instant,
}

/// Read-only cancellation signal shared with the transport worker.
pub struct Cancellation(Arc<AtomicBool>);
impl Cancellation {
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// Read-only connection health, shared with the host and queued edit grants.
/// Once false, it cannot be restored; reconnect with a new worker.
#[derive(Clone)]
pub struct Health(Arc<AtomicBool>);

impl Health {
    pub fn current(&self) -> bool {
        !self.0.load(Ordering::Acquire)
    }

    // spawn_inner allocates a fresh stop signal per Worker. Clones keep
    // that allocation alive even after retirement and connection ID reuse.
    #[cfg(any(windows, test))]
    pub(crate) fn same_worker(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    // Runtime owner can retire its handed-out endpoint without owning
    // its request state or joining the transport thread.
    pub(crate) fn retire(&self) {
        self.0.store(true, Ordering::Release);
    }
}

// Mark the worker retired even on unwinding or unexpected channel closure.
struct ExitSignal(Arc<AtomicBool>);

impl Drop for ExitSignal {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

pub struct Worker {
    connection: u64,
    last_id: u64,
    pending: Option<Pending>,
    tx: Option<SyncSender<Job>>,
    rx: Receiver<io::Result<Frame>>,
    stopped: Arc<AtomicBool>,
    recoverable: Arc<AtomicBool>,
    reaped: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

// The supervisor retains the join handle when a pristine monitored
// request endpoint moves to the host apartment. It never receives frames.
pub(crate) struct WorkerMonitor {
    stopped: Arc<AtomicBool>,
    recoverable: Arc<AtomicBool>,
    reaped: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl WorkerMonitor {
    pub(crate) fn current(&self) -> bool {
        !self.stopped.load(Ordering::Acquire)
    }

    pub(crate) fn recoverable_failure(&self) -> bool {
        !self.current() && self.recoverable.load(Ordering::Acquire)
    }

    pub(crate) fn invalidate(&self) {
        self.stopped.store(true, Ordering::Release);
    }

    pub(crate) fn reap(&mut self) -> bool {
        if self
            .thread
            .as_ref()
            .is_some_and(|thread| !thread.is_finished())
        {
            return false;
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        self.reaped.store(true, Ordering::Release);
        true
    }
}

impl Drop for WorkerMonitor {
    fn drop(&mut self) {
        self.invalidate();
    }
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid worker transaction")
}
fn closed() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "worker connection closed")
}
fn timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "worker transaction expired")
}

/// Unknown, protocol, authorization and intentional cancellations must
/// not be promoted to a retryable transport failure.
pub(crate) fn retryable(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::BrokenPipe
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::TimedOut
            | io::ErrorKind::UnexpectedEof
    )
}

impl Worker {
    /// Spawn outside TSF key/edit callbacks. No COM object crosses the boundary.
    /// The exchange implementation owns the connection and must honor deadlines.
    /// Invalidation is not kernel I/O cancellation; never reuse the old connection.
    pub fn spawn(
        connection: u64,
        mut exchange: impl FnMut(Frame, Instant) -> io::Result<Frame> + Send + 'static,
    ) -> io::Result<Self> {
        Self::spawn_cancellable(connection, move |frame, deadline, _| {
            exchange(frame, deadline)
        })
    }

    /// The transport must cancel and drain any pending kernel I/O when the
    /// signal is set or its absolute deadline expires. No host-side wait.
    pub fn spawn_cancellable(
        connection: u64,
        exchange: impl FnMut(Frame, Instant, &Cancellation) -> io::Result<Frame> + Send + 'static,
    ) -> io::Result<Self> {
        Self::spawn_inner(
            connection,
            exchange,
            |exchange, frame, deadline, stop| exchange(frame, deadline, stop),
            None,
        )
    }

    /// Monitor the same transport that owns exchanges while idle. The probe
    /// runs only on its worker thread and must be bounded and non-consuming.
    /// No host callback performs I/O or waits for the monitor.
    pub fn spawn_monitored<T: Send + 'static>(
        connection: u64,
        transport: T,
        exchange: impl FnMut(&mut T, Frame, Instant, &Cancellation) -> io::Result<Frame>
            + Send
            + 'static,
        probe: fn(&mut T) -> io::Result<()>,
    ) -> io::Result<Self> {
        Self::spawn_inner(connection, transport, exchange, Some(probe))
    }

    fn spawn_inner<T: Send + 'static>(
        connection: u64,
        mut transport: T,
        mut exchange: impl FnMut(&mut T, Frame, Instant, &Cancellation) -> io::Result<Frame>
            + Send
            + 'static,
        probe: Option<fn(&mut T) -> io::Result<()>>,
    ) -> io::Result<Self> {
        if connection == 0 {
            return Err(invalid());
        }
        let (tx, jobs) = mpsc::sync_channel::<Job>(1);
        let (replies, rx) = mpsc::sync_channel(1);
        let stopped = Arc::new(AtomicBool::new(false));
        let stop = Cancellation(stopped.clone());
        let recoverable = Arc::new(AtomicBool::new(false));
        let failure = recoverable.clone();
        let thread = thread::Builder::new()
            .name("moxu-ipc".into())
            .spawn(move || {
                let _exit = ExitSignal(stop.0.clone());
                loop {
                    if stop.is_cancelled() {
                        break;
                    }
                    let job = if let Some(probe) = probe {
                        if let Err(error) = probe(&mut transport) {
                            if !stop.is_cancelled() {
                                failure.store(retryable(&error), Ordering::Release);
                            }
                            break;
                        }
                        match jobs.recv_timeout(Duration::from_millis(25)) {
                            Ok(job) => job,
                            Err(RecvTimeoutError::Timeout) => continue,
                            Err(RecvTimeoutError::Disconnected) => break,
                        }
                    } else {
                        match jobs.recv() {
                            Ok(job) => job,
                            Err(_) => break,
                        }
                    };
                    if stop.is_cancelled() {
                        break;
                    }
                    let id = job.frame.request_id;
                    let result = if Instant::now() >= job.deadline {
                        Err(timeout())
                    } else {
                        exchange(&mut transport, job.frame, job.deadline, &stop).and_then(|frame| {
                            if Instant::now() >= job.deadline {
                                Err(timeout())
                            } else if frame.request_id != id
                                || frame.kind != 2
                                || frame.payload.len() > MAX_PAYLOAD
                            {
                                Err(invalid())
                            } else {
                                Ok(frame)
                            }
                        })
                    };
                    let failed = result.is_err();
                    if let Err(error) = &result {
                        if !stop.is_cancelled() {
                            failure.store(retryable(error), Ordering::Release);
                        }
                    }
                    if stop.is_cancelled() || replies.try_send(result).is_err() || failed {
                        break;
                    }
                }
            })?;
        Ok(Self {
            connection,
            last_id: 0,
            pending: None,
            tx: Some(tx),
            rx,
            stopped,
            recoverable,
            reaped: Arc::new(AtomicBool::new(false)),
            thread: Some(thread),
        })
    }

    /// Only a classified worker-side failure permits recovery consideration.
    /// Explicit cancellation or an unclassified exit is not retry authority.
    pub(crate) fn recoverable_failure(&self) -> bool {
        !self.health().current() && self.recoverable.load(Ordering::Acquire)
    }

    // Only the supervisor's bounded idle-monitoring transport may use this.
    // No active request or earlier request identity can cross ownership.
    pub(crate) fn detach_monitor(&mut self) -> io::Result<WorkerMonitor> {
        if self.last_id != 0 || self.pending.is_some() || !self.health().current() {
            return Err(invalid());
        }
        let thread = self.thread.take().ok_or_else(invalid)?;
        Ok(WorkerMonitor {
            stopped: self.stopped.clone(),
            recoverable: self.recoverable.clone(),
            reaped: self.reaped.clone(),
            thread: Some(thread),
        })
    }

    pub fn connection(&self) -> u64 {
        self.connection
    }

    pub fn health(&self) -> Health {
        Health(self.stopped.clone())
    }

    /// At most one outstanding request, with no blocking send. On Busy the
    /// caller may choose a local fallback; a reserved selection must not replay.
    pub fn submit(&mut self, stamp: Stamp, frame: Frame, deadline: Instant) -> io::Result<()> {
        if self.tx.is_none() || !self.health().current() {
            self.invalidate();
            return Err(closed());
        }
        if self.pending.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "one transaction in flight",
            ));
        }
        if stamp.connection != self.connection
            || stamp.revision == 0
            || stamp.generation == 0
            || frame.request_id <= self.last_id
            || frame.kind != 1
            || frame.payload.len() > MAX_PAYLOAD
        {
            return Err(invalid());
        }
        if Instant::now() >= deadline {
            return Err(timeout());
        }
        let id = frame.request_id;
        if self
            .tx
            .as_ref()
            .ok_or_else(closed)?
            .try_send(Job { frame, deadline })
            .is_err()
        {
            self.invalidate();
            return Err(closed());
        }
        self.last_id = id;
        self.pending = Some(Pending {
            stamp,
            id,
            deadline,
        });
        Ok(())
    }

    /// No wait, no nested message pump. Caller must supply the current stamp
    /// and still validate the typed response and its host context.
    pub fn poll(&mut self, current: Stamp) -> io::Result<Option<Frame>> {
        let Some(pending) = self.pending.as_ref() else {
            return if self.tx.is_some() && self.health().current() {
                Ok(None)
            } else {
                self.invalidate();
                Err(closed())
            };
        };
        if current != pending.stamp || Instant::now() >= pending.deadline {
            let stale = current != pending.stamp;
            self.invalidate();
            return Err(if stale { invalid() } else { timeout() });
        }
        match self.rx.try_recv() {
            Ok(Ok(frame)) if frame.request_id == pending.id && self.health().current() => {
                self.pending = None;
                Ok(Some(frame))
            }
            Ok(result) => {
                self.invalidate();
                Err(result.err().unwrap_or_else(invalid))
            }
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => {
                self.invalidate();
                Err(closed())
            }
        }
    }

    /// Permanently abandon this connection, without waiting for its worker.
    /// Cancellable transports observe the signal and drain pending I/O.
    /// Results from the abandoned connection are never delivered or replayed.
    pub fn invalidate(&mut self) {
        self.stopped.store(true, Ordering::Release);
        self.tx = None;
        self.pending = None;
    }

    /// Optional nonblocking cleanup check; join only after the thread exits.
    pub fn reap(&mut self) -> bool {
        if self
            .thread
            .as_ref()
            .is_some_and(|thread| !thread.is_finished())
        {
            return false;
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
            self.reaped.store(true, Ordering::Release);
        }
        self.reaped.load(Ordering::Acquire)
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.invalidate();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn stamp() -> Stamp {
        Stamp {
            connection: 1,
            revision: 2,
            generation: 3,
        }
    }
    fn frame(id: u64) -> Frame {
        Frame {
            kind: 1,
            request_id: id,
            payload: vec![1],
        }
    }
    fn deadline() -> Instant {
        Instant::now() + Duration::from_secs(2)
    }
    fn echo(mut frame: Frame) -> Frame {
        frame.kind = 2;
        frame
    }
    fn finish(worker: &mut Worker) -> io::Result<Frame> {
        let end = deadline();
        loop {
            if let Some(frame) = worker.poll(stamp())? {
                return Ok(frame);
            }
            assert!(Instant::now() < end);
            thread::yield_now();
        }
    }

    #[test]
    fn stalled_worker_does_not_block_submit_or_poll_and_rejects_second_job() {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let mut worker = Worker::spawn(1, move |frame, _| {
            entered_tx.send(()).unwrap();
            release_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            Ok(echo(frame))
        })
        .unwrap();
        worker.submit(stamp(), frame(1), deadline()).unwrap();
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(worker.poll(stamp()).unwrap().is_none());
        assert_eq!(
            worker
                .submit(stamp(), frame(2), deadline())
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        release_tx.send(()).unwrap();
        assert_eq!(finish(&mut worker).unwrap(), echo(frame(1)));
        assert!(worker.submit(stamp(), frame(1), deadline()).is_err());
    }

    #[test]
    fn stale_stamp_permanently_discards_connection() {
        let mut worker = Worker::spawn(1, |frame, _| Ok(echo(frame))).unwrap();
        worker.submit(stamp(), frame(1), deadline()).unwrap();
        assert!(worker
            .poll(Stamp {
                revision: 3,
                ..stamp()
            })
            .is_err());
        assert!(worker.poll(stamp()).is_err());
        assert!(worker.submit(stamp(), frame(2), deadline()).is_err());
    }

    #[test]
    fn wrong_reply_id_and_transport_failure_close_connection() {
        let mut worker = Worker::spawn(1, |_, _| Ok(echo(frame(9)))).unwrap();
        worker.submit(stamp(), frame(1), deadline()).unwrap();
        assert_eq!(
            finish(&mut worker).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert!(worker.submit(stamp(), frame(2), deadline()).is_err());
        let mut worker = Worker::spawn(1, |_, _| Err(closed())).unwrap();
        worker.submit(stamp(), frame(1), deadline()).unwrap();
        assert_eq!(
            finish(&mut worker).unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
    }

    #[test]
    fn idle_probe_failure_retires_worker_without_another_request() {
        let connected = Arc::new(AtomicBool::new(true));
        let mut worker = Worker::spawn_monitored(
            1,
            connected.clone(),
            |_, frame, _, _| Ok(echo(frame)),
            |connected| {
                if connected.load(Ordering::Acquire) {
                    Ok(())
                } else {
                    Err(closed())
                }
            },
        )
        .unwrap();
        let health = worker.health();
        worker.submit(stamp(), frame(1), deadline()).unwrap();
        assert_eq!(finish(&mut worker).unwrap(), echo(frame(1)));
        connected.store(false, Ordering::Release);
        let end = deadline();
        while health.current() {
            assert!(Instant::now() < end);
            thread::yield_now();
        }
        connected.store(true, Ordering::Release);
        assert!(!health.current());
        assert_eq!(
            worker.poll(stamp()).unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
        assert!(worker.submit(stamp(), frame(2), deadline()).is_err());
        while !worker.reap() {
            assert!(Instant::now() < end);
            thread::yield_now();
        }
    }

    #[test]
    fn health_distinguishes_live_workers_even_with_the_same_connection() {
        let mut original = Worker::spawn(1, |frame, _| Ok(echo(frame))).unwrap();
        let mut other = Worker::spawn(1, |frame, _| Ok(echo(frame))).unwrap();
        let first = original.health();
        let second = other.health();
        assert_eq!(original.connection(), other.connection());
        assert!(first.current() && second.current());
        assert!(first.same_worker(&original.health()));
        assert!(!first.same_worker(&second));
        original.invalidate();
        assert!(!first.current() && second.current());
        other.invalidate();
        let end = deadline();
        while !original.reap() || !other.reap() {
            assert!(Instant::now() < end);
            thread::yield_now();
        }
    }

    #[test]
    fn handoff_keeps_join_and_revocation_with_supervisor() {
        let mut worker =
            Worker::spawn_monitored(1, (), |_, frame, _, _| Ok(echo(frame)), |_| Ok(())).unwrap();
        let mut monitor = worker.detach_monitor().unwrap();
        assert!(worker.detach_monitor().is_err());
        assert!(monitor.current());
        assert!(!worker.reap());
        worker.submit(stamp(), frame(1), deadline()).unwrap();
        assert_eq!(finish(&mut worker).unwrap(), echo(frame(1)));
        monitor.invalidate();
        assert!(!worker.health().current());
        assert!(worker.submit(stamp(), frame(2), deadline()).is_err());
        let end = deadline();
        while !monitor.reap() {
            assert!(Instant::now() < end);
            thread::yield_now();
        }
        assert!(worker.reap());
        assert!(!monitor.recoverable_failure());
    }

    #[test]
    fn failure_classification_survives_worker_exit() {
        for kind in [io::ErrorKind::BrokenPipe, io::ErrorKind::InvalidData] {
            let mut worker = Worker::spawn(1, move |_, _| Err(io::Error::from(kind))).unwrap();
            worker.submit(stamp(), frame(1), deadline()).unwrap();
            assert_eq!(finish(&mut worker).unwrap_err().kind(), kind);
            let end = deadline();
            while !worker.reap() {
                assert!(Instant::now() < end);
                thread::yield_now();
            }
            assert_eq!(
                worker.recoverable_failure(),
                kind == io::ErrorKind::BrokenPipe
            );
        }
        let mut worker = Worker::spawn(1, |frame, _| Ok(echo(frame))).unwrap();
        worker.invalidate();
        assert!(!worker.recoverable_failure());
    }

    #[test]
    fn expired_submission_is_refused_and_expired_inflight_is_discarded() {
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let mut worker = Worker::spawn(1, move |frame, _| {
            let _ = release_rx.recv_timeout(Duration::from_secs(2));
            Ok(echo(frame))
        })
        .unwrap();
        assert_eq!(
            worker
                .submit(stamp(), frame(1), Instant::now())
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );
        worker.submit(stamp(), frame(1), deadline()).unwrap();
        // Move the local poll deadline to the boundary deterministically.
        worker.pending.as_mut().unwrap().deadline = Instant::now();
        assert_eq!(
            worker.poll(stamp()).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        assert!(worker.submit(stamp(), frame(2), deadline()).is_err());
        drop(release_tx);
    }
}
