//! Worker-supervisor-only lifecycle for the isolated service process.
//! Process spawn, pipe open and Drop may block: never own or call this
//! object in a TSF callback. The existing Worker owns cancellable I/O.
//! Trusted caller supplies the exact executable, arguments and local
//! fixture endpoint. This is not a production authorization mechanism.
use crate::{
    client::Client,
    server::ChildGuard,
    worker::{retryable, Health, Worker, WorkerMonitor},
};
use std::{
    io,
    process::{Command, ExitStatus},
    sync::{
        atomic::{AtomicBool, AtomicU8, Ordering},
        mpsc::{self, Receiver, SyncSender, TryRecvError},
        Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Starting,
    Ready,
    Stopping,
    Exited,
    Failed,
}

pub struct Supervisor {
    child: ChildGuard,
    worker: Option<Worker>,
    monitor: Option<WorkerMonitor>,
    endpoint: String,
    connection: u64,
    deadline: Instant,
    phase: Phase,
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "invalid service lifecycle")
}

fn timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "service lifecycle expired")
}

fn deadline(limit: Duration) -> io::Result<Instant> {
    if limit.is_zero() || limit > Duration::from_secs(30) {
        return Err(invalid());
    }
    Instant::now().checked_add(limit).ok_or_else(invalid)
}

impl Supervisor {
    /// Call on the supervisor thread, not on the host apartment.
    pub fn start(
        command: &mut Command,
        endpoint: String,
        connection: u64,
        limit: Duration,
    ) -> io::Result<Self> {
        if connection == 0 || !endpoint.starts_with(r"\\.\pipe\MoXu-spike-runtime-") {
            return Err(invalid());
        }
        let deadline = deadline(limit)?;
        let child = ChildGuard(command.spawn()?);
        Ok(Self {
            child,
            worker: None,
            monitor: None,
            endpoint,
            connection,
            deadline,
            phase: Phase::Starting,
        })
    }

    fn revoke_transport(&mut self) {
        if let Some(worker) = &mut self.worker {
            worker.invalidate();
        }
        if let Some(monitor) = &self.monitor {
            monitor.invalidate();
        }
    }

    fn fail(&mut self) {
        self.phase = Phase::Failed;
        self.revoke_transport();
        // Kill only this owned process handle, never an arbitrary PID.
        // ChildGuard reaps on Drop on the supervisor thread.
        let _ = self.child.0.kill();
    }

    /// One startup attempt per call; no sleep or restart in this method.
    /// The pipe's server PID must match the held child process.
    pub fn poll_ready(&mut self) -> io::Result<bool> {
        if !matches!(self.phase, Phase::Starting | Phase::Ready) {
            return Err(invalid());
        }
        let result = self.poll_ready_inner();
        if result.is_err() {
            if self.phase == Phase::Ready {
                // Closing the worker is enough to end the service pipe.
                // Preserve the actual child exit code (notably settings
                // revocation); only kill after the cleanup deadline.
                self.phase = Phase::Failed;
                self.revoke_transport();
            } else {
                self.fail();
            }
        }
        result
    }

