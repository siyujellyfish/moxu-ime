//! Apartment-local physical key ownership, separate from candidate revision.
//! A focus/privacy/layout epoch must survive ordinary composition changes,
//! but be revoked on any uncertain context transition. No text or OS calls.
use super::key_policy::{PhysicalKey, Press, Route};
use moxu_ui_spike::navigation::Key;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Identity {
    vk: u8,
    slot: usize,
}

impl Identity {
    fn parse(vk: u32, flags: u32, up: bool) -> Option<Self> {
        let scan = ((flags >> 16) & 0xff) as usize;
        if !(1..=254).contains(&vk)
            || scan == 0
            || flags & 0xffff == 0
            || (flags & 0x8000_0000 != 0) != up
            || (up && flags & 0x4000_0000 == 0)
        {
            return None;
        }
        Some(Self {
            vk: vk as u8,
            slot: scan + if flags & 0x0100_0000 != 0 { 256 } else { 0 },
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Repeat {
    None,
    Text,
    Backspace,
    Move(Key),
}

impl Repeat {
    fn for_route(press: Press, route: Route) -> Self {
        match (press.key, route) {
            (PhysicalKey::Text(_), Route::Composition) => Self::Text,
            (PhysicalKey::Backspace, Route::Composition) => Self::Backspace,
            (
                _,
                Route::Candidate(
                    key @ (Key::Left
                    | Key::Right
                    | Key::Up
                    | Key::Down
                    | Key::PageUp
                    | Key::PageDown),
                ),
            ) => Self::Move(key),
            _ => Self::None,
        }
    }
}

#[derive(Clone, Copy)]
struct Held {
    vk: u8,
    repeat: Repeat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Down {
    /// No ownership or semantic action. Return to the application.
    Host,
    /// Already-owned physical key, but no additional semantic action.
    Suppress,
    /// Only a proposed action; the edit controller must independently accept it.
    Offer(Route),
}

/// Fixed-size ledger, no heap allocations or text retention. One entry per
/// physical scan code and extended flag. Test callbacks never mutate it.
pub struct Ownership {
    epoch: Option<u64>,
    last_epoch: u64,
    held: [Option<Held>; 512],
}

impl Default for Ownership {
    fn default() -> Self {
        Self {
            epoch: None,
            last_epoch: 0,
            held: [None; 512],
        }
    }
}

impl Ownership {
    /// Epoch is a trusted monotonic focus/privacy/layout identity, not a
    /// composition revision. Never reopen the same epoch after revocation.
    pub fn begin(&mut self, epoch: u64) -> bool {
        self.revoke();
        if epoch <= self.last_epoch {
            return false;
        }
        self.last_epoch = epoch;
        self.epoch = Some(epoch);
        true
    }

    pub fn revoke(&mut self) {
        self.epoch = None;
        self.held.fill(None);
    }

    /// Pure preview for OnTestKeyDown and fresh evaluation at OnKeyDown.
    /// None means untranslated/denied semantic intent. The owner must
    /// revoke before calling this on focus or privacy loss.
    pub fn down(
        &self,
        epoch: u64,
        vk: u32,
        flags: u32,
        intent: Option<(Press, Route)>,
    ) -> Down {
        if self.epoch != Some(epoch) {
            return Down::Host;
        }
        let Some(id) = Identity::parse(vk, flags, false) else {
            return Down::Host;
        };
        let repeated = flags & 0x4000_0000 != 0 || flags & 0xffff > 1;
        if let Some(held) = self.held[id.slot] {
            if held.vk != id.vk {
                return Down::Host;
            }
            if repeated {
                if let Some((press, route)) = intent {
                    if press.repeat
                        && held.repeat != Repeat::None
                        && Repeat::for_route(press, route) == held.repeat
                    {
                        return Down::Offer(route);
                    }
                }
            }
            return Down::Suppress;
        }
        if repeated {
            // A repeat cannot acquire a key that originally went to the host.
            return Down::Host;
        }
        match intent {
            Some((press, route)) if !press.repeat && route != Route::Host => Down::Offer(route),
            _ => Down::Host,
        }
    }

    /// Record ownership only AFTER a first OnKeyDown action has been
    /// accepted. A rejected action must not call this. A repeat already
    /// owns its key; it cannot create a second entry. If a reentrant edit
    /// invalidated the epoch, do not capture its release; the controller
    /// must still consume any original key whose edit was accepted.
    pub fn accept_down(
        &mut self,
        epoch: u64,
        vk: u32,
        flags: u32,
        press: Press,
        route: Route,
    ) -> bool {
        if self.down(epoch, vk, flags, Some((press, route))) != Down::Offer(route) {
            return false;
        }
        let Some(id) = Identity::parse(vk, flags, false) else {
            return false;
        };
        if self.held[id.slot].is_none() {
            self.held[id.slot] = Some(Held {
                vk: id.vk,
                repeat: Repeat::for_route(press, route),
            });
        }
        true
    }

    /// OnTestKeyUp: pure matching, no text translation or mutation.
    pub fn test_up(&self, epoch: u64, vk: u32, flags: u32) -> bool {
        self.epoch == Some(epoch)
            && Identity::parse(vk, flags, true)
                .is_some_and(|id| self.held[id.slot].is_some_and(|held| held.vk == id.vk))
    }

    /// OnKeyUp: consume only the matching owned physical key, once.
    pub fn up(&mut self, epoch: u64, vk: u32, flags: u32) -> bool {
        if !self.test_up(epoch, vk, flags) {
            return false;
        }
        let Some(id) = Identity::parse(vk, flags, true) else {
            return false;
        };
        self.held[id.slot] = None;
        true
    }
}
