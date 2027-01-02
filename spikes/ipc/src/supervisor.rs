//! Worker-supervisor-only lifecycle for the isolated service process.
//! Process spawn, pipe open and Drop may block: never own or call this
//! object in a TSF callback. The existing Worker owns cancellable I/O.
//! Trusted caller supplies the exact executable, arguments and local
//! fixture endpoint. This is not a production authorization mechanism.
use crate::{client::Client, server::ChildGuard, worker::Worker};
use std::{
    io,
    process::{Command, ExitStatus},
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
            endpoint,
            connection,
            deadline,
            phase: Phase::Starting,
        })
    }

    fn fail(&mut self) {
        self.phase = Phase::Failed;
        if let Some(worker) = &mut self.worker {
            worker.invalidate();
        }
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
            self.fail();
        }
        result
    }

    fn poll_ready_inner(&mut self) -> io::Result<bool> {
        if self.child.0.try_wait()?.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "service process exited",
            ));
        }
        if self.phase == Phase::Ready {
            if self
                .worker
                .as_ref()
                .is_some_and(|worker| worker.health().current())
            {
                return Ok(true);
            }
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "service transport retired",
            ));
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

    /// Revoke immediately; do not renew the original shutdown deadline.
    pub fn begin_shutdown(&mut self, limit: Duration) -> io::Result<()> {
        if self.phase == Phase::Stopping {
            return Ok(());
        }
        if !matches!(
            self.phase,
            Phase::Starting | Phase::Ready | Phase::Failed
        ) {
            return Err(invalid());
        }
        self.deadline = deadline(limit)?;
        if let Some(worker) = &mut self.worker {
            worker.invalidate();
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
        let status = self.child.0.try_wait()?;
        if worker_done && status.is_some() {
            self.worker = None;
            self.phase = Phase::Exited;
            return Ok(status);
        }
        Ok(None)
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        if let Some(worker) = &mut self.worker {
            worker.invalidate();
        }
        // ChildGuard is the existing bounded-fixture cleanup owner; its
        // kill/wait runs on the supervisor thread, not a TSF callback.
    }
}
