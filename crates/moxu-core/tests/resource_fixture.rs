use std::collections::BTreeSet;

const FIXTURE: &str = include_str!("../../../resources/fixtures/lexicon.tsv");

#[test]
fn fixture_is_well_formed_and_unique() {
    let mut seen = BTreeSet::new();
    for line in FIXTURE.lines() {
        let fields: Vec<_> = line.split('\t').collect();
        assert_eq!(fields.len(), 4);
        assert!(matches!(
            fields[0],
            "zhuyin" | "pinyin" | "translation" | "symbol"
        ));
        assert!(!fields[1].is_empty() && !fields[2].is_empty());
        assert!(fields[3].parse::<u32>().is_ok());
        assert!(seen.insert((fields[0], fields[1], fields[2])));
    }
    assert_eq!(seen.len(), 7);
}

#[test]
fn fixture_contains_requested_examples() {
    for expected in [
        "zhuyin\tau/\t命\t100",
        "pinyin\tming\t命\t100",
        "translation\t測試\ttest\t100",
        "symbol\t讚\t👍\t100",
    ] {
        assert!(FIXTURE.lines().any(|line| line == expected));
    }
}
