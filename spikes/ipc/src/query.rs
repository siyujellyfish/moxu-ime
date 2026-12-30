//! Test-only typed candidate protocol over the bounded frame transport.
use crate::{Frame, MAX_PAYLOAD};
use moxu_core::input::{Candidate, Engine, InputMode, Origin};
use std::{collections::BTreeSet, io};

pub mod snapshot_page;

const MAX_RAW: usize = 64;
const MAX_CANDIDATES: usize = 16;
const MAX_SURFACE: usize = 256;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid candidate message")
}

#[derive(Debug, PartialEq, Eq)]
pub struct Query {
    pub revision: u64,
    pub mode: InputMode,
    pub raw: String,
}

fn mode_byte(mode: InputMode) -> u8 {
    match mode {
        InputMode::Auto => 1,
        InputMode::Zhuyin => 2,
        InputMode::Pinyin => 3,
        InputMode::English => 4,
    }
}

fn mode_from(value: u8) -> io::Result<InputMode> {
    match value {
        1 => Ok(InputMode::Auto),
        2 => Ok(InputMode::Zhuyin),
        3 => Ok(InputMode::Pinyin),
        4 => Ok(InputMode::English),
        _ => Err(invalid()),
    }
}

fn valid_raw(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_RAW && s.is_ascii() && !s.bytes().any(|b| b.is_ascii_control())
}

impl Query {
    /// Caller must independently exclude sensitive/unknown contexts before IPC.
    pub fn encode(&self, id: u64) -> io::Result<Frame> {
        if id == 0 || self.revision == 0 || !valid_raw(&self.raw) {
            return Err(invalid());
        }
        let mut payload = b"Q1".to_vec();
        payload.extend_from_slice(&self.revision.to_le_bytes());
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
        let mut bytes = frame.payload.as_slice();
        if frame.kind != 1 || frame.request_id == 0 || take(&mut bytes, 2)? != b"Q1" {
            return Err(invalid());
        }
        let revision = read_u64(&mut bytes)?;
        let mode = mode_from(take(&mut bytes, 1)?[0])?;
        let length = take(&mut bytes, 1)?[0] as usize;
        let raw = text(&mut bytes, length)?;
        if revision == 0 || !bytes.is_empty() || !valid_raw(&raw) {
            return Err(invalid());
        }
        Ok(Self {
            revision,
            mode,
            raw,
        })
    }
}

fn take<'a>(bytes: &mut &'a [u8], n: usize) -> io::Result<&'a [u8]> {
    if n > bytes.len() {
        return Err(invalid());
    }
    let (first, rest) = bytes.split_at(n);
    *bytes = rest;
    Ok(first)
}

fn read_u16(bytes: &mut &[u8]) -> io::Result<u16> {
    Ok(u16::from_le_bytes(
        take(bytes, 2)?.try_into().map_err(|_| invalid())?,
    ))
}
fn read_u64(bytes: &mut &[u8]) -> io::Result<u64> {
    Ok(u64::from_le_bytes(
        take(bytes, 8)?.try_into().map_err(|_| invalid())?,
    ))
}
fn text(bytes: &mut &[u8], n: usize) -> io::Result<String> {
    std::str::from_utf8(take(bytes, n)?)
        .map(str::to_owned)
        .map_err(|_| invalid())
}
fn origin_byte(origin: Origin) -> u8 {
    match origin {
        Origin::Zhuyin => 1,
        Origin::Pinyin => 2,
        Origin::Literal => 3,
        Origin::Correction => 4,
        Origin::Symbol => 5,
        Origin::Mixed => 6,
    }
}
fn origin_from(n: u8) -> io::Result<Origin> {
    match n {
        1 => Ok(Origin::Zhuyin),
        2 => Ok(Origin::Pinyin),
        3 => Ok(Origin::Literal),
        4 => Ok(Origin::Correction),
        5 => Ok(Origin::Symbol),
        6 => Ok(Origin::Mixed),
        _ => Err(invalid()),
    }
}
fn valid_candidate(candidate: &Candidate) -> bool {
    !candidate.surface.is_empty()
        && candidate.surface.len() <= MAX_SURFACE
        && !candidate.surface.chars().any(char::is_control)
        && valid_raw(&candidate.matched_key)
        && match candidate.origin {
            Origin::Correction => matches!(candidate.edit_cost, 1..=3),
            _ => candidate.edit_cost == 0,
        }
}

pub fn reply(frame: &Frame, engine: &Engine) -> io::Result<Frame> {
    let q = Query::decode(frame)?;
    let mut payload = b"R1".to_vec();
    payload.extend_from_slice(&q.revision.to_le_bytes());
    let candidates = engine.candidates(&q.raw, q.mode);
    if candidates.len() > MAX_CANDIDATES {
        return Err(invalid());
    }
    payload.push(candidates.len() as u8);
    for c in candidates {
        if !valid_candidate(&c) {
            return Err(invalid());
        }
        payload.push(origin_byte(c.origin));
        payload.extend_from_slice(&c.edit_cost.to_le_bytes());
        payload.extend_from_slice(&c.score.to_le_bytes());
        payload.extend_from_slice(&(c.surface.len() as u16).to_le_bytes());
        payload.push(c.matched_key.len() as u8);
        payload.extend_from_slice(c.surface.as_bytes());
        payload.extend_from_slice(c.matched_key.as_bytes());
        if payload.len() > MAX_PAYLOAD {
            return Err(invalid());
        }
    }
    Ok(Frame {
        kind: 2,
        request_id: frame.request_id,
        payload,
    })
}

