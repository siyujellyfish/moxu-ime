//! Disposable actual TSF synthetic-document bridge. The callback receives
//! the owned service reservation exactly once, only after the authenticated
//! fixture reports Applied and its independent document assertions succeed.
use crate::{
    query::snapshot_service::Confirmed,
    selection,
    server::{current_sid, AnyResult, ChildGuard, Pipe, NORMAL},
    Frame,
};
use moxu_core::{input::InputMode, lexicon::Lexicon};
use std::{
    path::Path,
    process::Command,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// Identical independently loaded settings for the disposable Runtime
/// fixture on both sides. This is not a user consent or privacy authority.
pub const RUNTIME_SETTINGS: &[u8] = b"schema = 1\nmode = 'pinyin'\norientation = 'horizontal'\npage_size = 9\nfont_size = 18\nlearning = true\ntranslation = false\n";

pub fn run(executable: &Path, confirm: impl FnOnce(Confirmed) -> AnyResult<()>) -> AnyResult<()> {
    let sid = current_sid()?;
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let name = format!(r"\\.\pipe\MoXu-spike-{}-{stamp}", std::process::id());
    let mut pipe = Pipe::create(&name, &sid)?;
    let mut child = ChildGuard(
        Command::new(executable)
            .arg("bridge")
            .arg(&name)
            .arg(std::process::id().to_string())
            .spawn()?,
    );
    pipe.connect()?;
    pipe.verify_client(child.0.id())?;
    // Both sides use the original synthetic fixture. The service
    // holds the immutable set and its real dictionary identity.
    use crate::query::{snapshot_page, snapshot_service};
    use moxu_core::{input::Eligibility, snapshot::VersionedEngine};
    let lex = Lexicon::from_tsv(include_str!("../../../resources/fixtures/lexicon.tsv"))?;
    let generation = std::num::NonZeroU32::new(7).unwrap();
    let engine = VersionedEngine::from_lexicon(generation, lex, &[]);
    let mut session = snapshot_service::Session::new(1, generation)?;
    pipe.reset_deadline(NORMAL);
    let request = Frame::read_from(&mut pipe)?;
    let begin = snapshot_service::Begin::decode(&request)?;
    assert_eq!(request.request_id, 4);
    assert_eq!(begin.raw, "ming");
    assert_eq!(begin.mode, InputMode::Pinyin);
    let initial = session.dispatch(&request, Eligibility::Allowed, |q| {
        Ok(engine.query(q.scope.stamp.revision, &q.raw, q.mode))
    })?;
    std::thread::sleep(Duration::from_millis(150));
    initial.write_to(&mut pipe)?;
    pipe.reset_deadline(NORMAL);
    let request = Frame::read_from(&mut pipe)?;
    let page = snapshot_page::Request::decode(&request)?;
    assert_eq!(request.request_id, 5);
    assert_eq!(page.scope, begin.scope);
    session
        .dispatch(&request, Eligibility::Allowed, |_| {
            panic!("paging re-queried engine")
        })?
        .write_to(&mut pipe)?;
    pipe.reset_deadline(NORMAL);
    let request = Frame::read_from(&mut pipe)?;
    let choice = snapshot_service::Choice::decode(&request)?;
    assert_eq!(request.request_id, 6);
    assert_eq!(choice.scope, page.scope);
    assert_eq!(choice.index, 1);
    let (reservation, event) = session.control(&request, Eligibility::Allowed)?;
    assert!(event.is_none());
    assert_eq!(
        selection::Receipt::accept(&reservation, 6, 6)?,
        selection::Receipt::Reserved
    );
    pipe.cap_deadline(
        session
            .pending_deadline()
            .ok_or("missing reservation deadline")?,
    );
    std::thread::sleep(Duration::from_millis(150));
    reservation.write_to(&mut pipe)?;
    pipe.reset_deadline(NORMAL);
    pipe.cap_deadline(
        session
            .pending_deadline()
            .ok_or("missing reservation deadline")?,
    );
    let request = Frame::read_from(&mut pipe)?;
    assert_eq!(request.request_id, 7);
    let ack = selection::Ack::decode(&request)?;
    assert_eq!(ack.selection_id, 6);
    assert_eq!(ack.outcome, selection::Outcome::Applied);
    let (recorded, event) = session.control(&request, Eligibility::Allowed)?;
    assert_eq!(
        selection::Receipt::accept(&recorded, 7, 6)?,
        selection::Receipt::Recorded
    );
    let confirmed = event.ok_or("missing confirmed reservation")?;
    assert_eq!(confirmed.outcome, selection::Outcome::Applied);
    assert_eq!(confirmed.reservation.stamp(), begin.scope.stamp);
    assert_eq!(confirmed.reservation.item().candidate().surface, "名");
    let expected = engine.query(begin.scope.stamp.revision, &begin.raw, begin.mode);
    let expected = expected
        .page(begin.scope.stamp, 1, 1)
        .ok_or("expected row")?;
    assert!(confirmed.reservation.item().dictionary_id().is_some());
    assert_eq!(
        confirmed.reservation.item().dictionary_id(),
        expected.items[0].dictionary_id()
    );
    assert!(session.pending_deadline().is_none());
    session.revoke();
    recorded.write_to(&mut pipe)?;
    assert!(child.0.wait()?.success());
    confirm(confirmed)?;
    println!("Verified child TSF fixture completed actual document commit and Applied wire receipt: PASS");
    Ok(())
}

/// Separate authenticated endpoint for the retained COM/HWND controller.
/// Only the synthetic host is allowed; no arbitrary client, real application
/// or user database. The service owns its candidate snapshot and reservation.
pub fn run_retained(
    executable: &Path,
    confirm: impl FnOnce(Confirmed) -> AnyResult<()>,
) -> AnyResult<()> {
    use crate::query::{snapshot_page, snapshot_service};
    use moxu_core::{input::Eligibility, snapshot::VersionedEngine};
    let sid = current_sid()?;
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let name = format!(
        r"\\.\pipe\MoXu-spike-retained-{}-{stamp}",
        std::process::id()
    );
    let mut pipe = Pipe::create(&name, &sid)?;
    let mut child = ChildGuard(
        Command::new(executable)
            .arg("retained-bridge")
            .arg(&name)
            .arg(std::process::id().to_string())
            .spawn()?,
    );
    pipe.connect()?;
    pipe.verify_client(child.0.id())?;
    let generation = std::num::NonZeroU32::new(7).unwrap();
    let lex = Lexicon::from_tsv("pinyin\tming\t命\t100")?;
    let engine = VersionedEngine::from_lexicon(generation, lex, &[]);
    let mut session = snapshot_service::Session::new(2, generation)?;
    pipe.reset_deadline(NORMAL);
    let request = Frame::read_from(&mut pipe)?;
    let begin = snapshot_service::Begin::decode(&request)?;
    assert_eq!(request.request_id, 1);
    assert_eq!(begin.raw, "ming");
    assert_eq!(begin.scope.session, 2);
    assert_eq!(begin.scope.stamp.revision.get(), 5);
    assert_eq!(begin.scope.stamp.generation, generation);
    assert_ne!(begin.mode, InputMode::English);
    let expected = engine.query(begin.scope.stamp.revision, &begin.raw, begin.mode);
    session
        .dispatch(&request, Eligibility::Allowed, |q| {
            Ok(engine.query(q.scope.stamp.revision, &q.raw, q.mode))
        })?
        .write_to(&mut pipe)?;
    pipe.reset_deadline(NORMAL);
    let request = Frame::read_from(&mut pipe)?;
    let page = snapshot_page::Request::decode(&request)?;
    assert_eq!(request.request_id, 2);
    assert_eq!(page.scope, begin.scope);
    assert_eq!(page.offset, 0);
    session
        .dispatch(&request, Eligibility::Allowed, |_| {
            panic!("retained paging re-queried engine")
        })?
        .write_to(&mut pipe)?;
    pipe.reset_deadline(NORMAL);
    let request = Frame::read_from(&mut pipe)?;
    let choice = snapshot_service::Choice::decode(&request)?;
    assert_eq!(request.request_id, 3);
    assert_eq!(choice.scope, page.scope);
    let expected = expected
        .page(begin.scope.stamp, choice.index as usize, 1)
        .ok_or("expected retained row")?;
    assert_eq!(expected.items[0].candidate().surface, "命");
    let (reserved, event) = session.control(&request, Eligibility::Allowed)?;
    assert!(event.is_none());
    assert_eq!(
        selection::Receipt::accept(&reserved, 3, 3)?,
        selection::Receipt::Reserved
    );
    pipe.cap_deadline(
        session
            .pending_deadline()
            .ok_or("missing retained deadline")?,
    );
    reserved.write_to(&mut pipe)?;
    pipe.reset_deadline(NORMAL);
    pipe.cap_deadline(
        session
            .pending_deadline()
            .ok_or("missing retained deadline")?,
    );
    let request = Frame::read_from(&mut pipe)?;
    assert_eq!(request.request_id, 4);
    let ack = selection::Ack::decode(&request)?;
    assert_eq!(ack.selection_id, 3);
    println!("RETAINED_ACK outcome={:?}", ack.outcome);
    let (recorded, event) = session.control(&request, Eligibility::Allowed)?;
    assert_eq!(
        selection::Receipt::accept(&recorded, 4, 3)?,
        selection::Receipt::Recorded
    );
    let confirmed = event.ok_or("missing retained confirmation")?;
    assert_eq!(confirmed.outcome, ack.outcome);
    assert_eq!(confirmed.reservation.stamp(), begin.scope.stamp);
    assert_eq!(confirmed.reservation.item().candidate().surface, "命");
    assert!(confirmed.reservation.item().dictionary_id().is_some());
    assert_eq!(
        confirmed.reservation.item().dictionary_id(),
        expected.items[0].dictionary_id()
    );
    assert!(session.pending_deadline().is_none());
    session.revoke();
    recorded.write_to(&mut pipe)?;
    // The child performs another local preedit/cancel, then closes its
    // worker. No further query or receipt is allowed on this connection.
    pipe.reset_deadline(NORMAL);
    let error = Frame::read_from(&mut pipe).expect_err("unexpected retained frame");
    assert!(matches!(
        error.kind(),
        std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::UnexpectedEof
    ));
    // Let a truthful NotApplied/Indeterminate receipt finish and allow
    // the child's terminal diagnostic to reach CI. Never learn or mark
    // success from a failed outcome, even if the child exits cleanly.
    let status = child.0.wait()?;
    if confirmed.outcome != selection::Outcome::Applied || !status.success() {
        return Err("retained fixture did not complete an applied edit".into());
    }
    confirm(confirmed)?;
    println!("Verified retained COM/HWND child and authenticated Q2/P2/C2/A1 receipt: PASS");
    Ok(())
}
