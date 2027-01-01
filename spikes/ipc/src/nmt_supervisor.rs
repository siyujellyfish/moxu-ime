//! Service-thread owner for a single NMT worker. No implicit launch,
//! replacement, retry or replay. The service must own exactly one Supervisor.
//! Not connected to the TSF callbacks or production activation yet.
use crate::nmt_process::{MemorySample, Process, ProcessError};
use moxu_core::{
    nmt::{Context, Error, Lease, Response},
    translation::Direction,
};
use moxu_resources::nmt::VerifiedNmt;
use std::{
    io,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
    time::Instant,
};

// Unique process-local worker generations, even across owner recreation.
// Never wrap or reuse an identity after a failed launch.
static GENERATION: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Empty,
    Active,
    Ready,
    Retiring,
    Poisoned,
}

struct Active {
    process: Process,
    host: Context,
    wire: Context,
    last_id: u64,
    direction: Direction,
    deadline: Option<Instant>,
    ready: Option<Response>,
}

#[derive(Default)]
pub struct Supervisor {
    active: Option<Active>,
    poisoned: bool,
}

impl Supervisor {
    pub fn state(&self) -> State {
        if self.poisoned {
            return State::Poisoned;
        }
        match &self.active {
            None => State::Empty,
            Some(active) if active.process.is_retired() => State::Retiring,
            Some(active) if active.ready.is_some() => State::Ready,
            Some(_) => State::Active,
        }
    }

    fn start(
        &mut self,
        direction: Direction,
        host: Context,
        spawn: impl FnOnce(Context) -> Result<Process, ProcessError>,
    ) -> Result<(), ProcessError> {
        // A failed OS launch can leave uncertain cleanup. Never retry
        // from this owner in that case; require service-process shutdown.
        if self.poisoned {
            return Err(Error::Retired.into());
        }
        // Even a retired slot is occupied until explicit successful reap.
        if self.active.is_some() {
            return Err(Error::Busy.into());
        }
        // Validate trusted host state before process creation.
        Lease::new(direction, host)?;
        let previous = GENERATION
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .map_err(|_| Error::Retired)?;
        let wire = Context {
            generation: previous + 1,
            ..host
        };
        let process = match spawn(wire) {
            Ok(process) => process,
            Err(error) => {
                self.poisoned = true;
                return Err(error);
            }
        };
        self.active = Some(Active {
            process,
            host,
            wire,
            last_id: 0,
            direction,
            deadline: None,
            ready: None,
        });
        Ok(())
    }

    /// No user paths or arguments. Verification happens on the service
    /// thread before this call; the child owns those locks through reap.
    pub fn start_verified(
        &mut self,
        verified: VerifiedNmt,
        host: Context,
    ) -> Result<(), ProcessError> {
        let direction = verified.direction();
        self.start(direction, host, |wire| {
            Process::spawn_verified(verified, wire)
        })
    }

    /// Explicit isolated native research launch. Never downgrade on error.
    #[doc(hidden)]
    pub fn start_verified_appcontainer(
        &mut self,
        verified: VerifiedNmt,
        host: Context,
        sid: &str,
    ) -> Result<(), ProcessError> {
        let direction = verified.direction();
        self.start(direction, host, |wire| {
            Process::spawn_verified_appcontainer(verified, wire, sid)
        })
    }

    #[doc(hidden)]
    pub fn start_fixture(
        &mut self,
        executable: &Path,
        mode: &str,
        direction: Direction,
        host: Context,
    ) -> Result<(), ProcessError> {
        self.start(direction, host, |wire| {
            Process::spawn_fixture(executable, &[mode], direction, wire)
        })
    }

    /// Fresh trusted host snapshot, even when no request is pending. A host
    /// generation change is not masked by the independent wire generation.
    /// Retain a result privately until the publication boundary.
    pub fn tick(&mut self, host: Context, now: Instant) -> Result<(), ProcessError> {
        if self.poisoned {
            return Err(Error::Retired.into());
        }
        let Some(active) = self.active.as_mut() else {
            return Ok(());
        };
        if host != active.host {
            active.ready = None;
            active.process.retire()?;
            return Err(Error::Stale.into());
        }
        // The original deadline also bounds delayed publication, not just
        // receipt. Do not retain a completed result beyond that authority.
        if active.deadline.is_some_and(|deadline| now >= deadline) {
            active.ready = None;
            active.process.retire()?;
            return Err(Error::Expired.into());
        }
        match active.process.poll(active.wire, now) {
            Ok(response) => {
                if active.process.is_retired() {
                    active.ready = None;
                    return Err(Error::Retired.into());
                }
                if let Some(response) = response {
                    if active.ready.is_some() {
                        active.ready = None;
                        active.process.retire()?;
                        return Err(Error::Stale.into());
                    }
                    active.ready = Some(response);
                }
                Ok(())
            }
            Err(error) => {
                active.ready = None;
                Err(error)
            }
        }
    }

    /// One explicit request, no queue or replay. The owner assigns request
    /// IDs; callers cannot reuse IDs or spoof wire generations.
    pub fn submit(
        &mut self,
        host: Context,
        direction: Direction,
        text: &str,
        now: Instant,
        deadline: Instant,
    ) -> Result<u64, ProcessError> {
        self.tick(host, now)?;
        let active = self.active.as_mut().ok_or(Error::Retired)?;
        if direction != active.direction {
            active.ready = None;
            active.process.retire()?;
            return Err(Error::Stale.into());
        }
        if active.ready.is_some() {
            return Err(Error::Busy.into());
        }
        let id = active.last_id.checked_add(1).ok_or(Error::Retired)?;
        active
            .process
            .submit(active.wire, direction, id, text, now, deadline)?;
        active.last_id = id;
        active.deadline = Some(deadline);
        Ok(id)
    }

    /// Call at the service publication boundary, with fresh authoritative
    /// host state. Transfer once only; no replay. Downstream TSF publication
    /// must also revalidate its own focus and composition revision.
    pub fn take_ready(
        &mut self,
        host: Context,
        now: Instant,
    ) -> Result<Option<Response>, ProcessError> {
        self.tick(host, now)?;
        Ok(self.active.as_mut().and_then(|active| {
            let result = active.ready.take();
            if result.is_some() {
                active.deadline = None;
            }
            result
        }))
    }

    pub fn cancel(&mut self) -> io::Result<()> {
        if let Some(active) = self.active.as_mut() {
            active.ready = None;
            active.process.retire()?;
        }
        Ok(())
    }

    /// Retain occupied slot on cleanup error and permanently poison this
    /// owner. Only a clean, completed process+pipe reap permits replacement.
    pub fn try_reap(&mut self) -> io::Result<bool> {
        if self.poisoned {
            return Err(io::Error::other("NMT owner poisoned by launch or cleanup"));
        }
        if let Some(active) = self.active.as_mut() {
            match active.process.try_reap() {
                Ok(true) => {}
                Ok(false) => return Ok(false),
                Err(error) => {
                    self.poisoned = true;
                    return Err(error);
                }
            }
        }
        self.active = None;
        Ok(true)
    }

    pub fn memory_sample(&self) -> io::Result<Option<MemorySample>> {
        self.active
            .as_ref()
            .map(|active| active.process.memory_sample())
            .transpose()
    }
}
