//! Host-side nonblocking Q2/P2 orchestration for an authenticated connection.
//! No OS calls, document edits or learning. The owner
//! must supply independently established live policy on every entry.
use super::{
    host_keys::Policy,
    invalid,
    key_policy::{self, Context as KeyContext, Press, Route},
    presentation::{Event, Presenter, SystemAppearance},
    settings_binding::Binding,
    snapshot_page::{Row, Scope},
    snapshot_service::{Begin, Choice},
};
use crate::{
    selection::{Ack, Outcome, Receipt},
    supervisor::RuntimeStop,
    worker::{Health, Stamp as WorkerStamp, Worker},
};
use moxu_core::{input::Eligibility, snapshot::Stamp};
use moxu_ui_spike::navigation::{Hints, Key, Presentation, View};
use std::{
    cell::Cell,
    io,
    num::{NonZeroU32, NonZeroU64},
    rc::Rc,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Live {
    pub policy: Policy,
    pub revision: NonZeroU64,
    pub focused: bool,
    pub eligibility: Eligibility,
}

enum Flight {
    Begin {
        id: u64,
        begin: Begin,
    },
    Page {
        revision: NonZeroU64,
    },
    Reserve {
        revision: NonZeroU64,
        id: u64,
    },
    Receipt {
        revision: NonZeroU64,
        id: u64,
        selection_id: u64,
    },
}

impl Flight {
    fn revision(&self) -> NonZeroU64 {
        match self {
            Self::Begin { begin, .. } => begin.scope.stamp.revision,
            Self::Page { revision }
            | Self::Reserve { revision, .. }
            | Self::Receipt { revision, .. } => *revision,
        }
    }
}

/// Local navigation results. None of these is authorization to write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Navigation {
    Ignored,
    Changed,
    Loading,
    Reserving,
    Cancel,
}

/// One-shot host edit intent after service reservation. The caller must
/// independently revalidate the focus/context/owned range and actual edit
/// outcome. Keep the original composition revision until A1 completes.
#[must_use]
pub struct EditGrant {
    policy: Policy,
    revision: NonZeroU64,
    id: u64,
    deadline: Instant,
    row: Row,
    permit: EditPermit,
}

/// Revocation-only proof shared with the queued TSF callback. No text,
/// selection ID allocation or authority to create a grant. Apartment-local.
#[derive(Clone)]
pub struct EditPermit {
    alive: Rc<Cell<bool>>,
    health: Health,
    binding: Binding,
    policy: Policy,
    revision: NonZeroU64,
    deadline: Instant,
}

impl EditPermit {
    pub fn permits(&self, live: Live) -> bool {
        let allowed = self.alive.get()
            && self.health.current()
            && live.policy == self.policy
            && live.revision == self.revision
            && live.focused
            && live.eligibility == Eligibility::Allowed
            && Instant::now() < self.deadline
            && Policy::from_settings(
                &self.binding,
                self.policy.epoch,
                self.policy.session,
                self.policy.generation,
            )
            .ok()
                == Some(self.policy);
        if !allowed {
            self.alive.set(false);
        }
        allowed
    }
}

impl EditGrant {
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn surface(&self) -> &str {
        &self.row.candidate.surface
    }

    pub fn deadline(&self) -> Instant {
        self.deadline
    }

    pub fn permit(&self) -> EditPermit {
        self.permit.clone()
    }
}

impl Drop for EditGrant {
    fn drop(&mut self) {
        self.permit.alive.set(false);
    }
}

struct PendingSelection {
    id: u64,
    revision: NonZeroU64,
    deadline: Instant,
    row: Option<Row>,
    reserved: bool,
    alive: Rc<Cell<bool>>,
}

impl Drop for PendingSelection {
    fn drop(&mut self) {
        self.alive.set(false);
    }
}

