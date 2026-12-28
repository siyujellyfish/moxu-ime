//! Test-only adapter. The service owns the policy and exact immutable dictionary.
//! No IPC peer may supply its own candidate ID or opt-in decision.
use moxu_core::lexicon::{Lexicon, Mode};
use moxu_ipc_spike::{
    paging,
    selection::{Ack, Choice, ConfirmedSelection, Outcome, Receipt, Session},
};
use moxu_learning_spike::{CandidateId, Context, Learning};

#[derive(Clone, Copy)]
struct Policy {
    enabled: bool,
    context: Context,
    generation: u32,
    revision: u64,
    day: u32,
}

fn record(
    learning: &mut Learning,
    event: ConfirmedSelection,
    initial: Policy,
    current: Policy,
) -> Result<bool, moxu_learning_spike::Error> {
    if event.outcome() != Outcome::Applied
        || !initial.enabled
        || !current.enabled
        || initial.context != Context::Allowed
        || current.context != Context::Allowed
        || initial.generation != current.generation
        || initial.revision != current.revision
        || event.generation() != u64::from(initial.generation)
        || event.revision() != initial.revision
    {
        return Ok(false);
    }
    learning.record(
        true,
        current.context,
        CandidateId {
            generation: current.generation,
            id: event.candidate(),
        },
        current.day.max(initial.day),
    )
}

fn fixture() -> Lexicon {
    Lexicon::from_tsv("pinyin\tming\t命\t100\npinyin\tming\t名\t80").unwrap()
}

fn event(lex: &Lexicon, outcome: Outcome) -> ConfirmedSelection {
    let mut session = Session::new(7).unwrap();
    let q = paging::Request {
        revision: 2,
        generation: 7,
        mode: Mode::Pinyin,
        key: "ming".into(),
        offset: 0,
        limit: 16,
    };
    session.page(&q.encode(1).unwrap(), lex).unwrap();
    let choice = Choice {
        revision: 2,
        generation: 7,
        page_id: 1,
        offset: 0,
        index: 1,
    };
    let (response, result) = session
        .control_with_outcome(&choice.encode(2).unwrap())
        .unwrap();
    assert_eq!(Receipt::accept(&response, 2, 2).unwrap(), Receipt::Reserved);
    assert!(result.is_none());
    let ack = Ack {
        selection_id: 2,
        outcome,
    };
    let (response, event) = session
        .control_with_outcome(&ack.encode(3).unwrap())
        .unwrap();
    assert_eq!(Receipt::accept(&response, 3, 2).unwrap(), Receipt::Recorded);
    assert!(session
        .control_with_outcome(&ack.encode(4).unwrap())
        .unwrap()
        .1
        .is_none());
    event.unwrap()
}

#[test]
fn accepted_applied_report_records_one_stable_id_and_denials_do_not_learn() {
    let lex = fixture();
    let root = std::env::temp_dir().join(format!("moxu-confirmed-learning-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("fixture.sqlite");
    let id = CandidateId {
        generation: 7,
        id: lex
            .entry_id(lex.lookup(Mode::Pinyin, "ming", 2)[1])
            .unwrap(),
    };
    let policy = Policy {
        enabled: true,
        context: Context::Allowed,
        generation: 7,
        revision: 2,
        day: 100,
    };
    {
        let mut learning = Learning::open(&path).unwrap();
        for outcome in [Outcome::NotApplied, Outcome::Indeterminate] {
            assert!(!record(&mut learning, event(&lex, outcome), policy, policy).unwrap());
        }
        for denied in [
            Policy {
                enabled: false,
                ..policy
            },
            Policy {
                context: Context::Sensitive,
                ..policy
            },
            Policy {
                context: Context::Unknown,
                ..policy
            },
            Policy {
                generation: 8,
                ..policy
            },
            Policy {
                revision: 3,
                ..policy
            },
        ] {
            assert!(!record(&mut learning, event(&lex, Outcome::Applied), policy, denied).unwrap());
            assert!(!record(&mut learning, event(&lex, Outcome::Applied), denied, policy).unwrap());
        }
        assert_eq!(learning.score(true, Context::Allowed, id, 100).unwrap(), 0);
        assert!(record(&mut learning, event(&lex, Outcome::Applied), policy, policy).unwrap());
    }
    {
        let learning = Learning::open(&path).unwrap();
        assert_eq!(learning.score(true, Context::Allowed, id, 100).unwrap(), 1);
        let first = CandidateId {
            generation: 7,
            id: lex
                .entry_id(lex.lookup(Mode::Pinyin, "ming", 2)[0])
                .unwrap(),
        };
        assert_eq!(
            learning.score(true, Context::Allowed, first, 100).unwrap(),
            0
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}
