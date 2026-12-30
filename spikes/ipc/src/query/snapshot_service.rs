//! Connection-local Q2/P2 snapshot dispatch. Run on the service worker,
//! never in a TSF callback. The transport owns authentication and deadlines;
//! this layer owns immutable candidate state and replay prevention.
use super::{invalid, mode_byte, mode_from, snapshot_page, take, text, valid_raw};
use crate::{
    selection::{Ack, Outcome, Receipt},
    Frame, MAX_PAYLOAD,
};
use moxu_core::{
    input::{Eligibility, InputMode},
    snapshot::{CandidateSet, Reservation},
};
use std::{
    collections::BTreeSet,
    io,
    num::NonZeroU32,
    time::{Duration, Instant},
};

use snapshot_page::{Page, Request, Scope};

#[derive(Debug, PartialEq, Eq)]
pub struct Begin {
    pub scope: Scope,
    pub mode: InputMode,
    pub raw: String,
}

impl Begin {
    /// The caller has independently checked the focused host's eligibility.
    /// Initial response is an S2 page containing at most one candidate,
    /// providing total/truncation for the subsequent Presenter.
    pub fn encode(&self, id: u64) -> io::Result<Frame> {
        if !self.scope.valid() || id == 0 || !valid_raw(&self.raw) {
            return Err(invalid());
        }
        let mut payload = b"Q2".to_vec();
        self.scope.write(&mut payload);
        payload.push(mode_byte(self.mode));
        payload.push(self.raw.len() as u8);
        payload.extend_from_slice(self.raw.as_bytes());
        Ok(Frame {
            kind: 1,
            request_id: id,
            payload,
        })
    }

    pub fn decode(frame: &Frame) -> io::Result<Self> {
        if frame.kind != 1 || frame.request_id == 0 || frame.payload.len() > MAX_PAYLOAD {
            return Err(invalid());
        }
        let mut bytes = frame.payload.as_slice();
        if take(&mut bytes, 2)? != b"Q2" {
            return Err(invalid());
        }
        let scope = Scope::read(&mut bytes)?;
        let mode = mode_from(take(&mut bytes, 1)?[0])?;
        let len = take(&mut bytes, 1)?[0] as usize;
        let raw = text(&mut bytes, len)?;
        if !bytes.is_empty() || !valid_raw(&raw) {
            return Err(invalid());
        }
        Ok(Self { scope, mode, raw })
    }

    fn first(&self) -> Request {
        Request {
            scope: self.scope,
            offset: 0,
            limit: 1,
        }
    }

    /// Host still checks current lease and Worker stamp before publication.
    pub fn accept(&self, frame: &Frame, id: u64) -> io::Result<Page> {
        snapshot_page::accept(frame, id, self.first())
    }
}

/// Reserve an absolute index actually emitted by P2 in this presentation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choice {
    pub scope: Scope,
    pub index: u32,
}

impl Choice {
    pub fn encode(self, id: u64) -> io::Result<Frame> {
        if id == 0 || !self.scope.valid() {
            return Err(invalid());
        }
        let mut payload = b"C2".to_vec();
        self.scope.write(&mut payload);
        payload.extend_from_slice(&self.index.to_le_bytes());
        Ok(Frame {
            kind: 1,
            request_id: id,
            payload,
        })
    }

    pub fn decode(frame: &Frame) -> io::Result<Self> {
        if frame.kind != 1 || frame.request_id == 0 {
            return Err(invalid());
        }
        let mut bytes = frame.payload.as_slice();
        if take(&mut bytes, 2)? != b"C2" {
            return Err(invalid());
        }
        let scope = Scope::read(&mut bytes)?;
        let index = u32::from_le_bytes(take(&mut bytes, 4)?.try_into().map_err(|_| invalid())?);
        if !bytes.is_empty() {
            return Err(invalid());
        }
        Ok(Self { scope, index })
    }
}

struct Pending {
    id: u64,
    deadline: Instant,
    reservation: Reservation,
}

/// Consumed once by the service; a report is not independent proof of a
/// document edit. Learning must still check both trusted policy snapshots.
pub struct Confirmed {
    pub reservation: Reservation,
    pub outcome: Outcome,
}

/// One state per authenticated connection and host session. A changed
/// focus/privacy/settings/resource lease requires abandoning this state.
/// No automatic reconnect or query replay. No learning or document writes.
pub struct Session {
    session: u64,
    generation: NonZeroU32,
    last_id: u64,
    last_revision: u64,
    active: Option<(Scope, CandidateSet)>,
    emitted: BTreeSet<u32>,
    pending: Option<Pending>,
    closed: bool,
}

impl Session {
    pub fn new(session: u64, generation: NonZeroU32) -> io::Result<Self> {
        if session == 0 {
            return Err(invalid());
        }
        Ok(Self {
            session,
            generation,
            last_id: 0,
            last_revision: 0,
            active: None,
            emitted: BTreeSet::new(),
            pending: None,
            closed: false,
        })
    }

    /// Permanent revocation; the owner must close the transport too.
    pub fn revoke(&mut self) {
        self.active = None;
        self.emitted.clear();
        self.pending = None;
        self.closed = true;
    }