/// Accept only the currently outstanding request and the current UI revision.
/// No automatic retry or document writes are performed here.
pub fn accept(
    frame: &Frame,
    expected_id: u64,
    current_revision: u64,
) -> io::Result<Vec<Candidate>> {
    if frame.kind != 2
        || expected_id == 0
        || frame.request_id != expected_id
        || current_revision == 0
        || frame.payload.len() > MAX_PAYLOAD
    {
        return Err(invalid());
    }
    let mut bytes = frame.payload.as_slice();
    if take(&mut bytes, 2)? != b"R1" || read_u64(&mut bytes)? != current_revision {
        return Err(invalid());
    }
    let count = take(&mut bytes, 1)?[0] as usize;
    if count > MAX_CANDIDATES {
        return Err(invalid());
    }
    let mut candidates = Vec::new();
    let mut surfaces = BTreeSet::new();
    for _ in 0..count {
        let origin = origin_from(take(&mut bytes, 1)?[0])?;
        let edit_cost = read_u16(&mut bytes)?;
        let score = read_u64(&mut bytes)?;
        let surface_len = read_u16(&mut bytes)? as usize;
        let key_len = take(&mut bytes, 1)?[0] as usize;
        if surface_len == 0 || surface_len > MAX_SURFACE || key_len == 0 || key_len > MAX_RAW {
            return Err(invalid());
        }
        let candidate = Candidate {
            surface: text(&mut bytes, surface_len)?,
            origin,
            matched_key: text(&mut bytes, key_len)?,
            score,
            edit_cost,
        };
        if !valid_candidate(&candidate) || !surfaces.insert(candidate.surface.clone()) {
            return Err(invalid());
        }
        candidates.push(candidate);
    }
    if !bytes.is_empty() {
        return Err(invalid());
    }
    Ok(candidates)
}

#[cfg(test)]
mod tests {
    use super::*;
    use moxu_core::lexicon::Lexicon;

    fn engine() -> Engine {
        Engine::new(
            Lexicon::from_tsv(include_str!("../../../resources/fixtures/lexicon.tsv")).unwrap(),
            &["hello"],
        )
    }
    #[test]
    fn query_reply_and_revision_validation() {
        let q = Query {
            revision: 7,
            mode: InputMode::Zhuyin,
            raw: "ripu".into(),
        };
        let f = q.encode(13).unwrap();
        assert_eq!(Query::decode(&f).unwrap(), q);
        let response = reply(&f, &engine()).unwrap();
        let results = accept(&response, 13, 7).unwrap();
        assert_eq!(results[0].surface, "今");
        assert_eq!(results[0].origin, Origin::Correction);
        assert!(accept(&response, 14, 7).is_err());
        assert!(accept(&response, 13, 8).is_err());

        // Real core snapshot, not P1's exact-key reranking. A full expanded
        // window needs several frames; preserve absolute order and row IDs.
        use moxu_core::snapshot::VersionedEngine;
        use snapshot_page::{Scope, Window};
        use std::num::{NonZeroU32, NonZeroU64};
        let engine = VersionedEngine::from_lexicon(
            NonZeroU32::new(7).unwrap(),
            crate::paging::fixture().unwrap(),
            &[],
        );
        let set = engine.query(NonZeroU64::new(8).unwrap(), "ming", InputMode::Pinyin);
        let scope = Scope {
            session: 9,
            stamp: set.stamp(),
            presentation: 10,
        };
        let expected = set.page(set.stamp(), 9, 27).unwrap();
        let mut window =
            Window::new(scope, 9, 27, expected.total as u32, expected.truncated).unwrap();
        let first = window.next_request().unwrap();
        let frame = snapshot_page::reply(&first.encode(1).unwrap(), scope, &set).unwrap();
        let mut stale =
            Window::new(scope, 9, 27, expected.total as u32, expected.truncated).unwrap();
        assert!(stale.append(&frame, 2, first).is_err());
        assert!(stale.next_request().is_none());
        assert!(stale.finish().is_none());
        window.append(&frame, 1, first).unwrap();
        let mut id = 2;
        while let Some(request) = window.next_request() {
            let reply = snapshot_page::reply(&request.encode(id).unwrap(), scope, &set).unwrap();
            window.append(&reply, id, request).unwrap();
            id += 1;
        }
        assert!(id >= 3);
        let rows = window.finish().unwrap();
        assert_eq!(rows.len(), expected.items.len());
        for (row, item) in rows.iter().zip(expected.items) {
            assert_eq!(&row.candidate, item.candidate());
            assert_eq!(row.dictionary_id, item.dictionary_id());
        }
        let stale_scope = Scope {
            presentation: 11,
            ..scope
        };
        assert!(snapshot_page::reply(&first.encode(1).unwrap(), stale_scope, &set).is_err());
        for n in 0..response.payload.len() {
            let truncated = Frame {
                kind: 2,
                request_id: 13,
                payload: response.payload[..n].to_vec(),
            };
            assert!(accept(&truncated, 13, 7).is_err());
        }
    }
    #[test]
    fn invalid_request_cannot_reach_engine() {
        for raw in ["", "a\n", "中文"] {
            assert!(Query {
                revision: 1,
                mode: InputMode::Auto,
                raw: raw.into()
            }
            .encode(1)
            .is_err());
        }
        let mut frame = Query {
            revision: 1,
            mode: InputMode::Auto,
            raw: "au/".into(),
        }
        .encode(1)
        .unwrap();
        frame.payload[10] = 255;
        assert!(reply(&frame, &engine()).is_err());
    }
}
