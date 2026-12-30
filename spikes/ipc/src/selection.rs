//! Connection-local selection reservation and host acknowledgement.
//! No TSF document mutation or learning is performed by this protocol.
use crate::{paging, Frame};
use moxu_core::lexicon::{Lexicon, Mode};
use std::{
    io,
    time::{Duration, Instant},
};

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid selection message")
}

fn payload<'a>(frame: &'a Frame, kind: u16, tag: &[u8; 2], len: usize) -> io::Result<&'a [u8]> {
    if frame.kind != kind
        || frame.request_id == 0
        || frame.payload.len() != len + 2
        || !frame.payload.starts_with(tag)
    {
        return Err(invalid());
    }
    Ok(&frame.payload[2..])
}

fn u64_at(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(
        bytes[offset..offset + 8]
            .try_into()
            .expect("fixed wire length"),
    )
}
fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(
        bytes[offset..offset + 4]
            .try_into()
            .expect("fixed wire length"),
    )
}
fn frame(kind: u16, request_id: u64, payload: Vec<u8>) -> io::Result<Frame> {
    if request_id == 0 {
        return Err(invalid());
    }
    Ok(Frame {
        kind,
        request_id,
        payload,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choice {
    pub revision: u64,
    pub generation: u64,
    pub page_id: u64,
    pub offset: u32,
    pub index: u32,
}
impl Choice {
    fn valid(self) -> bool {
        self.revision != 0 && self.generation != 0 && self.page_id != 0
    }
    pub fn encode(self, id: u64) -> io::Result<Frame> {
        if !self.valid() {
            return Err(invalid());
        }
        let mut bytes = b"C1".to_vec();
        for n in [self.revision, self.generation, self.page_id] {
            bytes.extend_from_slice(&n.to_le_bytes());
        }
        bytes.extend_from_slice(&self.offset.to_le_bytes());
        bytes.extend_from_slice(&self.index.to_le_bytes());
        frame(1, id, bytes)
    }
    pub fn decode(frame: &Frame) -> io::Result<Self> {
        let b = payload(frame, 1, b"C1", 32)?;
        let choice = Self {
            revision: u64_at(b, 0),
            generation: u64_at(b, 8),
            page_id: u64_at(b, 16),
            offset: u32_at(b, 24),
            index: u32_at(b, 28),
        };
        if !choice.valid() {
            return Err(invalid());
        }
        Ok(choice)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Outcome {
    Applied = 1,
    NotApplied = 2,
    Indeterminate = 3,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ack {
    pub selection_id: u64,
    pub outcome: Outcome,
}
impl Ack {
    pub fn encode(self, id: u64) -> io::Result<Frame> {
        if self.selection_id == 0 {
            return Err(invalid());
        }
        let mut bytes = b"A1".to_vec();
        bytes.extend_from_slice(&self.selection_id.to_le_bytes());
        bytes.push(self.outcome as u8);
        frame(1, id, bytes)
    }
    pub fn decode(frame: &Frame) -> io::Result<Self> {
        let b = payload(frame, 1, b"A1", 9)?;
        let selection_id = u64_at(b, 0);
        let outcome = match b[8] {
            1 => Outcome::Applied,
            2 => Outcome::NotApplied,
            3 => Outcome::Indeterminate,
            _ => return Err(invalid()),
        };
        if selection_id == 0 {
            return Err(invalid());
        }
        Ok(Self {
            selection_id,
            outcome,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Receipt {
    Rejected = 0,
    Reserved = 1,
    Recorded = 2,
}
impl Receipt {
    pub(crate) fn encode(self, id: u64, selection_id: u64) -> io::Result<Frame> {
        let mut bytes = b"K1".to_vec();
        bytes.extend_from_slice(&selection_id.to_le_bytes());
        bytes.push(self as u8);
        frame(2, id, bytes)
    }
    pub fn accept(frame: &Frame, id: u64, selection_id: u64) -> io::Result<Self> {
        let b = payload(frame, 2, b"K1", 9)?;
        if id == 0 || selection_id == 0 || frame.request_id != id || u64_at(b, 0) != selection_id {
            return Err(invalid());
        }
        match b[8] {
            0 => Ok(Self::Rejected),
            1 => Ok(Self::Reserved),
            2 => Ok(Self::Recorded),
            _ => Err(invalid()),
        }
    }
}

struct Offer {
    revision: u64,
    page_id: u64,
    offset: u32,
    ids: Vec<u32>,
}

struct Pending {
    selection_id: u64,
    deadline: Instant,
    candidate: u32,
    revision: u64,
}

/// A single accepted host report for an actual emitted dictionary row.
/// Not proof of host mutation or permission to learn. Not Clone/Copy.
#[derive(Debug, PartialEq, Eq)]
pub struct ConfirmedSelection {
    generation: u64,
    candidate: u32,
    revision: u64,
    selection_id: u64,
    outcome: Outcome,
}
impl ConfirmedSelection {
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn candidate(&self) -> u32 {
        self.candidate
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn selection_id(&self) -> u64 {
        self.selection_id
    }
    pub fn outcome(&self) -> Outcome {
        self.outcome
    }
}

/// One instance per authenticated pipe connection. A disconnect discards all
/// state. Never restore reservations or automatically replay a host edit.
pub struct Session {
    generation: u64,
    last_id: u64,
    revision: u64,
    closed_revision: u64,
    query_identity: Option<(Mode, String)>,
    offered: Option<Offer>,
    pending: Option<Pending>,
    timeout: Duration,
    expired: bool,
}
impl Session {
    pub fn new(generation: u64) -> io::Result<Self> {
        Self::with_timeout(generation, Duration::from_secs(3))
    }

    pub fn with_timeout(generation: u64, timeout: Duration) -> io::Result<Self> {
        if generation == 0 || timeout.is_zero() || timeout > Duration::from_secs(60) {
            return Err(invalid());
        }
        Ok(Self {
            generation,
            last_id: 0,
            revision: 0,
            closed_revision: 0,
            query_identity: None,
            offered: None,
            pending: None,
            timeout,
            expired: false,
        })
    }
    /// The transport must cap its next read/write deadline at this instant.
    /// Expiry closes the connection; the host's document outcome is unknown.
    pub fn pending_deadline(&self) -> Option<Instant> {
        self.pending.as_ref().map(|pending| pending.deadline)
    }

    fn check_deadline(&mut self, now: Instant) -> io::Result<()> {
        if self
            .pending_deadline()
            .is_some_and(|deadline| now >= deadline)
        {
            self.pending = None;
            self.offered = None;
            self.query_identity = None;
            self.expired = true;
        }
        if self.expired {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "selection outcome deadline exceeded",
            ));
        }
        Ok(())
    }

    fn advance(&mut self, id: u64) -> bool {
        if id <= self.last_id {
            return false;
        }
        self.last_id = id;
        true
    }

    /// Cache only the exact range emitted on the wire, not the requested limit.
    /// An invalid page request closes the connection at the transport boundary.
    pub fn page(&mut self, request: &Frame, lex: &Lexicon) -> io::Result<Frame> {
        self.check_deadline(Instant::now())?;
        let q = paging::Request::decode(request)?;
        if !self.advance(request.request_id)
            || self.pending.is_some()
            || q.generation != self.generation
            || q.revision < self.revision
            || q.revision <= self.closed_revision
            || (q.revision == self.revision
                && self
                    .query_identity
                    .as_ref()
                    .is_none_or(|(mode, key)| *mode != q.mode || *key != q.key))
        {
            return Err(invalid());
        }
        self.offered = None;
        let response = paging::reply(request, lex, self.generation)?;
        let page = paging::accept(
            &response,
            request.request_id,
            &q,
            q.revision,
            self.generation,
        )?;
        // Map precisely the emitted prefix of the immutable exact-key page,
        // including the shorter page allowed by the wire payload bound.
        let entries = lex.lookup_page(q.mode, &q.key, q.offset as usize, q.limit as usize);
        let mut ids = Vec::with_capacity(page.entries.len());
        for (wire, entry) in page.entries.iter().zip(&entries.entries) {
            if wire.surface != entry.surface || wire.score != entry.score {
                return Err(invalid());
            }
            ids.push(lex.entry_id(entry).ok_or_else(invalid)?);
        }
        if ids.len() != page.entries.len() {
            return Err(invalid());
        }
        self.revision = q.revision;
        self.query_identity = Some((q.mode, q.key));
        self.offered = Some(Offer {
            revision: q.revision,
            page_id: request.request_id,
            offset: q.offset,
            ids,
        });
        Ok(response)
    }

    /// Reservation is not permission to bypass the host's own TSF checks.
    /// No candidate text is supplied by the UI in either message.
    pub fn control(&mut self, request: &Frame) -> io::Result<Frame> {
        self.control_with_outcome(request).map(|(frame, _)| frame)
    }

    /// Only an accepted matching A1 can produce an outcome event. Consume it
    /// once on the service worker; do not replay even if receipt transmission fails.
    pub fn control_with_outcome(
        &mut self,
        request: &Frame,
    ) -> io::Result<(Frame, Option<ConfirmedSelection>)> {
        self.control_outcome_at(request, Instant::now())
    }

    #[cfg(test)]
    fn control_at(&mut self, request: &Frame, now: Instant) -> io::Result<Frame> {
        self.control_outcome_at(request, now)
            .map(|(frame, _)| frame)
    }

    fn control_outcome_at(
        &mut self,
        request: &Frame,
        now: Instant,
    ) -> io::Result<(Frame, Option<ConfirmedSelection>)> {
        self.check_deadline(now)?;
        if request.payload.starts_with(b"C1") {
            let choice = Choice::decode(request)?;
            let allowed = self.advance(request.request_id)
                && self.pending.is_none()
                && choice.generation == self.generation
                && self.offered.as_ref().is_some_and(|p| {
                    choice.revision == p.revision
                        && choice.page_id == p.page_id
                        && choice.offset == p.offset
                        && choice
                            .index
                            .checked_sub(p.offset)
                            .is_some_and(|n| (n as usize) < p.ids.len())
                });
            let receipt = if allowed {
                let offer = self.offered.take().ok_or_else(invalid)?;
                let index = (choice.index - offer.offset) as usize;
                let candidate = *offer.ids.get(index).ok_or_else(invalid)?;
                self.query_identity = None;
                self.closed_revision = choice.revision;
                self.pending = Some(Pending {
                    selection_id: request.request_id,
                    deadline: now.checked_add(self.timeout).ok_or_else(invalid)?,
                    candidate,
                    revision: choice.revision,
                });
                Receipt::Reserved
            } else {
                Receipt::Rejected
            };
            return Ok((
                receipt.encode(request.request_id, request.request_id)?,
                None,
            ));
        }
        let ack = Ack::decode(request)?;
        if self.advance(request.request_id)
            && self
                .pending
                .as_ref()
                .is_some_and(|p| p.selection_id == ack.selection_id)
        {
            let pending = self.pending.take().ok_or_else(invalid)?;
            let event = ConfirmedSelection {
                generation: self.generation,
                candidate: pending.candidate,
                revision: pending.revision,
                selection_id: pending.selection_id,
                outcome: ack.outcome,
            };
            Ok((
                Receipt::Recorded.encode(request.request_id, ack.selection_id)?,
                Some(event),
            ))
        } else {
            Ok((
                Receipt::Rejected.encode(request.request_id, ack.selection_id)?,
                None,
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(revision: u64, offset: u32) -> paging::Request {
        paging::Request {
            revision,
            generation: 7,
            mode: Mode::Pinyin,
            key: "ming".into(),
            offset,
            limit: 16,
        }
    }
    fn choice() -> Choice {
        Choice {
            revision: 2,
            generation: 7,
            page_id: 1,
            offset: 0,
            index: 3,
        }
    }
    fn choose(session: &mut Session, c: Choice, id: u64) -> Receipt {
        Receipt::accept(&session.control(&c.encode(id).unwrap()).unwrap(), id, id).unwrap()
    }
    fn ack(session: &mut Session, selection_id: u64, id: u64, outcome: Outcome) -> Receipt {
        let msg = Ack {
            selection_id,
            outcome,
        }
        .encode(id)
        .unwrap();
        Receipt::accept(&session.control(&msg).unwrap(), id, selection_id).unwrap()
    }

    #[test]
    fn outcome_binds_emitted_row_id_and_cannot_be_replayed() {
        let lex = paging::fixture().unwrap();
        let mut s = Session::new(7).unwrap();
        let q = query(2, 800);
        s.page(&q.encode(1).unwrap(), &lex).unwrap();
        let expected = lex
            .entry_id(lex.lookup_page(q.mode, &q.key, 800, 16).entries[3])
            .unwrap();
        let selected = Choice {
            offset: 800,
            index: 803,
            ..choice()
        };
        let (response, event) = s
            .control_with_outcome(&selected.encode(2).unwrap())
            .unwrap();
        assert_eq!(Receipt::accept(&response, 2, 2).unwrap(), Receipt::Reserved);
        assert!(event.is_none());
        let ack = Ack {
            selection_id: 2,
            outcome: Outcome::Applied,
        };
        let (response, event) = s.control_with_outcome(&ack.encode(3).unwrap()).unwrap();
        assert_eq!(Receipt::accept(&response, 3, 2).unwrap(), Receipt::Recorded);
        let event = event.unwrap();
        assert_eq!(event.candidate(), expected);
        assert_eq!(event.generation(), 7);
        assert_eq!(event.revision(), 2);
        assert_eq!(event.selection_id(), 2);
        assert_eq!(event.outcome(), Outcome::Applied);
        assert!(s
            .control_with_outcome(&ack.encode(4).unwrap())
            .unwrap()
            .1
            .is_none());
    }

    #[test]
    fn same_revision_requires_same_query_identity() {
        let lex = paging::fixture().unwrap();
        let mut s = Session::new(7).unwrap();
        s.page(&query(2, 0).encode(1).unwrap(), &lex).unwrap();
        let mut changed = query(2, 0);
        changed.key = "other".into();
        assert!(s.page(&changed.encode(2).unwrap(), &lex).is_err());
        changed.key = "ming".into();
        changed.mode = Mode::Zhuyin;
        assert!(s.page(&changed.encode(3).unwrap(), &lex).is_err());
        s.page(&query(2, 800).encode(4).unwrap(), &lex).unwrap();
        changed.revision = 3;
        s.page(&changed.encode(5).unwrap(), &lex).unwrap();
        assert_eq!(
            choose(
                &mut s,
                Choice {
                    page_id: 4,
                    offset: 800,
                    index: 803,
                    ..choice()
                },
                6
            ),
            Receipt::Rejected
        );
    }

    #[test]
    fn page_replacement_and_out_of_range_rejected() {
        let lex = paging::fixture().unwrap();
        let mut s = Session::new(7).unwrap();
        s.page(&query(2, 0).encode(1).unwrap(), &lex).unwrap();
        s.page(&query(2, 800).encode(2).unwrap(), &lex).unwrap();
        assert_eq!(choose(&mut s, choice(), 3), Receipt::Rejected);
        let c = Choice {
            page_id: 2,
            offset: 800,
            index: 804,
            ..choice()
        };
        assert_eq!(choose(&mut s, c, 4), Receipt::Rejected);
        assert_eq!(
            choose(
                &mut s,
                Choice {
                    index: 803,
                    generation: 8,
                    ..c
                },
                5
            ),
            Receipt::Rejected
        );
        assert_eq!(
            choose(
                &mut s,
                Choice {
                    index: 803,
                    revision: 3,
                    ..c
                },
                6
            ),
            Receipt::Rejected
        );
        assert_eq!(
            choose(&mut s, Choice { index: 803, ..c }, 7),
            Receipt::Reserved
        );
    }

    #[test]
    fn reservation_and_ack_are_single_use_for_every_outcome() {
        let lex = paging::fixture().unwrap();
        for outcome in [
            Outcome::Applied,
            Outcome::NotApplied,
            Outcome::Indeterminate,
        ] {
            let mut s = Session::new(7).unwrap();
            s.page(&query(2, 0).encode(1).unwrap(), &lex).unwrap();
            assert_eq!(choose(&mut s, choice(), 2), Receipt::Reserved);
            assert_eq!(choose(&mut s, choice(), 2), Receipt::Rejected);
            assert_eq!(choose(&mut s, choice(), 3), Receipt::Rejected);
            assert!(s.page(&query(3, 0).encode(4).unwrap(), &lex).is_err());
            assert_eq!(ack(&mut s, 3, 5, outcome), Receipt::Rejected);
            assert_eq!(ack(&mut s, 2, 6, outcome), Receipt::Recorded);
            assert_eq!(ack(&mut s, 2, 7, outcome), Receipt::Rejected);
            assert!(s.page(&query(2, 16).encode(8).unwrap(), &lex).is_err());
            s.page(&query(3, 0).encode(9).unwrap(), &lex).unwrap();
            assert_eq!(
                choose(
                    &mut s,
                    Choice {
                        revision: 3,
                        page_id: 9,
                        ..choice()
                    },
                    10
                ),
                Receipt::Reserved
            );
        }
    }

    #[test]
    fn wire_lengths_and_receipt_binding() {
        let msg = choice().encode(2).unwrap();
        assert_eq!(Choice::decode(&msg).unwrap(), choice());
        for n in 0..msg.payload.len() {
            let short = Frame {
                kind: 1,
                request_id: 2,
                payload: msg.payload[..n].to_vec(),
            };
            assert!(Choice::decode(&short).is_err());
        }
        let mut extra = msg;
        extra.payload.push(0);
        assert!(Choice::decode(&extra).is_err());
        let mut msg = Ack {
            selection_id: 2,
            outcome: Outcome::Applied,
        }
        .encode(3)
        .unwrap();
        msg.payload[10] = 255;
        assert!(Ack::decode(&msg).is_err());
        let reply = Receipt::Reserved.encode(2, 2).unwrap();
        assert_eq!(Receipt::accept(&reply, 2, 2).unwrap(), Receipt::Reserved);
        assert!(Receipt::accept(&reply, 3, 2).is_err());
        assert!(Receipt::accept(&reply, 2, 3).is_err());
    }

    #[test]
    fn deadline_is_absolute_and_expiry_permanently_closes_connection() {
        let lex = paging::fixture().unwrap();
        let mut s = Session::with_timeout(7, Duration::from_millis(100)).unwrap();
        s.page(&query(2, 0).encode(1).unwrap(), &lex).unwrap();
        let now = Instant::now();
        let request = choice().encode(2).unwrap();
        let reserved = s.control_at(&request, now).unwrap();
        assert_eq!(Receipt::accept(&reserved, 2, 2).unwrap(), Receipt::Reserved);
        let deadline = now + Duration::from_millis(100);
        assert_eq!(s.pending_deadline(), Some(deadline));
        let duplicate = choice().encode(3).unwrap();
        let rejected = s
            .control_at(&duplicate, now + Duration::from_millis(99))
            .unwrap();
        assert_eq!(Receipt::accept(&rejected, 3, 3).unwrap(), Receipt::Rejected);
        assert_eq!(s.pending_deadline(), Some(deadline));
        let late = Ack {
            selection_id: 2,
            outcome: Outcome::Applied,
        }
        .encode(4)
        .unwrap();
        assert_eq!(
            s.control_at(&late, deadline).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        assert_eq!(
            s.control_at(&late, deadline + Duration::from_secs(1))
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );
        assert_eq!(
            s.page(&query(3, 0).encode(5).unwrap(), &lex)
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );
        assert!(s.pending_deadline().is_none());
        assert!(Session::with_timeout(7, Duration::ZERO).is_err());
        assert!(Session::with_timeout(7, Duration::from_secs(61)).is_err());
    }

    #[test]
    fn reconnect_has_no_pending_reservation() {
        let mut s = Session::new(7).unwrap();
        assert_eq!(ack(&mut s, 2, 3, Outcome::Applied), Receipt::Rejected);
        assert_eq!(choose(&mut s, choice(), 4), Receipt::Rejected);
    }
}
