//! Apartment-side keyboard metadata adapter. No hooks, global polling,
//! input injection, logging, layout switching, or implicit authorization.
use super::key_policy::{Modifiers, Press};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardLayout, GetKeyboardState, ToUnicodeEx, HKL,
};

fn modifiers(state: &[u8; 256]) -> Modifiers {
    let down = |vk: usize| state[vk] & 0x80 != 0;
    Modifiers {
        shift: down(0x10) || down(0xa0) || down(0xa1),
        control: down(0x11) || down(0xa2) || down(0xa3),
        alt: down(0x12) || down(0xa4) || down(0xa5),
        windows: down(0x5b) || down(0x5c),
        altgr: down(0xa5),
    }
}

fn translate(vk: u32, flags: u32, state: &[u8; 256], layout: HKL) -> Option<Press> {
    let mods = modifiers(state);
    // Refuse modifiers and malformed metadata before calling the OS
    // translator. Never assume a US layout for text keys.
    if mods != Modifiers::default()
        || flags & 0xffff == 0
        || flags & 0x00ff_0000 == 0
        || flags & 0xa000_0000 != 0
        || layout.0.is_null()
    {
        return None;
    }
    if let Some(control) = Press::from_windows_key_down(vk, flags, mods, None) {
        return Some(control);
    }
    if !matches!(vk, 0x30..=0x39 | 0x41..=0x5a | 0xba..=0xc0 | 0xdb..=0xdf | 0xe2) {
        return None;
    }
    let mut output = [0u16; 8];
    let scan = (flags >> 16) & 0xff;
    // Bit 2 prevents ToUnicodeEx from modifying keyboard state on
    // Windows 10 1607+. Win11 is our minimum target family.
    let count = unsafe { ToUnicodeEx(vk, scan, state, &mut output, 4, Some(layout)) };
    if count != 1 {
        return None;
    }
    Press::from_windows_key_down(vk, flags, mods, char::from_u32(u32::from(output[0])))
}

/// Call only for a key event on the owning host apartment after independent
/// focus/privacy authorization. This adapter is not a privacy authority.
/// Returns no intent if the active layout changes during translation.
/// Dead-key history can influence ToUnicodeEx even with bit 2; do not
/// activate consumption on unsupported/unverified layout state.
pub fn current_key_down(vk: u32, flags: u32) -> Option<Press> {
    let layout = unsafe { GetKeyboardLayout(0) };
    let mut state = [0u8; 256];
    unsafe { GetKeyboardState(&mut state).ok()? };
    let press = translate(vk, flags, &state, layout)?;
    (unsafe { GetKeyboardLayout(0) } == layout).then_some(press)
}

/// Explicit disposable fixture probe: no simulated input and no layout
/// change. The real current layout is queried; arbitrary installed layouts
/// need not produce ASCII for the chosen key.
pub fn fixture_current_layout() -> bool {
    let layout = unsafe { GetKeyboardLayout(0) };
    let mut state = [0u8; 256];
    if unsafe { GetKeyboardState(&mut state) }.is_err() || layout.0.is_null() {
        return false;
    }
    let clean = [0u8; 256];
    let control = translate(0x0d, 0x001c_0001, &clean, layout);
    let mut modified = clean;
    modified[0xa2] = 0x80;
    control.is_some()
        && translate(0x0d, 0x001c_0001, &modified, layout).is_none()
        && translate(0x41, 0x801e_0001, &clean, layout).is_none()
        && translate(0xe7, 0x001e_0001, &clean, layout).is_none()
}
