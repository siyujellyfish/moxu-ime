//! Service-thread NMT facade. No implicit dictionary fallback, network
//! fallback, client-controlled path/SID, or work in a TSF key callback.
//! This is an integration boundary, not a production service or installer.
use crate::{
    nmt_process::{MemorySample, ProcessError},
    nmt_supervisor::{State, Supervisor},
};
use moxu_core::{
    nmt::{Context, Error, Lease, Response},
    translation::Direction,
};
use moxu_resources::nmt::{RuntimePin, VerifiedNmt};
use std::{io, path::PathBuf, time::Instant};

/// Trusted installation-owned inputs, never populated from a client frame.
/// Profile provisioning, ACLs, release pin approval and host policy are
/// independent prerequisites. The caller owns profile cleanup after reap.
pub struct Installation {
    pub runtime: PathBuf,
    pub models: PathBuf,
    pub executable: RuntimePin,
    pub library: RuntimePin,
    pub appcontainer_sid: String,
}

pub struct NmtService {
    installation: Installation,
    owner: Supervisor,
}

fn authorize(
    host: Context,
    direction: Direction,
    text: &str,
    now: Instant,
    deadline: Instant,
) -> Result<(), Error> {
    // Reuse the exact protocol policy and bounded text checks, before any
    // resource I/O. The real owner, not this disposable lease, assigns IDs.
    let mut gate = Lease::new(direction, host)?;
    gate.begin(host, direction, 1, text, now, deadline)?;
    Ok(())
}

fn recheck(
    initial: Context,
    current: Context,
    deadline: Instant,
    now: Instant,
) -> Result<(), Error> {
    if initial != current {
        return Err(Error::Stale);
    }
    if now >= deadline {
        return Err(Error::Expired);
    }
    Ok(())
}

impl NmtService {
    pub fn new(installation: Installation) -> Self {
        Self {
            installation,
            owner: Supervisor::default(),
        }
    }

    pub fn state(&self) -> State {
        self.owner.state()
    }

    /// An explicit translation request on the service thread. The snapshot
    /// provider reads authoritative live state, not the request payload.
    /// The original absolute deadline includes hashing and cold launch.
    /// A retired owner must be reaped by the service loop before retry;
    /// this call never queues, retries, or replays a request.
    pub fn request(
        &mut self,
        snapshot: impl FnMut() -> Context,
        direction: Direction,
        text: &str,
        deadline: Instant,
    ) -> Result<u64, ProcessError> {
        self.request_inner(None, snapshot, direction, text, deadline)
    }

    // The authenticated route binds its decoded request to the original
    // trusted snapshot, including across the first service-side read.
    pub(crate) fn request_bound(
        &mut self,
        expected: Context,
        snapshot: impl FnMut() -> Context,
        direction: Direction,
        text: &str,
        deadline: Instant,
    ) -> Result<u64, ProcessError> {
        self.request_inner(Some(expected), snapshot, direction, text, deadline)
    }

    fn request_inner(
        &mut self,
        expected: Option<Context>,
        mut snapshot: impl FnMut() -> Context,
        direction: Direction,
        text: &str,
        deadline: Instant,
    ) -> Result<u64, ProcessError> {
        let host = snapshot();
        let now = Instant::now();
        self.owner.tick(host, now)?;
        if let Some(expected) = expected {
            if let Err(error) = recheck(expected, host, deadline, now) {
                self.owner.cancel()?;
                return Err(error.into());
            }
        }
        authorize(host, direction, text, now, deadline)?;
        if self.owner.state() != State::Empty {
            // Warm requests also need a fresh snapshot at the send boundary.
            // Never dispatch text on the first snapshot after intervening work.
            let current = snapshot();
            let now = Instant::now();
            if let Err(error) = recheck(host, current, deadline, now) {
                self.owner.cancel()?;
                return Err(error.into());
            }
            return self.owner.submit(current, direction, text, now, deadline);
        }

        let verified = VerifiedNmt::load(
            &self.installation.runtime,
            &self.installation.models,
            direction,
            self.installation.executable,
            self.installation.library,
        )?;
        // Hashing is synchronous on this service thread. The host may have
        // revoked consent/focus while it ran; never spawn on a stale result.
        recheck(host, snapshot(), deadline, Instant::now())?;
        self.owner.start_verified_appcontainer(
            verified,
            host,
            &self.installation.appcontainer_sid,
        )?;

        // Creation may also consume time or race a host policy change.
        let current = snapshot();
        let now = Instant::now();
        if let Err(error) = recheck(host, current, deadline, now) {
            self.owner.cancel()?;
            return Err(error.into());
        }
        match self.owner.submit(current, direction, text, now, deadline) {
            Ok(id) => Ok(id),
            Err(error) => {
                self.owner.cancel()?;
                Err(error)
            }
        }
    }

