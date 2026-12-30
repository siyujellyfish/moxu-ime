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

pub fn run(
    executable: &Path,
    confirm: impl FnOnce(Confirmed) -> AnyResult<()>,
) -> AnyResult<()> {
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
    use moxu_core::{input::Eligibility, snapshot::VersionedEngine};
    use crate::query::{snapshot_page, snapshot_service};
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
