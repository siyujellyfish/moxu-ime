//! Standard and custom Zhuyin layout mapping and structural syllable validation.
//! Lexicon membership remains the authority for Mandarin combinations.

const KEYS: &str = "1qaz2wsxedcrfv5tgbyhnujm8ik,9ol.0p;/-";
const SYMBOLS: &str = "ㄅㄆㄇㄈㄉㄊㄋㄌㄍㄎㄏㄐㄑㄒㄓㄔㄕㄖㄗㄘㄙㄧㄨㄩㄚㄛㄜㄝㄞㄟㄠㄡㄢㄣㄤㄥㄦ";

/// Physical keys in canonical Dachen symbol order, followed by tones 2–5.
/// First-tone space stays fixed; layout changes never rewrite stored resources.
pub const LAYOUT_KEYS: &str = "1qaz2wsxedcrfv5tgbyhnujm8ik,9ol.0p;/-6347";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZhuyinLayout {
    physical: String,
}

impl Default for ZhuyinLayout {
    fn default() -> Self {
        Self {
            physical: LAYOUT_KEYS.to_owned(),
        }
    }
}

impl ZhuyinLayout {
    /// A one-to-one mapping for all 37 symbols and four tone keys.
    /// Restrict to printable ASCII, excluding reserved first-tone space.
    pub fn from_keys(keys: &str) -> Option<Self> {
        if keys.len() != LAYOUT_KEYS.len() {
            return None;
        }
        let mut seen = [false; 128];
        let physical = keys.to_ascii_lowercase();
        for b in physical.bytes() {
            if !b.is_ascii_graphic() || seen[usize::from(b)] {
                return None;
            }
            seen[usize::from(b)] = true;
        }
        Some(Self { physical })
    }

    pub fn is_standard(&self) -> bool {
        self.physical == LAYOUT_KEYS
    }

    /// Translate canonical dictionary keys back to actual layout keys.
    /// Deletion signatures use canonical keys, but edit costs use physical keys.
    pub(crate) fn physical_key_sequence(&self, canonical: &str) -> Option<String> {
        if !canonical.is_ascii() || canonical.len() > 64 {
            return None;
        }
        let mut out = String::with_capacity(canonical.len());
        for key in canonical.bytes() {
            if key == b' ' {
                out.push(' ');
                continue;
            }
            let offset = LAYOUT_KEYS.bytes().position(|b| b == key)?;
            out.push(char::from(self.physical.as_bytes()[offset]));
        }
        Some(out)
    }

    /// Canonical dictionary keys; preserve raw input separately in the caller.
    pub fn canonical(&self, raw: &str) -> Option<String> {
        if !raw.is_ascii() || raw.len() > 64 {
            return None;
        }
        let mut out = String::with_capacity(raw.len());
        for key in raw.bytes() {
            if key == b' ' {
                out.push(' ');
                continue;
            }
            let offset = self
                .physical
                .bytes()
                .position(|b| b == key.to_ascii_lowercase())?;
            out.push(char::from(LAYOUT_KEYS.as_bytes()[offset]));
        }
        Some(out)
    }
}

/// For resources without explicit tones, offer a fallback only after the
/// exact toned lookup misses. This is not a phonetic tone equivalence.
pub(crate) fn toneless_dachen(raw: &str) -> Option<&str> {
    let (_, tone) = parse_dachen(raw)?;
    (tone != Tone::Unspecified).then(|| &raw[..raw.len() - 1])
}

pub(crate) fn toneless_pinyin(raw: &str) -> Option<&str> {
    let key = pinyin_key(raw)?;
    key.as_bytes()
        .last()
        .is_some_and(|b| matches!(b, b'1'..=b'5'))
        .then(|| &raw[..raw.len() - 1])
}

/// Convert one physical standard-layout key to a Zhuyin symbol or tone.
/// Space is first-tone termination, not a visible syllable symbol.
pub fn dachen_symbol(key: char) -> Option<char> {
    match key.to_ascii_lowercase() {
        '6' => Some('ˊ'),
        '3' => Some('ˇ'),
        '4' => Some('ˋ'),
        '7' => Some('˙'),
        ' ' => None,
        key => KEYS
            .chars()
            .zip(SYMBOLS.chars())
            .find_map(|(k, s)| (k == key).then_some(s)),
    }
}

