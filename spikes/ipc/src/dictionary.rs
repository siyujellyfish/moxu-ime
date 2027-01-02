//! One bounded dictionary query per authenticated transport revision.
//! Both owners supply live policy and ordered resource pins independently.
//! No paths, consent bits, implicit inference, edit or learning operations.
use crate::{invalid, paging, selection::Choice, Frame, MAX_PAYLOAD};
use moxu_core::{
    nmt::{Context, Lease},
    translation::{Direction, MAX_QUERY_BYTES},
};
use moxu_resources::{
    translation::{CandidateQuery, DictionaryService, MAX_SERVICE_PAGE},
    Digest,
};
use std::{io, time::Instant};

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Scope {
    pub host: Context,
    pub direction: Direction,
    pub pins: [Digest; 2],
}

impl Scope {
    // Same host eligibility check as the translation route. Lease::new
    // only validates metadata and cannot start an inference process.
    fn check(self, live: Self, deadline: Instant) -> io::Result<()> {
        if self != live
            || self.pins[0] == self.pins[1]
            || Instant::now() >= deadline
            || Lease::new(self.direction, self.host).is_err()
        {
            return Err(invalid());
        }
        Ok(())
    }

    // The frame length delimits the first query. Continuations carry
    // only this header. Compare against local state before parsing text.
    fn header(self, id: u64, offset: u32) -> Vec<u8> {
        let mut out = b"D1".to_vec();
        out.push(match self.direction {
            Direction::ZhEn => 1,
            Direction::EnZh => 2,
        });
        for v in [
            id,
            self.host.session,
            self.host.revision,
            self.host.generation,
        ] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        for pin in self.pins {
            out.extend_from_slice(&pin);
        }
        out.extend_from_slice(&offset.to_le_bytes());
        out
    }
}

pub struct Ticket {
    scope: Scope,
    id: u64,
    offset: u32,
    total: Option<u32>,
    deadline: Instant,
}

impl Ticket {
    pub fn begin(
        scope: Scope,
        id: u64,
        text: &str,
        deadline: Instant,
    ) -> io::Result<(Self, Frame)> {
        scope.check(scope, deadline)?;
        if id == 0
            || text.len() > MAX_QUERY_BYTES
            || text.trim().is_empty()
            || text
                .chars()
                .any(|c| c.is_control() || (c.is_whitespace() && c != ' '))
        {
            return Err(invalid());
        }
        let ticket = Self {
            scope,
            id,
            offset: 0,
            total: None,
            deadline,
        };
        Ok(ticket.request(text))
    }

    fn request(self, text: &str) -> (Self, Frame) {
        let mut payload = self.scope.header(self.id, self.offset);
        payload.extend_from_slice(text.as_bytes());
        let request_id = self.id;
        (
            self,
            Frame {
                kind: 1,
                request_id,
                payload,
            },
        )
    }

    pub fn accept(self, frame: &Frame, live: Scope) -> io::Result<DisplayPage> {
        self.scope.check(live, self.deadline)?;
        if frame.kind != 2 || frame.request_id != self.id || frame.payload.len() > MAX_PAYLOAD {
            return Err(invalid());
        }
        let header = self.scope.header(self.id, self.offset);
        let body = frame
            .payload
            .strip_prefix(header.as_slice())
            .ok_or_else(invalid)?;
        let page = paging::decode_rows(body, self.offset, MAX_SERVICE_PAGE)?;
        if self.total.is_some_and(|total| total != page.total)
            || page.entries.len()
                != MAX_SERVICE_PAGE
                    .min(page.total.checked_sub(self.offset).ok_or_else(invalid)? as usize)
        {
            return Err(invalid());
        }
        Ok(DisplayPage { ticket: self, page })
    }
}

/// Consumed by either continuation or choice. A choice is a suggestion
/// for the caller, never proof of authority to edit the host document.
pub struct DisplayPage {
    ticket: Ticket,
    page: paging::Page,
}

