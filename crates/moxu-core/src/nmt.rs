//! Model-independent NMT protocol and request authority.
//! No inference, process spawning, I/O, logging or implicit dictionary fallback.
//! The caller must derive context from trusted host state and reap a retired
//! process before creating a fresh lease. This is not a sandbox.
use crate::translation::Direction;
use std::time::{Duration, Instant};

pub const MAX_INPUT_BYTES: usize = 512;
pub const MAX_OUTPUT_BYTES: usize = 2048;
pub const MAX_REQUEST_TIME: Duration = Duration::from_secs(3);
const HEADER: usize = 44;
const MAGIC: &[u8; 4] = b"MXN1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid,
    Denied,
    Busy,
    Expired,
    Retired,
    Stale,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sensitivity {
    Normal,
    Sensitive,
    Unknown,
}

/// Trusted caller snapshot. Zero identifiers are invalid. A session or focus
/// change, policy change or generation change must invalidate an old request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Context {
    pub session: u64,
    pub revision: u64,
    pub generation: u64,
    pub enabled: bool,
    pub focused: bool,
    pub sensitivity: Sensitivity,
}

impl Context {
    fn permitted(self) -> bool {
        self.session != 0
            && self.revision != 0
            && self.generation != 0
            && self.enabled
            && self.focused
            && self.sensitivity == Sensitivity::Normal
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub id: u64,
    pub session: u64,
    pub revision: u64,
    pub generation: u64,
    pub direction: Direction,
}

impl Identity {
    fn valid(self) -> bool {
        self.id != 0 && self.session != 0 && self.revision != 0 && self.generation != 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Translated,
    Unavailable,
    Failed,
}

/// Deliberately not Debug: request/result text must not enter routine logs.
pub struct Request {
    identity: Identity,
    text: String,
}

pub struct Response {
    identity: Identity,
    outcome: Outcome,
    text: String,
}

fn valid_text(text: &str, limit: usize) -> bool {
    !text.trim().is_empty() && text.len() <= limit && !text.chars().any(char::is_control)
}

fn direction_byte(direction: Direction) -> u8 {
    match direction {
        Direction::ZhEn => 1,
        Direction::EnZh => 2,
    }
}

fn pack(identity: Identity, kind: u8, status: u8, text: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(HEADER + text.len());
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&[kind, direction_byte(identity.direction), status, 0]);
    for value in [
        identity.id,
        identity.session,
        identity.revision,
        identity.generation,
    ] {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes.extend_from_slice(&(text.len() as u32).to_le_bytes());
    bytes.extend_from_slice(text.as_bytes());
    bytes
}

fn unpack(bytes: &[u8], kind: u8, limit: usize) -> Result<(Identity, u8, &str), Error> {
    if bytes.len() < HEADER
        || bytes.len() > HEADER + limit
        || &bytes[..4] != MAGIC
        || bytes[4] != kind
        || bytes[7] != 0
    {
        return Err(Error::Invalid);
    }
    let direction = match bytes[5] {
        1 => Direction::ZhEn,
        2 => Direction::EnZh,
        _ => return Err(Error::Invalid),
    };
    let read_u64 = |offset: usize| {
        u64::from_le_bytes(bytes[offset..offset + 8].try_into().expect("fixed header"))
    };
    let identity = Identity {
        id: read_u64(8),
        session: read_u64(16),
        revision: read_u64(24),
        generation: read_u64(32),
        direction,
    };
    let length = u32::from_le_bytes(bytes[40..44].try_into().expect("fixed header")) as usize;
    if !identity.valid() || length > limit || bytes.len() != HEADER + length {
        return Err(Error::Invalid);
    }
    let text = std::str::from_utf8(&bytes[HEADER..]).map_err(|_| Error::Invalid)?;
    Ok((identity, bytes[6], text))
}

impl Request {
    pub fn new(identity: Identity, text: &str) -> Result<Self, Error> {
        if !identity.valid() || !valid_text(text, MAX_INPUT_BYTES) {
            return Err(Error::Invalid);
        }
        Ok(Self {
            identity,
            text: text.to_owned(),
        })
    }

