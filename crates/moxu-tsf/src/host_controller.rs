//! One apartment-local owner of composition, candidate query and selection.
//! The caller still supplies trusted keyboard, context and privacy authority.
//! No production activation or synchronous service wait.
use crate::{
    async_edit::EditTicket,
    composition::{apply_owned, Composition, EditIntent},
    reserved_edit::{Restore, SelectionOwner, SelectionProgress},
};
use moxu_ipc_spike::query::{
    host_query::{HostQuery, Live, Navigation},
    snapshot_page::Row,
};
use moxu_ui_spike::navigation::{Key, Presentation, View};
use std::{
    cell::Cell,
    panic::{catch_unwind, AssertUnwindSafe},
    rc::Rc,
    time::Instant,
};
use windows::Win32::{Foundation::E_UNEXPECTED, UI::TextServices::ITfContext};
use windows_core::{Error, Result};

fn failed() -> Error {
    Error::from_hresult(E_UNEXPECTED)
}

fn checked<T>(result: std::io::Result<T>) -> Result<T> {
    result.map_err(|_| failed())
}

/// Revocation-only handle, safe to invoke from a reentrant focus callback.
/// It never borrows the host owner, performs COM, or restores authority.
#[derive(Clone)]
pub struct Revoker(Rc<Cell<bool>>);

impl Revoker {
    pub fn revoke(&self) {
        self.0.set(false);
    }

