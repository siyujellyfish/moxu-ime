//! Worker-owned verified bundle and optional learning database.
//! No TSF callbacks, user text logging, network, or implicit opt-in.
//! The authenticated connection owner supplies independent lease snapshots.
use crate::{
    ranking::{CommitOutcome, CommitPolicy},
    Context, Learning, MAX_DAY,
};
use moxu_core::{
    input::{Eligibility, InputMode},
    language::{Context as LanguageContext, ContextModel},
    phonetic::ZhuyinLayout,
};
use moxu_ipc_spike::{
    query::{
        settings_binding::Binding,
        snapshot_service::{Begin, Choice, Session},
    },
    selection::Outcome,
    server::{AnyResult, Pipe, NORMAL},
    Frame,
};
use moxu_resources::{
    unihan_catalog::{ShardWorker, WorkerBundle, WorkerRefinement},
    Registry,
};
use std::{collections::BTreeSet, io, num::NonZeroU32, path::Path, time::Instant};

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "service policy or state invalid",
    )
}

/// Distinguish a revoked settings binding from malformed wire data or
/// a transport failure. Never include file contents or input in the error.
#[derive(Debug)]
pub struct SettingsRevoked;

impl std::fmt::Display for SettingsRevoked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("settings binding revoked")
    }
}

impl std::error::Error for SettingsRevoked {}

/// Only the authenticated pipe read/write boundary may produce this
/// marker. Preserve the I/O kind for existing transport callers.
#[derive(Debug)]
pub struct AuthenticatedTransportEnded;

impl std::fmt::Display for AuthenticatedTransportEnded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("authenticated transport retired")
    }
}

impl std::error::Error for AuthenticatedTransportEnded {}

fn transport_end(error: io::Error) -> io::Error {
    match error.kind() {
        io::ErrorKind::BrokenPipe
        | io::ErrorKind::ConnectionAborted
        | io::ErrorKind::ConnectionReset
        | io::ErrorKind::TimedOut
        | io::ErrorKind::UnexpectedEof => io::Error::new(error.kind(), AuthenticatedTransportEnded),
        _ => error,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lease {
    pub session: u64,
    pub settings_revision: u64,
    pub eligibility: Eligibility,
    pub mode: InputMode,
    pub learning: bool,
}

impl Lease {
    /// Settings preference is necessary but never sufficient for learning.
    /// The owner supplies independent eligibility, session and permission.
    /// This binds the configured default mode, not an arbitrary wire mode.
    pub fn from_settings(
        binding: &Binding,
        session: u64,
        eligibility: Eligibility,
        learning_authorized: bool,
    ) -> io::Result<Self> {
        let settings = binding.preferences()?;
        let lease = Self {
            session,
            settings_revision: settings.revision,
            eligibility,
            mode: settings.default_mode,
            learning: settings.learning_requested && learning_authorized,
        };
        if !lease.allowed() {
            return Err(invalid());
        }
        Ok(lease)
    }

    fn allowed(self) -> bool {
        self.session != 0
            && self.settings_revision != 0
            && self.eligibility == Eligibility::Allowed
            && self.mode != InputMode::English
    }
}

/// Long-lived, single-owner worker. The caller must independently approve
/// every digest, own trusted local paths and the exclusive registry handle.
/// Opening with no learning path never creates or reads a database.
pub struct Runtime {
    worker: ShardWorker,
    learning: Option<Learning>,
    high_water_day: u32,
    last_session: u64,
}

impl Runtime {
    pub fn open(
        bundle: WorkerBundle<'_>,
        registry: Registry,
        learning_path: Option<&Path>,
    ) -> io::Result<Self> {
        let worker = ShardWorker::open_bundle(bundle, registry)?;
        let learning = learning_path
            .map(Learning::open)
            .transpose()
            .map_err(|_| io::Error::other("learning startup failed"))?;
        Ok(Self {
            worker,
            learning,
            high_water_day: 0,
            last_session: 0,
        })
    }

    pub fn generation(&self) -> NonZeroU32 {
        self.worker.generation()
    }

    /// Borrow exclusively for the lifetime of one authenticated lease.
    /// Dropping the connection discards all pending input and reservations.
    pub fn connect(&mut self, lease: Lease, layout: &ZhuyinLayout) -> io::Result<Connection<'_>> {
        if !lease.allowed()
            || lease.session <= self.last_session
            || (lease.learning && self.learning.is_none())
        {
            return Err(invalid());
        }
        let session = Session::new(lease.session, self.generation())?;
        self.last_session = lease.session;
        Ok(Connection {
            runtime: self,
            lease,
            layout: layout.clone(),
            session,
            initial: None,
            binding: None,
            closed: false,
        })
    }

    /// Bind the entire connection to a specific Store snapshot. The
    /// independently authorized lease still has to match each dispatch.
    pub fn connect_bound(
        &mut self,
        lease: Lease,
        binding: &Binding,
        layout: &ZhuyinLayout,
    ) -> io::Result<Connection<'_>> {
        if Lease::from_settings(binding, lease.session, lease.eligibility, lease.learning)? != lease
        {
            return Err(invalid());
        }
        let mut connection = self.connect(lease, layout)?;
        connection.binding = Some(binding.clone());
        Ok(connection)
    }

    /// Serve one independently authorized connection using the existing
    /// local-only transport. The owner must create the pipe with its own
    /// current-user SID and hold a trusted handle to the expected peer.
    /// The policy callback is external to the wire protocol: never derive
    /// eligibility, learning opt-in, or time from client frame contents.
    /// On timeout, disconnect, revocation or any error, drop the pipe and
    /// session. A new connection requires a fresh, increasing session ID.
    /// A worker supervisor owns startup, shutdown and reconnection.
    pub fn serve_pipe(
        &mut self,
        pipe: Pipe,
        expected_pid: u32,
        lease: Lease,
        layout: &ZhuyinLayout,
        policy: impl FnMut() -> io::Result<(Lease, u32)>,
    ) -> AnyResult<()> {
        self.connect(lease, layout)?
            .serve_pipe(pipe, expected_pid, policy)
    }

    /// The same transport path with mandatory local settings binding.
    /// The binding is owned by the connection and checked at every policy
    /// boundary. The caller must still independently authorize the peer.
    pub fn serve_pipe_bound(
        &mut self,
        pipe: Pipe,
        expected_pid: u32,
        lease: Lease,
        binding: &Binding,
        layout: &ZhuyinLayout,
        policy: impl FnMut() -> io::Result<(Lease, u32)>,
    ) -> AnyResult<()> {
        self.connect_bound(lease, binding, layout)?
            .serve_pipe(pipe, expected_pid, policy)
    }
}