    pub fn identity(&self) -> Identity {
        self.identity
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn encode(&self) -> Vec<u8> {
        pack(self.identity, 1, 0, &self.text)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let (identity, status, text) = unpack(bytes, 1, MAX_INPUT_BYTES)?;
        if status != 0 {
            return Err(Error::Invalid);
        }
        Self::new(identity, text)
    }
}

impl Response {
    pub fn new(identity: Identity, outcome: Outcome, text: &str) -> Result<Self, Error> {
        if !identity.valid()
            || match outcome {
                Outcome::Translated => !valid_text(text, MAX_OUTPUT_BYTES),
                Outcome::Unavailable | Outcome::Failed => !text.is_empty(),
            }
        {
            return Err(Error::Invalid);
        }
        Ok(Self {
            identity,
            outcome,
            text: text.to_owned(),
        })
    }

    pub fn identity(&self) -> Identity {
        self.identity
    }

    pub fn outcome(&self) -> Outcome {
        self.outcome
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn encode(&self) -> Vec<u8> {
        let status = match self.outcome {
            Outcome::Translated => 1,
            Outcome::Unavailable => 2,
            Outcome::Failed => 3,
        };
        pack(self.identity, 2, status, &self.text)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let (identity, status, text) = unpack(bytes, 2, MAX_OUTPUT_BYTES)?;
        let outcome = match status {
            1 => Outcome::Translated,
            2 => Outcome::Unavailable,
            3 => Outcome::Failed,
            _ => return Err(Error::Invalid),
        };
        Self::new(identity, outcome, text)
    }
}

struct Pending {
    identity: Identity,
    context: Context,
    deadline: Instant,
}

/// One direction and one in-flight request per process lease. Retired leases
/// cannot be reopened. The supervisor must kill/reap on retirement, including
/// when there is no response. It must authenticate the actual child transport.
pub struct Lease {
    direction: Direction,
    context: Context,
    last_id: u64,
    pending: Option<Pending>,
    retired: bool,
}

impl Lease {
    pub fn new(direction: Direction, context: Context) -> Result<Self, Error> {
        if !context.permitted() {
            return Err(Error::Denied);
        }
        Ok(Self {
            direction,
            context,
            last_id: 0,
            pending: None,
            retired: false,
        })
    }

    pub fn is_retired(&self) -> bool {
        self.retired
    }

    /// Irreversible; supervisor owns actual process termination and cleanup.
    pub fn retire(&mut self) {
        self.pending = None;
        self.retired = true;
    }

    /// Check even while idle. Changes fail closed rather than allowing a
    /// previous context to be resurrected. Time is supplied by the caller.
    pub fn check(&mut self, current: Context, now: Instant) -> Result<(), Error> {
        if self.retired {
            return Err(Error::Retired);
        }
        if !current.permitted() || current != self.context {
            self.retire();
            return Err(Error::Stale);
        }
        if self.pending.as_ref().is_some_and(|p| now >= p.deadline) {
            self.retire();
            return Err(Error::Expired);
        }
        Ok(())
    }

    /// Explicit NMT request only. No implicit invocation on dictionary miss.
    /// A direction change retires the old lease even if no request is pending.
    pub fn begin(
        &mut self,
        current: Context,
        direction: Direction,
        id: u64,
        text: &str,
        now: Instant,
        deadline: Instant,
    ) -> Result<Request, Error> {
        self.check(current, now)?;
        if direction != self.direction {
            self.retire();
            return Err(Error::Stale);
        }
        if self.pending.is_some() {
            return Err(Error::Busy);
        }
        if id <= self.last_id {
            return Err(Error::Invalid);
        }
        if deadline <= now || deadline.duration_since(now) > MAX_REQUEST_TIME {
            return Err(Error::Expired);
        }
        let identity = Identity {
            id,
            session: current.session,
            revision: current.revision,
            generation: current.generation,
            direction,
        };
        let request = Request::new(identity, text)?;
        self.last_id = id;
        self.pending = Some(Pending {
            identity,
            context: current,
            deadline,
        });
        Ok(request)
    }

