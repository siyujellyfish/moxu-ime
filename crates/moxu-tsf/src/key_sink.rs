//! Shared COM key callback boundary. The installed processor still creates
//! a passive sink. A detached driver is not permission to activate a TIP.
use crate::{server::Lifetime, session_gate::FocusInvalidator};
use std::{
    cell::Cell,
    panic::{catch_unwind, AssertUnwindSafe},
};
use windows::Win32::{
    Foundation::{E_UNEXPECTED, LPARAM, WPARAM},
    UI::TextServices::{ITfContext, ITfKeyEventSink, ITfKeyEventSink_Impl},
};
use windows_core::{implement, Error, Ref, Result, BOOL, GUID};

/// Apartment-local host driver. It must independently authorize every
/// preview and actual event, including current context, settings, focus,
/// privacy, service lease and physical key ownership. No synchronous IPC,
/// resource loading, learning, or replay in a key callback.
///
/// Preview is observational. Actual dispatch reports true only for a
/// locally accepted action. An uncertain edit must revoke the epoch; it
/// must never be retried as a new key. The driver owns document reconciliation.
pub trait KeyDriver {
    /// Reentrant-safe, immediate revocation. No COM calls or RefCell borrow
    /// of state that could already be held by an interrupted callback.
    fn revoke(&self);
    /// Called after revocation; regain must obtain independent authority.
    fn focus_changed(&self, foreground: bool) -> Result<()>;
    fn test_down(&self, context: &ITfContext, w: WPARAM, l: LPARAM) -> Result<bool>;
    fn down(&self, context: &ITfContext, w: WPARAM, l: LPARAM) -> Result<bool>;
    fn test_up(&self, _: &ITfContext, _: WPARAM, _: LPARAM) -> Result<bool> {
        Ok(false)
    }
    fn up(&self, _: &ITfContext, _: WPARAM, _: LPARAM) -> Result<bool> {
        Ok(false)
    }
}

struct Busy<'a>(&'a Cell<bool>);
impl<'a> Busy<'a> {
    fn enter(flag: &'a Cell<bool>) -> Option<Self> {
        if flag.replace(true) {
            None
        } else {
            Some(Self(flag))
        }
    }
}
impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

#[implement(ITfKeyEventSink)]
struct KeySink {
    _life: Lifetime,
    focus: Option<FocusInvalidator>,
    driver: Option<Box<dyn KeyDriver>>,
    busy: Cell<bool>,
}

pub(crate) fn new_sink(focus: FocusInvalidator) -> ITfKeyEventSink {
    KeySink {
        _life: Lifetime::new(),
        focus: Some(focus),
        driver: None,
        busy: Cell::new(false),
    }
    .into()
}

/// Construct a detached COM sink for an independently authorized host
/// driver or a disposable verification store. Does not advise the sink,
/// publish a lease, authorize a field, or enable the installed processor.
pub fn detached_sink(driver: impl KeyDriver + 'static) -> ITfKeyEventSink {
    KeySink {
        _life: Lifetime::new(),
        focus: None,
        driver: Some(Box::new(driver)),
        busy: Cell::new(false),
    }
    .into()
}

pub(crate) fn bound_sink(
    focus: FocusInvalidator,
    driver: impl KeyDriver + 'static,
) -> ITfKeyEventSink {
    KeySink {
        _life: Lifetime::new(),
        focus: Some(focus),
        driver: Some(Box::new(driver)),
        busy: Cell::new(false),
    }
    .into()
}

fn invoke<T>(driver: &dyn KeyDriver, action: impl FnOnce() -> Result<T>) -> Result<T> {
    match catch_unwind(AssertUnwindSafe(action)) {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => {
            // A failed authority/dispatch callback cannot leave a queued
            // edit authorized. Revoke without borrowing the controller.
            let _ = catch_unwind(AssertUnwindSafe(|| driver.revoke()));
            Err(error)
        }
        Err(_) => {
            // Do not unwind through the COM boundary. Even a buggy driver
            // must not be invoked again on a reentrant stack.
            let _ = catch_unwind(AssertUnwindSafe(|| driver.revoke()));
            Err(Error::from_hresult(E_UNEXPECTED))
        }
    }
}

