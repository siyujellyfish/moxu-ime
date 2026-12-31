//! Apartment-side candidate dispatch, separate from COM and document edits.
//! All policy and translated input comes from an independently trusted host.
//! Do not enable a live key sink solely because this controller exists.
use super::{
    key_ownership::{Down, Ownership},
    key_policy::{Context, Press, Route},
    presentation::{Event, Presenter},
    settings_binding::Binding,
};
use moxu_core::input::{Eligibility, InputMode};
use moxu_ui_spike::navigation::Presentation;
use std::io;

/// A focus/privacy/layout/settings lease, independent of the composition
/// revision. A changed resource or service connection requires a new epoch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    pub epoch: u64,
    pub session: u64,
    pub generation: u64,
    pub settings_revision: u64,
    pub mode: InputMode,
}

impl Policy {
    /// The independent host owner supplies identity and actual focus
    /// authorization. This constructor binds the configured default mode;
    /// explicit per-context mode overrides are a future host concern.
    pub fn from_settings(
        binding: &Binding,
        epoch: u64,
        session: u64,
        generation: u64,
    ) -> io::Result<Self> {
        let settings = binding.preferences()?;
        let policy = Self {
            epoch,
            session,
            generation,
            settings_revision: settings.revision,
            mode: settings.default_mode,
        };
        if !policy.valid() {
            return Err(super::invalid());
        }
        Ok(policy)
    }

    fn valid(self) -> bool {
        self.epoch != 0
            && self.session != 0
            && self.generation != 0
            && self.settings_revision != 0
            && self.mode != InputMode::English
    }

