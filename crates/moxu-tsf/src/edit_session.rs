//! One-shot edit-session boundary. No document writes are wired to the key sink.
use crate::server::Lifetime;
use std::{
    cell::{Cell, RefCell},
    panic::{catch_unwind, AssertUnwindSafe},
    rc::Rc,
};
use windows::Win32::{
    Foundation::{E_UNEXPECTED, S_OK},
    UI::TextServices::{
        ITfContext, ITfEditSession, ITfEditSession_Impl, TF_ES_READWRITE, TF_ES_SYNC,
    },
};
use windows_core::{implement, Error, Result};

type EditAction = Box<dyn FnOnce(u32) -> Result<()>>;

#[implement(ITfEditSession)]
struct OnceSession {
    _life: Lifetime,
    action: RefCell<Option<EditAction>>,
    called: Rc<Cell<bool>>,
}
impl ITfEditSession_Impl for OnceSession_Impl {
    fn DoEditSession(&self, cookie: u32) -> Result<()> {
        let action = self
            .action
            .try_borrow_mut()
            .map_err(|_| Error::from_hresult(E_UNEXPECTED))?
            .take()
            .ok_or_else(|| Error::from_hresult(E_UNEXPECTED))?;
        self.called.set(true);
        catch_unwind(AssertUnwindSafe(|| action(cookie)))
            .unwrap_or_else(|_| Err(Error::from_hresult(E_UNEXPECTED)))
    }
}
fn once(action: impl FnOnce(u32) -> Result<()> + 'static) -> (ITfEditSession, Rc<Cell<bool>>) {
    let called = Rc::new(Cell::new(false));
    let session: ITfEditSession = OnceSession {
        _life: Lifetime::new(),
        action: RefCell::new(Some(Box::new(action))),
        called: Rc::clone(&called),
    }
    .into();
    (session, called)
}

/// Request a synchronous write lock only from a documented keystroke-handling context.
/// The callback receives the granted cookie, not a fabricated one.
/// # Safety
/// Caller must be on the owning TSF thread with a valid active client ID and context.
/// Action must use the cookie only during this invocation, recheck focus/generation,
/// and handle partial host mutations; it must not retain the cookie.
pub unsafe fn request_sync_write(
    context: &ITfContext,
    client_id: u32,
    action: impl FnOnce(u32) -> Result<()> + 'static,
) -> Result<()> {
    let (session, called) = once(action);
    let session_result =
        context.RequestEditSession(client_id, &session, TF_ES_SYNC | TF_ES_READWRITE)?;
    session_result.ok()?;
    if session_result != S_OK || !called.get() {
        return Err(Error::from_hresult(E_UNEXPECTED));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn callback_is_one_shot_and_propagates_cookie() {
        let _serial = crate::server::COM_TEST_LOCK.lock().unwrap();
        let seen = Rc::new(Cell::new(0));
        let value = Rc::clone(&seen);
        let (session, called) = once(move |cookie| {
            value.set(cookie);
            Ok(())
        });
        unsafe {
            session.DoEditSession(42).unwrap();
            assert!(session.DoEditSession(43).is_err());
        }
        assert!(called.get());
        assert_eq!(seen.get(), 42);
    }
    #[test]
    fn callback_error_propagates() {
        let _serial = crate::server::COM_TEST_LOCK.lock().unwrap();
        let (session, _) = once(|_| Err(Error::from_hresult(E_UNEXPECTED)));
        assert_eq!(
            unsafe { session.DoEditSession(1) }.unwrap_err().code(),
            E_UNEXPECTED
        );
    }
}
