//! Immutable multi-resource snapshot paging. Distinct from legacy P1/S1.
//! The service binds session/presentation to a live authenticated connection
//! and eligible host context. Neither a page request nor a row ID authorizes
//! a host edit or learning. No new raw input is sent while paging.
use super::{invalid, origin_byte, origin_from, read_u16, read_u64, take, text, valid_candidate};
use crate::{Frame, MAX_PAYLOAD};
use moxu_core::{
    input::Candidate,
    snapshot::{CandidateSet, DictionaryId, Stamp},
};
use std::{
    collections::BTreeSet,
    io,
    num::{NonZeroU32, NonZeroU64},
};

const MAX_PAGE: u8 = 16;
const MAX_WINDOW: u32 = 36;
const MAX_TOTAL: u32 = 100_000;

fn u32le(bytes: &mut &[u8]) -> io::Result<u32> {
    Ok(u32::from_le_bytes(
        take(bytes, 4)?.try_into().map_err(|_| invalid())?,
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scope {
    pub session: u64,
    pub stamp: Stamp,
    pub presentation: u64,
}

impl Scope {
    pub(super) fn write(self, bytes: &mut Vec<u8>) {
        bytes.extend_from_slice(&self.session.to_le_bytes());
        bytes.extend_from_slice(&self.stamp.revision.get().to_le_bytes());
        bytes.extend_from_slice(&self.stamp.generation.get().to_le_bytes());
        bytes.extend_from_slice(&self.presentation.to_le_bytes());
    }

    pub(super) fn read(bytes: &mut &[u8]) -> io::Result<Self> {
        let session = read_u64(bytes)?;
        let revision = NonZeroU64::new(read_u64(bytes)?).ok_or_else(invalid)?;
        let generation = NonZeroU32::new(u32le(bytes)?).ok_or_else(invalid)?;
        let presentation = read_u64(bytes)?;
        if session == 0 || presentation == 0 {
            return Err(invalid());
        }
        Ok(Self {
            session,
            stamp: Stamp {
                generation,
                revision,
            },
            presentation,
        })
    }

    pub(super) fn valid(self) -> bool {
        self.session != 0 && self.presentation != 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub scope: Scope,
    pub offset: u32,
    pub limit: u8,
}

impl Request {
    fn valid(self) -> bool {
        self.scope.valid() && self.offset <= MAX_TOTAL && (1..=MAX_PAGE).contains(&self.limit)
    }

    pub fn encode(self, id: u64) -> io::Result<Frame> {
        if !self.valid() || id == 0 {
            return Err(invalid());
        }
        let mut payload = b"P2".to_vec();
        self.scope.write(&mut payload);
        payload.extend_from_slice(&self.offset.to_le_bytes());
        payload.push(self.limit);
        Ok(Frame {
            kind: 1,
            request_id: id,
            payload,
        })
    }

    pub fn decode(frame: &Frame) -> io::Result<Self> {
        let mut bytes = frame.payload.as_slice();
        if frame.kind != 1 || frame.request_id == 0 || take(&mut bytes, 2)? != b"P2" {
            return Err(invalid());
        }
        let request = Self {
            scope: Scope::read(&mut bytes)?,
            offset: u32le(&mut bytes)?,
            limit: take(&mut bytes, 1)?[0],
        };
        if !bytes.is_empty() || !request.valid() {
            return Err(invalid());
        }
        Ok(request)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Row {
    pub candidate: Candidate,
    pub dictionary_id: Option<DictionaryId>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Page {
    pub total: u32,
    pub truncated: bool,
    pub rows: Vec<Row>,
}

/// Only serve the exact currently authorized presentation and snapshot.
/// The caller retains the immutable CandidateSet until reserve or revoke.
pub fn reply(frame: &Frame, scope: Scope, set: &CandidateSet) -> io::Result<Frame> {
    let request = Request::decode(frame)?;
    if request.scope != scope || set.stamp() != scope.stamp {
        return Err(invalid());
    }
    let page = set
        .page(
            scope.stamp,
            request.offset as usize,
            usize::from(request.limit),
        )
        .ok_or_else(invalid)?;
    if page.total > MAX_TOTAL as usize {
        return Err(invalid());
    }
    let mut payload = b"S2".to_vec();
    scope.write(&mut payload);
    payload.extend_from_slice(&request.offset.to_le_bytes());
    payload.extend_from_slice(&(page.total as u32).to_le_bytes());
    payload.push(u8::from(page.truncated));
    let count_at = payload.len();
    payload.push(0);
    for item in page.items {
        let c = item.candidate();
        if !valid_candidate(c) {
            return Err(invalid());
        }
        // Origin + edit cost + score + lengths + two ID words.
        if payload.len() + 22 + c.surface.len() + c.matched_key.len() > MAX_PAYLOAD {
            break;
        }
        payload.push(origin_byte(c.origin));
        payload.extend_from_slice(&c.edit_cost.to_le_bytes());
        payload.extend_from_slice(&c.score.to_le_bytes());
        payload.extend_from_slice(&(c.surface.len() as u16).to_le_bytes());
        payload.push(c.matched_key.len() as u8);
        let (generation, row) = item
            .dictionary_id()
            .map_or((0, 0), |id| (id.generation.get(), id.row.get()));
        payload.extend_from_slice(&generation.to_le_bytes());
        payload.extend_from_slice(&row.to_le_bytes());
        payload.extend_from_slice(c.surface.as_bytes());
        payload.extend_from_slice(c.matched_key.as_bytes());
        payload[count_at] += 1;
    }
    if payload[count_at] == 0 && !page.items.is_empty() {
        return Err(invalid());
    }
    Ok(Frame {
        kind: 2,
        request_id: frame.request_id,
        payload,
    })
}

/// Decode the emitted prefix, not the requested limit. Do not re-sort:
/// mixed-language, personalized and literal ordering is owned by the core.
pub fn accept(frame: &Frame, id: u64, request: Request) -> io::Result<Page> {
    if !request.valid()
        || id == 0
        || frame.kind != 2
        || frame.request_id != id
        || frame.payload.len() > MAX_PAYLOAD
    {
        return Err(invalid());
    }
    let mut bytes = frame.payload.as_slice();
    if take(&mut bytes, 2)? != b"S2"
        || Scope::read(&mut bytes)? != request.scope
        || u32le(&mut bytes)? != request.offset
    {
        return Err(invalid());
    }
    let total = u32le(&mut bytes)?;
    let truncated = match take(&mut bytes, 1)?[0] {
        0 => false,
        1 => true,
        _ => return Err(invalid()),
    };
    let count = take(&mut bytes, 1)?[0];
    if total > MAX_TOTAL
        || request.offset > total
        || count > request.limit
        || u32::from(count) > total - request.offset
        || (request.offset < total && count == 0)
    {
        return Err(invalid());
    }
    let mut rows = Vec::with_capacity(usize::from(count));
    let mut seen = BTreeSet::new();
    for _ in 0..count {
        let origin = origin_from(take(&mut bytes, 1)?[0])?;
        let edit_cost = read_u16(&mut bytes)?;
        let score = read_u64(&mut bytes)?;
        let surface_len = usize::from(read_u16(&mut bytes)?);
        let key_len = usize::from(take(&mut bytes, 1)?[0]);
        let generation = NonZeroU32::new(u32le(&mut bytes)?);
        let row = NonZeroU32::new(u32le(&mut bytes)?);
        let dictionary_id = match (generation, row) {
            (Some(generation), Some(row)) => Some(DictionaryId { generation, row }),
            (None, None) => None,
            _ => return Err(invalid()),
        };
        if surface_len > 256 || key_len > 64 {
            return Err(invalid());
        }
        let candidate = Candidate {
            surface: text(&mut bytes, surface_len)?,
            matched_key: text(&mut bytes, key_len)?,
            origin,
            score,
            edit_cost,
        };
        if !valid_candidate(&candidate) || !seen.insert(candidate.surface.clone()) {
            return Err(invalid());
        }
        rows.push(Row {
            candidate,
            dictionary_id,
        });
    }
    if !bytes.is_empty() {
        return Err(invalid());
    }
    Ok(Page {
        total,
        truncated,
        rows,
    })
}

/// At most four columns of nine candidates. A presentation is not ready
/// until every row has arrived. Errors poison this assembly; no partial
/// result can be published. Caller's Worker enforces one request in flight.
pub struct Window {
    scope: Scope,
    offset: u32,
    count: u32,
    total: u32,
    truncated: bool,
    rows: Vec<Row>,
    failed: bool,
}

impl Window {
    pub fn new(scope: Scope, offset: u32, count: u32, total: u32, truncated: bool) -> Option<Self> {
        if !scope.valid()
            || !(1..=MAX_WINDOW).contains(&count)
            || total > MAX_TOTAL
            || offset.checked_add(count)? > total
        {
            return None;
        }
        Some(Self {
            scope,
            offset,
            count,
            total,
            truncated,
            rows: Vec::new(),
            failed: false,
        })
    }

    pub fn next_request(&self) -> Option<Request> {
        let loaded = self.rows.len() as u32;
        if self.failed || loaded == self.count {
            return None;
        }
        Some(Request {
            scope: self.scope,
            offset: self.offset + loaded,
            limit: (self.count - loaded).min(u32::from(MAX_PAGE)) as u8,
        })
    }

    pub fn append(&mut self, frame: &Frame, id: u64, request: Request) -> io::Result<()> {
        let result = self.append_inner(frame, id, request);
        if result.is_err() {
            self.failed = true;
            self.rows.clear();
        }
        result
    }

    fn append_inner(&mut self, frame: &Frame, id: u64, request: Request) -> io::Result<()> {
        if self.next_request() != Some(request) {
            return Err(invalid());
        }
        let page = accept(frame, id, request)?;
        if page.total != self.total
            || page.truncated != self.truncated
            || page.rows.is_empty()
            || page.rows.iter().any(|incoming| {
                self.rows
                    .iter()
                    .any(|prior| prior.candidate.surface == incoming.candidate.surface)
            })
        {
            return Err(invalid());
        }
        self.rows.extend(page.rows);
        Ok(())
    }

    pub fn finish(self) -> Option<Vec<Row>> {
        (!self.failed && self.rows.len() == self.count as usize).then_some(self.rows)
    }
}