    /// Transport caps read/write deadlines at the outstanding reservation.
    pub fn pending_deadline(&self) -> Option<Instant> {
        self.pending.as_ref().map(|p| p.deadline)
    }

    fn bound(&self, scope: Scope) -> bool {
        scope.session == self.session && scope.stamp.generation == self.generation
    }

    /// The query callback runs only for a new valid Q2. It can call the
    /// verified bundle worker's refined query and return its CandidateSet.
    /// Eligibility is supplied by the trusted connection owner, not by the
    /// frame. That owner must never send sensitive text in the first place.
    /// Any error poisons this session; close the connection without retry.
    pub fn dispatch(
        &mut self,
        frame: &Frame,
        eligibility: Eligibility,
        query: impl FnOnce(&Begin) -> io::Result<CandidateSet>,
    ) -> io::Result<Frame> {
        let result = self.dispatch_inner(frame, eligibility, query);
        if result.is_err() {
            self.revoke();
        }
        result
    }

    fn dispatch_inner(
        &mut self,
        frame: &Frame,
        eligibility: Eligibility,
        query: impl FnOnce(&Begin) -> io::Result<CandidateSet>,
    ) -> io::Result<Frame> {
        if self.closed
            || self.pending.is_some()
            || eligibility != Eligibility::Allowed
            || frame.kind != 1
            || frame.request_id <= self.last_id
            || frame.payload.len() > MAX_PAYLOAD
        {
            return Err(invalid());
        }
        self.last_id = frame.request_id;
        if frame.payload.starts_with(b"Q2") {
            let begin = Begin::decode(frame)?;
            if !self.bound(begin.scope)
                || begin.scope.stamp.revision.get() <= self.last_revision
                || begin.mode == InputMode::English
            {
                return Err(invalid());
            }
            self.active = None;
            self.emitted.clear();
            let set = query(&begin)?;
            if set.stamp() != begin.scope.stamp {
                return Err(invalid());
            }
            let first = begin.first().encode(frame.request_id)?;
            let response = snapshot_page::reply(&first, begin.scope, &set)?;
            self.last_revision = begin.scope.stamp.revision.get();
            self.active = Some((begin.scope, set));
            return Ok(response);
        }
        let request = Request::decode(frame)?;
        if !self.bound(request.scope) {
            return Err(invalid());
        }
        let (scope, set) = self.active.as_mut().ok_or_else(invalid)?;
        if scope.stamp != request.scope.stamp || request.scope.presentation < scope.presentation {
            return Err(invalid());
        }
        // A newer navigation window may request the same immutable set.
        // Never serve an older presentation again.
        let response = snapshot_page::reply(frame, request.scope, set)?;
        let page = snapshot_page::accept(&response, frame.request_id, request)?;
        if request.scope.presentation != scope.presentation {
            self.emitted.clear();
        }
        for i in 0..page.rows.len() as u32 {
            self.emitted
                .insert(request.offset.checked_add(i).ok_or_else(invalid)?);
        }
        if self.emitted.len() > 36 {
            return Err(invalid());
        }
        *scope = request.scope;
        Ok(response)
    }

    /// C2 uses the exact emitted P2 presentation. A1/K1 reuse the bounded
    /// legacy receipt codec only within this separate connection state.
    /// Never pass legacy C1 to this handler. Any failure closes the session.
    pub fn control(
        &mut self,
        frame: &Frame,
        eligibility: Eligibility,
    ) -> io::Result<(Frame, Option<Confirmed>)> {
        let result = self.control_inner(frame, eligibility, Instant::now());
        if result.is_err() {
            self.revoke();
        }
        result
    }

    fn control_inner(
        &mut self,
        frame: &Frame,
        eligibility: Eligibility,
        now: Instant,
    ) -> io::Result<(Frame, Option<Confirmed>)> {
        if self.closed
            || eligibility != Eligibility::Allowed
            || frame.request_id <= self.last_id
            || self
                .pending_deadline()
                .is_some_and(|deadline| now >= deadline)
        {
            return Err(invalid());
        }
        self.last_id = frame.request_id;
        if frame.payload.starts_with(b"C2") {
            let choice = Choice::decode(frame)?;
            if self.pending.is_some() || !self.emitted.contains(&choice.index) {
                return Err(invalid());
            }
            let (scope, set) = self.active.take().ok_or_else(invalid)?;
            if choice.scope != scope {
                return Err(invalid());
            }
            let reservation = set
                .reserve(scope.stamp, choice.index as usize)
                .ok_or_else(invalid)?;
            self.emitted.clear();
            self.pending = Some(Pending {
                id: frame.request_id,
                deadline: now
                    .checked_add(Duration::from_secs(3))
                    .ok_or_else(invalid)?,
                reservation,
            });
            return Ok((
                Receipt::Reserved.encode(frame.request_id, frame.request_id)?,
                None,
            ));
        }
        let ack = Ack::decode(frame)?;
        let pending = self.pending.take().ok_or_else(invalid)?;
        if ack.selection_id != pending.id {
            return Err(invalid());
        }
        let event = Confirmed {
            reservation: pending.reservation,
            outcome: ack.outcome,
        };
        Ok((
            Receipt::Recorded.encode(frame.request_id, ack.selection_id)?,
            Some(event),
        ))
    }
}
