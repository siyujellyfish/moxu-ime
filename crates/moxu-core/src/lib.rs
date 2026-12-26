//! Platform-independent core boundary. Input engine implementation begins after feasibility validation.
#![forbid(unsafe_code)]

/// Product identifier shared by future adapters.
pub const PRODUCT_NAME: &str = "MoXu IME";

#[cfg(test)]
mod tests {
    #[test]
    fn product_name_is_stable() {
        assert_eq!(super::PRODUCT_NAME, "MoXu IME");
    }
}
