//! Host-side nonblocking Q2/P2 orchestration for an authenticated connection.
//! No OS calls, document edits, selection reservation, or learning. The owner
//! must supply independently established live policy on every entry.
use super::{
    host_keys::Policy,
    invalid,
    presentation::Presenter,
    settings_binding::Binding,
    snapshot_page::{Row, Scope},
    snapshot_service::Begin,
};
use crate::worker::{Stamp as WorkerStamp, Worker};
use moxu_core::{input::Eligibility, snapshot::Stamp};
use moxu_ui_spike::navigation::{Presentation, View};
use std::{
    io,
    num::{NonZeroU32, NonZeroU64},
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
pub struct Live {
    pub policy: Policy,
    pub revision: NonZeroU64,
    pub focused: bool,
    pub eligibility: Eligibility,
}

enum Flight {
    Begin { id: u64, begin: Begin },
    Page { revision: NonZeroU64 },
}

impl Flight {
    fn revision(&self) -> NonZeroU64 {
        match self {
            Self::Begin { begin, .. } => begin.scope.stamp.revision,
            Self::Page { revision } => *revision,
        }
    }
}

/// Own one worker and one focus epoch. Session is the transport connection
/// stamp in this adapter; the caller must allocate a fresh session per
/// connection. All revisions are monotonically increasing within it.
pub struct HostQuery {
    worker: Worker,
    binding: Binding,
    policy: Policy,
    generation: NonZeroU32,
    revision: Option<NonZeroU64>,
    queued: Option<Begin>,
    flight: Option<Flight>,
    presenter: Option<Presenter>,
    last_id: u64,
    deadline: Option<Instant>,
    closed: bool,
}

impl HostQuery {
    pub fn new(worker: Worker, binding: Binding, policy: Policy) -> io::Result<Self> {
        let generation = NonZeroU32::new(u32::try_from(policy.generation).map_err(|_| invalid())?)
            .ok_or_else(invalid)?;
        if Policy::from_settings(&binding, policy.epoch, policy.session, policy.generation)?
            != policy
        {
            return Err(invalid());
        }
        Ok(Self {
            worker,
            binding,
            policy,
            generation,
            revision: None,
            queued: None,
            flight: None,
            presenter: None,
            last_id: 0,
            deadline: None,
            closed: false,
        })
    }

    fn check(&mut self, live: Live) -> io::Result<()> {
        if self.closed
            || live.policy != self.policy
            || !live.focused
            || live.eligibility != Eligibility::Allowed
            || Policy::from_settings(
                &self.binding,
                self.policy.epoch,
                self.policy.session,
                self.policy.generation,
            )
            .ok()
                != Some(self.policy)
        {
            self.revoke();
            return Err(invalid());
        }
        Ok(())
    }

    fn current(&mut self, live: Live) -> io::Result<()> {
        self.check(live)?;
        if self.revision != Some(live.revision) {
            self.revoke();
            return Err(invalid());
        }
        Ok(())
    }

    fn stamp(&self, revision: NonZeroU64) -> WorkerStamp {
        WorkerStamp {
            connection: self.policy.session,
            revision: revision.get(),
            generation: u64::from(self.generation.get()),
        }
    }

    fn next_id(&mut self) -> io::Result<u64> {
        self.last_id = self.last_id.checked_add(1).ok_or_else(invalid)?;
        Ok(self.last_id)
    }

    /// Called after a locally accepted preedit change. A newer revision
    /// immediately hides the old window, replaces the one queued query,
    /// and leaves at most one old transaction to drain. Empty raw clears
    /// the window without sending text. Never call for an uncertain edit.
    pub fn update(&mut self, live: Live, raw: &str, deadline: Instant) -> io::Result<()> {
        let result = self.update_inner(live, raw, deadline);
        if result.is_err() {
            self.revoke();
        }
        result
    }

    fn update_inner(&mut self, live: Live, raw: &str, deadline: Instant) -> io::Result<()> {
        self.check(live)?;
        let now = Instant::now();
        if self.revision.is_some_and(|old| old >= live.revision)
            || deadline <= now
            || deadline.duration_since(now) > Duration::from_secs(3)
            || (!raw.is_empty() && !super::valid_raw(raw))
        {
            return Err(invalid());
        }
        self.revision = Some(live.revision);
        self.presenter = None;
        self.deadline = Some(deadline);
        self.queued = (!raw.is_empty()).then(|| Begin {
            scope: Scope {
                session: self.policy.session,
                stamp: Stamp {
                    revision: live.revision,
                    generation: self.generation,
                },
                presentation: live.revision.get(),
            },
            mode: self.policy.mode,
            raw: raw.to_owned(),
        });
        Ok(())
    }

    /// At most one completed exchange and one nonblocking send per tick.
    /// Old revision replies may be drained only under the same independently
    /// verified focus/settings/resource epoch, and are never decoded or
    /// published. Revocation abandons the whole connection instead.
    pub fn poll(&mut self, live: Live) -> io::Result<bool> {
        let result = self.poll_inner(live);
        if result.is_err() {
            self.revoke();
        }
        result
    }

    fn poll_inner(&mut self, live: Live) -> io::Result<bool> {
        self.current(live)?;
        if self
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            return Err(invalid());
        }
        if let Some(flight) = &self.flight {
            let revision = flight.revision();
            let stamp = self.stamp(revision);
            let Some(frame) = self.worker.poll(stamp)? else {
                return Ok(false);
            };
            let flight = self.flight.take().ok_or_else(invalid)?;
            self.current(live)?;
            if revision == live.revision {
                match flight {
                    Flight::Begin { id, begin } => {
                        let page = begin.accept(&frame, id)?;
                        if page.total != 0 {
                            let token = Presentation {
                                session: self.policy.session,
                                revision: revision.get(),
                                generation: self.policy.generation,
                                settings_revision: self.policy.settings_revision,
                                version: begin.scope.presentation,
                            };
                            self.presenter = Some(Presenter::from_settings(
                                token,
                                page.total,
                                page.truncated,
                                self.binding.current()?,
                                4,
                            )?);
                        } else {
                            self.deadline = None;
                        }
                    }
                    Flight::Page { .. } => {
                        let presenter = self.presenter.as_mut().ok_or_else(invalid)?;
                        if presenter.accept(&frame)? {
                            self.current(live)?;
                            self.deadline = None;
                            return Ok(true);
                        }
                    }
                }
            }
        }
        // Check again before sending newly queued raw text.
        self.current(live)?;
        let deadline = self.deadline;
        let stamp = self.stamp(live.revision);
        if let Some(begin) = self.queued.take() {
            let id = self.next_id()?;
            self.worker
                .submit(stamp, begin.encode(id)?, deadline.ok_or_else(invalid)?)?;
            self.flight = Some(Flight::Begin { id, begin });
        } else if let (Some(_), Some(deadline)) = (&self.presenter, deadline) {
            let id = self.next_id()?;
            let presenter = self.presenter.as_mut().ok_or_else(invalid)?;
            if let Some(frame) = presenter.request(id)? {
                self.worker.submit(stamp, frame, deadline)?;
                self.flight = Some(Flight::Page {
                    revision: live.revision,
                });
            }
        } else {
            self.deadline = None;
        }
        Ok(false)
    }

    /// No partial pages and no stale window. Returned rows are display
    /// data only; the future selection path must reserve the emitted P2 row.
    pub fn visible(&mut self, live: Live) -> io::Result<Option<(View, &[Row])>> {
        self.current(live)?;
        Ok(self.presenter.as_ref().and_then(Presenter::visible))
    }

    pub fn revoke(&mut self) {
        self.closed = true;
        self.queued = None;
        self.flight = None;
        self.presenter = None;
        self.deadline = None;
        self.worker.invalidate();
    }

    pub fn reap(&mut self) -> bool {
        self.revoke();
        self.worker.reap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::{settings_binding::Store, snapshot_service::Session};
    use moxu_core::{lexicon::Lexicon, snapshot::VersionedEngine};
    use std::{
        sync::{mpsc, Arc},
        thread,
    };

    fn setup() -> (HostQuery, Live, mpsc::Receiver<()>, mpsc::Sender<()>) {
        let binding = Binding::capture(Arc::new(Store::default())).unwrap();
        let policy = Policy::from_settings(&binding, 1, 2, 3).unwrap();
        let live = Live {
            policy,
            revision: NonZeroU64::new(1).unwrap(),
            focused: true,
            eligibility: Eligibility::Allowed,
        };
        let generation = NonZeroU32::new(3).unwrap();
        let engine = VersionedEngine::from_lexicon(
            generation,
            Lexicon::from_tsv("pinyin\tming\t命\t100\npinyin\tjin\t今\t100").unwrap(),
            &[],
        );
        let mut session = Session::new(2, generation).unwrap();
        let (entered, observed) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        let mut first = true;
        let worker = Worker::spawn(2, move |frame, _| {
            if first {
                first = false;
                entered.send(()).map_err(|_| invalid())?;
                gate.recv_timeout(Duration::from_secs(2))
                    .map_err(|_| invalid())?;
            }
            session.dispatch(&frame, Eligibility::Allowed, |begin| {
                Ok(engine.query(begin.scope.stamp.revision, &begin.raw, begin.mode))
            })
        })
        .unwrap();
        (
            HostQuery::new(worker, binding, policy).unwrap(),
            live,
            observed,
            release,
        )
    }

    #[test]
    fn coalesces_latest_revision_without_publishing_old_reply() {
        let (mut host, mut live, entered, release) = setup();
        let deadline = Instant::now() + Duration::from_secs(2);
        host.update(live, "ming", deadline).unwrap();
        assert!(!host.poll(live).unwrap());
        entered.recv_timeout(Duration::from_secs(1)).unwrap();
        live.revision = NonZeroU64::new(2).unwrap();
        host.update(live, "ming", deadline).unwrap();
        live.revision = NonZeroU64::new(3).unwrap();
        host.update(live, "jin", deadline).unwrap();
        assert!(host.visible(live).unwrap().is_none());
        release.send(()).unwrap();
        while !host.poll(live).unwrap() {
            assert!(host.visible(live).unwrap().is_none());
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        let (view, rows) = host.visible(live).unwrap().unwrap();
        assert_eq!(view.token.revision, 3);
        assert!(rows.iter().any(|row| row.candidate.surface == "今"));
        assert!(!rows.iter().any(|row| row.candidate.surface == "命"));
        live.revision = NonZeroU64::new(4).unwrap();
        host.update(live, "", deadline).unwrap();
        assert!(host.visible(live).unwrap().is_none());
        assert!(!host.poll(live).unwrap());
    }

    #[test]
    fn revocation_discards_pending_and_never_revives_connection() {
        let (mut host, mut live, entered, release) = setup();
        let deadline = Instant::now() + Duration::from_secs(2);
        host.update(live, "ming", deadline).unwrap();
        host.poll(live).unwrap();
        entered.recv_timeout(Duration::from_secs(1)).unwrap();
        live.eligibility = Eligibility::Unknown;
        assert!(host.poll(live).is_err());
        live.eligibility = Eligibility::Allowed;
        assert!(host.visible(live).is_err());
        release.send(()).unwrap();
        while !host.reap() {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
    }
}
