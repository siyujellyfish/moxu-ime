//! Verified Unicode character shard catalog. Exact-key routing only;
//! worker owns bounded immutable caching; caller owns session invalidation.
use crate::{
    context::VerifiedContext, hex, invalid, parse_digest, sha256, Digest, Registry,
    VerifiedResource,
};
use moxu_core::{
    input::{Eligibility, InputMode},
    language::{Context, ContextModel},
    lexicon::Mode,
    phonetic::{parse_dachen, pinyin_key, ZhuyinLayout},
    snapshot::{
        exact_keys, expand_related_symbols_preserving_rank, needs_correction, query_exact,
        refine_exact_with_word_cost, CandidateSet, CorrectionPlan, ExactQuery, ExactSource,
        Personalization, Refinement, Stamp,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs::OpenOptions,
    io::{self, Read},
    num::{NonZeroU32, NonZeroU64},
    path::{Path, PathBuf},
    sync::Arc,
};

const MAX_CATALOG_BYTES: usize = 64 * 1024;
const MAX_SHARDS: usize = 128;
const MAX_SHARD_ROWS: usize = 80_000;

#[derive(Debug)]
pub struct Descriptor {
    pub id: String,
    pub mode: Mode,
    pub first_key: String,
    pub last_key: String,
    pub rows: usize,
    pub manifest_hash: Digest,
}

pub struct Catalog {
    source_hash: Digest,
    shards: Vec<Descriptor>,
}

fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::Pinyin => "pinyin",
        Mode::Zhuyin => "zhuyin",
        _ => unreachable!("catalog contains only phonetic shards"),
    }
}

fn valid_key(mode: Mode, key: &str) -> bool {
    match mode {
        Mode::Pinyin => pinyin_key(key).is_some_and(|normalized| normalized == key),
        Mode::Zhuyin => {
            key.is_ascii()
                && key.bytes().all(|b| !b.is_ascii_uppercase())
                && parse_dachen(key).is_some()
        }
        _ => false,
    }
}

impl Catalog {
    pub fn parse(approved_hash: Digest, bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() > MAX_CATALOG_BYTES || sha256(bytes)? != approved_hash {
            return Err(invalid());
        }
        let text = std::str::from_utf8(bytes).map_err(|_| invalid())?;
        let mut lines = text.lines();
        if lines.next() != Some("MXU1") {
            return Err(invalid());
        }
        let source_hash = parse_digest(
            lines
                .next()
                .and_then(|line| line.strip_prefix("source_sha256="))
                .ok_or_else(invalid)?,
        )?;
        let count: usize = lines
            .next()
            .and_then(|line| line.strip_prefix("shards="))
            .ok_or_else(invalid)?
            .parse()
            .map_err(|_| invalid())?;
        if !(1..=MAX_SHARDS).contains(&count) {
            return Err(invalid());
        }
        let mut shards: Vec<Descriptor> = Vec::with_capacity(count);
        for index in 0..count {
            let mut fields = lines.next().ok_or_else(invalid)?.split('\t');
            let id = fields.next().ok_or_else(invalid)?;
            let mode = match fields.next() {
                Some("pinyin") => Mode::Pinyin,
                Some("zhuyin") => Mode::Zhuyin,
                _ => return Err(invalid()),
            };
            let first_key = fields.next().ok_or_else(invalid)?;
            let last_key = fields.next().ok_or_else(invalid)?;
            let rows: usize = fields
                .next()
                .ok_or_else(invalid)?
                .parse()
                .map_err(|_| invalid())?;
            let manifest_hash = parse_digest(fields.next().ok_or_else(invalid)?)?;
            if id != format!("{}-{index:04}", mode_name(mode))
                || !valid_key(mode, first_key)
                || !valid_key(mode, last_key)
                || first_key > last_key
                || !(1..=MAX_SHARD_ROWS).contains(&rows)
                || fields.next().is_some()
            {
                return Err(invalid());
            }
            if let Some(previous) = shards.last() {
                // Compiler order is Pinyin, then Zhuyin, each lexicographic.
                if mode_name(previous.mode) > mode_name(mode)
                    || (previous.mode == mode && previous.last_key.as_str() >= first_key)
                {
                    return Err(invalid());
                }
            }
            shards.push(Descriptor {
                id: id.to_owned(),
                mode,
                first_key: first_key.to_owned(),
                last_key: last_key.to_owned(),
                rows,
                manifest_hash,
            });
        }
        let catalog = Self {
            source_hash,
            shards,
        };
        if lines.next().is_some() || catalog.encode().as_bytes() != bytes {
            return Err(invalid());
        }
        Ok(catalog)
    }

    fn encode(&self) -> String {
        use std::fmt::Write as _;
        let mut out = format!(
            "MXU1\nsource_sha256={}\nshards={}\n",
            hex(&self.source_hash),
            self.shards.len()
        );
        for shard in &self.shards {
            writeln!(
                &mut out,
                "{}\t{}\t{}\t{}\t{}\t{}",
                shard.id,
                mode_name(shard.mode),
                shard.first_key,
                shard.last_key,
                shard.rows,
                hex(&shard.manifest_hash)
            )
            .expect("String write");
        }
        out
    }

