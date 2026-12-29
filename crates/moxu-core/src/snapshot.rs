//! Stable, UI-independent candidate snapshots over one immutable resource.
//! The service must bind generation to a verified manifest and never reuse it.
use crate::{
    input::{Candidate, Eligibility, Engine, InputMode, MAX_SNAPSHOT_CANDIDATES},
    language::{Context, ContextModel},
    lexicon::{InvalidResource, Lexicon},
};
use std::{
    collections::BTreeMap,
    num::{NonZeroU32, NonZeroU64},
    sync::Arc,
};

pub const MAX_PAGE: usize = 64;
const MAX_LEARNED_ROWS: usize = 10_000;
const MAX_LEARNED_BOOST: u32 = 1_000;

/// Immutable aggregate weights from the service's learning worker. Never
/// includes raw input, text, session history or a database connection.
pub struct Personalization {
    generation: NonZeroU32,
    boosts: BTreeMap<u32, u32>,
}

impl Personalization {
    pub fn new(
        generation: NonZeroU32,
        rows: impl IntoIterator<Item = (NonZeroU32, u32)>,
    ) -> Result<Self, InvalidResource> {
        let mut boosts = BTreeMap::new();
        for (row, boost) in rows {
            if boosts.len() == MAX_LEARNED_ROWS
                || boost > MAX_LEARNED_BOOST
                || boosts.insert(row.get(), boost).is_some()
            {
                return Err(InvalidResource);
            }
        }
        Ok(Self { generation, boosts })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub generation: NonZeroU32,
    pub revision: NonZeroU64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DictionaryId {
    pub generation: NonZeroU32,
    pub row: NonZeroU32,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Item {
    candidate: Candidate,
    dictionary_id: Option<DictionaryId>,
}

impl Item {
    pub fn candidate(&self) -> &Candidate {
        &self.candidate
    }

    /// Only exact dictionary rows (including explicit correction suggestions)
    /// have a learnable identity; literal and synthesized paths do not.
    pub fn dictionary_id(&self) -> Option<DictionaryId> {
        self.dictionary_id
    }
}

/// A single loaded resource version. Loading performs canonical MXD1 validation,
/// not manifest authentication. The owner assigns a persistent, non-reused
/// generation only after verifying resource provenance and content hash.
pub struct VersionedEngine {
    generation: NonZeroU32,
    engine: Engine,
}

impl VersionedEngine {
    pub fn from_binary(
        generation: NonZeroU32,
        binary: &[u8],
        english: &[&str],
    ) -> Result<Self, InvalidResource> {
        let lexicon = Lexicon::from_binary(binary)?;
        if lexicon.to_binary() != binary {
            return Err(InvalidResource);
        }
        Ok(Self::from_lexicon(generation, lexicon, english))
    }

    /// The owner supplies already validated immutable rows and index.
    pub fn from_lexicon(generation: NonZeroU32, lexicon: Lexicon, english: &[&str]) -> Self {
        Self::from_shared(generation, Arc::new(lexicon), english)
    }

    /// Reuse an immutable validated lexicon across resource activation.
    pub fn from_shared(generation: NonZeroU32, lexicon: Arc<Lexicon>, english: &[&str]) -> Self {
        Self {
            generation,
            engine: Engine::from_shared(lexicon, english),
        }
    }

    /// Layout settings are session-scoped; invalidate previous snapshots on change.
    pub fn with_layout(mut self, layout: crate::phonetic::ZhuyinLayout) -> Self {
        self.engine = self.engine.with_layout(layout);
        self
    }

    pub fn with_language_model(mut self, model: ContextModel) -> Self {
        self.engine = self.engine.with_language_model(model);
        self
    }

    pub fn generation(&self) -> NonZeroU32 {
        self.generation
    }

    /// Caller must validate the session's privacy eligibility first.
    /// This API has no host writes, database I/O or automatic commit.
    pub fn query(&self, revision: NonZeroU64, raw: &str, mode: InputMode) -> CandidateSet {
        let (ranked, truncated) = self.engine.ranked(raw, mode, MAX_SNAPSHOT_CANDIDATES);
        self.finish_query(revision, ranked, truncated)
    }

    /// Context may only be supplied for an explicitly eligible session.
    /// The caller must discard it on a focus or eligibility change.
    pub fn query_with_context(
        &self,
        revision: NonZeroU64,
        raw: &str,
        mode: InputMode,
        context: &Context,
        eligibility: Eligibility,
    ) -> CandidateSet {
        if eligibility != Eligibility::Allowed {
            return self.finish_query(revision, Vec::new(), false);
        }
        let (ranked, truncated) =
            self.engine
                .ranked_with_context(raw, mode, MAX_SNAPSHOT_CANDIDATES, context);
        self.finish_query(revision, ranked, truncated)
    }

    /// Publish a new immutable snapshot with eligible worker-supplied weights.
    /// A mismatched generation fails instead of silently applying stale scores.
    /// Disabled learning must be represented by None; callers discard weights
    /// on profile, settings or eligibility changes, before requesting a page.
    pub fn query_personalized(
        &self,
        revision: NonZeroU64,
        raw: &str,
        mode: InputMode,
        context: &Context,
        eligibility: Eligibility,
        weights: Option<&Personalization>,
    ) -> Result<CandidateSet, InvalidResource> {
        if eligibility != Eligibility::Allowed {
            return Ok(self.finish_query(revision, Vec::new(), false));
        }
        if weights.is_some_and(|scores| scores.generation != self.generation) {
            return Err(InvalidResource);
        }
        let (ranked, truncated) = self.engine.ranked_with_boosts(
            raw,
            mode,
            MAX_SNAPSHOT_CANDIDATES,
            context,
            weights.map(|scores| &scores.boosts),
        );
        Ok(self.finish_query(revision, ranked, truncated))
    }

    fn finish_query(
        &self,
        revision: NonZeroU64,
        ranked: Vec<crate::input::RankedCandidate>,
        truncated: bool,
    ) -> CandidateSet {
        let items = ranked
            .into_iter()
            .map(|entry| Item {
                candidate: entry.candidate,
                dictionary_id: entry.row.and_then(NonZeroU32::new).map(|row| DictionaryId {
                    generation: self.generation,
                    row,
                }),
            })
            .collect();
        CandidateSet {
            stamp: Stamp {
                generation: self.generation,
                revision,
            },
            items,
            truncated,
        }
    }
}

/// Immutable ranked results. Pages and selection refer to these exact items,
/// not to a fresh query. Not Clone; reservation consumes the entire set.
pub struct CandidateSet {
    stamp: Stamp,
    items: Vec<Item>,
    truncated: bool,
}

pub struct Page<'a> {
    pub total: usize,
    pub offset: usize,
    pub next_offset: Option<usize>,
    pub items: &'a [Item],
    /// More underlying candidates may exist beyond this bounded snapshot.
    pub truncated: bool,
}

/// Intent only. The service/host must confirm an actual commit independently.
/// No database write, retry or learning authorization is implied by this value.
#[must_use]
pub struct Reservation {
    stamp: Stamp,
    item: Item,
}

impl Reservation {
    pub fn stamp(&self) -> Stamp {
        self.stamp
    }

    pub fn item(&self) -> &Item {
        &self.item
    }
}

impl CandidateSet {
    pub fn stamp(&self) -> Stamp {
        self.stamp
    }

    pub fn page(&self, current: Stamp, offset: usize, limit: usize) -> Option<Page<'_>> {
        if current != self.stamp || limit == 0 || limit > MAX_PAGE || offset > self.items.len() {
            return None;
        }
        let end = offset.saturating_add(limit).min(self.items.len());
        Some(Page {
            total: self.items.len(),
            offset,
            next_offset: (end < self.items.len()).then_some(end),
            items: &self.items[offset..end],
            truncated: self.truncated,
        })
    }

    /// Consume once, even on an invalid attempt. The service validates the
    /// emitted page/presentation version and current session before calling.
    pub fn reserve(self, current: Stamp, index: usize) -> Option<Reservation> {
        if current != self.stamp {
            return None;
        }
        self.items.into_iter().nth(index).map(|item| Reservation {
            stamp: current,
            item,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{input::Origin, lexicon::Mode};

    fn versioned(lexicon: &Lexicon, generation: u32) -> VersionedEngine {
        VersionedEngine::from_binary(
            NonZeroU32::new(generation).unwrap(),
            &lexicon.to_binary(),
            &["hello"],
        )
        .unwrap()
    }

    fn revision(value: u64) -> NonZeroU64 {
        NonZeroU64::new(value).unwrap()
    }

    #[test]
    fn pages_and_reservation_use_exact_dictionary_identity() {
        let mut tsv = String::new();
        for i in 0..804 {
            tsv.push_str(&format!(
                "pinyin\tming\t{}\t100\n",
                char::from_u32(0x4e00 + i).unwrap()
            ));
        }
        let lexicon = Lexicon::from_tsv(&tsv).unwrap();
        let engine = versioned(&lexicon, 7);
        let set = engine.query(revision(2), "ming", InputMode::Pinyin);
        let stamp = set.stamp();
        let first = set.page(stamp, 0, 9).unwrap();
        assert_eq!(first.total, 805); // 804 dictionary entries plus raw literal.
        assert_eq!(first.next_offset, Some(9));
        assert!(!first.truncated);
        let expected = lexicon.lookup_page(Mode::Pinyin, "ming", 803, 1).entries[0];
        let last = set.page(stamp, 801, 9).unwrap();
        assert_eq!(last.items.len(), 4);
        assert_eq!(last.items[2].candidate().surface, expected.surface);
        assert_eq!(
            last.items[2].dictionary_id().unwrap().row.get(),
            lexicon.entry_id(expected).unwrap()
        );
        assert!(last.items[3].dictionary_id().is_none());
        assert!(set
            .page(
                Stamp {
                    revision: revision(3),
                    ..stamp
                },
                0,
                9
            )
            .is_none());
        assert!(set.page(stamp, usize::MAX, 9).is_none());
        assert!(set.page(stamp, 0, 65).is_none());
        let selected = set.reserve(stamp, 803).unwrap();
        assert_eq!(selected.stamp(), stamp);
        assert_eq!(selected.item().candidate().surface, expected.surface);
    }

    #[test]
    fn generated_and_literal_candidates_do_not_fabricate_row_ids() {
        let lexicon = Lexicon::from_tsv("pinyin\tming\t命\t100\npinyin\ttian\t天\t100\npinyin\tyu\t雨\t100\nzhuyin\trup\t今\t100").unwrap();
        let engine = versioned(&lexicon, 1);
        let set = engine.query(revision(1), "tianyu", InputMode::Pinyin);
        let page = set.page(set.stamp(), 0, 9).unwrap();
        assert_eq!(page.items[0].candidate().surface, "天雨");
        assert!(page.items[0].dictionary_id().is_none());
        assert!(page.items[1].dictionary_id().is_none());
        let set = engine.query(revision(2), "ripu", InputMode::Zhuyin);
        let page = set.page(set.stamp(), 0, 9).unwrap();
        assert_eq!(page.items[0].candidate().origin, Origin::Correction);
        assert_eq!(
            page.items[0].dictionary_id().unwrap().row.get(),
            lexicon
                .entry_id(lexicon.lookup(Mode::Zhuyin, "rup", 1)[0])
                .unwrap()
        );
        let set = engine.query(revision(3), "Hello", InputMode::Auto);
        assert!(set.page(set.stamp(), 0, 9).unwrap().items[0]
            .dictionary_id()
            .is_none());
    }

    #[test]
    fn resource_change_and_snapshot_bound_are_explicit() {
        let mut tsv = String::new();
        for i in 0..4100 {
            tsv.push_str(&format!(
                "pinyin\tming\t{}\t100\n",
                char::from_u32(0x4e00 + i).unwrap()
            ));
        }
        let lexicon = Lexicon::from_tsv(&tsv).unwrap();
        let old = versioned(&lexicon, 1).query(revision(1), "ming", InputMode::Pinyin);
        let fresh = versioned(&lexicon, 2).query(revision(1), "ming", InputMode::Pinyin);
        let page = fresh.page(fresh.stamp(), 0, 9).unwrap();
        assert_eq!(page.total, MAX_SNAPSHOT_CANDIDATES);
        assert!(page.truncated);
        assert!(old.reserve(fresh.stamp(), 0).is_none());
        assert!(
            VersionedEngine::from_binary(NonZeroU32::new(3).unwrap(), b"invalid", &[]).is_err()
        );
    }
}