    fn poll_ready_inner(&mut self) -> io::Result<bool> {
        if self.phase == Phase::Ready {
            let (current, recoverable) = if let Some(worker) = &self.worker {
                (worker.health().current(), worker.recoverable_failure())
            } else if let Some(monitor) = &self.monitor {
                (monitor.current(), monitor.recoverable_failure())
            } else {
                return Err(invalid());
            };
            if !current {
                return Err(io::Error::new(
                    if recoverable {
                        io::ErrorKind::BrokenPipe
                    } else {
                        io::ErrorKind::InvalidData
                    },
                    "service transport retired",
                ));
            }
        }
        if self.child.0.try_wait()?.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "service process exited",
            ));
        }
        if self.phase == Phase::Ready {
            return Ok(true);
        }
        if Instant::now() >= self.deadline {
            return Err(timeout());
        }
        let client = match Client::open(&self.endpoint, self.child.0.id()) {
            Ok(client) => client,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        if Instant::now() >= self.deadline || self.child.0.try_wait()?.is_some() {
            return Err(timeout());
        }
        self.worker = Some(Worker::spawn_monitored(
            self.connection,
            client,
            Client::exchange,
            Client::check_idle,
        )?);
        self.phase = Phase::Ready;
        Ok(true)
    }

    /// Access only while ready. Actual request stamps and privacy remain
    /// the responsibility of the host controller.
    pub fn worker_mut(&mut self) -> io::Result<&mut Worker> {
        if self.phase != Phase::Ready {
            return Err(invalid());
        }
        self.worker.as_mut().ok_or_else(invalid)
    }

    /// Move a pristine request endpoint once, retaining the cancellation
    /// and join owner here. HostQuery can own the endpoint without owning
    /// a process or waiting for cleanup. This is not an authorization.
    pub fn take_worker(&mut self) -> io::Result<Worker> {
        if self.phase != Phase::Ready || self.monitor.is_some() {
            return Err(invalid());
        }
        let worker = self.worker.as_mut().ok_or_else(invalid)?;
        self.monitor = Some(worker.detach_monitor()?);
        self.worker.take().ok_or_else(invalid)
    }

    /// Revoke immediately; do not renew the original shutdown deadline.
    pub fn begin_shutdown(&mut self, limit: Duration) -> io::Result<()> {
        if self.phase == Phase::Stopping {
            return Ok(());
        }
        if !matches!(self.phase, Phase::Starting | Phase::Ready | Phase::Failed) {
            return Err(invalid());
        }
        self.deadline = deadline(limit)?;
        if self.worker.is_some() || self.monitor.is_some() {
            self.revoke_transport();
        } else {
            // No client yet: there is no protocol session to close.
            // Failed startup may already have exited.
            if self.child.0.try_wait()?.is_none() {
                self.child.0.kill()?;
            }
        }
        self.phase = Phase::Stopping;
        Ok(())
    }

    /// Start a new independently authorized connection only after the
    /// previous process and transport have both been reaped. No old frame,
    /// grant, request counter or worker is copied into the replacement.
    /// Caller supplies fresh trusted launch arguments matching the new ID.
    pub fn restart(
        &mut self,
        command: &mut Command,
        endpoint: String,
        connection: u64,
        limit: Duration,
    ) -> io::Result<()> {
        if self.phase != Phase::Exited
            || self.worker.is_some()
            || self.monitor.is_some()
            || connection <= self.connection
            || endpoint == self.endpoint
        {
            return Err(invalid());
        }
        let replacement = Self::start(command, endpoint, connection, limit)?;
        *self = replacement;
        Ok(())
    }

    /// Reap the worker only after it exits; child status is returned once.
    /// A timeout kills the owned child and permanently fails the supervisor.
    pub fn poll_shutdown(&mut self) -> io::Result<Option<ExitStatus>> {
        if self.phase != Phase::Stopping {
            return Err(invalid());
        }
        let result = self.poll_shutdown_inner();
        if result.is_err() {
            self.fail();
        }
        result
    }

    fn poll_shutdown_inner(&mut self) -> io::Result<Option<ExitStatus>> {
        if Instant::now() >= self.deadline {
            return Err(timeout());
        }
        let worker_done = self.worker.as_mut().is_none_or(Worker::reap);
        let monitor_done = self.monitor.as_mut().is_none_or(WorkerMonitor::reap);
        let status = self.child.0.try_wait()?;
        if worker_done && monitor_done && status.is_some() {
            self.worker = None;
            self.monitor = None;
            self.phase = Phase::Exited;
            return Ok(status);
        }
        Ok(None)
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        self.revoke_transport();
        // ChildGuard is the existing bounded-fixture cleanup owner; its
        // kill/wait runs on the supervisor thread, not a TSF callback.
    }
}

/// Explicit exit contract of the trusted disposable service executable.
/// Unknown codes, crashes, clean exit and startup refusal are terminal.
pub const EXIT_SETTINGS_REVOKED: i32 = 2;
pub const EXIT_TRANSPORT_RETIRED: i32 = 3;

fn recoverable_exit(code: Option<i32>) -> bool {
    code == Some(EXIT_TRANSPORT_RETIRED)
}

// A recovery owner has a lifetime budget, not a budget reset by Ready.
// A process that repeatedly reaches Ready and crashes still exhausts it.
const MAX_RESTARTS: u8 = 3;
const LIFECYCLE_LIMIT: Duration = Duration::from_secs(5);