impl DisplayPage {
    pub fn rows(&self) -> &[paging::Item] {
        &self.page.entries
    }

    pub fn next_offset(&self) -> Option<u32> {
        self.page.next_offset
    }

    pub fn advance(self, live: Scope, id: u64) -> io::Result<(Ticket, Frame)> {
        let deadline = self.ticket.deadline;
        self.ticket.scope.check(live, deadline)?;
        if id <= self.ticket.id {
            return Err(invalid());
        }
        Ok(Ticket {
            scope: live,
            id,
            offset: self.next_offset().ok_or_else(invalid)?,
            total: Some(self.page.total),
            deadline,
        }
        .request(""))
    }

    pub fn select(self, live: Scope, choice: Choice) -> io::Result<String> {
        self.ticket.scope.check(live, self.ticket.deadline)?;
        if choice.page_id != self.ticket.id
            || choice.offset != self.ticket.offset
            || choice.generation != live.host.generation
            || choice.revision != live.host.revision
        {
            return Err(invalid());
        }
        let row = choice
            .index
            .checked_sub(choice.offset)
            .ok_or_else(invalid)?;
        self.page
            .entries
            .into_iter()
            .nth(row as usize)
            .map(|entry| entry.surface)
            .ok_or_else(invalid)
    }
}

pub struct Route<'a> {
    service: &'a DictionaryService,
    scope: Scope,
    cursor: Option<CandidateQuery<'a>>,
    offset: Option<u32>,
    last_id: u64,
}

impl<'a> Route<'a> {
    pub fn new(service: &'a DictionaryService, scope: Scope) -> Self {
        Self {
            service,
            scope,
            cursor: None,
            offset: Some(0),
            last_id: 0,
        }
    }

    /// A malformed, stale or expired request consumes the continuation.
    /// Retire the route on disconnect or any policy transition.
    pub fn dispatch(
        &mut self,
        frame: &Frame,
        mut current: impl FnMut() -> Scope,
        deadline: Instant,
    ) -> io::Result<Frame> {
        let offset = self.offset.take().ok_or_else(invalid)?;
        let cursor = self.cursor.take();
        self.scope.check(current(), deadline)?;
        let id = frame.request_id;
        if frame.kind != 1 || id <= self.last_id || frame.payload.len() > MAX_PAYLOAD {
            return Err(invalid());
        }
        let mut payload = self.scope.header(id, offset);
        let body = frame
            .payload
            .strip_prefix(payload.as_slice())
            .ok_or_else(invalid)?;
        let mut query = match cursor {
            None => self
                .service
                .begin(
                    self.scope.direction,
                    std::str::from_utf8(body).map_err(|_| invalid())?,
                )
                .map_err(|_| invalid())?,
            Some(query) if body.is_empty() => query,
            _ => return Err(invalid()),
        };
        let page = query
            .next_page(MAX_SERVICE_PAGE)
            .map_err(|_| invalid())?
            .ok_or_else(invalid)?;
        if page.pins != self.scope.pins
            || page.direction != self.scope.direction
            || page.offset != offset as usize
        {
            return Err(invalid());
        }
        payload.extend_from_slice(&(page.total as u32).to_le_bytes());
        payload.push(page.rows.len() as u8);
        for row in page.rows {
            payload.extend_from_slice(&row.score.to_le_bytes());
            payload.extend_from_slice(&(row.surface.len() as u16).to_le_bytes());
            payload.extend_from_slice(row.surface.as_bytes());
        }
        if payload.len() > MAX_PAYLOAD {
            return Err(invalid());
        }
        self.scope.check(current(), deadline)?;
        self.last_id = id;
        if let Some(next) = page.next_offset {
            self.offset = Some(next as u32);
            self.cursor = Some(query);
        }
        Ok(Frame {
            kind: 2,
            request_id: id,
            payload,
        })
    }
}
