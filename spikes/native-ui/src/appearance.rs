//! Renderer-independent appearance values. No platform or GPUI dependency.
//! A host resolves the user's theme/system colors before publishing a model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub fn parse_hex(value: &str) -> Option<Self> {
        let hex = value.strip_prefix('#')?;
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        Some(Self(
            u8::from_str_radix(&hex[0..2], 16).ok()?,
            u8::from_str_radix(&hex[2..4], 16).ok()?,
            u8::from_str_radix(&hex[4..6], 16).ok()?,
        ))
    }

    fn luminance(self) -> f64 {
        fn linear(value: u8) -> f64 {
            let s = f64::from(value) / 255.0;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * linear(self.0) + 0.7152 * linear(self.1) + 0.0722 * linear(self.2)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub paper: Rgb,
    pub ink: Rgb,
    pub selection: Rgb,
    pub selection_ink: Rgb,
}

impl Palette {
    pub const LIGHT: Self = Self {
        paper: Rgb(255, 255, 255),
        ink: Rgb(26, 26, 26),
        selection: Rgb(199, 219, 250),
        selection_ink: Rgb(26, 26, 26),
    };
    pub const DARK: Self = Self {
        paper: Rgb(32, 32, 32),
        ink: Rgb(240, 240, 240),
        selection: Rgb(71, 121, 184),
        selection_ink: Rgb(255, 255, 255),
    };

    /// Choose black or white for the greater sRGB luminance contrast
    /// against a custom selection fill. No system high-contrast override
    /// is inferred here: the host must resolve that separately.
    pub fn with_accent(mut self, accent: Rgb) -> Self {
        self.selection = accent;
        self.selection_ink = if accent.luminance() > 0.179_128_784_7 {
            Rgb(0, 0, 0)
        } else {
            Rgb(255, 255, 255)
        };
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Appearance {
    font_dip: u8,
    compact: bool,
    palette: Palette,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            font_dip: 18,
            compact: false,
            palette: Palette::LIGHT,
        }
    }
}

impl Appearance {
    pub fn new(font_dip: u8, compact: bool, palette: Palette) -> Option<Self> {
        (12..=36).contains(&font_dip).then_some(Self {
            font_dip,
            compact,
            palette,
        })
    }

    pub fn font_dip(self) -> i32 {
        i32::from(self.font_dip)
    }

    pub fn header_dip(self) -> i32 {
        (self.font_dip() + 6).max(24)
    }

    pub fn row_dip(self) -> i32 {
        self.font_dip() + if self.compact { 6 } else { 14 }
    }

    pub fn palette(self) -> Palette {
        self.palette
    }
}
