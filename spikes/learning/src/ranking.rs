//! Worker-built ranking snapshots; no SQLite calls while paging or selecting.
use crate::{decay, CandidateId, Context, Error, Learning, Result, MAX_DAY, MAX_ROWS};
use moxu_core::{
    input::Eligibility,
    lexicon::{Lexicon, Mode},
    snapshot::{Personalization, Reservation, Stamp},
};
use rusqlite::params;
use std::{collections::BTreeMap, num::NonZeroU32};

const MAX_GROUP: usize = 4096;
const MAX_PAGE: usize = 16;
const MAX_KEY: usize = 64;

pub struct Scores {
    generation: u32,
    day: u32,
    values: BTreeMap<u32, u32>,
}

impl Scores {
    /// Convert worker-owned aggregates into the formal unified core input.
    /// Generation stays bound, and the current high-water day must match.
    pub fn personalization(&self, generation: NonZeroU32, day: u32) -> Result<Personalization> {
        if generation.get() != self.generation || day != self.day {
            return Err(Error::Invalid);
        }
        let rows = self
            .values
            .iter()
            .map(|(&row, &boost)| {
                NonZeroU32::new(row)
                    .map(|row| (row, boost))
                    .ok_or(Error::Invalid)
            })
            .collect::<Result<Vec<_>>>()?;
        Personalization::new(generation, rows).map_err(|_| Error::Invalid)
    }
}

/// Service-owned policy captured at reservation and checked at acknowledgment.
/// The authenticated service must independently bind the session/host outcome.
#[derive(Clone, Copy)]
pub struct CommitPolicy {
    pub stamp: Stamp,
    pub enabled: bool,
    pub eligibility: Eligibility,
    pub day: u32,
}

/// Only a verified Applied receipt may be mapped to Applied by the service.
/// No host writes or IPC authentication are performed by this module.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CommitOutcome {
    Applied,
    NotApplied,
    Indeterminate,
}

impl Learning {
    /// Consume a formal reservation exactly once, without taking a candidate
    /// ID from the peer. A rejected/uncertain receipt cannot be retried here.
    pub fn confirm_reservation(
        &mut self,
        reservation: Reservation,
        initial: CommitPolicy,
        current: CommitPolicy,
        outcome: CommitOutcome,
    ) -> Result<bool> {
        if outcome != CommitOutcome::Applied
            || !initial.enabled
            || !current.enabled
            || initial.eligibility != Eligibility::Allowed
            || current.eligibility != Eligibility::Allowed
        {
            return Ok(false);
        }
        if initial.stamp != current.stamp || reservation.stamp() != current.stamp {
            return Err(Error::Invalid);
        }
        let Some(id) = reservation.item().dictionary_id() else {
            return Ok(false);
        };
        self.record(
            true,
            Context::Allowed,
            CandidateId {
                generation: id.generation.get(),
                id: id.row.get(),
            },
            current.day.max(initial.day),
        )
    }

