//! Токены из DESIGN.md.

pub type Rgb = [f32; 3];
const fn c(hex: u32) -> Rgb {
    [
        ((hex >> 16) & 255) as f32 / 255.0,
        ((hex >> 8) & 255) as f32 / 255.0,
        (hex & 255) as f32 / 255.0,
    ]
}

pub const SURFACE: Rgb = c(0x10121E);
pub const RAISED: Rgb = c(0x1B1E31);
pub const RAISED_HOVER: Rgb = c(0x262A45);
pub const TEXT: Rgb = c(0xF1F3FF);
pub const TEXT2: Rgb = c(0xA3A9C7);
pub const WHITE: Rgb = c(0xFFFFFF);
pub const CONTROL_OFF: Rgb = c(0x6B7196);
pub const USED: Rgb = c(0x4A54E6);
pub const ACTION: Rgb = c(0x2CB4F5);
pub const ACTION_HOVER: Rgb = c(0x5CC8FA);
pub const ON_ACTION: Rgb = c(0x03131E);
pub const FOCUS: Rgb = c(0x8FD6FF);
pub const WARN: Rgb = c(0xFFB020);
pub const DANGER: Rgb = c(0xFF5A52);

/// Оттенки пузырей: соседи по списку должны отличаться.
pub const BUBBLES: [Rgb; 7] = [
    c(0x2CB4F5),
    c(0x6A73FF),
    c(0x2FD6B5),
    c(0xB06BFF),
    c(0xFF7FA8),
    c(0xFFB86B),
    c(0x7FD35E),
];

pub const W: f32 = 720.0;
pub const H: f32 = 720.0;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Style {
    Hero,
    Title,
    Body,
    Label,
    Small,
    Icon,
    IconSmall,
}

pub const STYLES: [(Style, f32, i32); 7] = [
    (Style::Hero, 76.0, 300),
    (Style::Title, 17.0, 600),
    (Style::Body, 14.0, 400),
    (Style::Label, 14.0, 600),
    (Style::Small, 12.5, 400),
    (Style::Icon, 15.0, 400),
    (Style::IconSmall, 11.0, 400),
];

pub mod icon {
    pub const SETTINGS: &str = "\u{E713}";
    pub const MINIMIZE: &str = "\u{E921}";
    pub const CLOSE: &str = "\u{E8BB}";
    pub const BACK: &str = "\u{E72B}";
    pub const PLUS: &str = "\u{E710}";
    pub const MINUS: &str = "\u{E738}";
}