struct RetryBudget {
    last_id: u64,
    attempts: u8,
    not_before: Instant,
}

impl RetryBudget {
    fn new(last_id: u64, now: Instant) -> Self {
        Self {
            last_id,
            attempts: 0,
            not_before: now + Duration::from_millis(100),
        }
    }

    fn next_id(&self) -> Option<u64> {
        if self.attempts >= MAX_RESTARTS {
            return None;
        }
        self.last_id.checked_add(1)
    }

    fn issue(&mut self, now: Instant) -> Option<u64> {
        if now < self.not_before {
            return None;
        }
        let id = self.next_id()?;
        self.last_id = id;
        self.attempts += 1;
        Some(id)
    }

    fn defer(&mut self, now: Instant) {
        self.not_before = now + Duration::from_millis(100u64 << self.attempts);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryState {
    Starting,
    Ready,
    Retiring,
    Backoff,
    Stopped,
}

/// Drive on a dedicated supervisor thread. No background restart loop,
/// document data or automatic permission: every tick needs independent
/// authorization, including the exact next connection identity. A denial
/// is sticky for this owner; a new authorized lifetime needs a new owner.
pub struct Recovery {
    supervisor: Supervisor,
    budget: RetryBudget,
    endpoints: Vec<String>,
    stopped: bool,
    cleanup_failed: bool,
}

impl Recovery {
    pub fn new(supervisor: Supervisor) -> Self {
        let budget = RetryBudget::new(supervisor.connection, Instant::now());
        let endpoints = vec![supervisor.endpoint.clone()];
        Self {
            supervisor,
            budget,
            endpoints,
            stopped: false,
            cleanup_failed: false,
        }
    }

    /// Caller must check live host policy independently before every request.
    pub fn worker_mut(&mut self) -> io::Result<&mut Worker> {
        if self.stopped {
            return Err(invalid());
        }
        self.supervisor.worker_mut()
    }

    /// Transfer the request endpoint once per connection, on the owner
    /// thread. A bounded channel can move it to the host without transferring
    /// this process owner. Fresh host policy is still required.
    pub fn take_worker(&mut self) -> io::Result<Worker> {
        if self.stopped {
            return Err(invalid());
        }
        self.supervisor.take_worker()
    }

    /// Current identity is diagnostic, not authorization.
    pub fn connection(&self) -> u64 {
        self.supervisor.connection
    }

    /// Irreversible stop, with immediate worker invalidation. Poll until
    /// Stopped to collect the process; do not use Drop on a TSF callback.
    pub fn stop(&mut self) -> io::Result<()> {
        self.stopped = true;
        if self.cleanup_failed {
            return Err(invalid());
        }
        if !matches!(self.supervisor.phase, Phase::Exited | Phase::Stopping) {
            let result = self.supervisor.begin_shutdown(LIFECYCLE_LIMIT);
            if result.is_err() {
                self.cleanup_failed = true;
                self.supervisor.fail();
            }
            result?;
        }
        Ok(())
    }

    /// At most one lifecycle transition or launch per call; never sleeps.
    /// The launch factory must use trusted paths and put the supplied ID
    /// into the service's independent lease. It never receives old input.
    pub fn poll(
        &mut self,
        mut authorized: impl FnMut(u64) -> bool,
        mut launch: impl FnMut(u64) -> io::Result<(Command, String)>,
    ) -> io::Result<RecoveryState> {
        if self.cleanup_failed {
            return Err(invalid());
        }
        if !self.stopped {
            let id = if self.supervisor.phase == Phase::Exited {
                self.budget.next_id()
            } else {
                Some(self.supervisor.connection)
            };
            if !id.is_some_and(&mut authorized) {
                self.stop()?;
            }
        }
        match self.supervisor.phase {
            Phase::Starting | Phase::Ready => match self.supervisor.poll_ready() {
                Ok(true) => Ok(RecoveryState::Ready),
                Ok(false) => Ok(RecoveryState::Starting),
                Err(error) => {
                    self.stopped |= !retryable(&error);
                    if let Err(error) = self.supervisor.begin_shutdown(LIFECYCLE_LIMIT) {
                        self.stopped = true;
                        self.cleanup_failed = true;
                        self.supervisor.fail();
                        return Err(error);
                    }
                    Ok(RecoveryState::Retiring)
                }
            },
            Phase::Failed => {
                self.stop()?;
                Ok(RecoveryState::Retiring)
            }
            Phase::Stopping => match self.supervisor.poll_shutdown() {
                Ok(Some(status)) => {
                    // Both the worker failure and authenticated service
                    // exit must permit recovery. A generic pipe break
                    // cannot hide a protocol or startup refusal.
                    self.stopped |= !recoverable_exit(status.code());
                    self.budget.defer(Instant::now());
                    Ok(if self.stopped {
                        RecoveryState::Stopped
                    } else {
                        RecoveryState::Backoff
                    })
                }
                Ok(None) => Ok(RecoveryState::Retiring),
                Err(error) => {
                    self.stopped = true;
                    self.cleanup_failed = true;
                    Err(error)
                }
            },
            Phase::Exited => {
                if self.stopped {
                    return Ok(RecoveryState::Stopped);
                }
                let Some(id) = self.budget.issue(Instant::now()) else {
                    return Ok(RecoveryState::Backoff);
                };
                let (mut command, endpoint) = match launch(id) {
                    Ok(spec) => spec,
                    Err(error) => {
                        self.stopped = true;
                        return Err(error);
                    }
                };
                if self.endpoints.contains(&endpoint) {
                    self.stopped = true;
                    return Err(invalid());
                }
                // The factory could have taken time; recheck before spawn.
                if !authorized(id) {
                    self.stopped = true;
                    return Ok(RecoveryState::Stopped);
                }
                self.endpoints.push(endpoint.clone());
                match self
                    .supervisor
                    .restart(&mut command, endpoint, id, LIFECYCLE_LIMIT)
                {
                    Ok(()) => Ok(RecoveryState::Starting),
                    Err(error) if retryable(&error) => {
                        self.budget.defer(Instant::now());
                        Ok(RecoveryState::Backoff)
                    }
                    Err(error) => {
                        self.stopped = true;
                        Err(error)
                    }
                }
            }
        }
    }
}

/// Host-facing lifecycle status. Ready is diagnostic, never an edit permit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum RuntimeState {
    Starting,
    Ready,
    Retiring,
    Backoff,
    Stopped,
    Failed,
}

struct RuntimeSignal {
    stop: AtomicBool,
    state: AtomicU8,
}

impl RuntimeSignal {
    fn set(&self, state: RuntimeState) {
        self.state.store(state as u8, Ordering::Release);
    }

