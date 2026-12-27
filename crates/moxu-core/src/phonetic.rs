//! Initial standard Dachen mapping and structural syllable validation.
//! A full phonotactic dictionary and custom layouts remain separate work.

const KEYS: &str = "1qaz2wsxedcrfv5tgbyhnujm8ik,9ol.0p;/-";
const SYMBOLS: &str = "ㄅㄆㄇㄈㄉㄊㄋㄌㄍㄎㄏㄐㄑㄒㄓㄔㄕㄖㄗㄘㄙㄧㄨㄩㄚㄛㄜㄝㄞㄟㄠㄡㄢㄣㄤㄥㄦ";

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
