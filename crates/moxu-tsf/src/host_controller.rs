//! One apartment-local owner of composition, candidate query and selection.
//! The caller still supplies trusted keyboard, context and privacy authority.
//! No production activation or synchronous service wait.
use crate::{
    async_edit::EditTicket,
    composition::{apply_owned, Composition, EditIntent},
    reserved_edit::{Restore, SelectionOwner, SelectionProgress},
};
use moxu_ipc_spike::query::{
    host_query::{HostQuery, HostTransport, Live, Navigation},
    key_ownership::{Down, Ownership},
    key_policy::{Context as KeyContext, Press, Route},
    presentation::SystemAppearance,
    snapshot_page::Row,
};
use moxu_ipc_spike::supervisor::RuntimeStop;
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

struct HostLifetime {
    alive: Cell<bool>,
    transport: HostTransport,
}

/// Revocation-only handle, safe to invoke from a reentrant focus callback.
/// It never borrows the host owner, performs COM, or restores authority.
#[derive(Clone)]
pub struct Revoker(Rc<HostLifetime>);

impl Revoker {
    pub fn revoke(&self) {
        self.0.alive.set(false);
    }

    pub fn current(&self) -> bool {
        if self.0.alive.get() && !self.0.transport.current() {
            self.revoke();
        }
        self.0.alive.get()
    }

