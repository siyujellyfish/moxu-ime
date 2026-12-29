//! Candidate arbitration and bounded typo suggestions.
//! No host writes, no learning, no networking, no automatic correction commits.
use crate::{
    language::{self, Context, ContextModel},
    lexicon::{InvalidResource, Lexicon, Mode},
    phonetic::{parse_dachen, toneless_dachen, toneless_pinyin, ZhuyinLayout},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

const MAX_RAW: usize = 64;
const MAX_CORRECTION_KEY: usize = 8;
const MAX_INDEX_KEYS: usize = 8192;
const MAX_SIGNATURES: usize = 300_000;
const MAX_MATCH_KEYS: usize = 256;
const MAX_CANDIDATES: usize = 16;

/// Bounded unified candidate snapshot; callers must honor its truncation flag.
pub const MAX_SNAPSHOT_CANDIDATES: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputMode {
    Auto,
    Zhuyin,
    Pinyin,
    English,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Origin {
    Zhuyin,
    Pinyin,
    Literal,
    Correction,
    Symbol,
    Mixed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub surface: String,
    pub origin: Origin,
    pub matched_key: String,
    pub score: u64,
    pub edit_cost: u16,
}

#[derive(Clone)]
pub(crate) struct RankedCandidate {
    pub(crate) candidate: Candidate,
    // Exact immutable dictionary row; synthesized paths and literals have none.
    pub(crate) row: Option<u32>,
}

/// Deletion signatures through distance two. ASCII only; bounded by eight keys.
fn signatures(key: &str) -> BTreeSet<String> {
    let mut all = BTreeSet::from([key.to_owned()]);
    let mut layer = all.clone();
    for _ in 0..2 {
        let mut next = BTreeSet::new();
        for s in layer {
            for i in 0..s.len() {
                let mut candidate = s.clone();
                candidate.remove(i);
                if all.insert(candidate.clone()) {
                    next.insert(candidate);
                }
            }
        }
        layer = next;
    }
    all
}

fn neighbor(a: u8, b: u8) -> bool {
    let rows = [
        b"1234567890".as_slice(),
        b"qwertyuiop",
        b"asdfghjkl;",
        b"zxcvbnm,./",
    ];
    let pos = |key| {
        rows.iter().enumerate().find_map(|(r, row)| {
            row.iter()
                .position(|&c| c == key)
                .map(|x| (r as i32, x as i32))
        })
    };
    match (pos(a), pos(b)) {
        (Some((r1, x1)), Some((r2, x2))) => (r1 - r2).abs() <= 1 && (x1 - x2).abs() <= 1,
        _ => false,
    }
}

/// Weighted optimal-string-alignment distance (restricted Damerau-Levenshtein).
/// Cost units are heuristic, not calibrated probabilities.
fn distance(a: &str, b: &str) -> u16 {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut d = [[0u16; MAX_CORRECTION_KEY + 1]; MAX_CORRECTION_KEY + 1];
    for (i, row) in d.iter_mut().enumerate().take(a.len() + 1) {
        row[0] = 2 * i as u16;
    }
    for (j, cell) in d[0].iter_mut().enumerate().take(b.len() + 1) {
        *cell = 2 * j as u16;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let sub = if a[i - 1] == b[j - 1] {
                0
            } else if neighbor(a[i - 1], b[j - 1]) {
                1
            } else {
                3
            };
            let mut cost = (d[i - 1][j] + 2)
                .min(d[i][j - 1] + 2)
                .min(d[i - 1][j - 1] + sub);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                cost = cost.min(d[i - 2][j - 2] + 1);
            }
            d[i][j] = cost;
        }
    }
    d[a.len()][b.len()]
}

pub(crate) fn correction_eligible(raw: &str, layout: &ZhuyinLayout) -> bool {
    (2..=MAX_CORRECTION_KEY).contains(&raw.len())
        && raw.is_ascii()
        && layout
            .canonical(raw)
            .is_some_and(|key| parse_dachen(&key).is_none())
}

pub(crate) struct CorrectionIndex {
    keys: Vec<String>,
    signatures: BTreeMap<String, Vec<usize>>,
}