    /// Decode and authenticate before exposing text. Any malformed, duplicate,
    /// late or mismatched reply permanently retires this lease. Never replay.
    pub fn finish(
        &mut self,
        current: Context,
        now: Instant,
        bytes: &[u8],
    ) -> Result<Response, Error> {
        self.check(current, now)?;
        let response = Response::decode(bytes);
        match (self.pending.take(), response) {
            (Some(pending), Ok(response))
                if pending.context == current && pending.identity == response.identity() =>
            {
                if response.outcome() != Outcome::Translated {
                    self.retire();
                }
                Ok(response)
            }
            (_, Err(error)) => {
                self.retire();
                Err(error)
            }
            _ => {
                self.retire();
                Err(Error::Stale)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> Context {
        Context {
            session: 1,
            revision: 2,
            generation: 3,
            enabled: true,
            focused: true,
            sensitivity: Sensitivity::Normal,
        }
    }

    fn identity() -> Identity {
        Identity {
            id: 1,
            session: 1,
            revision: 2,
            generation: 3,
            direction: Direction::ZhEn,
        }
    }

    fn request(lease: &mut Lease, now: Instant) -> Request {
        lease
            .begin(
                context(),
                Direction::ZhEn,
                1,
                "測試",
                now,
                now + MAX_REQUEST_TIME,
            )
            .unwrap()
    }

    #[test]
    fn wire_roundtrip_and_invalid_frames() {
        let request = Request::new(identity(), "繁體中文 A-017").unwrap();
        let encoded = request.encode();
        let decoded = Request::decode(&encoded).unwrap();
        assert_eq!(decoded.identity(), identity());
        assert_eq!(decoded.text(), request.text());
        let response =
            Response::new(identity(), Outcome::Translated, "Traditional Chinese").unwrap();
        let encoded = response.encode();
        assert_eq!(Response::decode(&encoded).unwrap().text(), response.text());
        for offset in [0, 4, 5, 6, 7, 40] {
            let mut corrupt = encoded.clone();
            corrupt[offset] = 255;
            assert!(Response::decode(&corrupt).is_err());
        }
        for end in 0..encoded.len() {
            assert!(Response::decode(&encoded[..end]).is_err());
        }
        let mut trailing = encoded.clone();
        trailing.push(0);
        assert!(Response::decode(&trailing).is_err());
        let mut invalid_utf8 = encoded;
        invalid_utf8[HEADER] = 255;
        assert!(Response::decode(&invalid_utf8).is_err());
        assert!(Request::decode(&response.encode()).is_err());
    }

    #[test]
    fn validates_byte_bounds_and_error_payloads() {
        let id = identity();
        for size in [MAX_INPUT_BYTES, MAX_INPUT_BYTES + 1] {
            assert_eq!(
                Request::new(id, &"a".repeat(size)).is_ok(),
                size == MAX_INPUT_BYTES
            );
        }
        for size in [MAX_OUTPUT_BYTES, MAX_OUTPUT_BYTES + 1] {
            assert_eq!(
                Response::new(id, Outcome::Translated, &"a".repeat(size)).is_ok(),
                size == MAX_OUTPUT_BYTES
            );
        }
        for invalid in ["", " ", "\0", "a\nb", "a\tb"] {
            assert!(Request::new(id, invalid).is_err());
            assert!(Response::new(id, Outcome::Translated, invalid).is_err());
        }
        assert!(Response::new(id, Outcome::Failed, "").is_ok());
        assert!(Response::new(id, Outcome::Unavailable, "raw error").is_err());
        assert!(Request::new(Identity { id: 0, ..id }, "x").is_err());
    }

    #[test]
    fn privacy_and_context_fail_closed() {
        let now = Instant::now();
        for current in [
            Context {
                enabled: false,
                ..context()
            },
            Context {
                focused: false,
                ..context()
            },
            Context {
                sensitivity: Sensitivity::Sensitive,
                ..context()
            },
            Context {
                sensitivity: Sensitivity::Unknown,
                ..context()
            },
            Context {
                session: 0,
                ..context()
            },
        ] {
            assert!(Lease::new(Direction::ZhEn, current).is_err());
            let mut lease = Lease::new(Direction::ZhEn, context()).unwrap();
            assert!(matches!(lease.check(current, now), Err(Error::Stale)));
            assert!(lease.is_retired());
            assert!(matches!(lease.check(context(), now), Err(Error::Retired)));
        }
    }

    #[test]
    fn one_inflight_and_identity_binding() {
        let now = Instant::now();
        let deadline = now + MAX_REQUEST_TIME;
        let mut lease = Lease::new(Direction::ZhEn, context()).unwrap();
        let request = request(&mut lease, now);
        let submit = lease.begin(context(), Direction::ZhEn, 2, "測試", now, deadline);
        assert!(matches!(submit, Err(Error::Busy)));
        let response = Response::new(request.identity(), Outcome::Translated, "Test").unwrap();
        let result = lease.finish(context(), now, &response.encode()).unwrap();
        assert_eq!(result.text(), "Test");
        let submit = lease.begin(context(), Direction::ZhEn, 1, "測試", now, deadline);
        assert!(matches!(submit, Err(Error::Invalid)));
        let duplicate = lease.finish(context(), now, &response.encode());
        assert!(matches!(duplicate, Err(Error::Stale)));
        assert!(lease.is_retired());
    }

    #[test]
    fn late_stale_wrong_direction_and_failure_retire() {
        let now = Instant::now();
        let deadline = now + MAX_REQUEST_TIME;
        for fault in 0..5 {
            let mut lease = Lease::new(Direction::ZhEn, context()).unwrap();
            let request = request(&mut lease, now);
            let id = request.identity();
            let response = Response::new(
                if fault == 2 {
                    Identity { id: 2, ..id }
                } else {
                    id
                },
                if fault == 3 {
                    Outcome::Failed
                } else {
                    Outcome::Translated
                },
                if fault == 3 { "" } else { "Test" },
            )
            .unwrap();
            let result = match fault {
                0 => lease.finish(context(), deadline, &response.encode()),
                1 => {
                    let stale = Context {
                        generation: 4,
                        ..context()
                    };
                    lease.finish(stale, now, &response.encode())
                }
                4 => {
                    let submit = lease.begin(context(), Direction::EnZh, 2, "Test", now, deadline);
                    assert!(matches!(submit, Err(Error::Stale)));
                    assert!(lease.is_retired());
                    continue;
                }
                _ => lease.finish(context(), now, &response.encode()),
            };
            assert_eq!(result.is_ok(), fault == 3);
            assert!(lease.is_retired());
        }
    }

    #[test]
    fn request_deadline_and_cancel_are_bounded() {
        let now = Instant::now();
        let mut lease = Lease::new(Direction::ZhEn, context()).unwrap();
        for deadline in [now, now + MAX_REQUEST_TIME + Duration::from_millis(1)] {
            let submit = lease.begin(context(), Direction::ZhEn, 1, "測試", now, deadline);
            assert!(matches!(submit, Err(Error::Expired)));
        }
        let request = request(&mut lease, now);
        lease.retire();
        let response = Response::new(request.identity(), Outcome::Translated, "Test").unwrap();
        let result = lease.finish(context(), now, &response.encode());
        assert!(matches!(result, Err(Error::Retired)));
    }
}
