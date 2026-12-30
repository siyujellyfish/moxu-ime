//! Stable, UI-independent candidate snapshots over one immutable resource.
//! The service must bind generation to a verified manifest and never reuse it.
use crate::{
    input::{
        correction_eligible, Candidate, CorrectionIndex, Eligibility, Engine, InputMode, Origin,
        MAX_SNAPSHOT_CANDIDATES,
    },
    language::{self, Context, ContextModel},
    lexicon::{InvalidResource, Lexicon, Mode},
    phonetic::{toneless_dachen, toneless_pinyin, ZhuyinLayout},
};
use std::{
    collections::{BTreeMap, BTreeSet},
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

    pub fn generation(&self) -> NonZeroU32 {
        self.generation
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

/// Per-mode canonical key and optional toneless fallback. Both planner and
/// exact query use the same normalization rules.
pub struct ExactKey {
    pub mode: Mode,
    pub key: String,
    pub fallback: Option<String>,
}

pub fn exact_keys(raw: &str, mode: InputMode, layout: &ZhuyinLayout) -> Vec<ExactKey> {
    if !valid_raw(raw) || mode == InputMode::English {
        return Vec::new();
    }
    let mut keys = Vec::new();
    if mode != InputMode::Pinyin {
        if let Some(key) = layout.canonical(raw) {
            let fallback = toneless_dachen(&key).map(str::to_owned);
            keys.push(ExactKey {
                mode: Mode::Zhuyin,
                key,
                fallback,
            });
        }
    }
    if mode != InputMode::Zhuyin {
        let key = raw.to_ascii_lowercase();
        let fallback = toneless_pinyin(&key).map(str::to_owned);
        keys.push(ExactKey {
            mode: Mode::Pinyin,
            key,
            fallback,
        });
    }
    keys
}

fn valid_raw(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 64
        && raw.is_ascii()
        && !raw.bytes().any(|b| b.is_ascii_control())
}

/// One verified immutable module. Row numbers are local to its generation.
pub struct ExactSource<'a> {
    pub generation: NonZeroU32,
    pub lexicon: &'a Lexicon,
    pub personalization: Option<&'a Personalization>,
}

impl ExactSource<'_> {
    fn validate(&self) -> Result<(), InvalidResource> {
        if self
            .personalization
            .is_some_and(|weights| weights.generation != self.generation)
        {
            return Err(InvalidResource);
        }
        Ok(())
    }

    fn boost(&self, row: u32) -> u64 {
        u64::from(
            self.personalization
                .and_then(|weights| weights.boosts.get(&row))
                .copied()
                .unwrap_or(0),
        )
    }

    /// Bounded ranked postings for the shared beam. Personalization can
    /// promote any row inside the existing per-key snapshot search limit.
    pub fn beam_postings(
        &self,
        mode: Mode,
        key: &str,
    ) -> Result<Vec<(String, u64)>, InvalidResource> {
        self.beam_postings_with_limit(mode, key, 4)
    }

    /// The resource-scored decoder may request up to eight postings.
    pub fn beam_postings_with_limit(
        &self,
        mode: Mode,
        key: &str,
        limit: usize,
    ) -> Result<Vec<(String, u64)>, InvalidResource> {
        self.validate()?;
        if !(1..=language::MAX_REFINED_POSTINGS).contains(&limit) {
            return Err(InvalidResource);
        }
        if self.personalization.is_none() {
            return Ok(self
                .lexicon
                .lookup(mode, key, limit)
                .into_iter()
                .map(|row| (row.surface.clone(), u64::from(row.score)))
                .collect());
        }
        let mut rows = Vec::new();
        let mut offset = 0;
        loop {
            let page =
                self.lexicon
                    .lookup_page(mode, key, offset, MAX_SNAPSHOT_CANDIDATES - offset);
            for row in page.entries {
                let id = self.lexicon.entry_id(row).ok_or(InvalidResource)?;
                rows.push((row.surface.as_str(), u64::from(row.score) + self.boost(id)));
            }
            match page.next_offset {
                Some(next) if next < MAX_SNAPSHOT_CANDIDATES => offset = next,
                _ => break,
            }
        }
        rows.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        Ok(rows
            .into_iter()
            .take(limit)
            .map(|(word, score)| (word.to_owned(), score))
            .collect())
    }
}

