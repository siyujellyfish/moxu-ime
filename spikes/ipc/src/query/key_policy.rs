//! Pure arbitration for an existing composition and presentation. No VK
//! translation, key consumption, document writes, or privacy determination.
//! The host must establish focus/eligibility and composition phase independently.
use moxu_core::{
    input::{Eligibility, InputMode},
    phonetic::ZhuyinLayout,
};
use moxu_ui_spike::navigation::{Hints, Key};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Composing,
    Selecting,
}

#[derive(Clone, Copy)]
pub struct Context<'a> {
    pub phase: Phase,
    pub mode: InputMode,
    pub layout: &'a ZhuyinLayout,
    pub eligibility: Eligibility,
    pub focused: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    pub windows: bool,
    pub altgr: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhysicalKey {
    Text(char),
    Space,
    Enter,
    Backspace,
    Escape,
    Left,
    Right,
    Up,
    Down,
    PageUp,
    PageDown,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Press {
    pub key: PhysicalKey,
    pub modifiers: Modifiers,
    pub repeat: bool,
}

impl Press {
    pub fn plain(key: PhysicalKey) -> Self {
        Self {
            key,
            modifiers: Modifiers::default(),
            repeat: false,
        }
    }
}

/// Intent only. Host is not authorization to consume a key; callers must
/// revoke stale composition/presentation state when handing control back.
/// Composition asks the editing controller to handle the original key,
/// never implies automatic commit. Candidate requires a current token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Host,
    Composition,
    Candidate(Key),
}

fn phonetic(context: Context<'_>, c: char) -> bool {
    if !c.is_ascii_graphic() {
        return false;
    }
    let mut buf = [0; 4];
    let mut zhuyin = || context.layout.canonical(c.encode_utf8(&mut buf)).is_some();
    let pinyin = c.is_ascii_alphabetic() || matches!(c, '1'..='5');
    match context.mode {
        InputMode::Zhuyin => zhuyin(),
        InputMode::Pinyin => pinyin,
        InputMode::Auto => pinyin || zhuyin(),
        InputMode::English => false,
    }
}

pub(super) fn route(context: Context<'_>, hints: Hints, press: Press) -> Route {
    use PhysicalKey::*;
    if !context.focused
        || context.eligibility != Eligibility::Allowed
        || context.mode == InputMode::English
        || press.modifiers != Modifiers::default()
    {
        return Route::Host;
    }
    let selecting = context.phase == Phase::Selecting;
    match press.key {
        Left if hints.left => Route::Candidate(Key::Left),
        Right if hints.right => Route::Candidate(Key::Right),
        Up if hints.up => Route::Candidate(Key::Up),
        Down if hints.down => Route::Candidate(Key::Down),
        PageUp if hints.previous_page => Route::Candidate(Key::PageUp),
        PageDown if hints.next_page => Route::Candidate(Key::PageDown),
        // Directional/page actions can enter selection from composition.
        // The caller enters Selecting only after a successful navigation
        // event and revalidates the current presentation before committing.
        Escape if hints.collapse && !press.repeat => Route::Candidate(Key::Escape),
        Escape if selecting && hints.confirm && !press.repeat => Route::Candidate(Key::Escape),
        Escape if !press.repeat => Route::Composition,
        Backspace => Route::Composition,
        Space | Enter if selecting => {
            if hints.confirm && !press.repeat {
                Route::Candidate(Key::Confirm)
            } else {
                Route::Host
            }
        }
        Space | Enter => Route::Composition,
        Text(c @ '1'..='9') if selecting => {
            let digit = c as u8 - b'0';
            if digit <= hints.digits && !press.repeat {
                Route::Candidate(Key::Digit(digit))
            } else {
                Route::Host
            }
        }
        Text(c) if phonetic(context, c) => Route::Composition,
        _ => Route::Host,
    }
}

/// The same arbitration determines which unmodified keys may be advertised.
/// Rendering and off/basic/full settings are separate from this policy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EffectiveHints {
    pub left: bool,
    pub right: bool,
    pub up: bool,
    pub down: bool,
    pub previous_page: bool,
    pub next_page: bool,
    pub digits: u8,
    pub space: bool,
    pub enter: bool,
    pub escape: bool,
}

pub(super) fn effective(context: Context<'_>, hints: Hints) -> EffectiveHints {
    use PhysicalKey::*;
    let candidate = |key| {
        matches!(
            route(context, hints, Press::plain(key)),
            Route::Candidate(_)
        )
    };
    EffectiveHints {
        left: candidate(Left),
        right: candidate(Right),
        up: candidate(Up),
        down: candidate(Down),
        previous_page: candidate(PageUp),
        next_page: candidate(PageDown),
        digits: ('1'..='9').take_while(|&c| candidate(Text(c))).count() as u8,
        space: candidate(Space),
        enter: candidate(Enter),
        escape: candidate(Escape),
    }
}
