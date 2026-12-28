//! Bounded nonblocking host facade for a dedicated transport worker.
//! Transport must enforce the supplied absolute deadline, including cancellation.
use crate::{Frame, MAX_PAYLOAD};
use std::{
    io,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender, TryRecvError},
        Arc,
    },
    thread::{self, JoinHandle},
    time::Instant,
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

pub struct Worker {
    connection: u64,
    last_id: u64,
    pending: Option<Pending>,
    tx: Option<SyncSender<Job>>,
    rx: Receiver<io::Result<Frame>>,
    stopped: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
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
        mut exchange: impl FnMut(Frame, Instant, &Cancellation) -> io::Result<Frame> + Send + 'static,
    ) -> io::Result<Self> {
        if connection == 0 {
            return Err(invalid());
        }
        let (tx, jobs) = mpsc::sync_channel::<Job>(1);
        let (replies, rx) = mpsc::sync_channel(1);
        let stopped = Arc::new(AtomicBool::new(false));
        let stop = Cancellation(stopped.clone());
        let thread = thread::Builder::new()
            .name("moxu-ipc".into())
            .spawn(move || {
                while let Ok(job) = jobs.recv() {
                    if stop.is_cancelled() {
                        break;
                    }
                    let id = job.frame.request_id;
                    let result = if Instant::now() >= job.deadline {
                        Err(timeout())
                    } else {
                        exchange(job.frame, job.deadline, &stop).and_then(|frame| {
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
            thread: Some(thread),
        })
    }

    /// At most one outstanding request, with no blocking send. On Busy the
    /// caller may choose a local fallback; a reserved selection must not replay.
    pub fn submit(&mut self, stamp: Stamp, frame: Frame, deadline: Instant) -> io::Result<()> {
        if self.tx.is_none() {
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
            return if self.tx.is_some() {
                Ok(None)
            } else {
                Err(closed())
            };
        };
        if current != pending.stamp || Instant::now() >= pending.deadline {
            let stale = current != pending.stamp;
            self.invalidate();
            return Err(if stale { invalid() } else { timeout() });
        }
        match self.rx.try_recv() {
            Ok(Ok(frame)) if frame.request_id == pending.id => {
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
        }
        true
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