/// Explicit exact-only query; full mixed/DAG/correction/symbol decoding is
/// not provided by this adapter. The caller binds stamp to the entire catalog,
/// and invalidates revisions on session, policy or resource changes.
pub struct ExactQuery<'a> {
    pub stamp: Stamp,
    pub raw: &'a str,
    pub mode: InputMode,
    pub layout: &'a ZhuyinLayout,
    pub eligibility: Eligibility,
    pub sources: &'a [ExactSource<'a>],
}

/// Merge bounded exact candidates before global deduplication. Tone fallback
/// is chosen across all supplied sources, not independently per module.
/// Preserve dictionary generation + row; the snapshot stamp is independent.
pub fn query_exact(query: ExactQuery<'_>) -> Result<CandidateSet, InvalidResource> {
    let mut result = CandidateSet {
        stamp: query.stamp,
        items: Vec::new(),
        truncated: false,
    };
    if query.eligibility != Eligibility::Allowed || !valid_raw(query.raw) {
        return Ok(result);
    }
    if query.sources.len() > 8 {
        return Err(InvalidResource);
    }
    let mut generations = BTreeSet::new();
    for source in query.sources {
        if !generations.insert(source.generation)
            || source
                .personalization
                .is_some_and(|scores| scores.generation != source.generation)
        {
            return Err(InvalidResource);
        }
    }
    for key in exact_keys(query.raw, query.mode, query.layout) {
        let exact = query
            .sources
            .iter()
            .any(|source| source.lexicon.lookup_page(key.mode, &key.key, 0, 1).total != 0);
        let lookup = if exact {
            &key.key
        } else {
            key.fallback.as_ref().unwrap_or(&key.key)
        };
        let origin = if key.mode == Mode::Zhuyin {
            Origin::Zhuyin
        } else {
            Origin::Pinyin
        };
        for source in query.sources {
            let mut offset = 0;
            loop {
                let page = source.lexicon.lookup_page(
                    key.mode,
                    lookup,
                    offset,
                    MAX_SNAPSHOT_CANDIDATES - offset,
                );
                for row in page.entries {
                    let id = NonZeroU32::new(source.lexicon.entry_id(row).ok_or(InvalidResource)?)
                        .ok_or(InvalidResource)?;
                    let bonus = source
                        .personalization
                        .and_then(|scores| scores.boosts.get(&id.get()))
                        .copied()
                        .unwrap_or(0);
                    result.items.push(Item {
                        candidate: Candidate {
                            surface: row.surface.clone(),
                            origin,
                            matched_key: lookup.to_owned(),
                            score: u64::from(row.score) + u64::from(bonus),
                            edit_cost: 0,
                        },
                        dictionary_id: Some(DictionaryId {
                            generation: source.generation,
                            row: id,
                        }),
                    });
                }
                match page.next_offset {
                    Some(next) if next < MAX_SNAPSHOT_CANDIDATES => offset = next,
                    Some(_) => {
                        result.truncated = true;
                        break;
                    }
                    None => break,
                }
            }
        }
    }
    result.items.sort_unstable_by(|a, b| {
        b.candidate
            .score
            .cmp(&a.candidate.score)
            .then_with(|| a.candidate.origin.cmp(&b.candidate.origin))
            .then_with(|| a.candidate.surface.cmp(&b.candidate.surface))
            .then_with(|| {
                a.dictionary_id
                    .map(|id| (id.generation, id.row))
                    .cmp(&b.dictionary_id.map(|id| (id.generation, id.row)))
            })
    });
    let mut seen = BTreeSet::from([query.raw.to_owned()]);
    result
        .items
        .retain(|item| seen.insert(item.candidate.surface.clone()));
    result.truncated |= result.items.len() >= MAX_SNAPSHOT_CANDIDATES;
    result.items.truncate(MAX_SNAPSHOT_CANDIDATES - 1);
    result.items.push(Item {
        candidate: Candidate {
            surface: query.raw.to_owned(),
            origin: Origin::Literal,
            matched_key: query.raw.to_owned(),
            score: 0,
            edit_cost: 0,
        },
        dictionary_id: None,
    });
    Ok(result)
}