impl KeySink_Impl {
    fn key(
        &self,
        context: Ref<'_, ITfContext>,
        action: impl FnOnce(&dyn KeyDriver, &ITfContext) -> Result<bool>,
    ) -> Result<BOOL> {
        let (Some(driver), Some(context)) = (self.driver.as_deref(), context.as_ref()) else {
            return Ok(BOOL(0));
        };
        let Some(_busy) = Busy::enter(&self.busy) else {
            return Ok(BOOL(0));
        };
        invoke(driver, || action(driver, context)).map(|eaten| BOOL(i32::from(eaten)))
    }
}

impl ITfKeyEventSink_Impl for KeySink_Impl {
    fn OnSetFocus(&self, foreground: BOOL) -> Result<()> {
        if let Some(focus) = &self.focus {
            focus.invalidate();
        }
        let Some(driver) = self.driver.as_deref() else {
            return Ok(());
        };
        // Revoke immediately, even if COM reentered during an edit. A nested
        // focus notification cannot grant a new epoch on the old stack.
        invoke(driver, || {
            driver.revoke();
            let _busy = Busy::enter(&self.busy).ok_or_else(|| Error::from_hresult(E_UNEXPECTED))?;
            driver.focus_changed(foreground.as_bool())
        })
    }

    fn OnTestKeyDown(&self, context: Ref<'_, ITfContext>, w: WPARAM, l: LPARAM) -> Result<BOOL> {
        self.key(context, |driver, context| driver.test_down(context, w, l))
    }
    fn OnTestKeyUp(&self, context: Ref<'_, ITfContext>, w: WPARAM, l: LPARAM) -> Result<BOOL> {
        self.key(context, |driver, context| driver.test_up(context, w, l))
    }
    fn OnKeyDown(&self, context: Ref<'_, ITfContext>, w: WPARAM, l: LPARAM) -> Result<BOOL> {
        self.key(context, |driver, context| driver.down(context, w, l))
    }
    fn OnKeyUp(&self, context: Ref<'_, ITfContext>, w: WPARAM, l: LPARAM) -> Result<BOOL> {
        self.key(context, |driver, context| driver.up(context, w, l))
    }
    fn OnPreservedKey(&self, _: Ref<'_, ITfContext>, _: *const GUID) -> Result<BOOL> {
        Ok(BOOL(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct FaultDriver {
        revoked: Cell<u32>,
    }

    impl KeyDriver for FaultDriver {
        fn revoke(&self) {
            self.revoked.set(self.revoked.get() + 1);
        }

        fn focus_changed(&self, _: bool) -> Result<()> {
            Ok(())
        }

        fn test_down(&self, _: &ITfContext, _: WPARAM, _: LPARAM) -> Result<bool> {
            Ok(false)
        }

        fn down(&self, _: &ITfContext, _: WPARAM, _: LPARAM) -> Result<bool> {
            Err(Error::from_hresult(E_UNEXPECTED))
        }
    }

    #[test]
    fn callback_error_and_panic_revoke_but_success_does_not() {
        let driver = FaultDriver::default();
        assert!(!invoke(&driver, || Ok(false)).unwrap());
        assert_eq!(driver.revoked.get(), 0);
        let error = invoke::<bool>(&driver, || Err(Error::from_hresult(E_UNEXPECTED)));
        assert!(error.is_err());
        assert_eq!(driver.revoked.get(), 1);
        assert!(invoke::<bool>(&driver, || panic!("synthetic callback fault")).is_err());
        assert_eq!(driver.revoked.get(), 2);
    }

    #[test]
    fn nested_dispatch_never_releases_outer_guard() {
        let busy = Cell::new(false);
        let outer = Busy::enter(&busy).unwrap();
        assert!(Busy::enter(&busy).is_none());
        assert!(busy.get());
        drop(outer);
        assert!(!busy.get());
        assert!(Busy::enter(&busy).is_some());
    }
}
