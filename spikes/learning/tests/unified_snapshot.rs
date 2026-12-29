//! One cross-module regression for the formal immutable candidate API.
use moxu_core::{
    input::{Eligibility, InputMode},
    language::Context as LanguageContext,
    lexicon::Lexicon,
    snapshot::VersionedEngine,
};
use moxu_learning_spike::{
    ranking::{CommitOutcome, CommitPolicy},
    CandidateId, Context, Learning,
};
use std::num::{NonZeroU32, NonZeroU64};

#[test]
fn unified_snapshot_learning_only_after_verified_outcome() {
    let lex = Lexicon::from_tsv("pinyin\tming\t命\t100\npinyin\tming\t名\t99").unwrap();
    let generation = NonZeroU32::new(7).unwrap();
    let engine = VersionedEngine::from_lexicon(generation, lex, &[]);
    let root = std::env::temp_dir().join(format!("moxu-unified-learning-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let mut db = Learning::open(&root.join("learn.sqlite")).unwrap();
    let context = LanguageContext::default();
    let mut clock = 0;
    for (rev, outcome, eligibility, enabled) in [
        (1, CommitOutcome::NotApplied, Eligibility::Allowed, true),
        (2, CommitOutcome::Indeterminate, Eligibility::Allowed, true),
        (3, CommitOutcome::Applied, Eligibility::Sensitive, true),
        (4, CommitOutcome::Applied, Eligibility::Allowed, false),
        (5, CommitOutcome::Applied, Eligibility::Allowed, true),
        (6, CommitOutcome::Applied, Eligibility::Allowed, true),
    ] {
        let set = engine.query(NonZeroU64::new(rev).unwrap(), "ming", InputMode::Pinyin);
        let stamp = set.stamp();
        let page = set.page(stamp, 0, 9).unwrap();
        let index = page
            .items
            .iter()
            .position(|item| item.candidate().surface == "名")
            .unwrap();
        let initial = CommitPolicy {
            stamp,
            enabled: true,
            eligibility: Eligibility::Allowed,
            day: 100,
        };
        let current = CommitPolicy {
            enabled,
            eligibility,
            ..initial
        };
        let reservation = set.reserve(stamp, index).unwrap();
        assert_eq!(
            db.confirm_reservation(reservation, initial, current, outcome)
                .unwrap(),
            rev >= 5
        );
    }
    let scores = db
        .scores(true, Context::Allowed, generation.get(), 100, &mut clock)
        .unwrap()
        .unwrap();
    let weights = scores.personalization(generation, 100).unwrap();
    let query = |rev, eligibility, weights| {
        engine.query_personalized(
            NonZeroU64::new(rev).unwrap(),
            "ming",
            InputMode::Pinyin,
            &context,
            eligibility,
            weights,
        )
    };
    let base = query(7, Eligibility::Allowed, None).unwrap();
    assert_eq!(
        base.page(base.stamp(), 0, 9).unwrap().items[0]
            .candidate()
            .surface,
        "命"
    );
    let promoted = query(8, Eligibility::Allowed, Some(&weights)).unwrap();
    let page = promoted.page(promoted.stamp(), 0, 9).unwrap();
    assert_eq!(page.items[0].candidate().surface, "名");
    let row = page.items[0].dictionary_id().unwrap().row.get();
    assert_eq!(
        db.score(
            true,
            Context::Allowed,
            CandidateId {
                generation: 7,
                id: row
            },
            100
        )
        .unwrap(),
        2
    );
    assert_eq!(page.items.last().unwrap().candidate().surface, "ming");
    let sensitive = query(9, Eligibility::Sensitive, Some(&weights)).unwrap();
    assert_eq!(sensitive.page(sensitive.stamp(), 0, 9).unwrap().total, 0);
    let next = VersionedEngine::from_lexicon(
        NonZeroU32::new(8).unwrap(),
        Lexicon::from_tsv("pinyin\tming\t命\t100").unwrap(),
        &[],
    );
    assert!(next
        .query_personalized(
            NonZeroU64::new(1).unwrap(),
            "ming",
            InputMode::Pinyin,
            &context,
            Eligibility::Allowed,
            Some(&weights)
        )
        .is_err());
    let later = db
        .scores(true, Context::Allowed, 7, 114, &mut clock)
        .unwrap()
        .unwrap()
        .personalization(generation, 114)
        .unwrap();
    let decayed = query(10, Eligibility::Allowed, Some(&later)).unwrap();
    assert_eq!(
        decayed.page(decayed.stamp(), 0, 9).unwrap().items[0]
            .candidate()
            .surface,
        "命"
    );
    drop(db);
    std::fs::remove_dir_all(root).unwrap();
}
