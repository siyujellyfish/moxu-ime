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
struct Restore {
    slot: Rc<Cell<Option<Composition>>>,
    owner: Option<Composition>,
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