    fn state(&self) -> RuntimeState {
        match self.state.load(Ordering::Acquire) {
            x if x == RuntimeState::Starting as u8 => RuntimeState::Starting,
            x if x == RuntimeState::Ready as u8 => RuntimeState::Ready,
            x if x == RuntimeState::Retiring as u8 => RuntimeState::Retiring,
            x if x == RuntimeState::Backoff as u8 => RuntimeState::Backoff,
            x if x == RuntimeState::Stopped as u8 => RuntimeState::Stopped,
            _ => RuntimeState::Failed,
        }
    }

    fn allowed(&self) -> bool {
        !self.stop.load(Ordering::Acquire)
    }
}

/// Revocation-only snapshot for one handed-out connection. It can stop
/// the entire runtime lifetime but cannot move a Worker or grant authority.
/// The original RuntimeHandle must still be retained and reaped.
#[derive(Clone)]
pub struct RuntimeStop {
    signal: Arc<RuntimeSignal>,
    connection: u64,
    health: Health,
}

impl RuntimeStop {
    pub fn connection(&self) -> u64 {
        self.connection
    }

    pub fn current(&self) -> bool {
        self.signal.allowed() && self.health.current()
    }

    pub(crate) fn current_for(&self, connection: u64, health: &Health) -> bool {
        self.connection == connection && self.health.same_worker(health) && self.current()
    }