pub struct Connection<'a> {
    runtime: &'a mut Runtime,
    lease: Lease,
    layout: ZhuyinLayout,
    session: Session,
    initial: Option<CommitPolicy>,
    binding: Option<Binding>,
    closed: bool,
}

impl Connection<'_> {
    fn check_policy(&self, current: Lease, day: u32) -> io::Result<()> {
        if self.closed || current != self.lease || !current.allowed() || day > MAX_DAY {
            return Err(invalid());
        }
        if let Some(binding) = &self.binding {
            let bound = Lease::from_settings(
                binding,
                current.session,
                current.eligibility,
                current.learning,
            )
            .map_err(|_| io::Error::new(io::ErrorKind::PermissionDenied, SettingsRevoked))?;
            if bound != current {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    SettingsRevoked,
                ));
            }
        }
        Ok(())
    }

    fn serve_pipe(
        mut self,
        mut pipe: Pipe,
        expected_pid: u32,
        mut policy: impl FnMut() -> io::Result<(Lease, u32)>,
    ) -> AnyResult<()> {
        if expected_pid == 0 {
            return Err(invalid().into());
        }
        let (current, day) = policy()?;
        self.check_policy(current, day)?;
        pipe.reset_deadline(NORMAL);
        pipe.connect()?;
        pipe.verify_client(expected_pid)?;
        loop {
            let (current, day) = policy()?;
            self.check_policy(current, day)?;
            pipe.reset_deadline(NORMAL);
            if let Some(deadline) = self.pending_deadline() {
                pipe.cap_deadline(deadline);
            }
            let frame = match Frame::read_from(&mut pipe) {
                Ok(frame) => frame,
                Err(error) => {
                    let (current, day) = policy()?;
                    self.check_policy(current, day)?;
                    return Err(transport_end(error).into());
                }
            };
            let (current, day) = policy()?;
            let response = self.dispatch(&frame, current, day)?;
            // Recheck the exact binding before publication; a consumed
            // confirmation is never replayed or undone on revocation.
            let (current, day) = policy()?;
            self.check_policy(current, day)?;
            if let Some(deadline) = self.pending_deadline() {
                pipe.cap_deadline(deadline);
            }
            if let Err(error) = response.write_to(&mut pipe) {
                let (current, day) = policy()?;
                self.check_policy(current, day)?;
                return Err(transport_end(error).into());
            }
        }
    }

    pub fn pending_deadline(&self) -> Option<Instant> {
        self.session.pending_deadline()
    }

    pub fn revoke(&mut self) {
        self.session.revoke();
        self.initial = None;
        self.binding = None;
        self.closed = true;
    }

    /// Call only on the worker after obtaining a current trusted policy.
    /// No authorization comes from the frame. A changed lease permanently
    /// revokes this connection; no retries of a confirmation on error.
    pub fn dispatch(&mut self, frame: &Frame, current: Lease, day: u32) -> io::Result<Frame> {
        let result = self.dispatch_inner(frame, current, day);
        if result.is_err() {
            self.revoke();
        }
        result
    }

    fn dispatch_inner(&mut self, frame: &Frame, current: Lease, day: u32) -> io::Result<Frame> {
        self.check_policy(current, day)?;
        let day = day.max(self.runtime.high_water_day);
        self.runtime.high_water_day = day;
        if frame.payload.starts_with(b"C2") {
            let choice = Choice::decode(frame)?;
            let (response, event) = self.session.control(frame, current.eligibility)?;
            if event.is_some() {
                return Err(invalid());
            }
            self.initial = Some(CommitPolicy {
                stamp: choice.scope.stamp,
                enabled: current.learning,
                eligibility: current.eligibility,
                day,
            });
            return Ok(response);
        }
        if frame.payload.starts_with(b"A1") {
            let (response, event) = self.session.control(frame, current.eligibility)?;
            let event = event.ok_or_else(invalid)?;
            let initial = self.initial.take().ok_or_else(invalid)?;
            let policy = CommitPolicy {
                stamp: event.reservation.stamp(),
                enabled: current.learning,
                eligibility: current.eligibility,
                day,
            };
            if current.learning {
                let db = self.runtime.learning.as_mut().ok_or_else(invalid)?;
                let outcome = match event.outcome {
                    Outcome::Applied => CommitOutcome::Applied,
                    Outcome::NotApplied => CommitOutcome::NotApplied,
                    Outcome::Indeterminate => CommitOutcome::Indeterminate,
                };
                db.confirm_reservation(event.reservation, initial, policy, outcome)
                    .map_err(|_| io::Error::other("learning confirmation failed"))?;
            }
            return Ok(response);
        }
        if frame.payload.starts_with(b"Q2") && Begin::decode(frame)?.mode != current.mode {
            return Err(invalid());
        }
        let Runtime {
            worker,
            learning,
            high_water_day,
            ..
        } = &mut *self.runtime;
        let layout = &self.layout;
        self.session.dispatch(frame, current.eligibility, |query| {
            let english = BTreeSet::new();
            let model = ContextModel::default();
            let context = LanguageContext::default();
            let mut provider = |generation: NonZeroU32| {
                if !current.learning {
                    return Ok(None);
                }
                let db = learning.as_ref().ok_or_else(invalid)?;
                let scores = db
                    .scores(
                        true,
                        Context::Allowed,
                        generation.get(),
                        day,
                        high_water_day,
                    )
                    .map_err(|_| io::Error::other("learning scores failed"))?;
                scores
                    .map(|scores| {
                        scores
                            .personalization(generation, *high_water_day)
                            .map_err(|_| io::Error::other("learning weights failed"))
                    })
                    .transpose()
            };
            Ok(worker
                .query_refined_personalized(
                    query.scope.stamp.revision,
                    &query.raw,
                    query.mode,
                    layout,
                    current.eligibility,
                    (
                        WorkerRefinement {
                            english: &english,
                            model: &model,
                            context: &context,
                        },
                        &mut provider,
                    ),
                )?
                .candidates)
        })
    }
}