    fn matches(self, token: Presentation) -> bool {
        token.session == self.session
            && token.generation == self.generation
            && token.settings_revision == self.settings_revision
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct KeyDown {
    pub token: Presentation,
    pub vk: u32,
    pub flags: u32,
    pub press: Option<Press>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Dispatch {
    Host,
    Suppressed,
    /// Not consumed yet. Call accept_composition only after the host
    /// has independently accepted the actual edit.
    Composition(Press),
    /// Local navigation or one-shot selection intent, not a document
    /// mutation. Selected still requires service reservation and edit.
    Candidate(Event),
}

#[derive(Default)]
pub struct Controller {
    policy: Option<Policy>,
    binding: Option<Binding>,
    ownership: Ownership,
    pending_composition: Option<KeyDown>,
}

impl Controller {
    /// Only an independently authorized owner may start a new epoch.
    /// A bad or repeated epoch fails closed.
    pub fn begin(&mut self, policy: Policy) -> bool {
        self.revoke();
        if !policy.valid() || !self.ownership.begin(policy.epoch) {
            return false;
        }
        self.policy = Some(policy);
        true
    }

    /// Install the exact binding for the entire focus epoch. Every
    /// preview, actual callback and composition acknowledgement checks
    /// it; the caller cannot accidentally omit it on one event.
    pub fn begin_bound(&mut self, policy: Policy, binding: &Binding) -> bool {
        if Policy::from_settings(binding, policy.epoch, policy.session, policy.generation).ok()
            != Some(policy)
        {
            self.revoke();
            return false;
        }
        if !self.begin(policy) {
            return false;
        }
        self.binding = Some(binding.clone());
        true
    }

    pub fn revoke(&mut self) {
        self.policy = None;
        self.binding = None;
        self.pending_composition = None;
        self.ownership.revoke();
    }

    fn authorized(&self, current: Policy, context: Context<'_>) -> bool {
        self.policy == Some(current)
            && self.binding.as_ref().is_none_or(|binding| {
                Policy::from_settings(binding, current.epoch, current.session, current.generation)
                    .ok()
                    == Some(current)
            })
            && context.focused
            && context.eligibility == Eligibility::Allowed
            && context.mode == current.mode
    }

    fn intent(
        presenter: &Presenter,
        context: Context<'_>,
        event: KeyDown,
    ) -> Option<(Press, Route)> {
        let press = event.press?;
        Some((press, presenter.route_key(event.token, context, press)))
    }

    /// Pure preview: no selection, navigation, edit or physical ownership
    /// changes. The actual callback must evaluate again with current state.
    pub fn test_down(
        &self,
        presenter: &Presenter,
        current: Policy,
        context: Context<'_>,
        event: KeyDown,
    ) -> Down {
        if !self.authorized(current, context) || !current.matches(presenter.view().token) {
            return Down::Host;
        }
        self.ownership.down(
            current.epoch,
            event.vk,
            event.flags,
            Self::intent(presenter, context, event),
        )
    }

    /// Revalidate independently supplied policy before any semantic action.
    /// A stale event token cannot navigate; a stale policy revokes the
    /// entire presentation and ownership. No blocking I/O or COM calls.
    pub fn key_down(
        &mut self,
        presenter: &mut Presenter,
        current: Policy,
        context: Context<'_>,
        event: KeyDown,
    ) -> io::Result<Dispatch> {
        // Only one outstanding offer; a later actual key event retires it.
        self.pending_composition = None;
        if !self.authorized(current, context) || !current.matches(presenter.view().token) {
            self.revoke();
            presenter.invalidate();
            return Ok(Dispatch::Host);
        }
        let decision = self.test_down(presenter, current, context, event);
        match decision {
            Down::Host => Ok(Dispatch::Host),
            Down::Suppress => Ok(Dispatch::Suppressed),
            Down::Offer(Route::Host) => Ok(Dispatch::Host),
            Down::Offer(Route::Composition) => {
                let press = event.press.ok_or_else(super::invalid)?;
                self.pending_composition = Some(event);
                Ok(Dispatch::Composition(press))
            }
            Down::Offer(route @ Route::Candidate(key)) => {
                let press = event.press.ok_or_else(super::invalid)?;
                let result = presenter.key(event.token, key);
                match result {
                    Ok(Event::Ignored) => Ok(
                        if self
                            .ownership
                            .down(current.epoch, event.vk, event.flags, None)
                            == Down::Suppress
                        {
                            Dispatch::Suppressed
                        } else {
                            Dispatch::Host
                        },
                    ),
                    Ok(action) => {
                        if !self.ownership.accept_down(
                            current.epoch,
                            event.vk,
                            event.flags,
                            press,
                            route,
                        ) {
                            // Do not publish an action without a valid owner.
                            self.revoke();
                            presenter.invalidate();
                            return Err(super::invalid());
                        }
                        Ok(Dispatch::Candidate(action))
                    }
                    Err(error) => {
                        self.revoke();
                        presenter.invalidate();
                        Err(error)
                    }
                }
            }
        }
    }

    /// After an accepted composition edit, record ownership using the
    /// original press and the still-current focus epoch. Do not reuse this
    /// to authorize an edit. The caller must consume an already-accepted
    /// edit even if a reentrant focus change made this return false.
    pub fn accept_composition(
        &mut self,
        current: Policy,
        context: Context<'_>,
        event: KeyDown,
    ) -> bool {
        if !self.authorized(current, context) || !current.matches(event.token) {
            self.revoke();
            return false;
        }
        if self.pending_composition.take() != Some(event) {
            return false;
        }
        event.press.is_some_and(|press| {
            self.ownership.accept_down(
                current.epoch,
                event.vk,
                event.flags,
                press,
                Route::Composition,
            )
        })
    }

    pub fn test_up(&self, current: Policy, context: Context<'_>, vk: u32, flags: u32) -> bool {
        self.authorized(current, context) && self.ownership.test_up(current.epoch, vk, flags)
    }

    pub fn key_up(&mut self, current: Policy, context: Context<'_>, vk: u32, flags: u32) -> bool {
        if !self.authorized(current, context) {
            self.revoke();
            return false;
        }
        // An actual release retires any still-unaccepted composition offer.
        self.pending_composition = None;
        self.ownership.up(current.epoch, vk, flags)
    }
}