impl CorrectionIndex {
    fn build(lexicon: &Lexicon) -> Result<Self, InvalidResource> {
        Self::build_many([lexicon])
    }

    pub(crate) fn build_many<'a>(
        lexicons: impl IntoIterator<Item = &'a Lexicon>,
    ) -> Result<Self, InvalidResource> {
        let mut keys = BTreeSet::new();
        for entry in lexicons.into_iter().flat_map(Lexicon::entries) {
            let key = &entry.key;
            if entry.mode == Mode::Zhuyin
                && key.is_ascii()
                && key.len() <= MAX_CORRECTION_KEY
                && parse_dachen(key).is_some()
            {
                keys.insert(key.clone());
                if keys.len() > MAX_INDEX_KEYS {
                    return Err(InvalidResource);
                }
            }
        }
        let keys: Vec<_> = keys.into_iter().collect();
        let mut index: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (id, key) in keys.iter().enumerate() {
            for sig in signatures(key) {
                index.entry(sig).or_default().push(id);
                if index.len() > MAX_SIGNATURES {
                    return Err(InvalidResource);
                }
            }
        }
        Ok(Self {
            keys,
            signatures: index,
        })
    }

    /// One shared key budget for all dictionaries. None means ambiguous
    /// search exceeded the bound, not that there were no matching keys.
    pub(crate) fn matching_keys(
        &self,
        raw: &str,
        layout: &ZhuyinLayout,
    ) -> Option<Vec<(&str, u16)>> {
        if !correction_eligible(raw, layout) {
            return Some(Vec::new());
        }
        let canonical = layout.canonical(raw)?;
        let mut ids = BTreeSet::new();
        for sig in signatures(&canonical) {
            if let Some(found) = self.signatures.get(&sig) {
                for &id in found {
                    ids.insert(id);
                    if ids.len() > MAX_MATCH_KEYS {
                        return None;
                    }
                }
            }
        }
        let mut matches = Vec::new();
        for id in ids {
            let key = &self.keys[id];
            let Some(physical) = layout.physical_key_sequence(key) else {
                continue;
            };
            let cost = distance(raw, &physical);
            if cost != 0 && cost <= 3 {
                matches.push((key.as_str(), cost));
            }
        }
        Some(matches)
    }

    fn suggest(&self, raw: &str, layout: &ZhuyinLayout, lexicon: &Lexicon) -> Vec<RankedCandidate> {
        let mut candidates = Vec::new();
        for (key, cost) in self.matching_keys(raw, layout).unwrap_or_default() {
            for entry in lexicon.lookup(Mode::Zhuyin, key, MAX_CANDIDATES) {
                candidates.push(RankedCandidate {
                    candidate: Candidate {
                        surface: entry.surface.clone(),
                        origin: Origin::Correction,
                        matched_key: key.to_owned(),
                        score: u64::from(entry.score),
                        edit_cost: cost,
                    },
                    row: lexicon.entry_id(entry),
                });
            }
        }
        candidates.sort_unstable_by(|a, b| {
            let (a, b) = (&a.candidate, &b.candidate);
            a.edit_cost
                .cmp(&b.edit_cost)
                .then_with(|| b.score.cmp(&a.score))
                .then_with(|| a.surface.cmp(&b.surface))
                .then_with(|| a.matched_key.cmp(&b.matched_key))
        });
        candidates
    }
}

pub struct Engine {
    lexicon: Arc<Lexicon>,
    corrections: Option<CorrectionIndex>,
    english: BTreeSet<String>,
    layout: ZhuyinLayout,
    language_model: ContextModel,
}

impl Engine {
    /// Only original/approved resources should be supplied. Failure to construct
    /// the bounded correction index disables suggestions, not ordinary lookup.
    pub fn new(lexicon: Lexicon, english: &[&str]) -> Self {
        Self::from_shared(Arc::new(lexicon), english)
    }

    pub(crate) fn from_shared(lexicon: Arc<Lexicon>, english: &[&str]) -> Self {
        let corrections = CorrectionIndex::build(&lexicon).ok();
        let english = english
            .iter()
            .filter(|word| {
                !word.is_empty()
                    && word.len() <= MAX_RAW
                    && word.bytes().all(|b| b.is_ascii_alphabetic())
            })
            .take(MAX_INDEX_KEYS)
            .map(|word| word.to_ascii_lowercase())
            .collect();
        Self {
            lexicon,
            corrections,
            english,
            layout: ZhuyinLayout::default(),
            language_model: ContextModel::default(),
        }
    }