    /// Recheck host state even without a pending request, and use the live
    /// monotonic clock. Publication still needs the final TSF host check.
    pub fn poll(
        &mut self,
        snapshot: impl FnOnce() -> Context,
    ) -> Result<Option<Response>, ProcessError> {
        self.owner.take_ready(snapshot(), Instant::now())
    }

    pub fn cancel(&mut self) -> io::Result<()> {
        self.owner.cancel()
    }

    /// On a poisoned owner or cleanup error do not construct a replacement;
    /// the service must fail closed and shut down its owning process.
    pub fn try_reap(&mut self) -> io::Result<bool> {
        self.owner.try_reap()
    }

    pub fn memory_sample(&self) -> io::Result<Option<MemorySample>> {
        self.owner.memory_sample()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use moxu_core::nmt::{Sensitivity, MAX_INPUT_BYTES, MAX_REQUEST_TIME};

    fn host() -> Context {
        Context {
            session: 1,
            revision: 2,
            generation: 3,
            enabled: true,
            focused: true,
            sensitivity: Sensitivity::Normal,
        }
    }

    fn service() -> NmtService {
        // Relative paths are deliberately rejected by VerifiedNmt. If a
        // request reaches resource loading, it gets a Transport error.
        let pin = RuntimePin {
            bytes: 1,
            hash: [0; 32],
        };
        NmtService::new(Installation {
            runtime: PathBuf::from("invalid-runtime"),
            models: PathBuf::from("invalid-models"),
            executable: pin,
            library: pin,
            appcontainer_sid: String::new(),
        })
    }

    #[test]
    fn denied_invalid_and_expired_requests_precede_resource_io() {
        let mut service = service();
        let direction = Direction::ZhEn;
        for denied in [
            Context {
                enabled: false,
                ..host()
            },
            Context {
                focused: false,
                ..host()
            },
            Context {
                sensitivity: Sensitivity::Unknown,
                ..host()
            },
            Context {
                sensitivity: Sensitivity::Sensitive,
                ..host()
            },
        ] {
            assert!(matches!(
                service.request(
                    || denied,
                    direction,
                    "synthetic",
                    Instant::now() + MAX_REQUEST_TIME
                ),
                Err(ProcessError::Protocol(Error::Denied))
            ));
        }
        for text in ["", "invalid\ntext", &"a".repeat(MAX_INPUT_BYTES + 1)] {
            assert!(matches!(
                service.request(
                    host,
                    direction,
                    text,
                    Instant::now() + MAX_REQUEST_TIME
                ),
                Err(ProcessError::Protocol(Error::Invalid))
            ));
        }
        assert!(matches!(
            service.request(host, direction, "synthetic", Instant::now()),
            Err(ProcessError::Protocol(Error::Expired))
        ));
        assert_eq!(service.state(), State::Empty);
        assert!(service.poll(host).unwrap().is_none());
    }

    #[test]
    fn failed_verification_never_starts_or_falls_back() {
        let mut service = service();
        assert!(matches!(
            service.request(
                host,
                Direction::ZhEn,
                "synthetic",
                Instant::now() + MAX_REQUEST_TIME
            ),
            Err(ProcessError::Transport(_))
        ));
        assert_eq!(service.state(), State::Empty);
        assert!(service.try_reap().unwrap());
    }

    #[test]
    fn recheck_rejects_revocation_and_original_deadline() {
        let now = Instant::now();
        let deadline = now + MAX_REQUEST_TIME;
        assert_eq!(recheck(host(), host(), deadline, now), Ok(()));
        for changed in [
            Context {
                revision: 4,
                ..host()
            },
            Context {
                generation: 4,
                ..host()
            },
            Context {
                sensitivity: Sensitivity::Sensitive,
                ..host()
            },
        ] {
            assert_eq!(recheck(host(), changed, deadline, now), Err(Error::Stale));
        }
        assert_eq!(
            recheck(host(), host(), deadline, deadline),
            Err(Error::Expired)
        );
    }
}