/// Structural syllable parser: initial, medial, final, optional tone.
/// Does not claim all phonotactically valid Mandarin combinations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Unspecified,
    First,
    Second,
    Third,
    Fourth,
    Neutral,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Syllable {
    pub initial: Option<char>,
    pub medial: Option<char>,
    pub final_sound: Option<char>,
}

pub fn parse_dachen(raw: &str) -> Option<(Syllable, Tone)> {
    let mut s = Syllable::default();
    let mut tone = Tone::Unspecified;
    for key in raw.chars() {
        if tone != Tone::Unspecified {
            return None;
        }
        if key == ' ' {
            tone = Tone::First;
            continue;
        }
        match dachen_symbol(key)? {
            c @ 'ㄅ'..='ㄙ'
                if s.initial.is_none() && s.medial.is_none() && s.final_sound.is_none() =>
            {
                s.initial = Some(c);
            }
            c @ 'ㄧ'..='ㄩ' if s.medial.is_none() && s.final_sound.is_none() => {
                s.medial = Some(c);
            }
            c @ 'ㄚ'..='ㄦ' if s.final_sound.is_none() => s.final_sound = Some(c),
            'ˊ' => tone = Tone::Second,
            'ˇ' => tone = Tone::Third,
            'ˋ' => tone = Tone::Fourth,
            '˙' => tone = Tone::Neutral,
            _ => return None,
        }
    }
    if s.medial.is_none() && s.final_sound.is_none() && !matches!(s.initial, Some('ㄓ'..='ㄙ')) {
        return None;
    }
    Some((s, tone))
}

/// Normalize a single ASCII pinyin syllable; tone digits are optional.
/// Lexicon membership, not this structural validator, decides validity.
pub fn pinyin_key(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > 8 || !raw.is_ascii() {
        return None;
    }
    let lower = raw.to_ascii_lowercase();
    let body = lower.trim_end_matches(['1', '2', '3', '4', '5']);
    if body.is_empty()
        || lower.len() - body.len() > 1
        || !body.bytes().all(|b| b.is_ascii_lowercase())
    {
        return None;
    }
    Some(lower)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_mapping_examples() {
        assert_eq!(dachen_symbol('a'), Some('ㄇ'));
        assert_eq!(dachen_symbol('n'), Some('ㄙ'));
        assert_eq!(dachen_symbol('u'), Some('ㄧ'));
        assert_eq!(dachen_symbol('/'), Some('ㄥ'));
        assert_eq!(dachen_symbol('r'), Some('ㄐ'));
        assert_eq!(dachen_symbol('p'), Some('ㄣ'));
        let (s, t) = parse_dachen("au/4").unwrap();
        assert_eq!(
            (s.initial, s.medial, s.final_sound),
            (Some('ㄇ'), Some('ㄧ'), Some('ㄥ'))
        );
        assert_eq!(t, Tone::Fourth);
        assert_eq!(parse_dachen("rup ").unwrap().1, Tone::First);
        assert_eq!(parse_dachen("b").unwrap().0.initial, Some('ㄖ'));
    }

    #[test]
    fn custom_layout_and_tone_fallbacks() {
        let mut keys = LAYOUT_KEYS.as_bytes().to_vec();
        keys.swap(0, 1);
        let custom = ZhuyinLayout::from_keys(std::str::from_utf8(&keys).unwrap()).unwrap();
        assert_eq!(custom.canonical("1u/4").as_deref(), Some("qu/4"));
        assert_eq!(custom.canonical("Q").as_deref(), Some("1"));
        assert!(custom.canonical("🙂").is_none());
        assert!(ZhuyinLayout::from_keys(&"a".repeat(LAYOUT_KEYS.len())).is_none());
        assert_eq!(toneless_dachen("au/4"), Some("au/"));
        assert_eq!(toneless_dachen("rup "), Some("rup"));
        assert_eq!(toneless_dachen("au/44"), None);
        assert_eq!(toneless_pinyin("ming4"), Some("ming"));
        assert_eq!(toneless_pinyin("ming44"), None);
    }

    #[test]
    fn rejects_invalid_structure() {
        for bad in ["", "r", "ripu", "au/44", "au/4a", "4", "ruu", "@"] {
            assert!(parse_dachen(bad).is_none(), "{bad}");
        }
        assert_eq!(pinyin_key("MING4").as_deref(), Some("ming4"));
        for bad in ["", "ming44", "4ming", "m!ng", "4", "mǐng"] {
            assert!(pinyin_key(bad).is_none(), "{bad}");
        }
    }
}