    pub fn stop(&self) {
        self.signal.stop.store(true, Ordering::Release);
        self.health.retire();
    }
}

/// Apartment-facing mailbox. It holds no process, COM or input data.
/// Creation belongs to setup, not a key/edit callback. Poll, stop and
/// Drop never wait for service I/O, process exit or a running thread.
pub struct RuntimeHandle {
    signal: Arc<RuntimeSignal>,
    ready: Receiver<Worker>,
    thread: Option<JoinHandle<()>>,
    current: Option<Health>,
    last_id: u64,
}

impl RuntimeHandle {
    /// Both callbacks execute only on the supervisor thread. Authorization
    /// must be independent, current and thread-safe to obtain. The launch
    /// factory receives only the fresh identity, never old input or grants.
    pub fn spawn(
        first: u64,
        authorized: impl FnMut(u64) -> bool + Send + 'static,
        launch: impl FnMut(u64) -> io::Result<(Command, String)> + Send + 'static,
    ) -> io::Result<Self> {
        if first == 0 {
            return Err(invalid());
        }
        let signal = Arc::new(RuntimeSignal {
            stop: AtomicBool::new(false),
            state: AtomicU8::new(RuntimeState::Starting as u8),
        });
        let (tx, ready) = mpsc::sync_channel(1);
        let shared = signal.clone();
        let thread = thread::Builder::new()
            .name("moxu-supervisor".into())
            .spawn(move || {
                let result = drive_runtime(first, &shared, tx, authorized, launch);
                shared.stop.store(true, Ordering::Release);
                shared.set(if result.is_ok() {
                    RuntimeState::Stopped
                } else {
                    RuntimeState::Failed
                });
            })?;
        Ok(Self {
            signal,
            ready,
            thread: Some(thread),
            current: None,
            last_id: 0,
        })
    }

    pub fn state(&self) -> RuntimeState {
        let state = self.signal.state();
        if !matches!(state, RuntimeState::Stopped | RuntimeState::Failed)
            && self.thread.as_ref().is_some_and(|t| t.is_finished())
        {
            RuntimeState::Failed
        } else {
            state
        }
    }

    /// Move one fresh endpoint to its apartment owner. The caller must
    /// still bind current local settings, focus and eligibility separately.
    pub fn try_take_worker(&mut self) -> io::Result<Option<Worker>> {
        if !self.signal.allowed() {
            return Err(invalid());
        }
        let worker = match self.ready.try_recv() {
            Ok(worker) => worker,
            Err(TryRecvError::Empty) => return Ok(None),
            Err(TryRecvError::Disconnected) => return Err(invalid()),
        };
        let health = worker.health();
        if !health.current() {
            return Ok(None);
        }
        if worker.connection() <= self.last_id
            || self.current.as_ref().is_some_and(Health::current)
            || !self.signal.allowed()
        {
            self.stop();
            return Err(invalid());
        }
        self.last_id = worker.connection();
        self.current = Some(health);
        Ok(Some(worker))
    }

    /// Issue a revocation-only snapshot of the exact current handoff.
    /// A later handoff cannot revive this snapshot.
    pub fn stop_handle(&self) -> Option<RuntimeStop> {
        let health = self.current.as_ref()?;
        if !health.current() || !self.signal.allowed() {
            return None;
        }
        Some(RuntimeStop {
            signal: self.signal.clone(),
            connection: self.last_id,
            health: health.clone(),
        })
    }

    /// Sticky stop. Immediately retire the endpoint already handed out;
    /// the supervisor also observes the flag before launch/publication.
    pub fn stop(&self) {
        self.signal.stop.store(true, Ordering::Release);
        if let Some(health) = &self.current {
            health.retire();
        }
        if let Some(thread) = &self.thread {
            thread.thread().unpark();
        }
    }