    /// Load only bounded aggregate IDs on the worker. A caller-provided
    /// high-water day prevents score revival during this worker's lifetime.
    /// Persisting that clock across restarts is a separate policy.
    pub fn scores(
        &self,
        enabled: bool,
        context: Context,
        generation: u32,
        day: u32,
        high_water_day: &mut u32,
    ) -> Result<Option<Scores>> {
        if !enabled || context != Context::Allowed {
            return Ok(None);
        }
        let day = day.max(*high_water_day);
        if generation == 0 || day > MAX_DAY {
            return Err(Error::Invalid);
        }
        let mut stmt = self.db.prepare(
            "SELECT candidate,count,day FROM learned WHERE generation=?1 ORDER BY candidate LIMIT ?2",
        )?;
        let mut rows = stmt.query(params![generation, MAX_ROWS + 1])?;
        let mut values = BTreeMap::new();
        let mut count = 0;
        while let Some(row) = rows.next()? {
            count += 1;
            if count > MAX_ROWS {
                return Err(Error::Invalid);
            }
            let id: u32 = row.get(0)?;
            let n: u32 = row.get(1)?;
            let last: u32 = row.get(2)?;
            if id == 0 || n == 0 || n > crate::MAX_COUNT || last > MAX_DAY {
                return Err(Error::Invalid);
            }
            let value = decay(n, last, day);
            if value != 0 {
                values.insert(id, value);
            }
        }
        *high_water_day = day;
        Ok(Some(Scores {
            generation,
            day,
            values,
        }))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct RankedItem {
    pub id: CandidateId,
    pub surface: String,
    pub base: u32,
    pub boost: u32,
}

#[derive(Clone, Copy)]
pub struct Scope {
    pub generation: u32,
    pub revision: u64,
    pub enabled: bool,
    pub context: Context,
    pub day: u32,
}

/// Phase 2 exact-key compatibility fixture. New service code uses CandidateSet.
pub struct RankedSet {
    generation: u32,
    revision: u64,
    day: u32,
    learning_enabled: bool,
    items: Vec<RankedItem>,
}

impl RankedSet {
    /// Explicit phonetic exact-key ranking only. The caller owns the resource
    /// generation and must never reuse it for a different dictionary.
    /// A large group returns an error so caller can use ordinary paging.
    pub fn build(
        lex: &Lexicon,
        mode: Mode,
        key: &str,
        scope: Scope,
        scores: Option<&Scores>,
    ) -> Result<Self> {
        let Scope {
            generation,
            revision,
            enabled,
            context,
            day,
        } = scope;
        if context != Context::Allowed
            || generation == 0
            || revision == 0
            || day > MAX_DAY
            || !matches!(mode, Mode::Zhuyin | Mode::Pinyin)
            || key.is_empty()
            || key.len() > MAX_KEY
            || !key.is_ascii()
            || key.bytes().any(|b| b.is_ascii_control())
        {
            return Err(Error::Invalid);
        }
        let scores = if enabled { scores } else { None };
        if scores.is_some_and(|s| s.generation != generation || s.day != day) {
            return Err(Error::Invalid);
        }
        let mut offset = 0;
        let mut items = Vec::new();
        loop {
            let page = lex.lookup_page(mode, key, offset, 64);
            if page.total > MAX_GROUP {
                return Err(Error::Invalid);
            }
            for e in page.entries {
                let id = lex.entry_id(e).ok_or(Error::Invalid)?;
                let boost = scores.and_then(|s| s.values.get(&id)).copied().unwrap_or(0);
                items.push(RankedItem {
                    id: CandidateId { generation, id },
                    surface: e.surface.clone(),
                    base: e.score,
                    boost,
                });
            }
            match page.next_offset {
                Some(next) => offset = next,
                None => break,
            }
        }
        items.sort_unstable_by(|a, b| {
            (b.base + b.boost)
                .cmp(&(a.base + a.boost))
                .then_with(|| b.base.cmp(&a.base))
                .then_with(|| a.surface.cmp(&b.surface))
        });
        Ok(Self {
            generation,
            revision,
            day,
            learning_enabled: enabled,
            items,
        })
    }

    pub fn total(&self) -> usize {
        self.items.len()
    }

    /// Only the current revision and resource can use a page.
    pub fn page(&self, scope: Scope, offset: usize, limit: usize) -> Result<&[RankedItem]> {
        if scope.context != Context::Allowed
            || scope.enabled != self.learning_enabled
            || scope.generation != self.generation
            || scope.revision != self.revision
            || scope.day != self.day
            || offset > self.items.len()
        {
            return Err(Error::Invalid);
        }
        let end = offset
            .saturating_add(limit.min(MAX_PAGE))
            .min(self.items.len());
        Ok(&self.items[offset..end])
    }

    /// Consume one ranked set after a caller-confirmed host edit.
    /// No host write here. Never retry uncertain edits or reuse a set.
    pub fn confirm(
        self,
        learning: &mut Learning,
        scope: Scope,
        index: usize,
        host_confirmed: bool,
    ) -> Result<bool> {
        let Scope {
            generation,
            revision,
            enabled,
            context,
            day,
        } = scope;
        if !self.learning_enabled || !enabled || context != Context::Allowed || !host_confirmed {
            return Ok(false);
        }
        if generation != self.generation || revision != self.revision || day != self.day {
            return Err(Error::Invalid);
        }
        let item = self.items.get(index).ok_or(Error::Invalid)?;
        learning.record(true, context, item.id, self.day)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn scope(generation: u32, revision: u64, enabled: bool, context: Context, day: u32) -> Scope {
        Scope {
            generation,
            revision,
            enabled,
            context,
            day,
        }
    }

    fn fixture() -> Lexicon {
        Lexicon::from_tsv("pinyin\tming\t命\t100\npinyin\tming\t名\t90\npinyin\tming\t明\t80")
            .unwrap()
    }

    #[test]
    fn confirmed_selection_changes_rank_and_decay_restores_base_order() {
        let lex = fixture();
        let mut learning = Learning::init(Connection::open_in_memory().unwrap()).unwrap();
        let mut clock = 0;
        for revision in 1..=12 {
            let scores = learning
                .scores(true, Context::Allowed, 7, 100, &mut clock)
                .unwrap();
            let set = RankedSet::build(
                &lex,
                Mode::Pinyin,
                "ming",
                scope(7, revision, true, Context::Allowed, 100),
                scores.as_ref(),
            )
            .unwrap();
            let index = set
                .page(scope(7, revision, true, Context::Allowed, 100), 0, 16)
                .unwrap()
                .iter()
                .position(|e| e.surface == "名")
                .unwrap();
            assert!(set
                .confirm(
                    &mut learning,
                    scope(7, revision, true, Context::Allowed, 100),
                    index,
                    true
                )
                .unwrap());
        }
        let scores = learning
            .scores(true, Context::Allowed, 7, 100, &mut clock)
            .unwrap();
        let set = RankedSet::build(
            &lex,
            Mode::Pinyin,
            "ming",
            scope(7, 20, true, Context::Allowed, 100),
            scores.as_ref(),
        )
        .unwrap();
        assert_eq!(
            set.page(scope(7, 20, true, Context::Allowed, 100), 0, 16)
                .unwrap()[0]
                .surface,
            "名"
        );
        let scores = learning
            .scores(true, Context::Allowed, 7, 107, &mut clock)
            .unwrap();
        let set = RankedSet::build(
            &lex,
            Mode::Pinyin,
            "ming",
            scope(7, 21, true, Context::Allowed, 107),
            scores.as_ref(),
        )
        .unwrap();
        assert_eq!(
            set.page(scope(7, 21, true, Context::Allowed, 107), 0, 16)
                .unwrap()[0]
                .surface,
            "命"
        );
        let rollback = learning
            .scores(true, Context::Allowed, 7, 90, &mut clock)
            .unwrap()
            .unwrap();
        assert_eq!(rollback.day, 107);
        assert_eq!(clock, 107);
    }

    #[test]
    fn deep_candidate_can_be_promoted_without_losing_pages() {
        let mut tsv = String::new();
        for i in 0..804u32 {
            tsv.push_str(&format!(
                "pinyin\tming\t{}\t100\n",
                char::from_u32(0x4e00 + i).unwrap()
            ));
        }
        let lex = Lexicon::from_tsv(&tsv).unwrap();
        let deep = lex.lookup_page(Mode::Pinyin, "ming", 800, 4).entries[3];
        let id = CandidateId {
            generation: 7,
            id: lex.entry_id(deep).unwrap(),
        };
        let mut learning = Learning::init(Connection::open_in_memory().unwrap()).unwrap();
        learning.record(true, Context::Allowed, id, 100).unwrap();
        let mut clock = 0;
        let scores = learning
            .scores(true, Context::Allowed, 7, 100, &mut clock)
            .unwrap();
        let scope = scope(7, 1, true, Context::Allowed, 100);
        let set = RankedSet::build(&lex, Mode::Pinyin, "ming", scope, scores.as_ref()).unwrap();
        assert_eq!(set.page(scope, 0, 16).unwrap()[0].id, id);
        assert_eq!(set.total(), 804);
        let mut ids = std::collections::BTreeSet::new();
        for offset in (0..804).step_by(16) {
            for item in set.page(scope, offset, 16).unwrap() {
                assert!(ids.insert(item.id.id));
            }
        }
        assert_eq!(ids.len(), 804);
        assert!(set
            .page(
                Scope {
                    context: Context::Sensitive,
                    ..scope
                },
                0,
                16
            )
            .is_err());
        assert!(set
            .page(
                Scope {
                    enabled: false,
                    ..scope
                },
                0,
                16
            )
            .is_err());
        assert!(set.page(Scope { day: 101, ..scope }, 0, 16).is_err());
    }

    #[test]
    fn stale_denied_disabled_and_generation_rules() {
        let lex = fixture();
        let mut learning = Learning::init(Connection::open_in_memory().unwrap()).unwrap();
        let mut clock = 0;
        let scores = learning
            .scores(true, Context::Allowed, 7, 100, &mut clock)
            .unwrap();
        assert!(learning
            .scores(false, Context::Allowed, 0, u32::MAX, &mut clock)
            .unwrap()
            .is_none());
        assert!(learning
            .scores(true, Context::Sensitive, 0, u32::MAX, &mut clock)
            .unwrap()
            .is_none());
        assert!(RankedSet::build(
            &lex,
            Mode::Pinyin,
            "ming",
            scope(8, 1, true, Context::Allowed, 100),
            scores.as_ref()
        )
        .is_err());
        assert!(RankedSet::build(
            &lex,
            Mode::Pinyin,
            "ming",
            scope(7, 1, true, Context::Unknown, 100),
            scores.as_ref()
        )
        .is_err());
        let set = RankedSet::build(
            &lex,
            Mode::Pinyin,
            "ming",
            scope(7, 1, false, Context::Allowed, 100),
            scores.as_ref(),
        )
        .unwrap();
        assert_eq!(set.total(), 3);
        assert_eq!(
            set.page(scope(7, 1, false, Context::Allowed, 100), 0, 1)
                .unwrap()[0]
                .boost,
            0
        );
        assert!(set
            .page(scope(8, 1, false, Context::Allowed, 100), 0, 1)
            .is_err());
        assert!(set
            .page(scope(7, 2, false, Context::Allowed, 100), 0, 1)
            .is_err());
        assert!(!set
            .confirm(
                &mut learning,
                scope(7, 1, true, Context::Allowed, 100),
                0,
                true
            )
            .unwrap());
        let set = RankedSet::build(
            &lex,
            Mode::Pinyin,
            "ming",
            scope(7, 2, true, Context::Allowed, 100),
            scores.as_ref(),
        )
        .unwrap();
        let id = set
            .page(scope(7, 2, true, Context::Allowed, 100), 0, 1)
            .unwrap()[0]
            .id;
        assert!(!set
            .confirm(
                &mut learning,
                scope(7, 2, true, Context::Allowed, 100),
                0,
                false
            )
            .unwrap());
        assert_eq!(learning.score(true, Context::Allowed, id, 100).unwrap(), 0);
        let rebuilt = Lexicon::from_binary(&lex.to_binary()).unwrap();
        let e = rebuilt.lookup(Mode::Pinyin, "ming", 1)[0];
        assert_eq!(rebuilt.entry_id(e), Some(id.id));
    }
}