    pub fn current(&self) -> bool {
        self.0.get()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreeditResult {
    Rejected,
    Applied,
    /// Document edit completed but publication authority was lost.
    /// Consume the original key and reconcile; do not replay the edit.
    AppliedRetired,
}

/// Never put an outstanding owner back into service after revocation.
/// Caller serializes apartment operations and retains the owner until
/// both callback and worker retirement; cleanup uses the original context.
pub struct HostController {
    host: HostQuery,
    selection: SelectionOwner,
    slot: Rc<Cell<Option<Composition>>>,
    context: ITfContext,
    client_id: u32,
    revoker: Revoker,
}

impl HostController {
    /// Creates an inert owner; does not independently authorize any input.
    pub fn new(host: HostQuery, context: ITfContext, client_id: u32) -> Self {
        Self {
            host,
            selection: SelectionOwner::default(),
            slot: Rc::new(Cell::new(None)),
            context,
            client_id,
            revoker: Revoker(Rc::new(Cell::new(true))),
        }
    }

    pub fn revoker(&self) -> Revoker {
        self.revoker.clone()
    }

    pub fn blocks_input(&self) -> bool {
        !self.revoker.current() || self.selection.blocks_input(&self.host)
    }

    /// Apply a host-resolved proposed raw preedit under an existing valid
    /// synchronous write cookie. Empty raw cancels the owned composition.
    /// The new revision is queued only after the document edit succeeds.
    ///
    /// # Safety
    /// Caller owns the original apartment/context and granted write cookie.
    /// Independent authority must validate current focus, privacy, settings
    /// and proposed revision on each invocation; never reenter the owner.
    /// Serialize all owner calls and use only Revoker from nested callbacks.
    /// Reconcile an uncertain result without retry; no cookie retention.
    pub unsafe fn preedit(
        &mut self,
        live: Live,
        cookie: u32,
        raw: &str,
        deadline: Instant,
        mut authority: impl FnMut() -> Result<Live>,
    ) -> Result<PreeditResult> {
        if self.blocks_input() {
            return Ok(PreeditResult::Rejected);
        }
        if self.host.preflight_update(live, raw, deadline).is_err() {
            self.revoke();
            return Ok(PreeditResult::Rejected);
        }
        let mut restore = Restore {
            owner: self.slot.take(),
            slot: self.slot.clone(),
        };
        let intent = if raw.is_empty() {
            EditIntent::Cancel
        } else {
            EditIntent::Update(raw)
        };
        let applied = catch_unwind(AssertUnwindSafe(|| {
            apply_owned(&mut restore.owner, &self.context, cookie, intent, || {
                Ok(self.revoker.current()
                    && authority()? == live
                    && self.host.preflight_update(live, raw, deadline).is_ok())
            })
        }))
        .unwrap_or_else(|_| Err(failed()));
        drop(restore);
        match applied {
            Ok(true) => {
                // No replay even when a reentrant focus loss or settings
                // change arrives after the last successful COM mutation.
                let current = catch_unwind(AssertUnwindSafe(&mut authority))
                    .ok()
                    .and_then(|result| result.ok());
                if !self.revoker.current()
                    || current != Some(live)
                    || self.host.update(live, raw, deadline).is_err()
                {
                    self.revoke();
                    Ok(PreeditResult::AppliedRetired)
                } else {
                    Ok(PreeditResult::Applied)
                }
            }
            Ok(false) => {
                self.revoke();
                Ok(PreeditResult::Rejected)
            }
            Err(error) => {
                self.revoke();
                Err(error)
            }
        }
    }

    pub fn visible(&mut self, live: Live) -> Result<Option<(View, &[Row])>> {
        if self.blocks_input() {
            return Ok(None);
        }
        checked(self.host.visible(live))
    }

    pub fn key(&mut self, live: Live, token: Presentation, key: Key) -> Result<Navigation> {
        if self.blocks_input() {
            return Ok(Navigation::Ignored);
        }
        let result = checked(self.host.key(live, token, key));
        if result.is_err() {
            self.revoke();
        }
        result
    }

    pub fn mouse_down(&mut self, live: Live, token: Presentation, index: u32) -> Result<bool> {
        if self.blocks_input() {
            return Ok(false);
        }
        let result = checked(self.host.mouse_down(live, token, index));
        if result.is_err() {
            self.revoke();
        }
        result
    }

    pub fn mouse_up(&mut self, live: Live, token: Presentation, index: u32) -> Result<Navigation> {
        if self.blocks_input() {
            return Ok(Navigation::Ignored);
        }
        let result = checked(self.host.mouse_up(live, token, index));
        if result.is_err() {
            self.revoke();
        }
        result
    }

    /// Drive outside synchronous key callbacks; caller supplies the live
    /// snapshot for the original revision until Recorded.
    pub fn poll(&mut self, live: Live) -> Result<SelectionProgress> {
        if !self.revoker.current() {
            self.revoke();
        }
        let result = self.selection.poll(&mut self.host, live);
        if result.is_err() || matches!(result, Ok(SelectionProgress::Retired)) {
            self.revoker.revoke();
        }
        result
    }

    /// # Safety
    /// Same contract as SelectionOwner::start; independently revalidate
    /// original context/focus/privacy under the eventual write cookie.
    /// Do not invoke from a synchronous key callback.
    pub unsafe fn start_selection(
        &mut self,
        live: Live,
        mut authority: impl FnMut(u32) -> Result<Live> + 'static,
    ) -> Result<bool> {
        if !self.revoker.current() {
            self.revoke();
            return Ok(false);
        }
        let revoker = self.revoker.clone();
        let result = self.selection.start(
            &mut self.host,
            live,
            &self.context,
            self.client_id,
            self.slot.clone(),
            move |cookie| {
                let mut current = authority(cookie)?;
                current.focused &= revoker.current();
                Ok(current)
            },
        );
        if result.is_err() {
            self.revoke();
        }
        result
    }

    pub fn ticket(&self) -> Option<&EditTicket> {
        self.selection.ticket()
    }

    pub fn revoke(&mut self) {
        self.revoker.revoke();
        self.selection.revoke(&mut self.host);
    }

    pub fn try_reap(&mut self) -> bool {
        self.revoke();
        let edit = self.selection.try_retire();
        let worker = self.host.reap();
        edit && worker
    }

    /// Only after both retired. Does not modify the document or reopen the
    /// epoch. Caller must reconcile this owner on the original context.
    pub fn take_retired_composition(&mut self) -> Option<Composition> {
        if self.try_reap() {
            self.slot.take()
        } else {
            None
        }
    }
}

impl Drop for HostController {
    fn drop(&mut self) {
        self.revoke();
    }
}