/// Session-scoped refinement parameters. The word list is bounded by the
/// caller just like the original engine; no context is persisted.
pub struct Refinement<'a> {
    pub mode: InputMode,
    pub layout: &'a ZhuyinLayout,
    pub english: &'a BTreeSet<String>,
    pub model: &'a ContextModel,
    pub context: &'a Context,
}

/// Refine an unpublished exact snapshot using the same bounded beam decoder
/// as the single-resource engine. Provider supplies up to four ranked
/// postings for each canonical key. No mutation on provider error or budget
/// exhaustion. Generated sentences have no fabricated dictionary identity.
/// Returns false if the decoder exhausts its expansion budget.
pub fn refine_exact<E>(
    set: &mut CandidateSet,
    options: Refinement<'_>,
    lookup: impl FnMut(Mode, &str) -> Result<Vec<(String, u64)>, E>,
) -> Result<bool, E> {
    refine_exact_with_word_cost(set, options, 0, lookup)
}

/// Apply a resource-specific word-boundary cost to the shared decoder.
/// Zero preserves the original additive policy. Costs are heuristic and
/// must be calibrated with corpus evidence, not treated as probabilities.
pub fn refine_exact_with_word_cost<E>(
    set: &mut CandidateSet,
    options: Refinement<'_>,
    word_cost: u32,
    lookup: impl FnMut(Mode, &str) -> Result<Vec<(String, u64)>, E>,
) -> Result<bool, E> {
    let Some(literal) = set
        .items
        .last()
        .filter(|item| item.candidate.origin == Origin::Literal)
    else {
        return Ok(true);
    };
    let raw = literal.candidate.surface.clone();
    let Some(paths) = language::decode_with(
        lookup,
        options.layout,
        options.english,
        options.model,
        options.context,
        &raw,
        (options.mode, word_cost),
    )?
    else {
        return Ok(false);
    };
    // Keep the existing exact identity for an equivalent generated surface.
    let mut seen: BTreeSet<_> = set
        .items
        .iter()
        .map(|item| item.candidate.surface.clone())
        .collect();
    let literal = set.items.pop().expect("literal checked above");
    for path in paths {
        if seen.insert(path.text.clone()) {
            set.items.push(Item {
                candidate: Candidate {
                    surface: path.text,
                    origin: match path.mask {
                        1 => Origin::Zhuyin,
                        2 => Origin::Pinyin,
                        _ => Origin::Mixed,
                    },
                    matched_key: raw.clone(),
                    score: path.score,
                    edit_cost: 0,
                },
                dictionary_id: None,
            });
        }
    }
    // Signed net beam scores can saturate at zero in the public score.
    // Stable sorting by score alone preserves the decoder's ordered ties
    // rather than letting lexical surface order undo the search ranking.
    if word_cost == 0 {
        set.items.sort_by(|a, b| {
            b.candidate
                .score
                .cmp(&a.candidate.score)
                .then_with(|| a.candidate.origin.cmp(&b.candidate.origin))
                .then_with(|| a.candidate.surface.cmp(&b.candidate.surface))
        });
    } else {
        set.items
            .sort_by_key(|item| std::cmp::Reverse(item.candidate.score));
    }
    set.truncated |= set.items.len() >= MAX_SNAPSHOT_CANDIDATES;
    set.items.truncate(MAX_SNAPSHOT_CANDIDATES - 1);
    if options.mode == InputMode::Auto && options.english.contains(&raw.to_ascii_lowercase()) {
        set.items.insert(0, literal);
    } else {
        set.items.push(literal);
    }
    Ok(true)
}

