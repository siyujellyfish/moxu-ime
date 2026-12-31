//! Platform-independent input-engine boundary.
#![forbid(unsafe_code)]

mod fst;
pub mod input;
pub mod language;
pub mod lexicon;
pub mod nmt;
pub mod phonetic;
pub mod snapshot;
pub mod translation;

/// Product identifier shared by future adapters.
pub const PRODUCT_NAME: &str = "MoXu IME";

#[cfg(test)]
mod tests {
    #[test]
    fn product_name_is_stable() {
        assert_eq!(super::PRODUCT_NAME, "MoXu IME");
    }
}