    pub fn load(root: &Path, approved_hash: Digest) -> io::Result<Self> {
        use std::os::windows::fs::OpenOptionsExt;
        let file = OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(root.join("catalog.mxu"))?;
        if !file.metadata()?.is_file() {
            return Err(invalid());
        }
        let mut bytes = Vec::new();
        file.take(MAX_CATALOG_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        Self::parse(approved_hash, &bytes)
    }

    /// Read-only verified catalog inventory for resource validation.
    pub fn descriptors(&self) -> &[Descriptor] {
        &self.shards
    }

    pub fn source_hash(&self) -> Digest {
        self.source_hash
    }

    /// A covered range may have gaps; a returned shard is not proof that
    /// the exact key exists. Never search by Unicode codepoint or Big Five.
    pub fn route(&self, mode: Mode, key: &str) -> Option<&Descriptor> {
        if !valid_key(mode, key) {
            return None;
        }
        self.shards.iter().find(|shard| {
            shard.mode == mode && shard.first_key.as_str() <= key && key <= shard.last_key.as_str()
        })
    }

    /// Verify the selected manifest and contents, including the catalog's
    /// claimed mode, boundaries and row count. Caller uses trusted root and
    /// performs all disk work off the TSF callback. No fallback on corruption.
    pub fn load_for_key(
        &self,
        root: &Path,
        mode: Mode,
        key: &str,
    ) -> io::Result<Option<VerifiedResource>> {
        let Some(shard) = self.route(mode, key) else {
            return Ok(None);
        };
        Self::load_descriptor(root, shard).map(Some)
    }

    fn load_descriptor(root: &Path, shard: &Descriptor) -> io::Result<VerifiedResource> {
        let resource = VerifiedResource::load_dir(&root.join(&shard.id), shard.manifest_hash)?;
        let mut count = 0;
        let mut first = None;
        let mut last = None;
        for entry in resource.lexicon.entries() {
            if entry.mode != shard.mode {
                return Err(invalid());
            }
            first.get_or_insert(entry.key.as_str());
            last = Some(entry.key.as_str());
            count += 1;
        }
        if first != Some(shard.first_key.as_str())
            || last != Some(shard.last_key.as_str())
            || count != shard.rows
        {
            return Err(invalid());
        }
        Ok(resource)
    }
}

const MAX_CACHED_SHARDS: usize = 4;
const MAX_REFINEMENT_LOADS: usize = 4;
// Four resident shards, four extra cold loads, symbols and common words.
const MAX_QUERY_WEIGHTS: usize = 10;

pub type WeightProvider<'a> = dyn FnMut(NonZeroU32) -> io::Result<Option<Personalization>> + 'a;

struct QueryWeights<'a, 'b> {
    provider: &'a mut WeightProvider<'b>,
    values: BTreeMap<NonZeroU32, Option<Personalization>>,
}

impl QueryWeights<'_, '_> {
    fn ensure(&mut self, generation: NonZeroU32) -> io::Result<()> {
        if !self.values.contains_key(&generation) {
            if self.values.len() == MAX_QUERY_WEIGHTS {
                return Err(invalid());
            }
            let weights = (self.provider)(generation)?;
            if weights
                .as_ref()
                .is_some_and(|value| value.generation() != generation)
            {
                return Err(invalid());
            }
            self.values.insert(generation, weights);
        }
        Ok(())
    }

    fn get(&self, generation: NonZeroU32) -> Option<&Personalization> {
        self.values.get(&generation).and_then(Option::as_ref)
    }
}

struct Module {
    generation: NonZeroU32,
    resource: VerifiedResource,
    word_cost: u32,
}

enum LookupFailure {
    Budget,
    Io(io::Error),
}

/// False means only the exact snapshot is available; no partial beam result.
pub struct RefinedSnapshot {
    pub candidates: CandidateSet,
    pub refinement_complete: bool,
}

pub struct WorkerRefinement<'a> {
    pub english: &'a BTreeSet<String>,
    pub model: &'a ContextModel,
    pub context: &'a Context,
}

struct Cached {
    index: usize,
    resource: VerifiedResource,
    generation: NonZeroU32,
}

enum CorrectionCache {
    Unbuilt,
    Unsupported,
    Ready(CorrectionPlan),
}

/// Dedicated resource worker, not a TSF callback API. Owns one approved
/// catalog and one exclusively opened registry; cache uses LRU and retains
/// immutable verified bytes in parsed form. Reopen to change approved catalog.
/// Four shards is a count bound, not a measured RAM budget.
pub struct ShardWorker {
    root: PathBuf,
    catalog: Catalog,
    scope_digest: Digest,
    generation: NonZeroU32,
    registry: Registry,
    cache: VecDeque<Cached>,
    symbols: Option<Module>,
    words: Option<Module>,
    context_model: Option<Arc<VerifiedContext>>,
    correction: CorrectionCache,
}

/// Each digest comes from the caller's trusted, independently reviewed
/// resource configuration, never from a manifest discovered in the pack.
#[derive(Clone, Copy)]
pub struct PinnedResource<'a> {
    pub path: &'a Path,
    pub digest: Digest,
}

/// Complete worker startup scope. Context is a verified table file;
/// the other three paths are resource directories.
#[derive(Clone, Copy)]
pub struct WorkerBundle<'a> {
    pub catalog: PinnedResource<'a>,
    pub words: PinnedResource<'a>,
    pub symbols: PinnedResource<'a>,
    pub context: PinnedResource<'a>,
    pub word_cost: u32,
    pub preload: Option<InputMode>,
}

impl ShardWorker {
    /// Construct all required modules before publishing a ready worker.
    /// A failed load consumes the exclusive registry handle and returns no
    /// worker. Successfully registered IDs can remain in the ledger; they
    /// are never rolled back or reused after a failed startup.
    /// If preload is requested, capacity refusal is an error, not readiness.
    /// With no preload, catalog shards remain independently verified on demand.
    pub fn open_bundle(bundle: WorkerBundle<'_>, registry: Registry) -> io::Result<Self> {
        let model = VerifiedContext::load(bundle.context.path, bundle.context.digest)?;
        let mut worker = Self::open_with_symbols(
            bundle.catalog.path,
            bundle.catalog.digest,
            registry,
            bundle.symbols.path,
            bundle.symbols.digest,
        )?
        .with_words_and_cost(bundle.words.path, bundle.words.digest, bundle.word_cost)?
        .with_context(model)?;
        if let Some(mode) = bundle.preload {
            if !worker.preload(mode)? {
                return Err(invalid());
            }
        }
        Ok(worker)
    }

    pub fn open(root: &Path, approved_catalog: Digest, mut registry: Registry) -> io::Result<Self> {
        let catalog = Catalog::load(root, approved_catalog)?;
        let generation = registry.register(approved_catalog)?;
        Ok(Self {
            root: root.to_owned(),
            catalog,
            scope_digest: approved_catalog,
            generation,
            registry,
            cache: VecDeque::new(),
            symbols: None,
            words: None,
            context_model: None,
            correction: CorrectionCache::Unbuilt,
        })
    }