/// Add related symbols to an unpublished snapshot from a verified independent
/// symbol module. Only phonetic/mixed text parents are used, at most 16
/// distinct keywords and four ranked symbols per keyword. Preserve literal
/// position and exact row identities; the resource owner binds the stamp
/// to the symbol module as well as the phonetic catalog.
pub fn expand_related_symbols(
    set: &mut CandidateSet,
    source: ExactSource<'_>,
) -> Result<(), InvalidResource> {
    expand_related_symbols_preserving_rank(set, source, false)
}

/// Resource-scored alternatives preserve decoder order on saturated ties.
pub fn expand_related_symbols_preserving_rank(
    set: &mut CandidateSet,
    source: ExactSource<'_>,
    preserve_rank: bool,
) -> Result<(), InvalidResource> {
    source.validate()?;
    let mut keywords = BTreeSet::new();
    let mut related = Vec::new();
    for parent in set.items.iter().filter(|item| {
        matches!(
            item.candidate.origin,
            Origin::Zhuyin | Origin::Pinyin | Origin::Mixed
        )
    }) {
        if !keywords.insert(parent.candidate.surface.as_str()) {
            continue;
        }
        if keywords.len() > 16 {
            break;
        }
        // Keep the actual row (not just the symbol surface) and apply its
        // own weight. Bound collection by the existing per-key search cap.
        let mut candidates = Vec::new();
        let mut offset = 0;
        loop {
            let page = source.lexicon.lookup_page(
                Mode::Symbol,
                &parent.candidate.surface,
                offset,
                MAX_SNAPSHOT_CANDIDATES - offset,
            );
            for row in page.entries {
                let id = NonZeroU32::new(source.lexicon.entry_id(row).ok_or(InvalidResource)?)
                    .ok_or(InvalidResource)?;
                candidates.push(Item {
                    candidate: Candidate {
                        surface: row.surface.clone(),
                        origin: Origin::Symbol,
                        matched_key: parent.candidate.matched_key.clone(),
                        score: u64::from(row.score).min(parent.candidate.score)
                            + source.boost(id.get()),
                        edit_cost: 0,
                    },
                    dictionary_id: Some(DictionaryId {
                        generation: source.generation,
                        row: id,
                    }),
                });
            }
            match page.next_offset {
                Some(next) if next < MAX_SNAPSHOT_CANDIDATES => offset = next,
                _ => break,
            }
        }
        candidates.sort_unstable_by(|a, b| {
            b.candidate
                .score
                .cmp(&a.candidate.score)
                .then_with(|| a.candidate.surface.cmp(&b.candidate.surface))
        });
        related.extend(candidates.into_iter().take(4));
    }
    if related.is_empty() {
        return Ok(());
    }
    let Some(position) = set
        .items
        .iter()
        .position(|item| item.candidate.origin == Origin::Literal)
    else {
        return Err(InvalidResource);
    };
    let literal = set.items.remove(position);
    let literal_first = position == 0;
    set.items.extend(related);
    if preserve_rank {
        set.items
            .sort_by_key(|item| std::cmp::Reverse(item.candidate.score));
    } else {
        set.items.sort_by(|a, b| {
            b.candidate
                .score
                .cmp(&a.candidate.score)
                .then_with(|| a.candidate.origin.cmp(&b.candidate.origin))
                .then_with(|| a.candidate.surface.cmp(&b.candidate.surface))
        });
    }
    let mut seen = BTreeSet::from([literal.candidate.surface.clone()]);
    set.items
        .retain(|item| seen.insert(item.candidate.surface.clone()));
    set.truncated |= set.items.len() >= MAX_SNAPSHOT_CANDIDATES;
    set.items.truncate(MAX_SNAPSHOT_CANDIDATES - 1);
    if literal_first {
        set.items.insert(0, literal);
    } else {
        set.items.push(literal);
    }
    Ok(())
}

