//! Bind one verified C2 grant to one actual asynchronous TSF edit and A1.
//! No key interception, learning or independent privacy authority here.
use crate::{
    async_edit::EditTicket,
    composition::{apply_owned, Composition, EditIntent},
    host_edit::{HostEdit, HostOutcome},
};
use moxu_ipc_spike::{
    query::host_query::{EditGrant, HostQuery, Live},
    selection::Outcome,
};
use std::{cell::Cell, rc::Rc};
use windows::Win32::{Foundation::E_UNEXPECTED, UI::TextServices::ITfContext};
use windows_core::{Error, Result};

fn failed() -> Error {
    Error::from_hresult(E_UNEXPECTED)
}

/// Return the original composition owner even if the edit action unwinds.
/// The surrounding driver must serialize access to the slot for the entire
/// transaction, including reentrant COM callbacks.
pub(crate) struct Restore {
    pub(crate) slot: Rc<Cell<Option<Composition>>>,
    pub(crate) owner: Option<Composition>,
}

impl Drop for Restore {
    fn drop(&mut self) {
        self.slot.set(self.owner.take());
    }
}

#[must_use]
pub struct ReservedEdit {
    grant: Option<EditGrant>,
    edit: HostEdit,
}

impl ReservedEdit {
    /// Consume a verified grant. Schedule once, outside any synchronous
    /// key callback. A scheduling error revokes the connection.
    ///
    /// # Safety
    /// Own the TSF apartment, context, active client ID and original
    /// composition slot. Serialize the slot until callback retirement.
    /// The authority callback must independently verify exact focus,
    /// privacy, context, revision, settings and service lease under the
    /// actual granted cookie. It must not mutate or reenter this edit.
    /// Keep the original transaction revision until Recorded; no replay
    /// on error, uncertain write, loss of receipt or deactivation.
    pub unsafe fn request(
        host: &mut HostQuery,
        live: Live,
        context: &ITfContext,
        client_id: u32,
        slot: Rc<Cell<Option<Composition>>>,
        mut authority: impl FnMut(u32) -> Result<Live> + 'static,
    ) -> Result<Option<Self>> {
        let Some(grant) = host.take_edit(live).map_err(|_| failed())? else {
            return Ok(None);
        };
        let permit = grant.permit();
        let text = grant.surface().to_owned();
        let ctx = context.clone();
        let result = HostEdit::request(
            context,
            client_id,
            grant.id(),
            grant.deadline(),
            move |cookie| {
                if !permit.permits(authority(cookie)?) {
                    return Ok(false);
                }
                let mut restore = Restore {
                    owner: slot.take(),
                    slot,
                };
                apply_owned(
                    &mut restore.owner,
                    &ctx,
                    cookie,
                    EditIntent::Commit(&text),
                    || Ok(permit.permits(authority(cookie)?)),
                )
            },
        );
        match result {
            Ok(edit) => Ok(Some(Self {
                grant: Some(grant),
                edit,
            })),
            Err(error) => {
                host.revoke();
                Err(error)
            }
        }
    }

    pub fn ticket(&self) -> &EditTicket {
        self.edit.ticket()
    }

    pub fn cancel(&self) -> bool {
        self.edit.cancel()
    }

    /// Report only a retired terminal callback. Returning Some means A1
    /// was queued, not Recorded or learned. Indeterminate requires the
    /// caller to retire/reconcile the original composition, never replay.
    pub fn poll(&mut self, host: &mut HostQuery, live: Live) -> Result<Option<HostOutcome>> {
        let Some(grant) = self.grant.as_ref() else {
            return Ok(None);
        };
        if !grant.permit().permits(live) {
            self.edit.cancel();
            self.grant = None;
            host.revoke();
            return Err(failed());
        }
        let Some(receipt) = self.edit.take_receipt() else {
            return Ok(None);
        };
        let grant = self.grant.take().ok_or_else(failed)?;
        if receipt.selection_id != grant.id() {
            host.revoke();
            return Err(failed());
        }
        let outcome = match receipt.outcome {
            HostOutcome::Applied => Outcome::Applied,
            HostOutcome::NotApplied => Outcome::NotApplied,
            HostOutcome::Indeterminate => Outcome::Indeterminate,
        };
        host.acknowledge(live, grant, outcome)
            .map_err(|_| failed())?;
        Ok(Some(receipt.outcome))
    }
}

/// A service receipt is distinct from a retired TSF callback. Neither
/// phase may be skipped, and failure must not reopen the input gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionProgress {
    Waiting,
    Recorded(HostOutcome),
    Retired,
}

#[derive(Default)]
enum SelectionState {
    #[default]
    Idle,
    Editing(ReservedEdit),
    Recording {
        id: u64,
        outcome: HostOutcome,
    },
    Retiring(ReservedEdit),
    Closed,
}