    /// Bind an independently approved symbol-only module into the catalog
    /// identity. Changing either approved digest invalidates old stamps.
    pub fn open_with_symbols(
        root: &Path,
        approved_catalog: Digest,
        registry: Registry,
        symbol_root: &Path,
        approved_symbols: Digest,
    ) -> io::Result<Self> {
        let mut worker = Self::open(root, approved_catalog, registry)?;
        let resource = VerifiedResource::load_dir(symbol_root, approved_symbols)?;
        if resource
            .lexicon
            .entries()
            .any(|row| row.mode != Mode::Symbol)
        {
            return Err(invalid());
        }
        let generation = worker.registry.register(approved_symbols)?;
        let mut identity = b"MXU1+symbols-v1\0".to_vec();
        identity.extend_from_slice(&approved_catalog);
        identity.extend_from_slice(&approved_symbols);
        worker.scope_digest = sha256(&identity)?;
        worker.generation = worker.registry.register(worker.scope_digest)?;
        worker.symbols = Some(Module {
            generation,
            resource,
            word_cost: 0,
        });
        Ok(worker)
    }

    /// Attach one independently approved, bounded phonetic word module
    /// at service startup. Consume self so a failed load cannot be reused.
    /// Existing character-shard and symbol identities remain unchanged.
    pub fn with_words(self, root: &Path, approved_words: Digest) -> io::Result<Self> {
        self.with_words_and_cost(root, approved_words, 0)
    }

    /// The resource owner explicitly supplies the matching score policy.
    /// Bind it into the snapshot identity as well as the approved pack.
    pub fn with_words_and_cost(
        mut self,
        root: &Path,
        approved_words: Digest,
        word_cost: u32,
    ) -> io::Result<Self> {
        if self.words.is_some() || self.context_model.is_some() {
            return Err(invalid());
        }
        let resource = VerifiedResource::load_dir(root, approved_words)?;
        if resource.lexicon.entries().count() == 0
            || resource.lexicon.entries().any(|row| {
                !matches!(row.mode, Mode::Pinyin | Mode::Zhuyin)
                    || row.key.len() > 64
                    || !row.key.is_ascii()
                    || match row.mode {
                        Mode::Pinyin => !row
                            .key
                            .bytes()
                            .all(|b| b.is_ascii_lowercase() || matches!(b, b'1'..=b'5')),
                        Mode::Zhuyin => {
                            ZhuyinLayout::default().canonical(&row.key).as_deref()
                                != Some(row.key.as_str())
                        }
                        _ => true,
                    }
            })
            || self
                .catalog
                .shards
                .iter()
                .any(|shard| shard.manifest_hash == approved_words)
        {
            return Err(invalid());
        }
        let generation = self.registry.register(approved_words)?;
        let mut identity = b"MXU1+words-v1\0".to_vec();
        identity.extend_from_slice(&sha256(self.catalog.encode().as_bytes())?);
        if let Some(symbols) = &self.symbols {
            identity.push(1);
            identity.extend_from_slice(&symbols.resource.manifest_hash);
        } else {
            identity.push(0);
        }
        identity.extend_from_slice(&approved_words);
        if word_cost != 0 {
            identity.extend_from_slice(b"nbest-v1\0");
            identity.extend_from_slice(&word_cost.to_le_bytes());
        }
        self.scope_digest = sha256(&identity)?;
        self.generation = self.registry.register(self.scope_digest)?;
        self.words = Some(Module {
            generation,
            resource,
            word_cost,
        });
        self.correction = CorrectionCache::Unbuilt;
        Ok(self)
    }

    /// Attach an independently verified context table after all word and
    /// symbol modules. The bound model is authoritative for refinement;
    /// the caller's legacy model is used only by unbound fixture workers.
    /// Reopen to replace or remove a model. Dictionary row IDs are unchanged.
    pub fn with_context(mut self, model: VerifiedContext) -> io::Result<Self> {
        if self.context_model.is_some() {
            return Err(invalid());
        }
        let mut identity = b"MXU1+context-v1\0".to_vec();
        identity.extend_from_slice(&self.scope_digest);
        identity.extend_from_slice(&model.digest());
        self.scope_digest = sha256(&identity)?;
        self.generation = self.registry.register(self.scope_digest)?;
        self.context_model = Some(Arc::new(model));
        Ok(self)
    }

    pub fn generation(&self) -> NonZeroU32 {
        self.generation
    }

    pub fn cached_shards(&self) -> usize {
        self.cache.len()
    }

    /// Optional service-start preloading, never called on a TSF key callback.
    /// Load a whole mode only when it fits the existing cache count bound.
    /// False leaves the cache untouched; an I/O error must prevent readiness.
    /// Does not read input, learning scores or host/session information.
    pub fn preload(&mut self, mode: InputMode) -> io::Result<bool> {
        let required: Vec<_> = self
            .catalog
            .shards
            .iter()
            .enumerate()
            .filter_map(|(index, shard)| {
                let selected = match mode {
                    InputMode::Auto => true,
                    InputMode::Pinyin => shard.mode == Mode::Pinyin,
                    InputMode::Zhuyin => shard.mode == Mode::Zhuyin,
                    InputMode::English => false,
                };
                selected.then_some(index)
            })
            .collect();
        if required.len() > MAX_CACHED_SHARDS {
            return Ok(false);
        }
        let hits: Vec<_> = required
            .iter()
            .copied()
            .filter(|index| self.cache.iter().any(|entry| entry.index == *index))
            .collect();
        for index in hits {
            self.ensure(index)?;
        }
        for index in required {
            self.ensure(index)?;
        }
        Ok(true)
    }

    fn ensure(&mut self, index: usize) -> io::Result<()> {
        if let Some(position) = self.cache.iter().position(|entry| entry.index == index) {
            let entry = self.cache.remove(position).ok_or_else(invalid)?;
            self.cache.push_back(entry);
            return Ok(());
        }
        let descriptor = self.catalog.shards.get(index).ok_or_else(invalid)?;
        // Evict before reading another shard to maintain the retained count.
        if self.cache.len() == MAX_CACHED_SHARDS {
            self.cache.pop_front();
        }
        let resource = Catalog::load_descriptor(&self.root, descriptor)?;
        let generation = self.registry.register(descriptor.manifest_hash)?;
        self.cache.push_back(Cached {
            index,
            resource,
            generation,
        });
        Ok(())
    }

