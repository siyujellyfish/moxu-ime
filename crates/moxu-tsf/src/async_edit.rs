//! Thread-affine asynchronous edit ticket for UI-originated selection intents.
//! Never retains an edit cookie. The caller owns focus and revision checks.
use crate::server::Lifetime;
use std::{
    cell::{Cell, RefCell},
    panic::{catch_unwind, AssertUnwindSafe},
    rc::Rc,
};
use windows::Win32::{
    Foundation::E_UNEXPECTED,
    UI::TextServices::{
        ITfContext, ITfEditSession, ITfEditSession_Impl, TF_ES_ASYNC, TF_ES_READWRITE, TF_S_ASYNC,
    },
};
use windows_core::{implement, Error, Result, HRESULT};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditStatus {
    Pending,
    Running,
    Applied,
    Skipped,
    Failed(HRESULT),
    Cancelled,
    Abandoned,
}

type Action = Box<dyn FnOnce(u32) -> Result<bool>>;

struct Shared {
    status: Cell<EditStatus>,
    retired: Cell<bool>,
    action: RefCell<Option<Action>>,
}

/// Own on the TSF apartment; dropping or cancelling a pending ticket prevents
/// any later callback from running its action and releases the captured data.
/// Running host edits cannot be undone by cancellation.
#[must_use]
pub struct EditTicket(Rc<Shared>);

impl EditTicket {
    pub fn status(&self) -> EditStatus {
        self.0.status.get()
    }

    /// True once the scheduled COM callback returned or the session was discarded.
    /// Cancellation prevents mutation immediately, but does not dequeue TSF work.
    pub fn retired(&self) -> bool {
        self.0.retired.get()
    }

    pub fn cancel(&self) -> bool {
        if self.status() != EditStatus::Pending {
            return false;
        }
        self.0.status.set(EditStatus::Cancelled);
        let action = self.0.action.borrow_mut().take();
        drop(action);
        true
    }
}