/// True only for an unpublished literal-only explicit Zhuyin result with
/// an invalid syllable. A correct word, English/Auto or denied input must
/// never trigger correction or additional resource loading.
pub fn needs_correction(set: &CandidateSet, mode: InputMode, layout: &ZhuyinLayout) -> bool {
    mode == InputMode::Zhuyin
        && set.items.len() == 1
        && set.items[0].candidate.origin == Origin::Literal
        && correction_eligible(&set.items[0].candidate.surface, layout)
}

/// Reusable correction index for one complete, immutable dictionary scope.
/// Retains only dictionary keys and generation IDs, not input or user weights.
/// Verified resource owners must never reuse a generation for different rows.
pub struct CorrectionPlan {
    generations: BTreeSet<NonZeroU32>,
    index: CorrectionIndex,
}

fn correction_generations(
    sources: &[ExactSource<'_>],
) -> Result<BTreeSet<NonZeroU32>, InvalidResource> {
    let mut generations = BTreeSet::new();
    for source in sources {
        source.validate()?;
        if !generations.insert(source.generation) {
            return Err(InvalidResource);
        }
    }
    Ok(generations)
}

impl CorrectionPlan {
    /// None means the complete scope exceeded the index budget.
    pub fn build(sources: &[ExactSource<'_>]) -> Result<Option<Self>, InvalidResource> {
        if sources.len() > 8 {
            return Ok(None);
        }
        let generations = correction_generations(sources)?;
        let Ok(index) = CorrectionIndex::build_many(sources.iter().map(|source| source.lexicon))
        else {
            return Ok(None);
        };
        Ok(Some(Self { generations, index }))
    }

    /// Query-time layout and personalization remain independent of the
    /// cached keys. Reject a different generation set before publishing.
    pub fn refine(
        &self,
        set: &mut CandidateSet,
        mode: InputMode,
        layout: &ZhuyinLayout,
        sources: &[ExactSource<'_>],
    ) -> Result<bool, InvalidResource> {
        if !needs_correction(set, mode, layout) {
            return Ok(true);
        }
        if sources.len() > 8 || correction_generations(sources)? != self.generations {
            return Err(InvalidResource);
        }
        apply_correction(&self.index, set, layout, sources)
    }
}

/// Compatibility entrypoint for callers without a persistent resource scope.
pub fn refine_correction(
    set: &mut CandidateSet,
    mode: InputMode,
    layout: &ZhuyinLayout,
    sources: &[ExactSource<'_>],
) -> Result<bool, InvalidResource> {
    if !needs_correction(set, mode, layout) {
        return Ok(true);
    }
    let Some(plan) = CorrectionPlan::build(sources)? else {
        return Ok(false);
    };
    plan.refine(set, mode, layout, sources)
}

fn apply_correction(
    index: &CorrectionIndex,
    set: &mut CandidateSet,
    layout: &ZhuyinLayout,
    sources: &[ExactSource<'_>],
) -> Result<bool, InvalidResource> {
    let raw = set.items[0].candidate.surface.to_ascii_lowercase();
    let Some(keys) = index.matching_keys(&raw, layout) else {
        return Ok(false);
    };
    // Scan complete posting lists before global cost/score ordering. The
    // old per-key top-16 cutoff lost legitimate lower-frequency characters.
    // Keep one global row budget; if exceeded, publish no partial correction.
    const MAX_CORRECTION_ROWS: usize = 16_384;
    let mut items = Vec::new();
    for (key, cost) in keys {
        for source in sources {
            let mut offset = 0;
            loop {
                let page = source.lexicon.lookup_page(Mode::Zhuyin, key, offset, 64);
                for row in page.entries {
                    if items.len() == MAX_CORRECTION_ROWS {
                        return Ok(false);
                    }
                    let id = NonZeroU32::new(source.lexicon.entry_id(row).ok_or(InvalidResource)?)
                        .ok_or(InvalidResource)?;
                    items.push(Item {
                        candidate: Candidate {
                            surface: row.surface.clone(),
                            origin: Origin::Correction,
                            matched_key: key.to_owned(),
                            score: u64::from(row.score) + source.boost(id.get()),
                            edit_cost: cost,
                        },
                        dictionary_id: Some(DictionaryId {
                            generation: source.generation,
                            row: id,
                        }),
                    });
                }
                match page.next_offset {
                    Some(next) => offset = next,
                    None => break,
                }
            }
        }
    }
    items.sort_unstable_by(|a, b| {
        a.candidate
            .edit_cost
            .cmp(&b.candidate.edit_cost)
            .then_with(|| b.candidate.score.cmp(&a.candidate.score))
            .then_with(|| a.candidate.surface.cmp(&b.candidate.surface))
            .then_with(|| a.candidate.matched_key.cmp(&b.candidate.matched_key))
            .then_with(|| {
                a.dictionary_id
                    .map(|id| (id.generation, id.row))
                    .cmp(&b.dictionary_id.map(|id| (id.generation, id.row)))
            })
    });
    let mut seen = BTreeSet::from([set.items[0].candidate.surface.clone()]);
    items.retain(|item| seen.insert(item.candidate.surface.clone()));
    let truncated = items.len() >= MAX_SNAPSHOT_CANDIDATES;
    items.truncate(MAX_SNAPSHOT_CANDIDATES - 1);
    let literal = set.items.pop().expect("literal checked");
    items.push(literal);
    set.items = items;
    set.truncated |= truncated;
    Ok(true)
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

        // The real corpus exposed starvation after the first 16 postings.
        // Exercise a low-ranked exact correction row without a special case.
        let mut tsv = String::from("zhuyin\trup\t今\t0\n");
        for i in 0..32 {
            tsv.push_str(&format!(
                "zhuyin\trup\t{}\t100\n",
                char::from_u32(0x4e00 + i).unwrap()
            ));
        }
        let crowded = Lexicon::from_tsv(&tsv).unwrap();
        let layout = ZhuyinLayout::default();
        let generation = NonZeroU32::new(2).unwrap();
        let stamp = Stamp {
            generation,
            revision: revision(4),
        };
        let sources = [ExactSource {
            generation,
            lexicon: &crowded,
            personalization: None,
        }];
        let mut set = query_exact(ExactQuery {
            stamp,
            raw: "ripu",
            mode: InputMode::Zhuyin,
            layout: &layout,
            eligibility: Eligibility::Allowed,
            sources: &sources,
        })
        .unwrap();
        let plan = CorrectionPlan::build(&sources).unwrap().unwrap();
        assert!(plan
            .refine(&mut set, InputMode::Zhuyin, &layout, &sources)
            .unwrap());
        let page = set.page(stamp, 0, 64).unwrap();
        assert_eq!(page.total, 34);
        assert_eq!(page.items[32].candidate().surface, "今");
        assert_eq!(page.items[32].candidate().edit_cost, 3);
        assert_eq!(
            page.items[32].dictionary_id().unwrap().row.get(),
            crowded
                .entry_id(crowded.lookup_page(Mode::Zhuyin, "rup", 32, 1).entries[0])
                .unwrap()
        );
        assert_eq!(page.items[33].candidate().surface, "ripu");

        // Original sentence scenario on the shared resource-scored snapshot
        // path, not merely the legacy single-lexicon DAG. These deliberately
        // synthetic weights test the mechanism, not real-corpus accuracy.
        let lexicon = Lexicon::from_tsv(
            "pinyin\ttian\t天\t800\npinyin\tyu\t語\t800\npinyin\tyu\t雨\t700\npinyin\tlu\t錄\t800\npinyin\tlu\t路\t700\npinyin\thua\t滑\t800\n",
        )
        .unwrap();
        let source = ExactSource {
            generation,
            lexicon: &lexicon,
            personalization: None,
        };
        let stamp = Stamp {
            generation,
            revision: revision(5),
        };
        let english = BTreeSet::new();
        let context = Context::default();
        let baseline = ContextModel::default();
        let model = ContextModel::from_tsv("天\t雨\t300\n雨\t路\t300\n路\t滑\t300").unwrap();
        for (model, expected) in [(&baseline, "天語錄滑"), (&model, "天雨路滑")] {
            let sources = [ExactSource {
                generation,
                lexicon: &lexicon,
                personalization: None,
            }];
            let mut set = query_exact(ExactQuery {
                stamp,
                raw: "tianyuluhua",
                mode: InputMode::Pinyin,
                layout: &layout,
                eligibility: Eligibility::Allowed,
                sources: &sources,
            })
            .unwrap();
            assert!(refine_exact_with_word_cost(
                &mut set,
                Refinement {
                    mode: InputMode::Pinyin,
                    layout: &layout,
                    english: &english,
                    model,
                    context: &context,
                },
                1028,
                |mode, key| source.beam_postings_with_limit(mode, key, 8),
            )
            .unwrap());
            let page = set.page(stamp, 0, 9).unwrap();
            assert_eq!(page.items[0].candidate().surface, expected);
            assert!(page.items[0].dictionary_id().is_none());
            assert_eq!(
                page.items.last().unwrap().candidate().surface,
                "tianyuluhua"
            );
        }
    }

    #[test]
    fn exact_modules_merge_identity_and_global_tone_priority() {
        let a = Lexicon::from_tsv("pinyin\tming\t明\t999\npinyin\tming4\t命\t100").unwrap();
        let b = Lexicon::from_tsv("pinyin\tming4\t名\t99\npinyin\tming4\t命\t90").unwrap();
        let one = NonZeroU32::new(1).unwrap();
        let two = NonZeroU32::new(2).unwrap();
        let stamp = Stamp {
            generation: NonZeroU32::new(9).unwrap(),
            revision: revision(3),
        };
        let layout = ZhuyinLayout::default();
        let row =
            NonZeroU32::new(b.entry_id(b.lookup(Mode::Pinyin, "ming4", 1)[0]).unwrap()).unwrap();
        let weights = Personalization::new(two, [(row, 10)]).unwrap();
        let sources = [
            ExactSource {
                generation: one,
                lexicon: &a,
                personalization: None,
            },
            ExactSource {
                generation: two,
                lexicon: &b,
                personalization: Some(&weights),
            },
        ];
        let query = |eligibility| {
            query_exact(ExactQuery {
                stamp,
                raw: "MING4",
                mode: InputMode::Pinyin,
                layout: &layout,
                eligibility,
                sources: &sources,
            })
        };
        let set = query(Eligibility::Allowed).unwrap();
        let page = set.page(stamp, 0, 9).unwrap();
        assert_eq!(
            page.items
                .iter()
                .map(|item| item.candidate().surface.as_str())
                .collect::<Vec<_>>(),
            ["名", "命", "MING4"]
        );
        assert_eq!(
            page.items[0].dictionary_id(),
            Some(DictionaryId {
                generation: two,
                row
            })
        );
        assert_eq!(page.items[1].dictionary_id().unwrap().generation, one);
        let selected = set.reserve(stamp, 0).unwrap();
        assert_eq!(selected.stamp().generation.get(), 9);
        assert_eq!(selected.item().dictionary_id().unwrap().generation, two);
        let denied = query(Eligibility::Sensitive).unwrap();
        assert_eq!(denied.page(stamp, 0, 9).unwrap().total, 0);
        let wrong = [ExactSource {
            generation: one,
            lexicon: &a,
            personalization: Some(&weights),
        }];
        assert!(query_exact(ExactQuery {
            stamp,
            raw: "ming4",
            mode: InputMode::Pinyin,
            layout: &layout,
            eligibility: Eligibility::Allowed,
            sources: &wrong
        })
        .is_err());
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