    /// Replace the layout between sessions. Caller invalidates old revisions.
    pub fn with_layout(mut self, layout: ZhuyinLayout) -> Self {
        self.layout = layout;
        self
    }

    /// Install an approved immutable language model between sessions.
    pub fn with_language_model(mut self, model: ContextModel) -> Self {
        self.language_model = model;
        self
    }

    /// Compatibility view for existing Phase 2 adapters.
    pub fn candidates(&self, raw: &str, mode: InputMode) -> Vec<Candidate> {
        self.ranked(raw, mode, MAX_CANDIDATES)
            .0
            .into_iter()
            .map(|entry| entry.candidate)
            .collect()
    }

    /// Shared ranking implementation. Exact groups are bounded per mode;
    /// a truncated result must be distinguishable from a complete snapshot.
    pub(crate) fn ranked(
        &self,
        raw: &str,
        mode: InputMode,
        limit: usize,
    ) -> (Vec<RankedCandidate>, bool) {
        self.ranked_with_context(raw, mode, limit, &Context::default())
    }

    pub(crate) fn ranked_with_context(
        &self,
        raw: &str,
        mode: InputMode,
        limit: usize,
        context: &Context,
    ) -> (Vec<RankedCandidate>, bool) {
        self.ranked_with_boosts(raw, mode, limit, context, None)
    }

