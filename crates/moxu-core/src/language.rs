//! Bounded session-local language scoring and mixed phonetic segmentation.
//! Scores are deterministic integer weights, not calibrated probabilities.
use crate::{
    input::InputMode,
    lexicon::{InvalidResource, Lexicon, Mode},
    phonetic::{toneless_dachen, toneless_pinyin, ZhuyinLayout},
};
use std::collections::{BTreeMap, BTreeSet};

const MAX_WORD: usize = 256;
const MAX_MODEL_BYTES: usize = 4 * 1024 * 1024;
const MAX_MODEL_ROWS: usize = 32_768;
const MAX_BONUS: u32 = 10_000;
const MAX_SPAN: usize = 16;
const MAX_POSTINGS: usize = 4;
const BEAM: usize = 4;
pub(crate) const MAX_REFINED_POSTINGS: usize = 8;
const REFINED_BEAM: usize = 8;
const MAX_EXPANSIONS: usize = 16_384;

fn valid_word(word: &str) -> bool {
    !word.is_empty() && word.len() <= MAX_WORD && !word.chars().any(char::is_control)
}

/// At most two prior committed words. Do not persist or log this value.
#[derive(Default)]
pub struct Context {
    words: Vec<String>,
}

impl Context {
    pub fn from_words(words: &[&str]) -> Option<Self> {
        if words.len() > 2 || !words.iter().all(|word| valid_word(word)) {
            return None;
        }
        Some(Self {
            words: words.iter().map(|word| (*word).to_owned()).collect(),
        })
    }

    fn push(&mut self, word: &str) {
        if self.words.len() == 2 {
            self.words.remove(0);
        }
        self.words.push(word.to_owned());
    }

    fn copy(&self) -> Self {
        Self {
            words: self.words.clone(),
        }
    }
}

/// Independently supplied immutable bigram/trigram table; empty by default.
/// TSV: two or three words followed by a bounded nonnegative integer bonus.
#[derive(Default)]
pub struct ContextModel {
    weights: BTreeMap<Vec<String>, u32>,
}

impl ContextModel {
    pub fn from_tsv(text: &str) -> Result<Self, InvalidResource> {
        if text.len() > MAX_MODEL_BYTES {
            return Err(InvalidResource);
        }
        let mut weights = BTreeMap::new();
        for line in text
            .lines()
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
        {
            let mut fields: Vec<_> = line.split('\t').collect();
            if !(3..=4).contains(&fields.len()) {
                return Err(InvalidResource);
            }
            let score: u32 = fields
                .pop()
                .ok_or(InvalidResource)?
                .parse()
                .map_err(|_| InvalidResource)?;
            if score > MAX_BONUS
                || !fields.iter().all(|word| valid_word(word))
                || weights.len() >= MAX_MODEL_ROWS
            {
                return Err(InvalidResource);
            }
            let words = fields.into_iter().map(str::to_owned).collect();
            if weights.insert(words, score).is_some() {
                return Err(InvalidResource);
            }
        }
        Ok(Self { weights })
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.weights.is_empty()
    }

    pub(crate) fn bonus(&self, context: &Context, word: &str) -> u64 {
        if self.is_empty() {
            return 0;
        }
        let mut score = 0;
        for n in 1..=context.words.len() {
            let mut key = context.words[context.words.len() - n..].to_vec();
            key.push(word.to_owned());
            score += u64::from(*self.weights.get(&key).unwrap_or(&0));
        }
        score
    }
}

struct Hypothesis {
    text: String,
    score: u64,
    words: usize,
    mask: u8,
    context: Context,
}

pub(crate) struct Decoded {
    pub text: String,
    pub score: u64,
    pub mask: u8,
}