impl Drop for EditTicket {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[implement(ITfEditSession)]
struct Deferred {
    _life: Lifetime,
    shared: Rc<Shared>,
}

impl Drop for Deferred {
    fn drop(&mut self) {
        self.shared.retired.set(true);
        if self.shared.status.get() == EditStatus::Pending {
            self.shared.status.set(EditStatus::Abandoned);
            let action = self.shared.action.borrow_mut().take();
            drop(action);
        }
    }
}

impl ITfEditSession_Impl for Deferred_Impl {
    fn DoEditSession(&self, cookie: u32) -> Result<()> {
        match self.shared.status.get() {
            EditStatus::Cancelled => {
                self.shared.retired.set(true);
                return Ok(());
            }
            EditStatus::Pending => {}
            _ => return Err(Error::from_hresult(E_UNEXPECTED)),
        }
        self.shared.status.set(EditStatus::Running);
        let action = self.shared.action.borrow_mut().take();
        let result = catch_unwind(AssertUnwindSafe(|| {
            action.ok_or_else(|| Error::from_hresult(E_UNEXPECTED))?(cookie)
        }))
        .unwrap_or_else(|_| Err(Error::from_hresult(E_UNEXPECTED)));
        match result {
            Ok(true) => self.shared.status.set(EditStatus::Applied),
            Ok(false) => self.shared.status.set(EditStatus::Skipped),
            Err(ref error) => self.shared.status.set(EditStatus::Failed(error.code())),
        }
        self.shared.retired.set(true);
        result.map(|_| ())
    }
}

fn deferred(action: impl FnOnce(u32) -> Result<bool> + 'static) -> (ITfEditSession, EditTicket) {
    let shared = Rc::new(Shared {
        status: Cell::new(EditStatus::Pending),
        retired: Cell::new(false),
        action: RefCell::new(Some(Box::new(action))),
    });
    let session: ITfEditSession = Deferred {
        _life: Lifetime::new(),
        shared: shared.clone(),
    }
    .into();
    (session, EditTicket(shared))
}

/// Queue a write from a UI/non-keystroke callback. A successful request means
/// accepted for scheduling, not applied. The caller must keep the ticket alive,
/// cancel on focus/revision invalidation, and inspect the eventual status.
/// Return false from the action when validation rejects an obsolete intent.
///
/// # Safety
/// Must be on the owning TSF apartment with active client ID/context. Action
/// must revalidate focus, generation, privacy and owned composition/caret with
/// the granted cookie. No retained cookie, host replay or learning on failure.
/// Never capture the ticket itself or a reference cycle in the action.
pub unsafe fn request_async_write(
    context: &ITfContext,
    client_id: u32,
    action: impl FnOnce(u32) -> Result<bool> + 'static,
) -> Result<EditTicket> {
    let (session, ticket) = deferred(action);
    let hr = context.RequestEditSession(client_id, &session, TF_ES_ASYNC | TF_ES_READWRITE)?;
    hr.ok()?;
    if hr != TF_S_ASYNC {
        return Err(Error::new(
            E_UNEXPECTED,
            format!(
                "Unexpected async scheduling result {hr:?}; status {:?}",
                ticket.status()
            ),
        ));
    }
    Ok(ticket)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deferred_callback_is_one_shot_with_granted_cookie() {
        let _serial = crate::server::COM_TEST_LOCK.lock().unwrap();
        let seen = Rc::new(Cell::new(0));
        let out = seen.clone();
        let (session, ticket) = deferred(move |cookie| {
            out.set(cookie);
            Ok(true)
        });
        assert_eq!(ticket.status(), EditStatus::Pending);
        unsafe {
            session.DoEditSession(42).unwrap();
            assert!(session.DoEditSession(43).is_err());
        }
        assert_eq!(seen.get(), 42);
        assert_eq!(ticket.status(), EditStatus::Applied);
        assert!(ticket.retired());
        assert!(!ticket.cancel());
    }

    #[test]
    fn cancellation_releases_action_before_late_callback() {
        let _serial = crate::server::COM_TEST_LOCK.lock().unwrap();
        let owned = Rc::new(());
        let captured = owned.clone();
        let (session, ticket) = deferred(move |_| {
            drop(captured);
            panic!("cancelled action executed");
        });
        assert_eq!(Rc::strong_count(&owned), 2);
        assert!(ticket.cancel());
        assert!(!ticket.retired());
        assert_eq!(Rc::strong_count(&owned), 1);
        unsafe { session.DoEditSession(1).unwrap() };
        assert_eq!(ticket.status(), EditStatus::Cancelled);
        assert!(ticket.retired());
    }

    #[test]
    fn abandoned_session_and_dropped_ticket_release_action() {
        let _serial = crate::server::COM_TEST_LOCK.lock().unwrap();
        let owned = Rc::new(());
        let captured = owned.clone();
        let (session, ticket) = deferred(move |_| {
            drop(captured);
            Ok(true)
        });
        drop(session);
        assert_eq!(ticket.status(), EditStatus::Abandoned);
        assert!(ticket.retired());
        assert_eq!(Rc::strong_count(&owned), 1);

        let captured = owned.clone();
        let (session, ticket) = deferred(move |_| {
            drop(captured);
            panic!("dropped ticket executed");
        });
        drop(ticket);
        assert_eq!(Rc::strong_count(&owned), 1);
        unsafe { session.DoEditSession(1).unwrap() };
    }

    #[test]
    fn stale_validation_and_error_are_not_applied() {
        let _serial = crate::server::COM_TEST_LOCK.lock().unwrap();
        let generation = Rc::new(Cell::new(1));
        let current = generation.clone();
        let (session, ticket) = deferred(move |_| Ok(current.get() == 1));
        generation.set(2);
        unsafe { session.DoEditSession(1).unwrap() };
        assert_eq!(ticket.status(), EditStatus::Skipped);

        let (session, ticket) = deferred(|_| Err(Error::from_hresult(E_UNEXPECTED)));
        assert!(unsafe { session.DoEditSession(1) }.is_err());
        assert_eq!(ticket.status(), EditStatus::Failed(E_UNEXPECTED));
    }
}
