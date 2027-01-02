//! Test-only typed candidate protocol over the bounded frame transport.
use crate::{Frame, MAX_PAYLOAD};
use moxu_core::input::{Candidate, Engine, InputMode, Origin};
use std::{collections::BTreeSet, io};

#[cfg(windows)]
pub mod host_keys;
#[cfg(windows)]
pub mod host_query;
#[cfg(windows)]
pub mod key_ownership;
#[cfg(windows)]
pub mod key_policy;
#[cfg(windows)]
#[allow(unsafe_code)]
pub mod keyboard;
#[cfg(windows)]
pub mod presentation;
#[cfg(windows)]
pub mod settings_binding;
pub mod snapshot_page;
pub mod snapshot_service;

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
        // Connection-scoped Q2/P2 dispatch uses one immutable core set.
        // The engine callback must not run for paging, replay or denied input.
        use moxu_core::input::Eligibility;
        use snapshot_service::{Begin, Session};
        let begin = Begin {
            scope,
            mode: InputMode::Pinyin,
            raw: "ming".into(),
        };
        let mut service = Session::new(scope.session, scope.stamp.generation).unwrap();
        let start = begin.encode(1).unwrap();
        assert_eq!(Begin::decode(&start).unwrap(), begin);
        let reply = service
            .dispatch(&start, Eligibility::Allowed, |q| {
                Ok(engine.query(q.scope.stamp.revision, &q.raw, q.mode))
            })
            .unwrap();
        let meta = begin.accept(&reply, 1).unwrap();
        assert_eq!(meta.total, 805);
        assert_eq!(meta.rows.len(), 1);
        assert_eq!(
            meta.rows[0].dictionary_id,
            set.page(set.stamp(), 0, 1).unwrap().items[0].dictionary_id()
        );
        let moved = Scope {
            presentation: 11,
            ..scope
        };
        let request = snapshot_page::Request {
            scope: moved,
            offset: 9,
            limit: 16,
        };
        let reply = service
            .dispatch(&request.encode(2).unwrap(), Eligibility::Allowed, |_| {
                panic!("page must not query again")
            })
            .unwrap();
        let page = snapshot_page::accept(&reply, 2, request).unwrap();
        let original = set.page(set.stamp(), 9, 16).unwrap();
        for (row, expected) in page.rows.iter().zip(original.items) {
            assert_eq!(&row.candidate, expected.candidate());
            assert_eq!(row.dictionary_id, expected.dictionary_id());
        }
        let old = snapshot_page::Request { scope, ..request };
        assert!(service
            .dispatch(&old.encode(3).unwrap(), Eligibility::Allowed, |_| panic!(
                "stale page"
            ))
            .is_err());
        assert!(service
            .dispatch(
                &request.encode(4).unwrap(),
                Eligibility::Allowed,
                |_| panic!("closed")
            )
            .is_err());
        for eligibility in [Eligibility::Unknown, Eligibility::Sensitive] {
            let mut denied = Session::new(scope.session, scope.stamp.generation).unwrap();
            assert!(denied
                .dispatch(&start, eligibility, |_| panic!("denied query"))
                .is_err());
            assert!(denied
                .dispatch(&start, Eligibility::Allowed, |_| panic!("closed"))
                .is_err());
        }
        let mut service = Session::new(scope.session, scope.stamp.generation).unwrap();
        let wrong = Begin {
            scope: Scope {
                session: 10,
                ..scope
            },
            mode: begin.mode,
            raw: begin.raw.clone(),
        };
        assert!(service
            .dispatch(&wrong.encode(1).unwrap(), Eligibility::Allowed, |_| panic!(
                "wrong session"
            ))
            .is_err());
        let mut service = Session::new(scope.session, scope.stamp.generation).unwrap();
        service
            .dispatch(&start, Eligibility::Allowed, |q| {
                Ok(engine.query(q.scope.stamp.revision, &q.raw, q.mode))
            })
            .unwrap();
        assert!(service
            .dispatch(&begin.encode(2).unwrap(), Eligibility::Allowed, |_| panic!(
                "same revision"
            ))
            .is_err());

        // C2 consumes the same immutable snapshot and never trusts a row ID
        // supplied by the host. Q2 metadata is not an emitted selection page.
        use crate::selection::{Ack, Outcome, Receipt};
        use snapshot_service::Choice;
        for outcome in [
            Outcome::Applied,
            Outcome::NotApplied,
            Outcome::Indeterminate,
        ] {
            let mut service = Session::new(scope.session, scope.stamp.generation).unwrap();
            service
                .dispatch(&start, Eligibility::Allowed, |q| {
                    Ok(engine.query(q.scope.stamp.revision, &q.raw, q.mode))
                })
                .unwrap();
            service
                .dispatch(&request.encode(2).unwrap(), Eligibility::Allowed, |_| {
                    panic!("page")
                })
                .unwrap();
            let choice = Choice {
                scope: moved,
                index: 10,
            };
            let (response, event) = service
                .control(&choice.encode(3).unwrap(), Eligibility::Allowed)
                .unwrap();
            assert_eq!(Receipt::accept(&response, 3, 3).unwrap(), Receipt::Reserved);
            assert!(event.is_none());
            assert!(service.pending_deadline().is_some());
            let ack = Ack {
                selection_id: 3,
                outcome,
            };
            let (response, event) = service
                .control(&ack.encode(4).unwrap(), Eligibility::Allowed)
                .unwrap();
            assert_eq!(Receipt::accept(&response, 4, 3).unwrap(), Receipt::Recorded);
            let confirmed = event.unwrap();
            assert_eq!(confirmed.outcome, outcome);
            assert_eq!(confirmed.reservation.stamp(), set.stamp());
            assert_eq!(
                confirmed.reservation.item().dictionary_id(),
                original.items[1].dictionary_id()
            );
            assert_eq!(
                confirmed.reservation.item().candidate(),
                original.items[1].candidate()
            );
            assert!(service.pending_deadline().is_none());
            assert!(service
                .control(&ack.encode(5).unwrap(), Eligibility::Allowed)
                .is_err());
        }
        let mut service = Session::new(scope.session, scope.stamp.generation).unwrap();
        service
            .dispatch(&start, Eligibility::Allowed, |q| {
                Ok(engine.query(q.scope.stamp.revision, &q.raw, q.mode))
            })
            .unwrap();
        assert!(service
            .control(
                &Choice { scope, index: 0 }.encode(2).unwrap(),
                Eligibility::Allowed
            )
            .is_err());
        let mut service = Session::new(scope.session, scope.stamp.generation).unwrap();
        service
            .dispatch(&start, Eligibility::Allowed, |q| {
                Ok(engine.query(q.scope.stamp.revision, &q.raw, q.mode))
            })
            .unwrap();
        service
            .dispatch(&request.encode(2).unwrap(), Eligibility::Allowed, |_| {
                panic!("page")
            })
            .unwrap();
        assert!(service
            .control(
                &Choice {
                    scope: moved,
                    index: 8
                }
                .encode(3)
                .unwrap(),
                Eligibility::Allowed
            )
            .is_err());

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
        #[cfg(windows)]
        {
            use moxu_ui_spike::{
                navigation::{Key, Presentation},
                Orientation,
            };
            use presentation::{Event, Presenter};
            let token = Presentation {
                session: 9,
                revision: set.stamp().revision.get(),
                generation: u64::from(set.stamp().generation.get()),
                settings_revision: 1,
                version: 20,
            };
            let mut ui = Presenter::new(
                token,
                expected.total as u32,
                expected.truncated,
                Orientation::Horizontal,
                9,
                3,
            )
            .unwrap();
            let mut id = 100;
            let fill = |ui: &mut Presenter, id: &mut u64| {
                while let Some(frame) = ui.request(*id).unwrap() {
                    let request = snapshot_page::Request::decode(&frame).unwrap();
                    let reply = snapshot_page::reply(&frame, request.scope, &set).unwrap();
                    let ready = ui.accept(&reply).unwrap();
                    assert_eq!(ui.visible().is_some(), ready);
                    *id += 1;
                }
            };
            use key_policy::{Context as KeyContext, Modifiers, Phase, PhysicalKey, Press, Route};
            use moxu_core::{input::Eligibility, phonetic::ZhuyinLayout};
            let layout = ZhuyinLayout::default();
            let composing = KeyContext {
                phase: Phase::Composing,
                mode: InputMode::Zhuyin,
                layout: &layout,
                eligibility: Eligibility::Allowed,
                focused: true,
            };
            let selecting = KeyContext {
                phase: Phase::Selecting,
                ..composing
            };
            assert!(ui.visible().is_none());
            assert_eq!(ui.key(token, Key::Digit(1)).unwrap(), Event::Ignored);
            assert_eq!(
                ui.route_key(token, selecting, Press::plain(PhysicalKey::Text('1'))),
                Route::Host
            );
            fill(&mut ui, &mut id);
            assert_eq!(ui.visible().unwrap().1.len(), 9);
            assert!(keyboard::fixture_current_layout());
            let plain = Modifiers::default();
            let down = 0x0002_0001;
            let digit = Press::from_windows_key_down(0x31, down, plain, Some('1')).unwrap();
            assert_eq!(ui.route_key(token, composing, digit), Route::Composition);
            assert_eq!(
                ui.route_key(token, selecting, digit),
                Route::Candidate(Key::Digit(1))
            );
            let enter = Press::from_windows_key_down(0x0d, 0x001c_0001, plain, None).unwrap();
            assert_eq!(
                ui.route_key(token, selecting, enter),
                Route::Candidate(Key::Confirm)
            );
            for flags in [0x401c_0001, 0x001c_0002] {
                let repeated = Press::from_windows_key_down(0x0d, flags, plain, None).unwrap();
                assert!(repeated.repeat);
                assert_eq!(ui.route_key(token, selecting, repeated), Route::Host);
            }
            for flags in [0, 1, 0x801c_0001, 0x201c_0001] {
                assert!(Press::from_windows_key_down(0x0d, flags, plain, None).is_none());
            }
            for vk in [0x61, 0xe5, 0xe7, 0x10, 0x70] {
                assert!(Press::from_windows_key_down(vk, down, plain, Some('1')).is_none());
            }
            for translated in [None, Some('注'), Some('\n')] {
                assert!(Press::from_windows_key_down(0x31, down, plain, translated).is_none());
            }
            assert!(Press::from_windows_key_down(0x0d, down, plain, Some('1')).is_none());
            let control = Modifiers {
                control: true,
                ..plain
            };
            assert!(Press::from_windows_key_down(0x31, down, control, Some('1')).is_none());
            // Test callbacks are observational, only accepted down events
            // acquire a physical key. Candidate revisions are independent.
            use key_ownership::{Down, Ownership};
            let mut owned = Ownership::default();
            assert!(owned.begin(1));
            let confirm = Route::Candidate(Key::Confirm);
            let enter_down = 0x001c_0001;
            let enter_up = 0xc01c_0001;
            let repeated = Press {
                repeat: true,
                ..enter
            };
            for _ in 0..2 {
                assert_eq!(
                    owned.down(1, 0x0d, enter_down, Some((enter, confirm))),
                    Down::Offer(confirm)
                );
            }
            assert!(!owned.test_up(1, 0x0d, enter_up));
            assert!(!owned.up(1, 0x0d, enter_up));
            assert_eq!(
                owned.down(1, 0x0d, 0x401c_0001, Some((repeated, confirm))),
                Down::Host
            );
            assert!(owned.accept_down(1, 0x0d, enter_down, enter, confirm));
            assert_eq!(
                owned.down(1, 0x0d, enter_down, Some((enter, confirm))),
                Down::Suppress
            );
            assert_eq!(
                owned.down(1, 0x0d, 0x401c_0001, Some((repeated, Route::Composition))),
                Down::Suppress
            );
            assert!(!owned.test_up(1, 0x0d, 0xc11c_0001));
            assert!(owned.test_up(1, 0x0d, enter_up));
            assert!(owned.test_up(1, 0x0d, enter_up));
            assert!(owned.up(1, 0x0d, enter_up));
            assert!(!owned.up(1, 0x0d, enter_up));
            let arrow = Press::plain(PhysicalKey::Right);
            let movement = Route::Candidate(Key::Right);
            assert!(owned.accept_down(1, 0x27, 0x014d_0001, arrow, movement));
            let repeated = Press {
                repeat: true,
                ..arrow
            };
            assert_eq!(
                owned.down(1, 0x27, 0x414d_0001, Some((repeated, movement))),
                Down::Offer(movement)
            );
            assert_eq!(
                owned.down(1, 0x27, 0x414d_0001, Some((repeated, confirm))),
                Down::Suppress
            );
            owned.revoke();
            assert!(!owned.up(1, 0x27, 0xc14d_0001));
            assert!(!owned.begin(1));
            assert!(owned.begin(2));
            assert_eq!(
                owned.down(1, 0x0d, enter_down, Some((enter, confirm))),
                Down::Host
            );
            assert_eq!(
                owned.down(
                    2,
                    0x0d,
                    0x401c_0001,
                    Some((
                        Press {
                            repeat: true,
                            ..enter
                        },
                        confirm
                    ))
                ),
                Down::Host
            );
            assert!(!owned.accept_down(2, 0x0d, enter_down, enter, Route::Host));
            for digit in ['1', '2', '3', '4', '5', '6', '7', '8', '9', '0'] {
                assert_eq!(
                    ui.route_key(token, composing, Press::plain(PhysicalKey::Text(digit))),
                    Route::Composition
                );
            }
            for mode in [InputMode::Pinyin, InputMode::Auto] {
                let context = KeyContext { mode, ..composing };
                assert_eq!(
                    ui.route_key(token, context, Press::plain(PhysicalKey::Text('5'))),
                    Route::Composition
                );
                assert_eq!(
                    ui.route_key(token, context, Press::plain(PhysicalKey::Space)),
                    Route::Composition
                );
            }
            // Custom layout may move a phonetic symbol from a letter to
            // punctuation; only the configured physical layout is authority.
            let custom_keys = moxu_core::phonetic::LAYOUT_KEYS.replace('1', "!");
            let custom = ZhuyinLayout::from_keys(&custom_keys).unwrap();
            let custom_context = KeyContext {
                layout: &custom,
                ..composing
            };
            assert_eq!(
                ui.route_key(token, custom_context, Press::plain(PhysicalKey::Text('!'))),
                Route::Composition
            );
            assert_eq!(
                ui.route_key(token, custom_context, Press::plain(PhysicalKey::Text('1'))),
                Route::Host
            );
            for context in [
                KeyContext {
                    eligibility: Eligibility::Sensitive,
                    ..selecting
                },
                KeyContext {
                    eligibility: Eligibility::Unknown,
                    ..selecting
                },
                KeyContext {
                    focused: false,
                    ..selecting
                },
                KeyContext {
                    mode: InputMode::English,
                    ..selecting
                },
            ] {
                assert_eq!(
                    ui.route_key(token, context, Press::plain(PhysicalKey::Enter)),
                    Route::Host
                );
                assert_eq!(
                    ui.effective_hints(token, context),
                    key_policy::EffectiveHints::default()
                );
            }
            for modifiers in [
                Modifiers {
                    shift: true,
                    ..Default::default()
                },
                Modifiers {
                    control: true,
                    ..Default::default()
                },
                Modifiers {
                    alt: true,
                    ..Default::default()
                },
                Modifiers {
                    windows: true,
                    ..Default::default()
                },
                Modifiers {
                    altgr: true,
                    ..Default::default()
                },
            ] {
                assert_eq!(
                    ui.route_key(
                        token,
                        selecting,
                        Press {
                            key: PhysicalKey::Enter,
                            modifiers,
                            repeat: false
                        }
                    ),
                    Route::Host
                );
            }
            assert_eq!(
                ui.route_key(
                    token,
                    selecting,
                    Press {
                        repeat: true,
                        ..Press::plain(PhysicalKey::Enter)
                    }
                ),
                Route::Host
            );
            assert_eq!(
                ui.route_key(token, selecting, Press::plain(PhysicalKey::Space)),
                Route::Candidate(Key::Confirm)
            );
            assert_eq!(
                ui.route_key(token, selecting, Press::plain(PhysicalKey::Enter)),
                Route::Candidate(Key::Confirm)
            );
            assert_eq!(
                ui.route_key(token, composing, Press::plain(PhysicalKey::Space)),
                Route::Composition
            );
            assert_eq!(ui.effective_hints(token, composing).digits, 0);
            assert_eq!(ui.effective_hints(token, selecting).digits, 9);
            let basic = ui
                .model_with_hints(1, token, composing, key_policy::HintLevel::Basic)
                .unwrap()
                .unwrap();
            assert!(basic.hint_text().contains("↓ 展開"));
            assert!(basic.hint_text().contains("PgDn"));
            assert!(!basic.hint_text().contains("PgUp"));
            assert!(!basic.hint_text().contains("選字"));
            let full = ui
                .model_with_hints(2, token, selecting, key_policy::HintLevel::Full)
                .unwrap()
                .unwrap();
            assert!(full.hint_text().contains("1–9 選字"));
            assert!(full.hint_text().contains("Space/Enter"));
            assert!(full.hint_text().contains("PgDn"));
            let off = ui
                .model_with_hints(3, token, selecting, key_policy::HintLevel::Off)
                .unwrap()
                .unwrap();
            assert!(off.hint_text().is_empty());
            assert!(ui.effective_hints(token, composing).down);
            assert!(!ui.effective_hints(token, composing).up);
            assert_eq!(
                ui.route_key(token, composing, Press::plain(PhysicalKey::Down)),
                Route::Candidate(Key::Down)
            );
            // Use the same physical-key controller for actual navigation
            // and selection. Test callbacks must not advance the window.
            use host_keys::{Controller, Dispatch, KeyDown, Policy};
            let policy = Policy {
                epoch: 1,
                session: token.session,
                generation: token.generation,
                settings_revision: token.settings_revision,
                mode: composing.mode,
            };
            let mut controller = Controller::default();
            assert!(controller.begin(policy));
            let expand_key = KeyDown {
                token,
                vk: 0x28,
                flags: 0x0150_0001,
                press: Some(Press::plain(PhysicalKey::Down)),
            };
            assert_eq!(
                controller.test_down(&ui, policy, composing, expand_key),
                Down::Offer(Route::Candidate(Key::Down))
            );
            assert_eq!(ui.view().token, token);
            assert!(matches!(
                controller
                    .key_down(&mut ui, policy, composing, expand_key)
                    .unwrap(),
                Dispatch::Candidate(Event::Load(_))
            ));
            assert!(controller.key_up(policy, composing, 0x28, 0xc150_0001));
            assert!(ui.visible().is_none());
            assert_eq!(ui.key(token, Key::Confirm).unwrap(), Event::Ignored);
            fill(&mut ui, &mut id);
            assert_eq!(ui.visible().unwrap().1.len(), 27);
            let expanded = ui.view().token;
            assert!(ui.mouse_down(expanded, 0));
            assert!(matches!(
                ui.key(expanded, Key::Right).unwrap(),
                Event::Changed(_)
            ));
            assert_eq!(ui.mouse_up(expanded, 0).unwrap(), Event::Ignored);
            let active = ui.view().token;
            assert_eq!(
                ui.route_key(expanded, selecting, Press::plain(PhysicalKey::Text('2'))),
                Route::Host
            );
            assert_eq!(
                ui.effective_hints(expanded, selecting),
                key_policy::EffectiveHints::default()
            );
            assert_eq!(
                ui.route_key(active, selecting, Press::plain(PhysicalKey::Text('2'))),
                Route::Candidate(Key::Digit(2))
            );
            let digit_key = KeyDown {
                token: active,
                vk: 0x32,
                flags: 0x0003_0001,
                press: Some(Press::plain(PhysicalKey::Text('2'))),
            };
            let stale = KeyDown {
                token: expanded,
                ..digit_key
            };
            assert_eq!(
                controller.test_down(&ui, policy, selecting, stale),
                Down::Host
            );
            assert_eq!(
                controller
                    .key_down(&mut ui, policy, selecting, stale)
                    .unwrap(),
                Dispatch::Host
            );
            let Dispatch::Candidate(Event::Selected(selection, row)) = controller
                .key_down(&mut ui, policy, selecting, digit_key)
                .unwrap()
            else {
                panic!("active column selection");
            };
            let repeat = KeyDown {
                flags: 0x4003_0001,
                press: Some(Press {
                    repeat: true,
                    ..digit_key.press.unwrap()
                }),
                ..digit_key
            };
            assert_eq!(
                controller
                    .key_down(&mut ui, policy, selecting, repeat)
                    .unwrap(),
                Dispatch::Suppressed
            );
            assert!(controller.test_up(policy, selecting, 0x32, 0xc003_0001));
            assert!(controller.key_up(policy, selecting, 0x32, 0xc003_0001));
            assert!(!controller.key_up(policy, selecting, 0x32, 0xc003_0001));
            assert_eq!(selection.absolute_index, 10);
            let item = set.page(set.stamp(), 10, 1).unwrap();
            assert_eq!(&row.candidate, item.items[0].candidate());
            assert_eq!(row.dictionary_id, item.items[0].dictionary_id());
            assert!(ui.visible().is_none());
            assert_eq!(ui.key(active, Key::Confirm).unwrap(), Event::Ignored);

            // Actual settings Store: a new revision revokes an already
            // armed selection and a pending window, not just its colors.
            // The binding uses the saved default Auto, not the prior
            // explicit Zhuyin test context.
            let composing = KeyContext {
                mode: InputMode::Auto,
                ..composing
            };
            let selecting = KeyContext {
                mode: InputMode::Auto,
                ..selecting
            };
            let policy = Policy {
                mode: InputMode::Auto,
                ..policy
            };
            let store = std::sync::Arc::new(moxu_settings_spike::Store::default());
            let binding = settings_binding::Binding::capture(store.clone()).unwrap();
            let before = store.snapshot().unwrap();
            let bound_policy =
                Policy::from_settings(&binding, policy.epoch, policy.session, policy.generation)
                    .unwrap();
            assert_eq!(bound_policy, policy);
            assert!(!binding.preferences().unwrap().learning_requested);
            let mut configured = Presenter::from_settings(
                token,
                expected.total as u32,
                expected.truncated,
                &before,
                3,
            )
            .unwrap();
            fill(&mut configured, &mut id);
            let system = presentation::SystemAppearance {
                palette: moxu_ui_spike::appearance::Palette::LIGHT,
                high_contrast: false,
            };
            let model = configured
                .model_from_settings(4, token, selecting, &before, system)
                .unwrap()
                .unwrap();
            assert_eq!(model.appearance().font_dip(), 18);
            assert!(configured.mouse_down(token, 0));
            let mut controller = Controller::default();
            assert!(controller.begin_bound(policy, &binding));
            let compose_key = KeyDown {
                token,
                vk: 0x31,
                flags: 0x0002_0001,
                press: Some(Press::plain(PhysicalKey::Text('1'))),
            };
            assert!(!controller.accept_composition(policy, composing, compose_key));
            assert_eq!(
                controller
                    .key_down(&mut configured, policy, composing, compose_key)
                    .unwrap(),
                Dispatch::Composition(compose_key.press.unwrap())
            );
            assert!(!controller.test_up(policy, composing, 0x31, 0xc002_0001));
            assert!(controller.accept_composition(policy, composing, compose_key));
            assert!(!controller.accept_composition(policy, composing, compose_key));
            assert!(controller.test_up(policy, composing, 0x31, 0xc002_0001));
            assert!(controller.key_up(policy, composing, 0x31, 0xc002_0001));
            assert_eq!(
                controller
                    .key_down(&mut configured, policy, composing, compose_key)
                    .unwrap(),
                Dispatch::Composition(compose_key.press.unwrap())
            );
            assert!(store.reload_bytes(
                b"schema = 1\nmode = 'auto'\norientation = 'vertical'\npage_size = 16\nfont_size = 12\ntheme = 'dark'\ndensity = 'compact'\nhints = 'off'\naccent = '#4779B8'\nlearning = false\ntranslation = false\n"
            ).unwrap());
            let after = store.snapshot().unwrap();
            assert!(binding.current().is_err());
            assert!(!controller.test_up(policy, composing, 0x31, 0xc002_0001));
            assert!(!controller.accept_composition(policy, composing, compose_key));
            let fresh_binding = settings_binding::Binding::capture(store.clone()).unwrap();
            let changed_policy = Policy::from_settings(
                &fresh_binding,
                policy.epoch + 1,
                policy.session,
                policy.generation,
            )
            .unwrap();
            assert_eq!(changed_policy.settings_revision, after.revision);
            assert_eq!(
                controller
                    .key_down(&mut configured, policy, composing, compose_key)
                    .unwrap(),
                Dispatch::Host
            );
            assert!(!controller.test_up(policy, composing, 0x31, 0xc002_0001));
            assert!(configured
                .model_from_settings(5, token, selecting, &after, system)
                .unwrap()
                .is_none());
            assert_eq!(configured.mouse_up(token, 0).unwrap(), Event::Ignored);
            assert!(configured.request(id).unwrap().is_none());
            assert!(Presenter::from_settings(
                token,
                expected.total as u32,
                expected.truncated,
                &after,
                3
            )
            .is_err());
            let fresh = Presentation {
                settings_revision: after.revision,
                version: 100,
                ..token
            };
            let mut configured = Presenter::from_settings(
                fresh,
                expected.total as u32,
                expected.truncated,
                &after,
                3,
            )
            .unwrap();
            fill(&mut configured, &mut id);
            let model = configured
                .model_from_settings(6, fresh, selecting, &after, system)
                .unwrap()
                .unwrap();
            assert_eq!(configured.view().orientation, Orientation::Vertical);
            assert_eq!(configured.view().rows, 9);
            assert_eq!(model.appearance().font_dip(), 12);
            assert_eq!(model.appearance().row_dip(), 18);
            assert_eq!(
                model.appearance().palette(),
                moxu_ui_spike::appearance::Palette::DARK
                    .with_accent(moxu_ui_spike::appearance::Rgb(71, 121, 184))
            );
            assert!(model.hint_text().is_empty());
            let high_contrast = presentation::SystemAppearance {
                high_contrast: true,
                ..system
            };
            let model = configured
                .model_from_settings(7, fresh, selecting, &after, high_contrast)
                .unwrap()
                .unwrap();
            assert_eq!(model.appearance().palette(), system.palette);
            let mut bad = Presenter::new(
                token,
                expected.total as u32,
                expected.truncated,
                Orientation::Vertical,
                9,
                3,
            )
            .unwrap();
            let frame = bad.request(id).unwrap().unwrap();
            let request = snapshot_page::Request::decode(&frame).unwrap();
            let mut reply = snapshot_page::reply(&frame, request.scope, &set).unwrap();
            reply.request_id += 1;
            assert!(bad.accept(&reply).is_err());
            assert!(bad.visible().is_none());
            assert!(bad.request(id + 1).unwrap().is_none());
        }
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