/// Separate bounded beams per language mask preserve mixed hypotheses.
pub(crate) fn decode(
    lexicon: &Lexicon,
    layout: &ZhuyinLayout,
    english: &BTreeSet<String>,
    model: &ContextModel,
    context: &Context,
    raw: &str,
    mode: InputMode,
) -> Vec<Decoded> {
    let decoded = decode_with(
        |kind, key| {
            Ok::<_, std::convert::Infallible>(
                lexicon
                    .lookup(kind, key, MAX_POSTINGS)
                    .into_iter()
                    .map(|row| (row.surface.clone(), u64::from(row.score)))
                    .collect(),
            )
        },
        layout,
        english,
        model,
        context,
        raw,
        (mode, 0),
    )
    .unwrap_or_else(|never| match never {});
    decoded
        .unwrap_or_default()
        .into_iter()
        .filter(|path| path.mask.count_ones() > 1 || !model.is_empty())
        .collect()
}

/// Shared decoder, independent of the storage layout. The provider supplies
/// ranked exact postings (four legacy or eight resource-scored). None means expansion budget spent;
/// a provider failure aborts the entire refinement.
pub(crate) fn decode_with<E>(
    mut lookup: impl FnMut(Mode, &str) -> Result<Vec<(String, u64)>, E>,
    layout: &ZhuyinLayout,
    english: &BTreeSet<String>,
    model: &ContextModel,
    context: &Context,
    raw: &str,
    (mode, word_cost): (InputMode, u32),
) -> Result<Option<Vec<Decoded>>, E> {
    if raw.len() < 2 || raw.len() > 64 || !raw.is_ascii() || mode == InputMode::English {
        return Ok(Some(vec![]));
    }
    let lower = raw.to_ascii_lowercase();
    let mut beams: Vec<Vec<Hypothesis>> = (0..=raw.len()).map(|_| Vec::new()).collect();
    beams[0].push(Hypothesis {
        text: String::new(),
        score: 0,
        words: 0,
        mask: 0,
        context: context.copy(),
    });
    // The published corpus weights are positive log-frequency offsets.
    // Compare signed net path scores so more short edges are not rewarded
    // just for their number. Keep the legacy additive policy at cost zero.
    let net = |h: &Hypothesis| i128::from(h.score) - i128::from(word_cost) * h.words as i128;
    let beam_width = if word_cost == 0 { BEAM } else { REFINED_BEAM };
    let posting_limit = if word_cost == 0 {
        MAX_POSTINGS
    } else {
        MAX_REFINED_POSTINGS
    };
    let mut expansions = 0;
    for start in 0..raw.len() {
        if beams[start].is_empty() {
            continue;
        }
        let parents = std::mem::take(&mut beams[start]);
        for (end, dest) in beams
            .iter_mut()
            .enumerate()
            .take((start + MAX_SPAN).min(raw.len()) + 1)
            .skip(start + 1)
        {
            let part = &lower[start..end];
            let physical = &raw[start..end];
            let zhuyin = layout.canonical(physical);
            let mut edges = Vec::new();
            for (kind, mask, key) in [
                (
                    Mode::Zhuyin,
                    1,
                    zhuyin.as_deref().filter(|_| mode != InputMode::Pinyin),
                ),
                (Mode::Pinyin, 2, (mode != InputMode::Zhuyin).then_some(part)),
            ] {
                let Some(key) = key else { continue };
                let mut rows = lookup(kind, key)?;
                if rows.is_empty() {
                    let fallback = if kind == Mode::Zhuyin {
                        toneless_dachen(key)
                    } else {
                        toneless_pinyin(key)
                    };
                    if let Some(key) = fallback {
                        rows = lookup(kind, key)?;
                    }
                }
                edges.extend(
                    rows.into_iter()
                        .take(posting_limit)
                        .map(|(word, score)| (word, score, mask)),
                );
            }
            if mode == InputMode::Auto && english.contains(part) {
                // Conservative heuristic; not a corpus-derived English weight.
                edges.push((physical.to_owned(), 1, 4));
            }
            for parent in &parents {
                for (word, score, mask) in &edges {
                    expansions += 1;
                    if expansions > MAX_EXPANSIONS {
                        return Ok(None); // Never publish a partially explored path.
                    }
                    let mut history = parent.context.copy();
                    let bonus = model.bonus(&history, word);
                    history.push(word);
                    dest.push(Hypothesis {
                        text: format!("{}{word}", parent.text),
                        score: parent.score + score + bonus,
                        words: parent.words + 1,
                        mask: parent.mask | *mask,
                        context: history,
                    });
                }
            }
            dest.sort_unstable_by(|a, b| {
                net(b)
                    .cmp(&net(a))
                    .then_with(|| a.words.cmp(&b.words))
                    .then_with(|| a.text.cmp(&b.text))
                    .then_with(|| a.mask.cmp(&b.mask))
            });
            let mut counts = [0; 8];
            let mut seen = BTreeSet::new();
            dest.retain(|h| {
                let count = &mut counts[usize::from(h.mask)];
                // A different sentence prefix can share the last two
                // words. Retain those alternatives in the bounded resource
                // beam; legacy decoding keeps its original state pruning.
                let prefix = if word_cost == 0 {
                    String::new()
                } else {
                    h.text.clone()
                };
                if *count == beam_width || !seen.insert((h.mask, h.context.words.clone(), prefix)) {
                    return false;
                }
                *count += 1;
                true
            });
        }
    }
    let mut counts = [0; 8];
    let mut surfaces = BTreeSet::new();
    let output_limit = if word_cost == 0 { 1 } else { REFINED_BEAM };
    Ok(Some(
        beams
            .pop()
            .unwrap_or_default()
            .into_iter()
            .filter(|h| {
                let count = &mut counts[usize::from(h.mask)];
                if h.words <= 1 || h.mask & 3 == 0 || *count >= output_limit {
                    return false;
                }
                if word_cost != 0 && !surfaces.insert(h.text.clone()) {
                    return false;
                }
                *count += 1;
                true
            })
            .map(|h| Decoded {
                text: h.text,
                score: h
                    .score
                    .saturating_sub(u64::from(word_cost) * (h.words - 1) as u64),
                mask: h.mask,
            })
            .collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_context_model_and_combined_bonus() {
        let model = ContextModel::from_tsv("我\t想\t3\n想\t吃\t5\n我\t想\t吃\t8").unwrap();
        let context = Context::from_words(&["我", "想"]).unwrap();
        assert_eq!(model.bonus(&context, "吃"), 13);
        assert_eq!(model.bonus(&context, "喝"), 0);
        assert!(Context::from_words(&["a", "b", "c"]).is_none());
        assert!(ContextModel::from_tsv("a\tb\t10001").is_err());
        assert!(ContextModel::from_tsv("a\tb\t1\na\tb\t2").is_err());
        // A positive offset on every posting must not automatically reward
        // extra cuts. Both hypotheses consume the same physical input.
        let layout = ZhuyinLayout::default();
        let english = BTreeSet::new();
        let empty = ContextModel::default();
        let decode = |cost| {
            decode_with(
                |_, key| {
                    Ok::<_, std::convert::Infallible>(match key {
                        "a" => vec![("甲".to_owned(), 700)],
                        "b" => vec![("乙".to_owned(), 700)],
                        "c" => vec![("丙".to_owned(), 700)],
                        "ab" => vec![("雙".to_owned(), 600)],
                        _ => Vec::new(),
                    })
                },
                &layout,
                &english,
                &empty,
                &Context::default(),
                "abc",
                (InputMode::Pinyin, cost),
            )
            .unwrap()
            .unwrap()
        };
        assert_eq!(decode(0)[0].text, "甲乙丙");
        assert_eq!(decode(1028)[0].text, "雙丙");
        let alternatives = decode_with(
            |_, key| {
                Ok::<_, std::convert::Infallible>(match key {
                    "a" => vec![("乙".to_owned(), 100), ("甲".to_owned(), 90)],
                    "b" => vec![("中".to_owned(), 100)],
                    "c" => vec![("文".to_owned(), 100)],
                    _ => Vec::new(),
                })
            },
            &layout,
            &english,
            &empty,
            &Context::default(),
            "abc",
            (InputMode::Pinyin, 1028),
        )
        .unwrap()
        .unwrap();
        assert_eq!(alternatives.len(), 2);
        assert_eq!(alternatives[0].text, "乙中文");
        assert_eq!(alternatives[1].text, "甲中文");
        assert_eq!(alternatives[0].score, 0);
        assert_eq!(alternatives[1].score, 0);
    }
}