    /// Worker-supplied, validated immutable per-row boosts. No database I/O.
    pub(crate) fn ranked_with_boosts(
        &self,
        raw: &str,
        mode: InputMode,
        limit: usize,
        context: &Context,
        boosts: Option<&BTreeMap<u32, u32>>,
    ) -> (Vec<RankedCandidate>, bool) {
        debug_assert!((1..=MAX_SNAPSHOT_CANDIDATES).contains(&limit));
        let bonus = |row: Option<u32>| -> u64 {
            u64::from(
                row.and_then(|id| boosts.and_then(|values| values.get(&id)))
                    .copied()
                    .unwrap_or(0),
            )
        };
        if raw.is_empty()
            || raw.len() > MAX_RAW
            || !raw.is_ascii()
            || raw.bytes().any(|b| b.is_ascii_control())
        {
            return (vec![], false);
        }
        let literal = RankedCandidate {
            candidate: Candidate {
                surface: raw.to_owned(),
                origin: Origin::Literal,
                matched_key: raw.to_owned(),
                score: 0,
                edit_cost: 0,
            },
            row: None,
        };
        if mode == InputMode::English {
            return (vec![literal], false);
        }
        let normalized = raw.to_ascii_lowercase();
        let zhuyin = self.layout.canonical(raw);
        let mut out = Vec::new();
        let mut truncated = false;
        for (lookup, origin, enabled) in [
            (Mode::Zhuyin, Origin::Zhuyin, mode != InputMode::Pinyin),
            (Mode::Pinyin, Origin::Pinyin, mode != InputMode::Zhuyin),
        ] {
            if !enabled {
                continue;
            }
            let key = match lookup {
                Mode::Zhuyin => match zhuyin.as_deref() {
                    Some(key) => key,
                    None => continue,
                },
                _ => normalized.as_str(),
            };
            let fallback = match lookup {
                Mode::Zhuyin => toneless_dachen(key),
                Mode::Pinyin => toneless_pinyin(key),
                _ => None,
            };
            // Do not let neutral-weight toneless rows override an explicit tone.
            let exact = self.lexicon.lookup_page(lookup, key, 0, 1).total != 0;
            let lookup_key = if exact { key } else { fallback.unwrap_or(key) };
            let mut offset = 0;
            loop {
                let page = self
                    .lexicon
                    .lookup_page(lookup, lookup_key, offset, limit - offset);
                for entry in page.entries {
                    out.push(RankedCandidate {
                        candidate: Candidate {
                            surface: entry.surface.clone(),
                            origin,
                            matched_key: lookup_key.to_owned(),
                            score: u64::from(entry.score)
                                + self.language_model.bonus(context, &entry.surface)
                                + bonus(self.lexicon.entry_id(entry)),
                            edit_cost: 0,
                        },
                        row: self.lexicon.entry_id(entry),
                    });
                }
                match page.next_offset {
                    Some(next) if next < limit => offset = next,
                    Some(_) => {
                        truncated = true;
                        break;
                    }
                    None => break,
                }
            }
            if let Some(path) = self.lexicon.best_path(lookup, key) {
                if path.words > 1 {
                    out.push(RankedCandidate {
                        candidate: Candidate {
                            surface: path.text,
                            origin,
                            matched_key: key.to_owned(),
                            score: path.score,
                            edit_cost: 0,
                        },
                        row: None,
                    });
                }
            }
        }
        if mode == InputMode::Auto || !self.language_model.is_empty() {
            for path in language::decode(
                &self.lexicon,
                &self.layout,
                &self.english,
                &self.language_model,
                context,
                raw,
                mode,
            ) {
                let origin = match path.mask {
                    1 => Origin::Zhuyin,
                    2 => Origin::Pinyin,
                    _ => Origin::Mixed,
                };
                out.push(RankedCandidate {
                    candidate: Candidate {
                        surface: path.text,
                        origin,
                        matched_key: raw.to_owned(),
                        score: path.score,
                        edit_cost: 0,
                    },
                    row: None,
                });
            }
        }
        out.sort_unstable_by(|a, b| {
            let (a_value, b_value) = (&a.candidate, &b.candidate);
            b_value
                .score
                .cmp(&a_value.score)
                .then_with(|| a_value.origin.cmp(&b_value.origin))
                .then_with(|| a_value.surface.cmp(&b_value.surface))
                // Prefer an actual row to a synthesized equivalent on a tie.
                .then_with(|| b.row.is_some().cmp(&a.row.is_some()))
                .then_with(|| a.row.cmp(&b.row))
        });
        // Never correct in Auto/Pinyin/English mode, or overwrite a valid exact path.
        // The canonical index is layout independent; score physical edit distance.
        if out.is_empty() && mode == InputMode::Zhuyin {
            if let Some(index) = &self.corrections {
                out = index.suggest(&normalized, &self.layout, &self.lexicon);
                if boosts.is_some() {
                    for item in &mut out {
                        item.candidate.score += bonus(item.row);
                    }
                    // Personalization never outranks a lower physical edit cost.
                    out.sort_unstable_by(|a, b| {
                        a.candidate
                            .edit_cost
                            .cmp(&b.candidate.edit_cost)
                            .then_with(|| b.candidate.score.cmp(&a.candidate.score))
                            .then_with(|| a.candidate.surface.cmp(&b.candidate.surface))
                            .then_with(|| a.candidate.matched_key.cmp(&b.candidate.matched_key))
                    });
                }
            }
        }
        // Related symbols are ordinary ranked candidates, not reserved UI slots.
        // Search at most 16 high-ranked text keywords; do not expand corrections.
        let mut related = Vec::new();
        let mut keywords = BTreeSet::new();
        for parent in out
            .iter()
            .filter(|p| matches!(p.candidate.origin, Origin::Zhuyin | Origin::Pinyin))
            .take(16)
        {
            if !keywords.insert(parent.candidate.surface.as_str()) {
                continue;
            }
            for entry in self
                .lexicon
                .lookup(Mode::Symbol, &parent.candidate.surface, 4)
            {
                related.push(RankedCandidate {
                    candidate: Candidate {
                        surface: entry.surface.clone(),
                        origin: Origin::Symbol,
                        matched_key: parent.candidate.matched_key.clone(),
                        score: u64::from(entry.score).min(parent.candidate.score)
                            + bonus(self.lexicon.entry_id(entry)),
                        edit_cost: 0,
                    },
                    row: self.lexicon.entry_id(entry),
                });
            }
        }
        if !related.is_empty() {
            out.extend(related);
            out.sort_unstable_by(|a, b| {
                b.candidate
                    .score
                    .cmp(&a.candidate.score)
                    .then_with(|| a.candidate.origin.cmp(&b.candidate.origin))
                    .then_with(|| a.candidate.surface.cmp(&b.candidate.surface))
                    .then_with(|| b.row.is_some().cmp(&a.row.is_some()))
                    .then_with(|| a.row.cmp(&b.row))
            });
        }
        let mut seen = BTreeSet::new();
        seen.insert(raw.to_owned());
        out.retain(|c| seen.insert(c.candidate.surface.clone()));
        truncated |= out.len() >= limit;
        out.truncate(limit - 1);
        if mode == InputMode::Auto && self.english.contains(&normalized) {
            out.insert(0, literal);
        } else {
            out.push(literal);
        }
        (out, truncated)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Eligibility {
    Allowed,
    Sensitive,
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Character(char),
    Backspace,
    Escape,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyResult {
    Pass,
    Changed,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub revision: u64,
    pub raw: String,
    pub candidates: Vec<Candidate>,
}

/// Pure adapter state. Caller must reset on *every* focus transition, independently
/// verify eligibility, and acknowledge a host edit separately. No password detection here.
pub struct InputSession {
    raw: String,
    revision: u64,
    eligibility: Eligibility,
    mode: InputMode,
    candidates: Vec<Candidate>,
}

impl Default for InputSession {
    fn default() -> Self {
        Self {
            raw: String::new(),
            revision: 0,
            eligibility: Eligibility::Unknown,
            mode: InputMode::Auto,
            candidates: vec![],
        }
    }
}

impl InputSession {
    fn invalidate(&mut self) -> bool {
        if let Some(next) = self.revision.checked_add(1) {
            self.revision = next;
            true
        } else {
            self.eligibility = Eligibility::Unknown;
            self.raw.clear();
            self.candidates.clear();
            false
        }
    }

    pub fn reset(&mut self, eligibility: Eligibility, mode: InputMode) {
        self.raw.clear();
        self.candidates.clear();
        self.eligibility = eligibility;
        self.mode = mode;
        self.invalidate();
    }

    pub fn key(&mut self, key: Key, engine: &Engine) -> KeyResult {
        if self.eligibility != Eligibility::Allowed {
            return KeyResult::Pass;
        }
        match key {
            Key::Character(c)
                if c.is_ascii() && !c.is_ascii_control() && self.raw.len() < MAX_RAW =>
            {
                self.raw.push(c)
            }
            Key::Backspace if !self.raw.is_empty() => {
                self.raw.pop();
            }
            Key::Escape if !self.raw.is_empty() => self.raw.clear(),
            _ => return KeyResult::Pass,
        }
        if !self.invalidate() {
            return KeyResult::Pass;
        }
        self.candidates = engine.candidates(&self.raw, self.mode);
        KeyResult::Changed
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            revision: self.revision,
            raw: self.raw.clone(),
            candidates: self.candidates.clone(),
        }
    }

    /// Returns a one-shot selection intent. This is not acknowledgement of a TSF write.
    /// A failed/uncertain host edit must not replay this selection.
    pub fn select(&mut self, revision: u64, index: usize) -> Option<String> {
        if self.eligibility != Eligibility::Allowed || revision != self.revision {
            return None;
        }
        let surface = self.candidates.get(index)?.surface.clone();
        self.raw.clear();
        self.candidates.clear();
        self.invalidate().then_some(surface)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine() -> Engine {
        Engine::new(
            Lexicon::from_tsv(include_str!("../../../resources/fixtures/lexicon.tsv")).unwrap(),
            &["hello", "test", "ming"],
        )
    }

    #[test]
    fn mixed_candidates_and_literal_retention() {
        let e = engine();
        assert_eq!(e.candidates("au/", InputMode::Auto)[0].surface, "命");
        assert_eq!(e.candidates("ming", InputMode::Pinyin)[0].surface, "命");
        let ambiguous = e.candidates("MING", InputMode::Auto);
        assert_eq!(ambiguous[0].surface, "MING");
        assert!(ambiguous.iter().any(|x| x.surface == "命"));
        assert_eq!(e.candidates("Hello", InputMode::Auto)[0].surface, "Hello");
        assert_eq!(
            e.candidates("unknown", InputMode::Auto)[0].surface,
            "unknown"
        );
        assert_eq!(e.candidates("au/", InputMode::English)[0].surface, "au/");
        assert!(e.candidates("x\n", InputMode::Auto).is_empty());
    }

    #[test]
    fn toned_and_custom_input_preserves_literal_and_exact_priority() {
        let lex = Lexicon::from_tsv("pinyin\tming\t明\t900\npinyin\tming4\t命\t100\nzhuyin\tau/\t命\t100\nzhuyin\tqu/\t平\t100").unwrap();
        let e = Engine::new(lex, &[]);
        assert_eq!(e.candidates("MING4", InputMode::Pinyin)[0].surface, "命");
        let fallback = e.candidates("ming2", InputMode::Pinyin);
        assert_eq!(fallback[0].surface, "明");
        assert_eq!(fallback[0].matched_key, "ming");
        assert_eq!(fallback.last().unwrap().surface, "ming2");
        assert_eq!(e.candidates("au/4", InputMode::Zhuyin)[0].surface, "命");
        let mut keys = crate::phonetic::LAYOUT_KEYS.as_bytes().to_vec();
        keys.swap(0, 1);
        let e =
            e.with_layout(ZhuyinLayout::from_keys(std::str::from_utf8(&keys).unwrap()).unwrap());
        let custom = e.candidates("1u/", InputMode::Zhuyin);
        assert_eq!(custom[0].surface, "平");
        assert_eq!(custom[0].matched_key, "qu/");
        assert_eq!(custom.last().unwrap().surface, "1u/");
        assert!(e
            .candidates("ripu", InputMode::Zhuyin)
            .iter()
            .all(|c| c.origin != Origin::Correction));
    }

    #[test]
    fn related_symbol_candidates_are_ranked_and_keep_unicode_sequence() {
        let lex = Lexicon::from_tsv("pinyin\tzan\t讚\t100\npinyin\tzan\t贊\t90\nsymbol\t讚\t👍\t100\nsymbol\t讚\t👩‍💻\t80\nsymbol\t星星\t★\t100").unwrap();
        let e = Engine::new(lex, &[]);
        let (items, _) = e.ranked("zan", InputMode::Pinyin, 16);
        assert_eq!(items[0].candidate.surface, "讚");
        for word in ["👍", "👩‍💻"] {
            let item = items.iter().find(|c| c.candidate.surface == word).unwrap();
            assert_eq!(item.candidate.origin, Origin::Symbol);
            assert_eq!(item.candidate.matched_key, "zan");
            assert!(item.row.is_some());
        }
        assert!(!items.iter().any(|c| c.candidate.surface == "★"));
        assert_eq!(e.candidates("zan", InputMode::English).len(), 1);
    }

    #[test]
    fn mixed_path_preserves_english_case_and_context_changes_rank() {
        let lex = Lexicon::from_tsv("zhuyin\tau/\t命\t100\npinyin\tming\t名\t100\npinyin\tming\t明\t90\npinyin\ttian\t天\t100\npinyin\tyu\t雨\t100").unwrap();
        let model = ContextModel::from_tsv("光\t明\t50\n天\t雨\t10").unwrap();
        let e = Engine::new(lex, &["hello"]).with_language_model(model);
        let mixed = e.candidates("au/Hello", InputMode::Auto);
        assert!(mixed
            .iter()
            .any(|c| c.surface == "命Hello" && c.origin == Origin::Mixed));
        let both = e.candidates("au/ming", InputMode::Auto);
        assert!(both
            .iter()
            .any(|c| c.surface == "命名" && c.origin == Origin::Mixed));
        assert!(e
            .candidates("au/Hello", InputMode::Zhuyin)
            .iter()
            .all(|c| c.origin != Origin::Mixed));
        assert_eq!(e.candidates("Hello", InputMode::Auto)[0].surface, "Hello");
        let context = Context::from_words(&["光"]).unwrap();
        let (ranked, _) = e.ranked_with_context("ming", InputMode::Pinyin, 16, &context);
        assert_eq!(ranked[0].candidate.surface, "明");
        assert!(ranked[0].row.is_some());
        assert_eq!(e.candidates("ming", InputMode::Pinyin)[0].surface, "名");
        assert_eq!(e.candidates("tianyu", InputMode::Pinyin)[0].surface, "天雨");
    }

    #[test]
    fn typo_is_suggestion_only() {
        let e = engine();
        let suggestions = e.candidates("ripu", InputMode::Zhuyin);
        assert_eq!(suggestions[0].matched_key, "rup");
        assert_eq!(suggestions[0].surface, "今");
        assert_eq!(suggestions[0].origin, Origin::Correction);
        assert_eq!(suggestions[0].edit_cost, 3);
        assert_eq!(suggestions.last().unwrap().surface, "ripu");
        // Swap canonical r and q; the actual physical typo is qipu.
        let mut keys = crate::phonetic::LAYOUT_KEYS.as_bytes().to_vec();
        let r = keys.iter().position(|&key| key == b'r').unwrap();
        let q = keys.iter().position(|&key| key == b'q').unwrap();
        keys.swap(r, q);
        let custom = engine()
            .with_layout(ZhuyinLayout::from_keys(std::str::from_utf8(&keys).unwrap()).unwrap());
        let suggested = custom.candidates("qipu", InputMode::Zhuyin);
        assert_eq!(suggested[0].surface, "今");
        assert_eq!(suggested[0].matched_key, "rup");
        assert_eq!(suggested[0].edit_cost, distance("qipu", "qup"));
        assert_eq!(suggested.last().unwrap().surface, "qipu");
        assert_eq!(
            custom.candidates("qup", InputMode::Zhuyin)[0].origin,
            Origin::Zhuyin
        );
        assert_eq!(e.candidates("ripu", InputMode::Auto)[0].surface, "ripu");
        assert_eq!(
            e.candidates("rup", InputMode::Zhuyin)[0].origin,
            Origin::Zhuyin
        );
        assert!(e
            .candidates("ru", InputMode::Zhuyin)
            .iter()
            .all(|x| x.origin != Origin::Correction));
    }

    #[test]
    fn revision_and_sensitive_bypass() {
        let e = engine();
        let mut session = InputSession::default();
        assert_eq!(session.key(Key::Character('a'), &e), KeyResult::Pass);
        session.reset(Eligibility::Allowed, InputMode::Auto);
        for ch in "au/".chars() {
            assert_eq!(session.key(Key::Character(ch), &e), KeyResult::Changed);
        }
        let old = session.snapshot();
        session.key(Key::Backspace, &e);
        assert!(session.select(old.revision, 0).is_none());
        session.key(Key::Character('/'), &e);
        let ready = session.snapshot();
        assert_eq!(session.select(ready.revision, 0).as_deref(), Some("命"));
        assert!(session.select(ready.revision, 0).is_none());
        session.key(Key::Character('x'), &e);
        let prior = session.snapshot();
        session.reset(Eligibility::Sensitive, InputMode::Auto);
        assert_eq!(session.key(Key::Character('p'), &e), KeyResult::Pass);
        assert!(session.snapshot().raw.is_empty());
        assert!(session.snapshot().candidates.is_empty());
        assert!(session.select(prior.revision, 0).is_none());
        session.reset(Eligibility::Allowed, InputMode::Auto);
        session.key(Key::Character('a'), &e);
        assert_eq!(session.key(Key::Escape, &e), KeyResult::Changed);
        assert!(session.snapshot().raw.is_empty());
    }

    #[test]
    fn weighted_distance_and_bounds() {
        assert_eq!(distance("ripu", "rup"), 3);
        assert_eq!(distance("ru", "ur"), 1);
        assert_eq!(distance("r", "t"), 1);
        assert_eq!(distance("r", "m"), 3);
        let e = engine();
        let mut s = InputSession::default();
        s.reset(Eligibility::Allowed, InputMode::English);
        for _ in 0..MAX_RAW {
            assert_eq!(s.key(Key::Character('a'), &e), KeyResult::Changed);
        }
        assert_eq!(s.key(Key::Character('b'), &e), KeyResult::Pass);
        assert_eq!(s.snapshot().raw.len(), MAX_RAW);
    }
}
