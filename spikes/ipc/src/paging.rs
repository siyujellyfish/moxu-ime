//! Separate exact-key paging message. Does not change Q1/R1 mixed-mode queries.
use crate::{Frame, MAX_PAYLOAD};
use moxu_core::lexicon::{Lexicon, Mode};
use std::{collections::BTreeSet, io};

const MAX_PAGE: usize = 16;
const MAX_KEY: usize = 64;
const MAX_SURFACE: usize = 256;
const MAX_TOTAL: usize = 100_000;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid page message")
}
fn take<'a>(b: &mut &'a [u8], n: usize) -> io::Result<&'a [u8]> {
    if b.len() < n {
        return Err(invalid());
    }
    let (head, tail) = b.split_at(n);
    *b = tail;
    Ok(head)
}
fn u32le(b: &mut &[u8]) -> io::Result<u32> {
    Ok(u32::from_le_bytes(
        take(b, 4)?.try_into().map_err(|_| invalid())?,
    ))
}
fn u64le(b: &mut &[u8]) -> io::Result<u64> {
    Ok(u64::from_le_bytes(
        take(b, 8)?.try_into().map_err(|_| invalid())?,
    ))
}
fn string(b: &mut &[u8], n: usize) -> io::Result<String> {
    std::str::from_utf8(take(b, n)?)
        .map(str::to_owned)
        .map_err(|_| invalid())
}
fn mode(n: u8) -> io::Result<Mode> {
    match n {
        1 => Ok(Mode::Zhuyin),
        2 => Ok(Mode::Pinyin),
        _ => Err(invalid()),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Request {
    pub revision: u64,
    pub generation: u64,
    pub mode: Mode,
    pub key: String,
    pub offset: u32,
    pub limit: u8,
}
impl Request {
    fn valid(&self) -> bool {
        self.revision != 0
            && self.generation != 0
            && matches!(self.mode, Mode::Zhuyin | Mode::Pinyin)
            && !self.key.is_empty()
            && self.key.len() <= MAX_KEY
            && self.key.is_ascii()
            && !self.key.bytes().any(|b| b.is_ascii_control())
            && (1..=MAX_PAGE as u8).contains(&self.limit)
            && self.offset as usize <= MAX_TOTAL
    }
    /// Caller excludes sensitive/unknown contexts before sending.
    pub fn encode(&self, id: u64) -> io::Result<Frame> {
        if id == 0 || !self.valid() {
            return Err(invalid());
        }
        let mut payload = b"P1".to_vec();
        payload.extend_from_slice(&self.revision.to_le_bytes());
        payload.extend_from_slice(&self.generation.to_le_bytes());
        payload.extend_from_slice(&self.offset.to_le_bytes());
        payload.extend_from_slice(&[self.limit, self.mode as u8, self.key.len() as u8]);
        payload.extend_from_slice(self.key.as_bytes());
        Ok(Frame {
            kind: 1,
            request_id: id,
            payload,
        })
    }
    pub fn decode(frame: &Frame) -> io::Result<Self> {
        let mut b = frame.payload.as_slice();
        if frame.kind != 1 || frame.request_id == 0 || take(&mut b, 2)? != b"P1" {
            return Err(invalid());
        }
        let revision = u64le(&mut b)?;
        let generation = u64le(&mut b)?;
        let offset = u32le(&mut b)?;
        let limit = take(&mut b, 1)?[0];
        let mode = mode(take(&mut b, 1)?[0])?;
        let length = take(&mut b, 1)?[0] as usize;
        let key = string(&mut b, length)?;
        let request = Self {
            revision,
            generation,
            mode,
            key,
            offset,
            limit,
        };
        if !b.is_empty() || !request.valid() {
            return Err(invalid());
        }
        Ok(request)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Item {
    pub surface: String,
    pub score: u32,
}
#[derive(Debug, PartialEq, Eq)]
pub struct Page {
    pub total: u32,
    pub next_offset: Option<u32>,
    pub entries: Vec<Item>,
}

pub fn reply(frame: &Frame, lex: &Lexicon, generation: u64) -> io::Result<Frame> {
    let q = Request::decode(frame)?;
    if q.generation != generation {
        return Err(invalid());
    }
    let page = lex.lookup_page(q.mode, &q.key, q.offset as usize, q.limit as usize);
    let mut payload = b"S1".to_vec();
    payload.extend_from_slice(&q.revision.to_le_bytes());
    payload.extend_from_slice(&q.generation.to_le_bytes());
    payload.extend_from_slice(&q.offset.to_le_bytes());
    payload.extend_from_slice(&(page.total as u32).to_le_bytes());
    let count_index = payload.len();
    payload.push(0);
    for e in page.entries {
        let bytes = e.surface.as_bytes();
        if bytes.is_empty() || bytes.len() > MAX_SURFACE {
            return Err(invalid());
        }
        // A full 16-entry page with long surfaces might exceed the frame.
        // Return a shorter nonempty page; next_offset reflects emitted entries.
        if payload.len() + 6 + bytes.len() > MAX_PAYLOAD {
            break;
        }
        payload.extend_from_slice(&e.score.to_le_bytes());
        payload.extend_from_slice(&(bytes.len() as u16).to_le_bytes());
        payload.extend_from_slice(bytes);
        payload[count_index] += 1;
    }
    Ok(Frame {
        kind: 2,
        request_id: frame.request_id,
        payload,
    })
}

/// Caller binds expected request to one connection, never reuses request IDs,
/// and supplies its current UI revision and actual resource generation.
pub fn accept(
    frame: &Frame,
    id: u64,
    q: &Request,
    revision: u64,
    generation: u64,
) -> io::Result<Page> {
    if !q.valid()
        || frame.kind != 2
        || id == 0
        || frame.request_id != id
        || q.revision != revision
        || q.generation != generation
        || frame.payload.len() > MAX_PAYLOAD
    {
        return Err(invalid());
    }
    let mut b = frame.payload.as_slice();
    if take(&mut b, 2)? != b"S1"
        || u64le(&mut b)? != revision
        || u64le(&mut b)? != generation
        || u32le(&mut b)? != q.offset
    {
        return Err(invalid());
    }
    decode_rows(b, q.offset, q.limit as usize)
}

pub(crate) fn decode_rows(mut b: &[u8], offset: u32, limit: usize) -> io::Result<Page> {
    let total = u32le(&mut b)?;
    let count = take(&mut b, 1)?[0] as usize;
    let remaining = total.saturating_sub(offset) as usize;
    if total as usize > MAX_TOTAL
        || count > limit
        || count > remaining
        || (remaining > 0 && count == 0)
    {
        return Err(invalid());
    }
    let mut entries = Vec::new();
    let mut seen = BTreeSet::new();
    for _ in 0..count {
        let score = u32le(&mut b)?;
        let length =
            u16::from_le_bytes(take(&mut b, 2)?.try_into().map_err(|_| invalid())?) as usize;
        if length == 0 || length > MAX_SURFACE || score > 1_000_000 {
            return Err(invalid());
        }
        let surface = string(&mut b, length)?;
        if surface.chars().any(char::is_control) || !seen.insert(surface.clone()) {
            return Err(invalid());
        }
        entries.push(Item { surface, score });
    }
    if !b.is_empty()
        || !entries.windows(2).all(|w| {
            w[0].score > w[1].score || (w[0].score == w[1].score && w[0].surface < w[1].surface)
        })
    {
        return Err(invalid());
    }
    let end = offset + count as u32;
    Ok(Page {
        total,
        next_offset: (count != 0 && end < total).then_some(end),
        entries,
    })
}

/// Original synthetic 804-entry fixture; no external corpus.
pub fn fixture() -> Result<Lexicon, moxu_core::lexicon::InvalidResource> {
    let mut tsv = String::new();
    for i in 0..804u32 {
        tsv.push_str(&format!(
            "pinyin\tming\t{}\t{}\n",
            char::from_u32(0x4e00 + i).unwrap(),
            i % 7
        ));
    }
    Lexicon::from_tsv(&tsv)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request() -> Request {
        Request {
            revision: 2,
            generation: 7,
            mode: Mode::Pinyin,
            key: "ming".into(),
            offset: 0,
            limit: 16,
        }
    }
    #[test]
    fn complete_paging_and_stale_rejection() {
        let lex = fixture().unwrap();
        let mut q = request();
        let mut id = 1;
        let mut all = Vec::new();
        loop {
            let frame = q.encode(id).unwrap();
            assert_eq!(Request::decode(&frame).unwrap(), q);
            assert!(reply(&frame, &lex, 8).is_err());
            let response = reply(&frame, &lex, 7).unwrap();
            assert!(accept(&response, id, &q, 3, 7).is_err());
            assert!(accept(&response, id, &q, 2, 8).is_err());
            assert!(accept(&response, id + 1, &q, 2, 7).is_err());
            let page = accept(&response, id, &q, 2, 7).unwrap();
            assert_eq!(page.total, 804);
            all.extend(page.entries);
            match page.next_offset {
                Some(n) => {
                    q.offset = n;
                    id += 1;
                }
                None => break,
            }
        }
        assert_eq!(id, 51);
        assert_eq!(all.len(), 804);
        assert_eq!(
            all.iter()
                .map(|i| &i.surface)
                .collect::<BTreeSet<_>>()
                .len(),
            804
        );
        assert!(all.windows(2).all(|w| w[0].score > w[1].score
            || (w[0].score == w[1].score && w[0].surface < w[1].surface)));
    }
    #[test]
    fn long_entries_fit_wire_and_truncated_frames_rejected() {
        let mut tsv = String::new();
        for i in 0..16 {
            tsv.push_str(&format!("pinyin\tming\t{i:02}{}\t1\n", "a".repeat(254)));
        }
        let lex = Lexicon::from_tsv(&tsv).unwrap();
        let mut q = request();
        let resp = reply(&q.encode(1).unwrap(), &lex, 7).unwrap();
        assert!(resp.payload.len() <= MAX_PAYLOAD);
        let page = accept(&resp, 1, &q, 2, 7).unwrap();
        assert_eq!(page.entries.len(), 15);
        assert_eq!(page.next_offset, Some(15));
        for n in 0..resp.payload.len() {
            let short = Frame {
                kind: 2,
                request_id: 1,
                payload: resp.payload[..n].to_vec(),
            };
            assert!(accept(&short, 1, &q, 2, 7).is_err());
        }
        q.offset = 15;
        let last = accept(&reply(&q.encode(2).unwrap(), &lex, 7).unwrap(), 2, &q, 2, 7).unwrap();
        assert_eq!(last.entries.len(), 1);
        assert_eq!(last.next_offset, None);
    }
}