    /// A finished supervisor can be joined without waiting for live work.
    /// Failed is not evidence of successful transport/process cleanup.
    pub fn reap(&mut self) -> bool {
        if self.thread.as_ref().is_some_and(|t| !t.is_finished()) {
            return false;
        }
        if let Some(thread) = self.thread.take() {
            if thread.join().is_err() {
                self.signal.set(RuntimeState::Failed);
            }
        }
        true
    }
}

impl Drop for RuntimeHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

fn drive_runtime(
    first: u64,
    signal: &RuntimeSignal,
    tx: SyncSender<Worker>,
    mut authorized: impl FnMut(u64) -> bool,
    mut launch: impl FnMut(u64) -> io::Result<(Command, String)>,
) -> io::Result<()> {
    if !signal.allowed() || !authorized(first) {
        return Ok(());
    }
    let (mut command, endpoint) = launch(first)?;
    if !signal.allowed() || !authorized(first) || !signal.allowed() {
        return Ok(());
    }
    let supervisor = Supervisor::start(&mut command, endpoint, first, LIFECYCLE_LIMIT)?;
    let mut recovery = Recovery::new(supervisor);
    let mut published = 0;
    let mut failed = false;
    loop {
        let state = recovery.poll(
            |id| signal.allowed() && authorized(id) && signal.allowed(),
            &mut launch,
        )?;
        match state {
            RecoveryState::Starting => signal.set(RuntimeState::Starting),
            RecoveryState::Ready => {
                if signal.allowed() && recovery.connection() != published {
                    let worker = recovery.take_worker()?;
                    if !signal.allowed() {
                        drop(worker);
                        recovery.stop()?;
                    } else if tx.try_send(worker).is_err() {
                        // Never block or queue another endpoint behind an
                        // unclaimed one. Retire this whole lifecycle.
                        failed = true;
                        signal.stop.store(true, Ordering::Release);
                        recovery.stop()?;
                    } else {
                        published = recovery.connection();
                    }
                }
                if signal.allowed() {
                    signal.set(RuntimeState::Ready);
                } else {
                    recovery.stop()?;
                    signal.set(RuntimeState::Retiring);
                }
            }
            RecoveryState::Retiring => signal.set(RuntimeState::Retiring),
            RecoveryState::Backoff => signal.set(RuntimeState::Backoff),
            RecoveryState::Stopped => {
                return if failed { Err(invalid()) } else { Ok(()) };
            }
        }
        thread::park_timeout(Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn denied_runtime_never_launches_and_stop_is_sticky() {
        let mut runtime = RuntimeHandle::spawn(1, |_| false, |_| panic!("denied launch")).unwrap();
        let end = Instant::now() + Duration::from_secs(2);
        while !runtime.reap() {
            assert!(Instant::now() < end);
            thread::yield_now();
        }
        assert_eq!(runtime.state(), RuntimeState::Stopped);
        assert!(runtime.stop_handle().is_none());
        runtime.stop();
        assert!(runtime.try_take_worker().is_err());
    }

    #[test]
    fn retry_budget_is_bounded_and_ids_are_never_reissued() {
        let now = Instant::now();
        let mut budget = RetryBudget::new(10, now);
        assert_eq!(budget.issue(now), None);
        let first = now + Duration::from_millis(100);
        assert_eq!(budget.issue(first), Some(11));
        budget.defer(first);
        assert_eq!(budget.issue(first + Duration::from_millis(199)), None);
        let second = first + Duration::from_millis(200);
        assert_eq!(budget.issue(second), Some(12));
        budget.defer(second);
        assert_eq!(budget.issue(second + Duration::from_millis(399)), None);
        let third = second + Duration::from_millis(400);
        assert_eq!(budget.issue(third), Some(13));
        budget.defer(third);
        assert_eq!(budget.next_id(), None);
        assert_eq!(budget.issue(third + Duration::from_secs(60)), None);
        assert_eq!(RetryBudget::new(u64::MAX, now).next_id(), None);
    }

    #[test]
    fn only_explicit_transport_exit_allows_recovery() {
        for code in [
            None,
            Some(0),
            Some(1),
            Some(EXIT_SETTINGS_REVOKED),
            Some(-1),
            Some(4),
        ] {
            assert!(!recoverable_exit(code));
        }
        assert!(recoverable_exit(Some(EXIT_TRANSPORT_RETIRED)));
    }

    #[test]
    fn authorization_and_protocol_failures_are_not_retryable() {
        for kind in [
            io::ErrorKind::PermissionDenied,
            io::ErrorKind::InvalidData,
            io::ErrorKind::InvalidInput,
            io::ErrorKind::NotFound,
        ] {
            assert!(!retryable(&io::Error::from(kind)));
        }
        assert!(retryable(&io::Error::from(io::ErrorKind::BrokenPipe)));
        assert!(retryable(&io::Error::from(io::ErrorKind::TimedOut)));
    }
}
