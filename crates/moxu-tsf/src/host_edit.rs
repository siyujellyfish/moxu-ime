//! Host-side outcome for a reserved selection. No transport or learning here.
use crate::async_edit::{request_async_write, EditStatus, EditTicket};
use std::time::Instant;
use windows::Win32::{Foundation::E_INVALIDARG, UI::TextServices::ITfContext};
use windows_core::{Error, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum HostOutcome {
    Applied = 1,
    NotApplied = 2,
    Indeterminate = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostReceipt {
    pub selection_id: u64,
    pub outcome: HostOutcome,
}

fn outcome(status: EditStatus, retired: bool) -> Option<HostOutcome> {
    if !retired {
        return None;
    }
    match status {
        EditStatus::Applied => Some(HostOutcome::Applied),
        EditStatus::Skipped | EditStatus::Cancelled | EditStatus::Abandoned => {
            Some(HostOutcome::NotApplied)
        }
        // A failed action may have partially mutated the document.
        EditStatus::Failed(_) => Some(HostOutcome::Indeterminate),
        EditStatus::Pending | EditStatus::Running => None,
    }
}

/// Owned by the TSF apartment. The caller must discard this on disconnect
/// and must not replay an edit if a receipt is lost.
#[must_use]
pub struct HostEdit {
    selection_id: u64,
    deadline: Instant,
    ticket: EditTicket,
    reported: bool,
}

impl HostEdit {
    /// Construct only after accepting the current connection's reservation
    /// and independently resolving the candidate from the host-owned snapshot.
    /// A scheduling error is not proof of no mutation; fail closed without replay.
    ///
    /// # Safety
    /// Caller must be on the context's TSF apartment with an active client ID.
    /// The action must revalidate focus, revision, privacy and owned range before
    /// writing; false must mean no mutation, true a completed commit, and any
    /// partially completed write must return an error. Never retain the cookie.
    pub unsafe fn request(
        context: &ITfContext,
        client_id: u32,
        selection_id: u64,
        deadline: Instant,
        action: impl FnOnce(u32) -> Result<bool> + 'static,
    ) -> Result<Self> {
        if selection_id == 0 || deadline <= Instant::now() {
            return Err(Error::from_hresult(E_INVALIDARG));
        }
        let ticket = unsafe {
            request_async_write(context, client_id, move |cookie| {
                // A callback arriving after the deadline must not mutate even
                // if the host has not yet had an opportunity to poll.
                if Instant::now() >= deadline {
                    return Ok(false);
                }
                action(cookie)
            })?
        };
        Ok(Self {
            selection_id,
            deadline,
            ticket,
            reported: false,
        })
    }

    pub fn ticket(&self) -> &EditTicket {
        &self.ticket
    }

    pub fn cancel(&self) -> bool {
        self.ticket.cancel()
    }

    /// Nonblocking. Cancellation is not callback retirement. Return exactly
    /// one outcome only after the callback retires; caller sends it once.
    pub fn take_receipt(&mut self) -> Option<HostReceipt> {
        if self.reported {
            return None;
        }
        if Instant::now() >= self.deadline {
            self.ticket.cancel();
        }
        let outcome = outcome(self.ticket.status(), self.ticket.retired())?;
        self.reported = true;
        Some(HostReceipt {
            selection_id: self.selection_id,
            outcome,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::E_UNEXPECTED;

    #[test]
    fn only_retired_terminal_states_can_report() {
        for status in [
            EditStatus::Applied,
            EditStatus::Skipped,
            EditStatus::Cancelled,
            EditStatus::Abandoned,
            EditStatus::Failed(E_UNEXPECTED),
        ] {
            assert_eq!(outcome(status, false), None);
        }
        assert_eq!(outcome(EditStatus::Pending, true), None);
        assert_eq!(outcome(EditStatus::Running, true), None);
        assert_eq!(
            outcome(EditStatus::Applied, true),
            Some(HostOutcome::Applied)
        );
        for status in [
            EditStatus::Skipped,
            EditStatus::Cancelled,
            EditStatus::Abandoned,
        ] {
            assert_eq!(outcome(status, true), Some(HostOutcome::NotApplied));
        }
        assert_eq!(
            outcome(EditStatus::Failed(E_UNEXPECTED), true),
            Some(HostOutcome::Indeterminate)
        );
    }
}