    fn refinement_postings(
        &mut self,
        mode: Mode,
        key: &str,
        loads: &mut usize,
        weights: &mut QueryWeights<'_, '_>,
    ) -> Result<Vec<(String, u64)>, LookupFailure> {
        let limit = if self
            .words
            .as_ref()
            .is_some_and(|words| words.word_cost != 0)
        {
            8
        } else {
            4
        };
        let mut postings = Vec::new();
        if let Some(words) = &self.words {
            if words.resource.lexicon.lookup_page(mode, key, 0, 1).total != 0 {
                weights
                    .ensure(words.generation)
                    .map_err(LookupFailure::Io)?;
                postings.extend(
                    ExactSource {
                        generation: words.generation,
                        lexicon: words.resource.lexicon.as_ref(),
                        personalization: weights.get(words.generation),
                    }
                    .beam_postings_with_limit(mode, key, limit)
                    .map_err(|_| LookupFailure::Io(invalid()))?,
                );
            }
        }
        if let Some(index) = self.catalog.shards.iter().position(|shard| {
            shard.mode == mode
                && valid_key(mode, key)
                && shard.first_key.as_str() <= key
                && key <= shard.last_key.as_str()
        }) {
            if !self.cache.iter().any(|entry| entry.index == index) {
                if *loads == MAX_REFINEMENT_LOADS {
                    return Err(LookupFailure::Budget);
                }
                *loads += 1;
            }
            self.ensure(index).map_err(LookupFailure::Io)?;
            let entry = self
                .cache
                .back()
                .ok_or_else(|| LookupFailure::Io(invalid()))?;
            weights
                .ensure(entry.generation)
                .map_err(LookupFailure::Io)?;
            postings.extend(
                ExactSource {
                    generation: entry.generation,
                    lexicon: entry.resource.lexicon.as_ref(),
                    personalization: weights.get(entry.generation),
                }
                .beam_postings_with_limit(mode, key, limit)
                .map_err(|_| LookupFailure::Io(invalid()))?,
            );
        }
        postings.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let mut seen = BTreeSet::new();
        postings.retain(|(word, _)| seen.insert(word.clone()));
        postings.truncate(limit);
        Ok(postings)
    }

    // Load the complete Zhuyin search scope, or do not offer correction.
    // Reuse the beam's remaining cold-load budget and current LRU capacity.
    fn correct(
        &mut self,
        candidates: &mut CandidateSet,
        mode: InputMode,
        layout: &ZhuyinLayout,
        loads: &mut usize,
        weights: &mut QueryWeights<'_, '_>,
    ) -> io::Result<bool> {
        if !needs_correction(candidates, mode, layout) {
            return Ok(true);
        }
        let required: Vec<_> = self
            .catalog
            .shards
            .iter()
            .enumerate()
            .filter_map(|(index, shard)| (shard.mode == Mode::Zhuyin).then_some(index))
            .collect();
        if required.len() > MAX_CACHED_SHARDS {
            return Ok(false);
        }
        let hits: Vec<_> = required
            .iter()
            .copied()
            .filter(|index| self.cache.iter().any(|entry| entry.index == *index))
            .collect();
        let misses = required.len() - hits.len();
        if misses > MAX_REFINEMENT_LOADS - *loads {
            return Ok(false);
        }
        *loads += misses;
        for index in hits {
            self.ensure(index)?;
        }
        for &index in &required {
            self.ensure(index)?;
        }
        for entry in self
            .cache
            .iter()
            .filter(|entry| required.contains(&entry.index))
        {
            weights.ensure(entry.generation)?;
        }
        if let Some(words) = &self.words {
            weights.ensure(words.generation)?;
        }
        let mut sources: Vec<_> = self
            .cache
            .iter()
            .filter(|entry| required.contains(&entry.index))
            .map(|entry| ExactSource {
                generation: entry.generation,
                lexicon: entry.resource.lexicon.as_ref(),
                personalization: weights.get(entry.generation),
            })
            .collect();
        if sources.len() != required.len() {
            return Err(invalid());
        }
        if let Some(words) = &self.words {
            sources.push(ExactSource {
                generation: words.generation,
                lexicon: words.resource.lexicon.as_ref(),
                personalization: weights.get(words.generation),
            });
        }
        if matches!(self.correction, CorrectionCache::Unbuilt) {
            self.correction = match CorrectionPlan::build(&sources).map_err(|_| invalid())? {
                Some(plan) => CorrectionCache::Ready(plan),
                None => CorrectionCache::Unsupported,
            };
        }
        match &self.correction {
            CorrectionCache::Ready(plan) => plan
                .refine(candidates, mode, layout, &sources)
                .map_err(|_| invalid()),
            CorrectionCache::Unsupported => Ok(false),
            CorrectionCache::Unbuilt => Err(invalid()),
        }
    }

    /// Worker-side bounded refinement across shards. Cold loads are capped
    /// separately from the exact lookup. On budget exhaustion return the
    /// unchanged exact result; on verification/I/O error fail closed.
    pub fn query_refined(
        &mut self,
        revision: NonZeroU64,
        raw: &str,
        mode: InputMode,
        layout: &ZhuyinLayout,
        eligibility: Eligibility,
        options: WorkerRefinement<'_>,
    ) -> io::Result<RefinedSnapshot> {
        self.query_refined_personalized(
            revision,
            raw,
            mode,
            layout,
            eligibility,
            (options, &mut |_| Ok(None)),
        )
    }

    /// Query-local weights provider, called once for each relevant generation
    /// only on the eligible worker path. None means learning is disabled.
    /// Provider errors and mismatched generations fail closed.
    pub fn query_refined_personalized(
        &mut self,
        revision: NonZeroU64,
        raw: &str,
        mode: InputMode,
        layout: &ZhuyinLayout,
        eligibility: Eligibility,
        (options, provider): (WorkerRefinement<'_>, &mut WeightProvider<'_>),
    ) -> io::Result<RefinedSnapshot> {
        let mut weights = QueryWeights {
            provider,
            values: BTreeMap::new(),
        };
        let mut candidates =
            self.query_weighted(revision, raw, mode, layout, eligibility, &mut weights)?;
        let mut loads = 0;
        // NAER milli-ppm weights use 100 + 32*floor(log2(count)).
        // 1e9 milli-ppm is the maximum normalized frequency; remove
        // that positive offset per extra word. Other packs retain legacy
        // additive scoring until their own score scale is established.
        let word_cost = self.words.as_ref().map_or(0, |words| words.word_cost);
        // Clone the immutable handle, not the model table, so the lookup
        // callback can borrow the worker mutably without changing the model.
        let bound_model = self.context_model.clone();
        let model = bound_model
            .as_ref()
            .map_or(options.model, |bound| bound.model());
        let completed = refine_exact_with_word_cost(
            &mut candidates,
            Refinement {
                mode,
                layout,
                english: options.english,
                model,
                context: options.context,
            },
            word_cost,
            |kind, key| self.refinement_postings(kind, key, &mut loads, &mut weights),
        );
        let mut refinement_complete = match completed {
            Ok(complete) => complete,
            Err(LookupFailure::Budget) => false,
            Err(LookupFailure::Io(error)) => return Err(error),
        };
        if refinement_complete && eligibility == Eligibility::Allowed {
            refinement_complete =
                self.correct(&mut candidates, mode, layout, &mut loads, &mut weights)?;
        }
        if refinement_complete && eligibility == Eligibility::Allowed && mode != InputMode::English
        {
            if let Some(symbols) = &self.symbols {
                // Do not consult learning for an empty/literal-only query.
                let page = candidates
                    .page(candidates.stamp(), 0, 2)
                    .ok_or_else(invalid)?;
                if page.total > 1 {
                    weights.ensure(symbols.generation)?;
                    expand_related_symbols_preserving_rank(
                        &mut candidates,
                        ExactSource {
                            generation: symbols.generation,
                            lexicon: symbols.resource.lexicon.as_ref(),
                            personalization: weights.get(symbols.generation),
                        },
                        word_cost != 0,
                    )
                    .map_err(|_| invalid())?;
                }
            }
        }
        Ok(RefinedSnapshot {
            candidates,
            refinement_complete,
        })
    }