/// Read-only identity captured from the owned Worker and validated policy.
/// Cannot submit requests, stop a runtime or grant edit permission.
pub struct HostTransport {
    health: Health,
    binding: Binding,
    session: u64,
    generation: u64,
}

impl HostTransport {
    pub fn current(&self) -> bool {
        self.health.current() && self.binding.current().is_ok()
    }

    pub fn matches(&self, connection: u64, generation: u64, runtime: Option<&RuntimeStop>) -> bool {
        self.session == connection
            && self.generation == generation
            && runtime.is_none_or(|stop| stop.current_for(connection, &self.health))
    }
}

/// Own one worker and one focus epoch. Session is the transport connection
/// stamp in this adapter; the caller must allocate a fresh session per
/// connection. All revisions are monotonically increasing within it.
pub struct HostQuery {
    worker: Worker,
    health: Health,
    binding: Binding,
    policy: Policy,
    generation: NonZeroU32,
    revision: Option<NonZeroU64>,
    queued: Option<Begin>,
    flight: Option<Flight>,
    presenter: Option<Presenter>,
    emitted: Option<View>,
    selection: Option<PendingSelection>,
    recorded: Option<u64>,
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
        let health = worker.health();
        if worker.connection() != policy.session || !health.current() {
            return Err(invalid());
        }
        Ok(Self {
            worker,
            health,
            binding,
            policy,
            generation,
            revision: None,
            queued: None,
            flight: None,
            presenter: None,
            emitted: None,
            selection: None,
            recorded: None,
            last_id: 0,
            deadline: None,
            closed: false,
        })
    }

    pub fn transport(&self) -> HostTransport {
        HostTransport {
            health: self.health.clone(),
            binding: self.binding.clone(),
            session: self.policy.session,
            generation: self.policy.generation,
        }
    }

    pub fn policy(&self) -> Policy {
        self.policy
    }

    /// Observational check used by key previews. Unlike current(), this
    /// allows the first input before a query revision has been published.
    pub fn key_authorized(&self, live: Live) -> bool {
        self.policy_current(live)
            && self
                .revision
                .is_none_or(|revision| revision == live.revision)
            && self
                .deadline
                .is_none_or(|deadline| Instant::now() < deadline)
    }

    fn policy_current(&self, live: Live) -> bool {
        !self.closed
            && self.health.current()
            && live.policy == self.policy
            && live.focused
            && live.eligibility == Eligibility::Allowed
            && Policy::from_settings(
                &self.binding,
                self.policy.epoch,
                self.policy.session,
                self.policy.generation,
            )
            .ok()
                == Some(self.policy)
    }

    /// Pure arbitration for the exact current presentation. A pending
    /// page has no actionable rows; initial preedit still has a route.
    pub fn route_key(
        &self,
        live: Live,
        context: KeyContext<'_>,
        press: Press,
    ) -> (Route, Option<Presentation>) {
        if !self.key_authorized(live)
            || context.mode != live.policy.mode
            || context.eligibility != live.eligibility
            || context.focused != live.focused
            || self.selection_pending()
        {
            return (Route::Host, None);
        }
        if let Some(presenter) = &self.presenter {
            if let Some((view, _)) = presenter.visible() {
                return (
                    presenter.route_key(view.token, context, press),
                    Some(view.token),
                );
            }
        }
        let hints = Hints {
            left: false,
            right: false,
            up: false,
            down: false,
            digits: 0,
            confirm: false,
            previous_page: false,
            next_page: false,
            collapse: false,
        };
        (key_policy::route(context, hints, press), None)
    }

    fn check(&mut self, live: Live) -> io::Result<()> {
        if !self.policy_current(live) {
            self.revoke();
            return Err(invalid());
        }
        Ok(())
    }

    fn current(&mut self, live: Live) -> io::Result<()> {
        self.check(live)?;
        if self.revision != Some(live.revision)
            || self
                .deadline
                .is_some_and(|deadline| Instant::now() >= deadline)
        {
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

    /// Check a proposed revision before a document edit, without queuing
    /// text or publishing anything. The owner must recheck under the
    /// granted cookie and call update only after a completed edit.
    pub fn preflight_update(&mut self, live: Live, raw: &str, deadline: Instant) -> io::Result<()> {
        self.check(live)?;
        let now = Instant::now();
        if self.selection.is_some()
            || self.revision.is_some_and(|old| old >= live.revision)
            || deadline <= now
            || deadline.duration_since(now) > Duration::from_secs(3)
            || (!raw.is_empty() && !super::valid_raw(raw))
        {
            self.revoke();
            return Err(invalid());
        }
        Ok(())
    }

    fn update_inner(&mut self, live: Live, raw: &str, deadline: Instant) -> io::Result<()> {
        self.preflight_update(live, raw, deadline)?;
        self.revision = Some(live.revision);
        self.presenter = None;
        self.emitted = None;
        self.recorded = None;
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
                            self.emitted = Some(presenter.view());
                            self.current(live)?;
                            self.deadline = None;
                            return Ok(true);
                        }
                    }
                    Flight::Reserve { id, .. } => {
                        let pending = self.selection.as_mut().ok_or_else(invalid)?;
                        if pending.id != id
                            || pending.reserved
                            || Receipt::accept(&frame, id, id)? != Receipt::Reserved
                        {
                            return Err(invalid());
                        }
                        pending.reserved = true;
                        self.current(live)?;
                        return Ok(false);
                    }
                    Flight::Receipt {
                        id, selection_id, ..
                    } => {
                        let pending = self.selection.take().ok_or_else(invalid)?;
                        if pending.id != selection_id
                            || pending.reserved
                            || pending.row.is_some()
                            || Receipt::accept(&frame, id, selection_id)? != Receipt::Recorded
                        {
                            return Err(invalid());
                        }
                        self.current(live)?;
                        self.deadline = None;
                        self.recorded = Some(selection_id);
                        return Ok(false);
                    }
                }
            }
        }
        // No query or page can run while a reservation or edit is open.
        self.current(live)?;
        if self.selection.is_some() {
            return Ok(false);
        }
        // Check again before sending newly queued raw text.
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

    /// Only process semantic navigation after independent keyboard
    /// arbitration. No new navigation while a page or selection is pending.
    pub fn key(&mut self, live: Live, token: Presentation, key: Key) -> io::Result<Navigation> {
        let result = (|| {
            self.current(live)?;
            if self.flight.is_some() || self.selection.is_some() {
                return Ok(Navigation::Ignored);
            }
            let Some(presenter) = self.presenter.as_mut() else {
                return Ok(Navigation::Ignored);
            };
            let event = presenter.key(token, key)?;
            self.event(live, event)
        })();
        if result.is_err() {
            self.revoke();
        }
        result
    }

    pub fn mouse_down(&mut self, live: Live, token: Presentation, index: u32) -> io::Result<bool> {
        self.current(live)?;
        if self.flight.is_some() || self.selection.is_some() {
            return Ok(false);
        }
        Ok(self
            .presenter
            .as_mut()
            .is_some_and(|presenter| presenter.mouse_down(token, index)))
    }

    pub fn mouse_up(
        &mut self,
        live: Live,
        token: Presentation,
        index: u32,
    ) -> io::Result<Navigation> {
        let result = (|| {
            self.current(live)?;
            if self.flight.is_some() || self.selection.is_some() {
                return Ok(Navigation::Ignored);
            }
            let Some(presenter) = self.presenter.as_mut() else {
                return Ok(Navigation::Ignored);
            };
            let event = presenter.mouse_up(token, index)?;
            self.event(live, event)
        })();
        if result.is_err() {
            self.revoke();
        }
        result
    }

    fn event(&mut self, live: Live, event: Event) -> io::Result<Navigation> {
        match event {
            Event::Ignored => Ok(Navigation::Ignored),
            Event::Changed(view) => {
                // A pure cursor move reuses the exact previously emitted
                // window. The UI version advances; the service scope does not.
                let emitted = self.emitted.ok_or_else(invalid)?;
                if emitted.offset != view.offset || emitted.count != view.count {
                    return Err(invalid());
                }
                Ok(Navigation::Changed)
            }
            Event::Load(_) => {
                self.emitted = None;
                self.deadline = Some(Instant::now() + Duration::from_secs(3));
                Ok(Navigation::Loading)
            }
            Event::Cancel => {
                self.presenter = None;
                self.emitted = None;
                self.deadline = None;
                Ok(Navigation::Cancel)
            }
            Event::Selected(selected, row) => {
                let emitted = self.emitted.take().ok_or_else(invalid)?;
                // Presenter validated the latest local token and returned
                // the actual displayed row. Reserve under the last exact
                // P2 scope, not the locally advanced cursor version.
                if selected.token.session != emitted.token.session
                    || selected.token.revision != emitted.token.revision
                    || selected.token.generation != emitted.token.generation
                    || selected.token.settings_revision != emitted.token.settings_revision
                    || selected.token.version < emitted.token.version
                    || selected.absolute_index < emitted.offset
                    || selected.absolute_index >= emitted.offset + emitted.count
                {
                    return Err(invalid());
                }
                let choice = Choice {
                    scope: Scope {
                        session: emitted.token.session,
                        stamp: Stamp {
                            revision: live.revision,
                            generation: self.generation,
                        },
                        presentation: emitted.token.version,
                    },
                    index: selected.absolute_index,
                };
                self.current(live)?;
                let id = self.next_id()?;
                let deadline = Instant::now() + Duration::from_secs(3);
                let stamp = self.stamp(live.revision);
                self.worker.submit(stamp, choice.encode(id)?, deadline)?;
                self.presenter = None;
                self.deadline = Some(deadline);
                self.selection = Some(PendingSelection {
                    id,
                    revision: live.revision,
                    deadline,
                    row: Some(row),
                    reserved: false,
                    alive: Rc::new(Cell::new(true)),
                });
                self.flight = Some(Flight::Reserve {
                    revision: live.revision,
                    id,
                });
                Ok(Navigation::Reserving)
            }
        }
    }

    /// Take exactly once after a verified Reserved response. No caller-
    /// supplied text or row index can enter this edit grant.
    pub fn take_edit(&mut self, live: Live) -> io::Result<Option<EditGrant>> {
        self.current(live)?;
        let Some(pending) = self.selection.as_mut() else {
            return Ok(None);
        };
        if !pending.reserved || self.flight.is_some() {
            return Ok(None);
        }
        Ok(pending.row.take().map(|row| EditGrant {
            policy: self.policy,
            revision: pending.revision,
            id: pending.id,
            deadline: pending.deadline,
            row,
            permit: EditPermit {
                alive: pending.alive.clone(),
                health: self.health.clone(),
                binding: self.binding.clone(),
                policy: self.policy,
                revision: pending.revision,
                deadline: pending.deadline,
            },
        }))
    }

    /// Accept the actual terminal host edit outcome, never a mere
    /// scheduling success. Consumes the grant; no retry on lost receipt.
    /// The owner must keep the original revision until the transaction
    /// completes and revoke on any intervening focus or policy change.
    pub fn acknowledge(
        &mut self,
        live: Live,
        grant: EditGrant,
        outcome: Outcome,
    ) -> io::Result<()> {
        let result = (|| {
            self.current(live)?;
            let pending = self.selection.as_ref().ok_or_else(invalid)?;
            if self.flight.is_some()
                || !pending.reserved
                || pending.row.is_some()
                || grant.policy != self.policy
                || grant.revision != live.revision
                || grant.id != pending.id
                || grant.deadline != pending.deadline
                || !Rc::ptr_eq(&grant.permit.alive, &pending.alive)
                || !grant.permit.permits(live)
            {
                return Err(invalid());
            }
            let deadline = pending.deadline;
            let selection_id = pending.id;
            let id = self.next_id()?;
            let frame = Ack {
                selection_id,
                outcome,
            }
            .encode(id)?;
            let stamp = self.stamp(live.revision);
            self.worker.submit(stamp, frame, deadline)?;
            self.selection.as_mut().ok_or_else(invalid)?.reserved = false;
            self.flight = Some(Flight::Receipt {
                revision: live.revision,
                id,
                selection_id,
            });
            Ok(())
        })();
        if result.is_err() {
            self.revoke();
        }
        result
    }

    /// A recorded receipt is not independent proof of learning or a
    /// successful document mutation. Deliver once, only under live policy.
    pub fn take_recorded(&mut self, live: Live) -> io::Result<Option<u64>> {
        self.current(live)?;
        Ok(self.recorded.take())
    }

    /// No partial pages and no stale window. Returned rows are display
    /// data only; selection must reserve the emitted P2 row.
    pub fn visible(&mut self, live: Live) -> io::Result<Option<(View, &[Row])>> {
        self.current(live)?;
        Ok(self.presenter.as_ref().and_then(Presenter::visible))
    }

    pub fn confirm_layout(&mut self, live: Live, view: View, columns: u8) -> io::Result<bool> {
        self.current(live)?;
        Ok(!self.selection_pending()
            && self
                .presenter
                .as_mut()
                .is_some_and(|p| p.confirm_layout(view, columns)))
    }

    /// Build a renderer model only from the exact verified complete P2
    /// window and the same bound settings snapshot used for arbitration.
    pub fn model(
        &mut self,
        live: Live,
        context: KeyContext<'_>,
        request_id: u64,
        system: SystemAppearance,
    ) -> io::Result<Option<moxu_ui_spike::Model>> {
        self.current(live)?;
        if self.selection_pending()
            || context.mode != live.policy.mode
            || context.focused != live.focused
            || context.eligibility != live.eligibility
        {
            return Ok(None);
        }
        let Some(presenter) = self.presenter.as_mut() else {
            return Ok(None);
        };
        let token = presenter.view().token;
        let snapshot = self.binding.current()?;
        presenter.model_from_settings(request_id, token, context, snapshot, system)
    }

    /// Conservative ownership indicator, not a permission check. Includes
    /// the C2 exchange, handed-out edit grant and outstanding A1 receipt.
    pub fn selection_pending(&self) -> bool {
        self.selection.is_some()
    }

    pub fn revoke(&mut self) {
        self.closed = true;
        self.queued = None;
        self.flight = None;
        self.presenter = None;
        self.emitted = None;
        self.selection = None;
        self.recorded = None;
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
        let (host, live, observed, release, _) = setup_monitored();
        (host, live, observed, release)
    }

    fn setup_monitored() -> (
        HostQuery,
        Live,
        mpsc::Receiver<()>,
        mpsc::Sender<()>,
        Arc<std::sync::atomic::AtomicBool>,
    ) {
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
        let connected = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let worker = Worker::spawn_monitored(
            2,
            connected.clone(),
            move |_, frame, _, _| {
                if first {
                    first = false;
                    entered.send(()).map_err(|_| invalid())?;
                    gate.recv_timeout(Duration::from_secs(2))
                        .map_err(|_| invalid())?;
                }
                if frame.payload.starts_with(b"C2") || frame.payload.starts_with(b"A1") {
                    session
                        .control(&frame, Eligibility::Allowed)
                        .map(|(reply, _)| reply)
                } else {
                    session.dispatch(&frame, Eligibility::Allowed, |begin| {
                        Ok(engine.query(begin.scope.stamp.revision, &begin.raw, begin.mode))
                    })
                }
            },
            |connected| {
                if connected.load(std::sync::atomic::Ordering::Acquire) {
                    Ok(())
                } else {
                    Err(invalid())
                }
            },
        )
        .unwrap();
        (
            HostQuery::new(worker, binding, policy).unwrap(),
            live,
            observed,
            release,
            connected,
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

    #[test]
    fn idle_disconnect_retires_outstanding_edit_before_host_poll() {
        let (mut host, live, entered, release, connected) = setup_monitored();
        let deadline = Instant::now() + Duration::from_secs(2);
        host.update(live, "ming", deadline).unwrap();
        host.poll(live).unwrap();
        entered.recv_timeout(Duration::from_secs(1)).unwrap();
        release.send(()).unwrap();
        while !host.poll(live).unwrap() {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        let token = host.visible(live).unwrap().unwrap().0.token;
        assert_eq!(
            host.key(live, token, Key::Confirm).unwrap(),
            Navigation::Reserving
        );
        let grant = loop {
            host.poll(live).unwrap();
            if let Some(grant) = host.take_edit(live).unwrap() {
                break grant;
            }
            assert!(Instant::now() < deadline);
            thread::yield_now();
        };
        let permit = grant.permit();
        assert!(permit.permits(live));
        connected.store(false, std::sync::atomic::Ordering::Release);
        while host.health.current() {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        assert!(!permit.permits(live));
        assert!(!host.key_authorized(live));
        assert!(host.visible(live).is_err());
        assert!(host.acknowledge(live, grant, Outcome::NotApplied).is_err());
        connected.store(true, std::sync::atomic::Ordering::Release);
        assert!(!host.key_authorized(live));
    }

    #[test]
    fn cursor_move_reserves_emitted_scope_and_reports_once() {
        let (mut host, live, entered, release) = setup();
        let deadline = Instant::now() + Duration::from_secs(2);
        host.update(live, "ming", deadline).unwrap();
        host.poll(live).unwrap();
        entered.recv_timeout(Duration::from_secs(1)).unwrap();
        release.send(()).unwrap();
        while !host.poll(live).unwrap() {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        let (old, rows) = host.visible(live).unwrap().unwrap();
        assert!(rows.len() >= 2);
        let key = match old.orientation {
            moxu_ui_spike::Orientation::Horizontal => Key::Right,
            moxu_ui_spike::Orientation::Vertical => Key::Down,
        };
        assert_eq!(host.key(live, old.token, key).unwrap(), Navigation::Changed);
        let (view, rows) = host.visible(live).unwrap().unwrap();
        assert!(view.token.version > old.token.version);
        let expected = rows[(view.selected - view.offset) as usize]
            .candidate
            .surface
            .clone();
        assert_eq!(
            host.key(live, old.token, Key::Confirm).unwrap(),
            Navigation::Ignored
        );
        assert_eq!(
            host.key(live, view.token, Key::Confirm).unwrap(),
            Navigation::Reserving
        );
        assert!(host.visible(live).unwrap().is_none());
        let grant = loop {
            host.poll(live).unwrap();
            if let Some(grant) = host.take_edit(live).unwrap() {
                break grant;
            }
            assert!(Instant::now() < deadline);
            thread::yield_now();
        };
        assert_eq!(grant.surface(), expected);
        assert!(host.take_edit(live).unwrap().is_none());
        let id = grant.id();
        let permit = grant.permit();
        assert!(permit.permits(live));
        host.acknowledge(live, grant, Outcome::NotApplied).unwrap();
        assert!(!permit.permits(live));
        loop {
            host.poll(live).unwrap();
            if let Some(recorded) = host.take_recorded(live).unwrap() {
                assert_eq!(recorded, id);
                break;
            }
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        assert!(host.take_recorded(live).unwrap().is_none());
        assert!(host.take_edit(live).unwrap().is_none());
    }
}