    pub(crate) fn admits(
        &self,
        stamp: crate::session_gate::SessionStamp,
        runtime: Option<&RuntimeStop>,
    ) -> bool {
        self.current()
            && self
                .0
                .transport
                .matches(stamp.connection, stamp.generation, runtime)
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

/// One independently translated physical Windows event. Do not supply a
/// guessed US-layout character. Actual callbacks translate again.
#[derive(Clone, Copy)]
pub struct PhysicalEvent {
    pub vk: u32,
    pub flags: u32,
    pub press: Option<Press>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PhysicalDispatch {
    Host,
    Suppressed,
    Composition(Press),
    Candidate(Navigation),
}

struct PreeditOffer {
    live: Live,
    event: PhysicalEvent,
    press: Press,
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
    ownership: Ownership,
    offered: Option<PreeditOffer>,
}

impl HostController {
    /// Creates an inert owner; does not independently authorize any input.
    pub fn new(host: HostQuery, context: ITfContext, client_id: u32) -> Self {
        let mut ownership = Ownership::default();
        let admitted = ownership.begin(host.policy().epoch);
        Self {
            revoker: Revoker(Rc::new(HostLifetime {
                alive: Cell::new(admitted),
                transport: host.transport(),
            })),
            host,
            selection: SelectionOwner::default(),
            slot: Rc::new(Cell::new(None)),
            context,
            client_id,
            ownership,
            offered: None,
        }
    }

    pub fn revoker(&self) -> Revoker {
        self.revoker.clone()
    }

    // The termination sink latches external termination without COM or
    // borrowing the controller. A normal successful commit/cancel removes
    // its owner from the slot; an externally ended owner remains there.
    fn terminated_owner(&self) -> bool {
        let owner = self.slot.take();
        let terminated = owner.as_ref().is_some_and(|owner| !owner.is_active());
        self.slot.set(owner);
        terminated
    }

    fn retire_terminated(&mut self) -> bool {
        // An already-reserved edit must still be allowed to report its
        // truthful terminal outcome. Before reservation, abandon stale
        // presentation and prohibit any further candidate choice.
        if !self.host.selection_pending() && self.terminated_owner() {
            self.revoke();
            true
        } else {
            false
        }
    }

    pub fn blocks_input(&self) -> bool {
        !self.revoker.current()
            || self.terminated_owner()
            || self.selection.blocks_input(&self.host)
    }

    fn physical_route(
        &self,
        live: Live,
        context: KeyContext<'_>,
        event: PhysicalEvent,
    ) -> (Down, Option<Presentation>) {
        if !self.revoker.current()
            || self.terminated_owner()
            || !self.host.key_authorized(live)
            || context.mode != live.policy.mode
            || context.focused != live.focused
            || context.eligibility != live.eligibility
        {
            return (Down::Host, None);
        }
        let (intent, token) = if self.blocks_input() {
            (None, None)
        } else if let Some(press) = event.press {
            let (route, token) = self.host.route_key(live, context, press);
            (Some((press, route)), token)
        } else {
            (None, None)
        };
        (
            self.ownership
                .down(live.policy.epoch, event.vk, event.flags, intent),
            token,
        )
    }

    /// OnTestKeyDown: observational, including physical ledger. The
    /// caller must independently verify current focus and keyboard state.
    pub fn test_down(&self, live: Live, context: KeyContext<'_>, event: PhysicalEvent) -> Down {
        self.physical_route(live, context, event).0
    }

    /// OnKeyDown arbitration. Candidate actions acquire the physical key
    /// only after the local action is accepted. Composition is an offer,
    /// not an accepted edit; finish it with physical_preedit under a cookie.
    pub fn physical_down(
        &mut self,
        live: Live,
        context: KeyContext<'_>,
        event: PhysicalEvent,
    ) -> Result<PhysicalDispatch> {
        self.offered = None;
        let (decision, token) = self.physical_route(live, context, event);
        match decision {
            Down::Host | Down::Offer(Route::Host) => {
                // A passed key may mutate the host or move its caret.
                // Never leave an old pending reservation authorized.
                self.revoke();
                Ok(PhysicalDispatch::Host)
            }
            Down::Suppress => Ok(PhysicalDispatch::Suppressed),
            Down::Offer(Route::Composition) => {
                let press = event.press.ok_or_else(failed)?;
                self.offered = Some(PreeditOffer { live, event, press });
                Ok(PhysicalDispatch::Composition(press))
            }
            Down::Offer(route @ Route::Candidate(key)) => {
                let token = token.ok_or_else(failed)?;
                let press = event.press.ok_or_else(failed)?;
                let navigation = self.key(live, token, key)?;
                if navigation == Navigation::Ignored {
                    self.revoke();
                    return Ok(PhysicalDispatch::Host);
                }
                if !self.ownership.accept_down(
                    live.policy.epoch,
                    event.vk,
                    event.flags,
                    press,
                    route,
                ) {
                    self.revoke();
                    return Err(failed());
                }
                Ok(PhysicalDispatch::Candidate(navigation))
            }
        }
    }

    /// Complete the one outstanding composition offer. The caller resolves
    /// raw from that exact press and supplies the strictly newer revision.
    /// A completed edit remains consumed even if its authority was lost.
    ///
    /// # Safety
    /// The preedit contract applies; no replay or replacement after an
    /// uncertain mutation. Do not request an edit lock for preview.
    pub unsafe fn physical_preedit(
        &mut self,
        live: Live,
        cookie: u32,
        raw: &str,
        deadline: Instant,
        authority: impl FnMut() -> Result<Live>,
    ) -> Result<PreeditResult> {
        let Some(offer) = self.offered.take() else {
            return Ok(PreeditResult::Rejected);
        };
        if offer.live.policy != live.policy || offer.live.revision >= live.revision {
            self.revoke();
            return Ok(PreeditResult::Rejected);
        }
        let result = self.preedit(live, cookie, raw, deadline, authority)?;
        if result == PreeditResult::Applied
            && !self.ownership.accept_down(
                live.policy.epoch,
                offer.event.vk,
                offer.event.flags,
                offer.press,
                Route::Composition,
            )
        {
            self.revoke();
            return Ok(PreeditResult::AppliedRetired);
        }
        Ok(result)
    }

    /// OnTestKeyUp: only the matching physical key in the same epoch.
    pub fn test_up(&self, live: Live, vk: u32, flags: u32) -> bool {
        self.revoker.current()
            && !self.terminated_owner()
            && self.host.key_authorized(live)
            && self.ownership.test_up(live.policy.epoch, vk, flags)
    }

    pub fn physical_up(&mut self, live: Live, vk: u32, flags: u32) -> bool {
        if !self.revoker.current() || self.terminated_owner() || !self.host.key_authorized(live) {
            self.revoke();
            return false;
        }
        self.ownership.up(live.policy.epoch, vk, flags)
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
        if self.retire_terminated() || self.blocks_input() {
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
        if self.retire_terminated() || self.blocks_input() {
            return Ok(None);
        }
        checked(self.host.visible(live))
    }

    pub(crate) fn confirm_layout(&mut self, live: Live, view: View, columns: u8) -> Result<bool> {
        if self.retire_terminated() || self.blocks_input() {
            return Ok(false);
        }
        checked(self.host.confirm_layout(live, view, columns))
    }

    pub fn model(
        &mut self,
        live: Live,
        context: KeyContext<'_>,
        request_id: u64,
        system: SystemAppearance,
    ) -> Result<Option<moxu_ui_spike::Model>> {
        if self.retire_terminated() || self.blocks_input() {
            return Ok(None);
        }
        let result = checked(self.host.model(live, context, request_id, system));
        if result.is_err() {
            self.revoke();
        }
        result
    }

    pub fn key(&mut self, live: Live, token: Presentation, key: Key) -> Result<Navigation> {
        if self.retire_terminated() || self.blocks_input() {
            return Ok(Navigation::Ignored);
        }
        let result = checked(self.host.key(live, token, key));
        if result.is_err() {
            self.revoke();
        }
        result
    }

    pub fn mouse_down(&mut self, live: Live, token: Presentation, index: u32) -> Result<bool> {
        if self.retire_terminated() || self.blocks_input() {
            return Ok(false);
        }
        let result = checked(self.host.mouse_down(live, token, index));
        if result.is_err() {
            self.revoke();
        }
        result
    }

    pub fn mouse_up(&mut self, live: Live, token: Presentation, index: u32) -> Result<Navigation> {
        if self.retire_terminated() || self.blocks_input() {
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
        self.retire_terminated();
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

    /// Read-only fixture diagnostic: (active, caret matches owned end).
    /// Does not authorize input, inspect text or return a COM range.
    /// # Safety
    /// The cookie belongs to the original context and owning apartment.
    #[doc(hidden)]
    pub unsafe fn fixture_owned_caret(&self, cookie: u32) -> Result<Option<(bool, bool)>> {
        let restore = Restore {
            owner: self.slot.take(),
            slot: self.slot.clone(),
        };
        let Some(owner) = restore.owner.as_ref() else {
            return Ok(None);
        };
        let caret = crate::composition::caret_range(&self.context, cookie)?;
        Ok(Some((
            owner.is_active(),
            owner.caret_at_end(&caret, cookie)?,
        )))
    }

    pub fn ticket(&self) -> Option<&EditTicket> {
        self.selection.ticket()
    }

    pub fn revoke(&mut self) {
        self.revoker.revoke();
        self.offered = None;
        self.ownership.revoke();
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