/// Own the entire local edit/receipt lifetime for one HostQuery epoch.
/// A revoked instance is terminal; the caller must reconcile the original
/// composition and create an independently authorized new epoch.
#[derive(Default)]
pub struct SelectionOwner {
    state: SelectionState,
}

impl SelectionOwner {
    /// Input must not race either a service reservation or an edit callback.
    /// This is a conservative gate only, not independent input authority.
    pub fn blocks_input(&self, host: &HostQuery) -> bool {
        !matches!(self.state, SelectionState::Idle) || host.selection_pending()
    }

    /// Attempt to schedule one reserved edit. The caller drives HostQuery
    /// until C2 is accepted; no scheduling occurs before a grant exists.
    ///
    /// # Safety
    /// Same apartment, composition ownership and independent live authority
    /// contract as ReservedEdit::request. While blocks_input is true, do not
    /// mutate the slot except through the scheduled action or after retirement
    /// during explicit reconciliation.
    pub unsafe fn start(
        &mut self,
        host: &mut HostQuery,
        live: Live,
        context: &ITfContext,
        client_id: u32,
        slot: Rc<Cell<Option<Composition>>>,
        authority: impl FnMut(u32) -> Result<Live> + 'static,
    ) -> Result<bool> {
        if !matches!(self.state, SelectionState::Idle) {
            return Ok(false);
        }
        match ReservedEdit::request(host, live, context, client_id, slot, authority) {
            Ok(Some(edit)) => {
                self.state = SelectionState::Editing(edit);
                Ok(true)
            }
            Ok(None) => Ok(false),
            Err(error) => {
                self.revoke(host);
                Err(error)
            }
        }
    }

    /// Diagnostic access to the still-owned callback; never a write permit.
    pub fn ticket(&self) -> Option<&EditTicket> {
        match &self.state {
            SelectionState::Editing(edit) | SelectionState::Retiring(edit) => Some(edit.ticket()),
            _ => None,
        }
    }

    /// Immediately invalidate grants and cancel pending callbacks. Retain
    /// the edit owner until actual callback retirement, even on error.
    pub fn revoke(&mut self, host: &mut HostQuery) {
        host.revoke();
        self.state = match std::mem::replace(&mut self.state, SelectionState::Closed) {
            SelectionState::Editing(edit) | SelectionState::Retiring(edit) => {
                edit.cancel();
                SelectionState::Retiring(edit)
            }
            _ => SelectionState::Closed,
        };
    }

    /// Nonblocking retirement. Closed does not mean the composition was
    /// reconciled; the owner must separately settle the original TSF range.
    pub fn try_retire(&mut self) -> bool {
        match &self.state {
            SelectionState::Retiring(edit) if edit.ticket().retired() => {
                self.state = SelectionState::Closed;
                true
            }
            SelectionState::Closed => true,
            _ => false,
        }
    }

    /// Advance a single reserved edit or its recorded receipt. Never issue
    /// another grant from this method and never replay an uncertain edit.
    pub fn poll(&mut self, host: &mut HostQuery, live: Live) -> Result<SelectionProgress> {
        if matches!(
            self.state,
            SelectionState::Retiring(_) | SelectionState::Closed
        ) {
            return Ok(if self.try_retire() {
                SelectionProgress::Retired
            } else {
                SelectionProgress::Waiting
            });
        }
        let result = self.poll_inner(host, live);
        if result.is_err() {
            self.revoke(host);
        }
        result
    }

    fn poll_inner(&mut self, host: &mut HostQuery, live: Live) -> Result<SelectionProgress> {
        host.poll(live).map_err(|_| failed())?;
        match &mut self.state {
            SelectionState::Idle => Ok(SelectionProgress::Waiting),
            SelectionState::Editing(edit) => {
                let id = edit.grant.as_ref().ok_or_else(failed)?.id();
                if let Some(outcome) = edit.poll(host, live)? {
                    // ReservedEdit only reports after the callback retires.
                    self.state = SelectionState::Recording { id, outcome };
                }
                Ok(SelectionProgress::Waiting)
            }
            SelectionState::Recording { id, outcome } => {
                let Some(recorded) = host.take_recorded(live).map_err(|_| failed())? else {
                    return Ok(SelectionProgress::Waiting);
                };
                if recorded != *id {
                    return Err(failed());
                }
                let outcome = *outcome;
                if outcome == HostOutcome::Applied {
                    self.state = SelectionState::Idle;
                } else {
                    // No implicit retry or replacement after unsuccessful
                    // or indeterminate document mutation.
                    self.revoke(host);
                }
                Ok(SelectionProgress::Recorded(outcome))
            }
            _ => Err(failed()),
        }
    }
}
