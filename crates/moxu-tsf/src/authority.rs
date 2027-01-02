//! Strict apartment-local authority adapter for HostKeyDriver.
//! No metadata hint, user preference or Ready service grants permission.
use crate::{
    composition::caret_range,
    privacy::{activation_hint, desktop_hint, inspect_admission, ActivationHint, ScopeHint},
    session_gate::Lease,
};
use moxu_core::input::Eligibility;
use moxu_ipc_spike::query::{host_keys::Policy, host_query::Live, settings_binding::Binding};
use std::{
    cell::Cell,
    num::NonZeroU64,
    panic::{catch_unwind, AssertUnwindSafe},
};
use windows::Win32::{
    Foundation::E_UNEXPECTED,
    UI::TextServices::{ITfContext, ITfThreadMgr},
};
use windows_core::{Error, Result};

fn denied() -> Error {
    Error::from_hresult(E_UNEXPECTED)
}

fn metadata_allowed(
    activation: ActivationHint,
    desktop: ActivationHint,
    scope: ScopeHint,
    independent: bool,
) -> bool {
    independent
        && activation == ActivationHint::DesktopHint
        && desktop == ActivationHint::DesktopHint
        && scope == ScopeHint::OrdinaryHint
}

struct CheckGuard<'a>(&'a Cell<bool>);
impl Drop for CheckGuard<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

/// One immutable context, settings and lease binding. Constructed inert.
/// Independent permission must cover the exact context, current field
/// eligibility, layout, user consent and transition notifications.
/// It must be revocable, nonblocking and cannot rely on cached scope hints.
/// No-cookie checks are not permission to write; the driver must recheck
/// with each actual granted cookie. Never retain or fabricate that cookie.
pub struct HostAuthority {
    manager: ITfThreadMgr,
    context: ITfContext,
    activation: Option<u32>,
    lease: Lease,
    binding: Binding,
    policy: Policy,
    permission: Box<dyn Fn() -> bool>,
    admitted: Cell<bool>,
    retired: Cell<bool>,
    checking: Cell<bool>,
}

impl HostAuthority {
    pub fn new(
        manager: ITfThreadMgr,
        context: ITfContext,
        activation: Option<u32>,
        lease: Lease,
        binding: Binding,
        policy: Policy,
        permission: impl Fn() -> bool + 'static,
    ) -> Self {
        Self {
            manager,
            context,
            activation,
            lease,
            binding,
            policy,
            permission: Box::new(permission),
            admitted: Cell::new(false),
            retired: Cell::new(false),
            checking: Cell::new(false),
        }
    }

    /// Environment diagnostic only, never field or user authorization.
    /// # Safety
    /// Call on the original activated apartment.
    pub unsafe fn environment_candidate(manager: &ITfThreadMgr, flags: Option<u32>) -> bool {
        activation_hint(manager, flags) == ActivationHint::DesktopHint
            && desktop_hint() == ActivationHint::DesktopHint
    }

    pub fn retire(&self) {
        self.retired.set(true);
        self.admitted.set(false);
        self.lease.revoke();
    }

    fn enter(&self) -> Result<CheckGuard<'_>> {
        if self.retired.get() || self.checking.replace(true) {
            self.retire();
            return Err(denied());
        }
        Ok(CheckGuard(&self.checking))
    }

    fn bound(&self) -> bool {
        let stamp = self.lease.stamp();
        !self.retired.get()
            && self.lease.current()
            && stamp.connection == self.policy.session
            && stamp.generation == self.policy.generation
            && Policy::from_settings(
                &self.binding,
                self.policy.epoch,
                self.policy.session,
                self.policy.generation,
            )
            .is_ok_and(|policy| policy == self.policy)
    }

    unsafe fn metadata(&self, cookie: Option<u32>) -> Result<()> {
        if !self.bound() || !(self.permission)() {
            return Err(denied());
        }
        if !self.lease.focused(&self.manager, &self.context)? {
            return Err(denied());
        }
        let scope = if let Some(cookie) = cookie {
            let range = caret_range(&self.context, cookie)?;
            inspect_admission(&self.context, &range, cookie)
        } else if self.admitted.get() {
            // The independent live permission must sustain preview between
            // granted cookies. No write grant or cached scope authority.
            ScopeHint::OrdinaryHint
        } else {
            ScopeHint::Unknown
        };
        if !metadata_allowed(
            activation_hint(&self.manager, self.activation),
            desktop_hint(),
            scope,
            (self.permission)(),
        ) || !self.lease.focused(&self.manager, &self.context)?
            || !self.bound()
        {
            return Err(denied());
        }
        Ok(())
    }

    fn checked_metadata(&self, cookie: Option<u32>) -> Result<()> {
        // The caller of admit/live supplies the cookie and apartment.
        let result = catch_unwind(AssertUnwindSafe(|| unsafe { self.metadata(cookie) }))
            .unwrap_or_else(|_| Err(denied()));
        if result.is_err() {
            self.retire();
        }
        result
    }

    /// Initial admission requires a current read or write edit cookie.
    /// # Safety
    /// Caller owns the active apartment and the cookie is currently
    /// granted for this exact context.
    pub unsafe fn admit(&self, cookie: u32) -> Result<Live> {
        let _guard = self.enter()?;
        self.checked_metadata(Some(cookie))?;
        self.admitted.set(true);
        let revision = NonZeroU64::new(self.lease.stamp().revision).ok_or_else(denied)?;
        Ok(self.snapshot(revision))
    }

    fn snapshot(&self, revision: NonZeroU64) -> Live {
        Live {
            policy: self.policy,
            revision,
            focused: true,
            eligibility: Eligibility::Allowed,
        }
    }

    /// Revalidate before preview, dispatch, service polling and under
    /// each actual write cookie. Denial is irreversible.
    /// # Safety
    /// Caller owns the original apartment. Some(cookie) must be granted
    /// for this context and valid for the requested operation.
    pub unsafe fn live(&self, revision: NonZeroU64, cookie: Option<u32>) -> Result<Live> {
        let _guard = self.enter()?;
        if !self.admitted.get() || revision.get() < self.lease.stamp().revision {
            self.retire();
            return Err(denied());
        }
        self.checked_metadata(cookie)?;
        Ok(self.snapshot(revision))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_metadata_never_grants_independent_permission() {
        use ActivationHint::*;
        for activation in [Restricted, Unknown, DesktopHint] {
            for desktop in [Restricted, Unknown, DesktopHint] {
                for scope in [
                    ScopeHint::Restricted,
                    ScopeHint::Unknown,
                    ScopeHint::OrdinaryHint,
                ] {
                    for independent in [false, true] {
                        assert_eq!(
                            metadata_allowed(activation, desktop, scope, independent),
                            independent
                                && activation == DesktopHint
                                && desktop == DesktopHint
                                && scope == ScopeHint::OrdinaryHint
                        );
                    }
                }
            }
        }
    }
}