    /// Exact-only catalog query, with global tone fallback and candidate
    /// identity. No file I/O for denied input or cache hits. Caller owns
    /// monotonically increasing revision and any host receipt. Use the
    /// separate refined entrypoint for beam/context and related symbols.
    pub fn query(
        &mut self,
        revision: NonZeroU64,
        raw: &str,
        mode: InputMode,
        layout: &ZhuyinLayout,
        eligibility: Eligibility,
    ) -> io::Result<CandidateSet> {
        self.query_personalized(revision, raw, mode, layout, eligibility, &mut |_| Ok(None))
    }

    pub fn query_personalized(
        &mut self,
        revision: NonZeroU64,
        raw: &str,
        mode: InputMode,
        layout: &ZhuyinLayout,
        eligibility: Eligibility,
        provider: &mut WeightProvider<'_>,
    ) -> io::Result<CandidateSet> {
        let mut weights = QueryWeights {
            provider,
            values: BTreeMap::new(),
        };
        self.query_weighted(revision, raw, mode, layout, eligibility, &mut weights)
    }

    fn query_weighted(
        &mut self,
        revision: NonZeroU64,
        raw: &str,
        mode: InputMode,
        layout: &ZhuyinLayout,
        eligibility: Eligibility,
        weights: &mut QueryWeights<'_, '_>,
    ) -> io::Result<CandidateSet> {
        let mut required = BTreeSet::new();
        if eligibility == Eligibility::Allowed {
            for key in exact_keys(raw, mode, layout) {
                for value in std::iter::once(key.key.as_str()).chain(key.fallback.as_deref()) {
                    if let Some(index) = self.catalog.shards.iter().position(|shard| {
                        shard.mode == key.mode
                            && valid_key(key.mode, value)
                            && shard.first_key.as_str() <= value
                            && value <= shard.last_key.as_str()
                    }) {
                        required.insert(index);
                    }
                }
            }
        }
        if required.len() > MAX_CACHED_SHARDS {
            return Err(invalid());
        }
        // Touch all required hits first so loading missing shards cannot
        // evict a required source that has not been touched yet.
        let hits: Vec<_> = required
            .iter()
            .copied()
            .filter(|index| self.cache.iter().any(|entry| entry.index == *index))
            .collect();
        for index in hits {
            self.ensure(index)?;
        }
        for &index in &required {
            self.ensure(index)?;
        }
        for entry in self
            .cache
            .iter()
            .filter(|entry| required.contains(&entry.index))
        {
            weights.ensure(entry.generation)?;
        }
        let word_source = self.words.as_ref().filter(|words| {
            eligibility == Eligibility::Allowed
                && exact_keys(raw, mode, layout).iter().any(|key| {
                    std::iter::once(key.key.as_str())
                        .chain(key.fallback.as_deref())
                        .any(|value| {
                            words
                                .resource
                                .lexicon
                                .lookup_page(key.mode, value, 0, 1)
                                .total
                                != 0
                        })
                })
        });
        if let Some(words) = word_source {
            weights.ensure(words.generation)?;
        }
        let mut sources: Vec<_> = self
            .cache
            .iter()
            .filter(|entry| required.contains(&entry.index))
            .map(|entry| ExactSource {
                generation: entry.generation,
                lexicon: entry.resource.lexicon.as_ref(),
                personalization: weights.get(entry.generation),
            })
            .collect();
        if sources.len() != required.len() {
            return Err(invalid());
        }
        if let Some(words) = word_source {
            sources.push(ExactSource {
                generation: words.generation,
                lexicon: words.resource.lexicon.as_ref(),
                personalization: weights.get(words.generation),
            });
        }
        query_exact(ExactQuery {
            stamp: Stamp {
                generation: self.generation,
                revision,
            },
            raw,
            mode,
            layout,
            eligibility,
            sources: &sources,
        })
        .map_err(|_| invalid())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compile_indexed;

    #[test]
    fn approved_catalog_routes_and_checks_loaded_shard() {
        let root = std::env::temp_dir().join(format!("moxu-catalog-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let pack = compile_indexed(
            "pinyin\tming2\t\u{20001}\t0\n".as_bytes(),
            "1",
            "original-fixture",
            "MIT",
        )
        .unwrap();
        let manifest = pack.manifest.encode();
        let manifest_hash = sha256(manifest.as_bytes()).unwrap();
        let dir = root.join("pinyin-0000");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("manifest.mxr"), &manifest).unwrap();
        std::fs::write(dir.join("lexicon.mxd"), &pack.rows).unwrap();
        std::fs::write(dir.join("lexicon.mxf"), &pack.index).unwrap();
        let text = format!(
            "MXU1\nsource_sha256={}\nshards=1\npinyin-0000\tpinyin\tming2\tming2\t1\t{}\n",
            hex(&[7; 32]),
            hex(&manifest_hash)
        );
        std::fs::write(root.join("catalog.mxu"), &text).unwrap();
        let approved = sha256(text.as_bytes()).unwrap();
        let catalog = Catalog::load(&root, approved).unwrap();
        assert_eq!(catalog.source_hash(), [7; 32]);
        assert!(Catalog::load(&root, [0; 32]).is_err());
        assert!(catalog.route(Mode::Pinyin, "ming3").is_none());
        let resource = catalog
            .load_for_key(&root, Mode::Pinyin, "ming2")
            .unwrap()
            .unwrap();
        let mut registry = Registry::provision(&root.join("registry")).unwrap();
        let engine = resource.activate(&mut registry, &[]).unwrap();
        let set = engine.query(NonZeroU64::new(1).unwrap(), "ming2", InputMode::Pinyin);
        let page = set.page(set.stamp(), 0, 9).unwrap();
        assert_eq!(page.items[0].candidate().surface, "\u{20001}");
        assert_eq!(page.items[0].candidate().surface.encode_utf16().count(), 2);
        for bad in [
            text.replace("pinyin-0000", "../escape"),
            text.replace("\tming2\tming2\t", "\tming3\tming2\t"),
            text.replace("\t1\t", "\t01\t"),
        ] {
            assert!(Catalog::parse(sha256(bad.as_bytes()).unwrap(), bad.as_bytes()).is_err());
        }
        let bad_count = text.replace("\t1\t", "\t2\t");
        let bad =
            Catalog::parse(sha256(bad_count.as_bytes()).unwrap(), bad_count.as_bytes()).unwrap();
        assert!(bad.load_for_key(&root, Mode::Pinyin, "ming2").is_err());
        std::fs::write(dir.join("lexicon.mxf"), b"corrupt").unwrap();
        assert!(catalog.load_for_key(&root, Mode::Pinyin, "ming2").is_err());
        drop(registry);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn worker_merges_modes_and_reloads_evicted_shard() {
        use std::fmt::Write as _;
        let root = std::env::temp_dir().join(format!("moxu-shard-worker-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let mut text = format!("MXU1\nsource_sha256={}\nshards=7\n", hex(&[9; 32]));
        for (index, (mode, key, surface, score)) in [
            ("pinyin", "a", "阿", 1),
            ("pinyin", "ai", "愛", 1),
            ("pinyin", "an", "安", 1),
            ("pinyin", "ang", "昂", 1),
            ("pinyin", "i", "\u{20001}", 20),
            ("zhuyin", "i", "喔", 10),
            ("zhuyin", "rup", "今", 11),
        ]
        .into_iter()
        .enumerate()
        {
            let id = format!("{mode}-{index:04}");
            let dir = root.join(&id);
            std::fs::create_dir(&dir).unwrap();
            let tsv = format!("{mode}\t{key}\t{surface}\t{score}\n");
            let pack = compile_indexed(tsv.as_bytes(), "1", "original-fixture", "MIT").unwrap();
            let manifest = pack.manifest.encode();
            std::fs::write(dir.join("manifest.mxr"), &manifest).unwrap();
            std::fs::write(dir.join("lexicon.mxd"), &pack.rows).unwrap();
            std::fs::write(dir.join("lexicon.mxf"), &pack.index).unwrap();
            writeln!(
                &mut text,
                "{id}\t{mode}\t{key}\t{key}\t1\t{}",
                hex(&sha256(manifest.as_bytes()).unwrap())
            )
            .unwrap();
        }
        std::fs::write(root.join("catalog.mxu"), &text).unwrap();
        let approved = sha256(text.as_bytes()).unwrap();
        let registry_path = root.join("registry");
        let registry = Registry::provision(&registry_path).unwrap();
        let mut worker = ShardWorker::open(&root, approved, registry).unwrap();
        let layout = ZhuyinLayout::default();
        let rev = |value| NonZeroU64::new(value).unwrap();
        let denied = worker
            .query(rev(1), "i", InputMode::Auto, &layout, Eligibility::Unknown)
            .unwrap();
        assert_eq!(denied.page(denied.stamp(), 0, 9).unwrap().total, 0);
        assert_eq!(worker.cached_shards(), 0);
        let set = worker
            .query(rev(2), "i", InputMode::Auto, &layout, Eligibility::Allowed)
            .unwrap();
        let stamp = set.stamp();
        let page = set.page(stamp, 0, 9).unwrap();
        assert_eq!(
            page.items
                .iter()
                .map(|item| item.candidate().surface.as_str())
                .collect::<Vec<_>>(),
            ["\u{20001}", "喔", "i"]
        );
        let first = page.items[0].dictionary_id().unwrap();
        let second = page.items[1].dictionary_id().unwrap();
        assert_eq!(first.row, second.row);
        assert_ne!(first.generation, second.generation);
        assert_ne!(first.generation, stamp.generation);
        assert_eq!(worker.cached_shards(), 2);
        let path = root.join("pinyin-0004/lexicon.mxf");
        let original = std::fs::read(&path).unwrap();
        std::fs::write(&path, b"corrupt").unwrap();
        let hit = worker
            .query(rev(3), "i", InputMode::Auto, &layout, Eligibility::Allowed)
            .unwrap();
        assert_eq!(
            hit.page(hit.stamp(), 0, 9).unwrap().items[0].dictionary_id(),
            Some(first)
        );
        for (index, key) in ["a", "ai", "an", "ang"].into_iter().enumerate() {
            worker
                .query(
                    rev(index as u64 + 4),
                    key,
                    InputMode::Pinyin,
                    &layout,
                    Eligibility::Allowed,
                )
                .unwrap();
            assert!(worker.cached_shards() <= MAX_CACHED_SHARDS);
        }
        assert!(worker
            .query(rev(8), "i", InputMode::Auto, &layout, Eligibility::Allowed)
            .is_err());
        std::fs::write(&path, original).unwrap();
        let reloaded = worker
            .query(rev(9), "i", InputMode::Auto, &layout, Eligibility::Allowed)
            .unwrap();
        assert_eq!(
            reloaded.page(reloaded.stamp(), 0, 9).unwrap().items[0].dictionary_id(),
            Some(first)
        );
        assert!(set.reserve(reloaded.stamp(), 0).is_none());
        drop(worker);
        let registry = Registry::open(&registry_path).unwrap();
        let mut reopened = ShardWorker::open(&root, approved, registry).unwrap();
        assert!(!reopened.preload(InputMode::Auto).unwrap());
        assert!(!reopened.preload(InputMode::Pinyin).unwrap());
        assert_eq!(reopened.cached_shards(), 0);
        assert!(reopened.preload(InputMode::English).unwrap());
        assert_eq!(reopened.cached_shards(), 0);
        assert!(reopened.preload(InputMode::Zhuyin).unwrap());
        assert_eq!(reopened.cached_shards(), 2);
        assert!(reopened.preload(InputMode::Zhuyin).unwrap());
        assert_eq!(reopened.cached_shards(), 2);
        let again = reopened
            .query(rev(10), "i", InputMode::Auto, &layout, Eligibility::Allowed)
            .unwrap();
        assert_eq!(again.stamp().generation, stamp.generation);
        assert_eq!(
            again.page(again.stamp(), 0, 9).unwrap().items[0].dictionary_id(),
            Some(first)
        );
        let model = ContextModel::from_tsv("阿\t安\t5").unwrap();
        let context = Context::default();
        let english = BTreeSet::from(["hello".to_owned()]);
        let options = || WorkerRefinement {
            english: &english,
            model: &model,
            context: &context,
        };
        let sentence = reopened
            .query_refined(
                rev(11),
                "aan",
                InputMode::Pinyin,
                &layout,
                Eligibility::Allowed,
                options(),
            )
            .unwrap();
        assert!(sentence.refinement_complete);
        let page = sentence
            .candidates
            .page(sentence.candidates.stamp(), 0, 9)
            .unwrap();
        assert_eq!(page.items[0].candidate().surface, "阿安");
        assert!(page.items[0].dictionary_id().is_none());
        let mixed = reopened
            .query_refined(
                rev(12),
                "iHello",
                InputMode::Auto,
                &layout,
                Eligibility::Allowed,
                options(),
            )
            .unwrap();
        assert!(mixed.refinement_complete);
        let page = mixed
            .candidates
            .page(mixed.candidates.stamp(), 0, 9)
            .unwrap();
        assert!(page
            .items
            .iter()
            .any(|item| item.candidate().surface == "\u{20001}Hello"
                && item.dictionary_id().is_none()));
        let denied = reopened
            .query_refined(
                rev(13),
                "aan",
                InputMode::Pinyin,
                &layout,
                Eligibility::Sensitive,
                options(),
            )
            .unwrap();
        assert_eq!(
            denied
                .candidates
                .page(denied.candidates.stamp(), 0, 9)
                .unwrap()
                .total,
            0
        );
        assert!(matches!(reopened.correction, CorrectionCache::Unbuilt));
        let typo = reopened
            .query_refined(
                rev(14),
                "ripu",
                InputMode::Zhuyin,
                &layout,
                Eligibility::Allowed,
                options(),
            )
            .unwrap();
        assert!(typo.refinement_complete);
        assert!(matches!(reopened.correction, CorrectionCache::Ready(_)));
        let page = typo.candidates.page(typo.candidates.stamp(), 0, 9).unwrap();
        let correction = &page.items[0];
        assert_eq!(correction.candidate().surface, "今");
        assert_eq!(
            correction.candidate().origin,
            moxu_core::input::Origin::Correction
        );
        assert_eq!(correction.candidate().edit_cost, 3);
        assert_eq!(correction.candidate().matched_key, "rup");
        let id = correction.dictionary_id().unwrap();
        assert_eq!(page.items.last().unwrap().candidate().surface, "ripu");
        let mut keys = moxu_core::phonetic::LAYOUT_KEYS.as_bytes().to_vec();
        let r = keys.iter().position(|&key| key == b'r').unwrap();
        let q = keys.iter().position(|&key| key == b'q').unwrap();
        keys.swap(r, q);
        let custom = ZhuyinLayout::from_keys(std::str::from_utf8(&keys).unwrap()).unwrap();
        let typo = reopened
            .query_refined(
                rev(15),
                "qipu",
                InputMode::Zhuyin,
                &custom,
                Eligibility::Allowed,
                options(),
            )
            .unwrap();
        let page = typo.candidates.page(typo.candidates.stamp(), 0, 9).unwrap();
        assert_eq!(page.items[0].dictionary_id(), Some(id));
        assert_eq!(page.items[0].candidate().surface, "今");
        assert!(matches!(reopened.correction, CorrectionCache::Ready(_)));
        let exact = reopened
            .query_refined(
                rev(16),
                "qup",
                InputMode::Zhuyin,
                &custom,
                Eligibility::Allowed,
                options(),
            )
            .unwrap();
        let page = exact
            .candidates
            .page(exact.candidates.stamp(), 0, 9)
            .unwrap();
        assert_eq!(
            page.items[0].candidate().origin,
            moxu_core::input::Origin::Zhuyin
        );
        let auto = reopened
            .query_refined(
                rev(17),
                "qipu",
                InputMode::Auto,
                &custom,
                Eligibility::Allowed,
                options(),
            )
            .unwrap();
        let page = auto.candidates.page(auto.candidates.stamp(), 0, 9).unwrap();
        assert!(page
            .items
            .iter()
            .all(|item| item.candidate().origin != moxu_core::input::Origin::Correction));
        let words_path = root.join("words");
        std::fs::create_dir(&words_path).unwrap();
        let (rows, _) = crate::words::import("安安\tan1 an1\n", "安安\t128\n").unwrap();
        let pack = compile_indexed(rows.as_bytes(), "1", "original-fixture", "MIT").unwrap();
        let manifest = pack.manifest.encode();
        let word_hash = sha256(manifest.as_bytes()).unwrap();
        std::fs::write(words_path.join("manifest.mxr"), &manifest).unwrap();
        std::fs::write(words_path.join("lexicon.mxd"), &pack.rows).unwrap();
        std::fs::write(words_path.join("lexicon.mxf"), &pack.index).unwrap();
        let original_generation = reopened.generation();
        let mut reopened = reopened.with_words(&words_path, word_hash).unwrap();
        assert_ne!(reopened.generation(), original_generation);
        assert!(matches!(reopened.correction, CorrectionCache::Unbuilt));
        let exact = reopened
            .query(
                rev(18),
                "an1an1",
                InputMode::Pinyin,
                &layout,
                Eligibility::Allowed,
            )
            .unwrap();
        let page = exact.page(exact.stamp(), 0, 9).unwrap();
        assert_eq!(page.items[0].candidate().surface, "安安");
        let word_id = page.items[0].dictionary_id().unwrap();
        assert_ne!(word_id.generation, exact.stamp().generation);
        let refined = reopened
            .query_refined(
                rev(19),
                "ananan",
                InputMode::Pinyin,
                &layout,
                Eligibility::Allowed,
                options(),
            )
            .unwrap();
        assert!(refined.refinement_complete);
        let page = refined
            .candidates
            .page(refined.candidates.stamp(), 0, 9)
            .unwrap();
        assert!(page
            .items
            .iter()
            .any(|item| item.candidate().surface == "安安安"));
        let denied = reopened
            .query_personalized(
                rev(20),
                "anan",
                InputMode::Pinyin,
                &layout,
                Eligibility::Sensitive,
                &mut |_| panic!("denied query consulted scores"),
            )
            .unwrap();
        assert_eq!(denied.page(denied.stamp(), 0, 9).unwrap().total, 0);
        assert!(matches!(reopened.correction, CorrectionCache::Unbuilt));
        let typo = reopened
            .query_refined(
                rev(21),
                "ripu",
                InputMode::Zhuyin,
                &layout,
                Eligibility::Allowed,
                options(),
            )
            .unwrap();
        assert!(typo.refinement_complete);
        assert!(matches!(reopened.correction, CorrectionCache::Ready(_)));
        let page = typo.candidates.page(typo.candidates.stamp(), 0, 9).unwrap();
        assert_eq!(page.items[0].dictionary_id(), Some(id));
        let (table, _) = crate::context::compile("阿\t安\n阿\t安\n").unwrap();
        let digest = sha256(table.as_bytes()).unwrap();
        let verified = VerifiedContext::verify(digest, table.as_bytes()).unwrap();
        let previous_generation = reopened.generation();
        let mut reopened = reopened.with_context(verified).unwrap();
        assert_ne!(reopened.generation(), previous_generation);
        let exact_after = reopened
            .query(
                rev(22),
                "an1an1",
                InputMode::Pinyin,
                &layout,
                Eligibility::Allowed,
            )
            .unwrap();
        assert!(exact.reserve(exact_after.stamp(), 0).is_none());
        let page = exact_after.page(exact_after.stamp(), 0, 9).unwrap();
        assert_eq!(page.items[0].dictionary_id(), Some(word_id));
        let sentence = reopened
            .query_refined(
                rev(23),
                "aan",
                InputMode::Pinyin,
                &layout,
                Eligibility::Allowed,
                options(),
            )
            .unwrap();
        let page = sentence
            .candidates
            .page(sentence.candidates.stamp(), 0, 9)
            .unwrap();
        assert_eq!(page.items[0].candidate().surface, "阿安");
        // The bound table contributes 288 rather than the legacy fixture's 5.
        assert_eq!(page.items[0].candidate().score, 290);
        let context_generation = reopened.generation();
        drop(reopened);
        let registry = Registry::open(&registry_path).unwrap();
        let verified = VerifiedContext::verify(digest, table.as_bytes()).unwrap();
        let reopened = ShardWorker::open(&root, approved, registry)
            .unwrap()
            .with_words(&words_path, word_hash)
            .unwrap()
            .with_context(verified)
            .unwrap();
        assert_eq!(reopened.generation(), context_generation);
        drop(reopened);

        let symbols_path = root.join("symbols");
        std::fs::create_dir(&symbols_path).unwrap();
        let pack = compile_indexed(
            "symbol\t安安\t★\t120\n".as_bytes(),
            "1",
            "original-fixture",
            "MIT",
        )
        .unwrap();
        let manifest = pack.manifest.encode();
        let symbols_hash = sha256(manifest.as_bytes()).unwrap();
        std::fs::write(symbols_path.join("manifest.mxr"), &manifest).unwrap();
        std::fs::write(symbols_path.join("lexicon.mxd"), &pack.rows).unwrap();
        std::fs::write(symbols_path.join("lexicon.mxf"), &pack.index).unwrap();
        let context_path = root.join("context.tsv");
        std::fs::write(&context_path, table.as_bytes()).unwrap();
        let bundle = WorkerBundle {
            catalog: PinnedResource {
                path: &root,
                digest: approved,
            },
            words: PinnedResource {
                path: &words_path,
                digest: word_hash,
            },
            symbols: PinnedResource {
                path: &symbols_path,
                digest: symbols_hash,
            },
            context: PinnedResource {
                path: &context_path,
                digest,
            },
            word_cost: 0,
            preload: Some(InputMode::Zhuyin),
        };
        let registry = Registry::open(&registry_path).unwrap();
        let mut worker = ShardWorker::open_bundle(bundle, registry).unwrap();
        assert_eq!(worker.cached_shards(), 2);
        let generation = worker.generation();
        let result = worker
            .query_refined(
                rev(24),
                "an1an1",
                InputMode::Pinyin,
                &layout,
                Eligibility::Allowed,
                options(),
            )
            .unwrap();
        let page = result
            .candidates
            .page(result.candidates.stamp(), 0, 9)
            .unwrap();
        let symbol = page
            .items
            .iter()
            .find(|item| item.candidate().surface == "★")
            .unwrap();
        let symbol_id = symbol.dictionary_id().unwrap();
        assert_ne!(symbol_id.generation, generation);
        assert_ne!(symbol_id.generation, word_id.generation);
        assert!(page
            .items
            .iter()
            .any(|item| item.dictionary_id() == Some(word_id)));
        drop(worker);
        let registry = Registry::open(&registry_path).unwrap();
        let worker = ShardWorker::open_bundle(bundle, registry).unwrap();
        assert_eq!(worker.generation(), generation);
        drop(worker);
        let registry = Registry::open(&registry_path).unwrap();
        assert!(ShardWorker::open_bundle(
            WorkerBundle {
                preload: Some(InputMode::Auto),
                ..bundle
            },
            registry,
        )
        .is_err());
        let registry = Registry::open(&registry_path).unwrap();
        assert!(ShardWorker::open_bundle(
            WorkerBundle {
                context: PinnedResource {
                    digest: [0; 32],
                    ..bundle.context
                },
                ..bundle
            },
            registry,
        )
        .is_err());
        let registry = Registry::open(&registry_path).unwrap();
        assert!(ShardWorker::open_bundle(
            WorkerBundle {
                symbols: PinnedResource {
                    digest: [0; 32],
                    ..bundle.symbols
                },
                ..bundle
            },
            registry,
        )
        .is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
