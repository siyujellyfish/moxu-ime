//! Connection-local Q2/P2 snapshot dispatch. Run on the service worker,
//! never in a TSF callback. The transport owns authentication and deadlines;
//! this layer owns immutable candidate state and replay prevention.
use super::{
    invalid, mode_byte, mode_from, snapshot_page, take, text, valid_raw,
};
use crate::{Frame, MAX_PAYLOAD};
use moxu_core::{
    input::{Eligibility, InputMode},
    snapshot::CandidateSet,
};
use std::{io, num::NonZeroU32};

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

/// One state per authenticated connection and host session. A changed
/// focus/privacy/settings/resource lease requires abandoning this state.
/// No automatic reconnect or query replay. No learning or document writes.
pub struct Session {
    session: u64,
    generation: NonZeroU32,
    last_id: u64,
    last_revision: u64,
    active: Option<(Scope, CandidateSet)>,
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
            closed: false,
        })
    }

    /// Permanent revocation; the owner must close the transport too.
    pub fn revoke(&mut self) {
        self.active = None;
        self.closed = true;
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
        *scope = request.scope;
        Ok(response)
    }
}
