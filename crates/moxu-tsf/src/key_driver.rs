//! Apartment-local COM driver for an independently authorized host epoch.
//! The installed processor remains passive. No hooks or input injection.
use crate::{
    edit_session::request_sync_write,
    host_controller::{HostController, PhysicalDispatch, PhysicalEvent, PreeditResult, Revoker},
    host_edit::HostOutcome,
    key_sink::KeyDriver,
    reserved_edit::SelectionProgress,
};
use moxu_core::{input::Eligibility, phonetic::ZhuyinLayout};
use moxu_ipc_spike::query::{
    host_query::{Live, Navigation},
    key_ownership::Down,
    key_policy::{Context, Phase, PhysicalKey, Press, Route},
    keyboard::current_key_down,
    presentation::SystemAppearance,
};
use moxu_ui_spike::navigation::{Presentation, View};
use std::{
    cell::Cell,
    num::NonZeroU64,
    rc::Rc,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{E_UNEXPECTED, LPARAM, WPARAM},
    UI::TextServices::ITfContext,
};
use windows_core::{Error, IUnknown, Interface, Result};

fn failed() -> Error {
    Error::from_hresult(E_UNEXPECTED)
}

type Authority = dyn Fn(NonZeroU64, Option<u32>) -> Result<Live>;

struct State {
    host: HostController,
    live: Live,
    raw: String,
    phase: Phase,
    initialized: bool,
}

struct Shared {
    state: Cell<Option<State>>,
    revoker: Revoker,
    context: ITfContext,
    client_id: u32,
    authority: Rc<Authority>,
    layout: ZhuyinLayout,
}

struct Taken {
    shared: Rc<Shared>,
    state: Option<State>,
}

struct EditTaken {
    holder: Rc<Cell<Option<State>>>,
    state: Option<State>,
}

impl Drop for EditTaken {
    fn drop(&mut self) {
        self.holder.set(self.state.take());
    }
}

impl Drop for Taken {
    fn drop(&mut self) {
        self.shared.state.set(self.state.take());
    }
}

/// Clone only the apartment-local handle, never the actual controller.
/// An active call moves state out of the shared slot; nested callbacks
/// cannot borrow it. Focus revocation always remains available.
#[derive(Clone)]
pub struct HostKeyDriver(Rc<Shared>);

impl HostKeyDriver {
    /// # Safety
    /// The caller owns the activated apartment, context and client ID.
    /// HostController must belong to that exact context and client ID.
    /// Authority independently verifies live policy, focus, privacy,
    /// current layout support and the proposed revision, including actual
    /// input scope when given a write cookie. None is a read-only admission
    /// check, not authorization to write. Never supply a fixture exception
    /// for a real application. No blocking IPC, locks or resource loading.
    /// Start with no preedit and a fresh host epoch; retain the controller
    /// through explicit retirement and original-context reconciliation.
    pub unsafe fn new(
        host: HostController,
        context: ITfContext,
        client_id: u32,
        initial: Live,
        layout: ZhuyinLayout,
        authority: impl Fn(NonZeroU64, Option<u32>) -> Result<Live> + 'static,
    ) -> Self {
        let revoker = host.revoker();
        Self(Rc::new(Shared {
            state: Cell::new(Some(State {
                host,
                live: initial,
                raw: String::new(),
                phase: Phase::Composing,
                initialized: false,
            })),
            revoker,
            context,
            client_id,
            authority: Rc::new(authority),
            layout,
        }))
    }

    fn take(&self) -> Option<Taken> {
        Some(Taken {
            shared: self.0.clone(),
            state: Some(self.0.state.take()?),
        })
    }

    fn matches(&self, context: &ITfContext) -> Result<bool> {
        let actual: IUnknown = context.cast()?;
        let expected: IUnknown = self.0.context.cast()?;
        Ok(actual == expected && self.0.revoker.current())
    }

    fn live(&self, context: &ITfContext, state: &State) -> Result<Option<Live>> {
        if !self.matches(context)? {
            return Ok(None);
        }
        let live = (self.0.authority)(state.live.revision, None)?;
        Ok((live == state.live
            && live.focused
            && live.eligibility == Eligibility::Allowed
            && self.0.revoker.current())
        .then_some(live))
    }

    fn key_context(&self, state: &State, press: Option<Press>) -> Context<'_> {
        // Enter explicitly selects the current ready candidate. Space
        // remains a composition key unless already selecting (tone input).
        let phase = if press.is_some_and(|press| press.key == PhysicalKey::Enter) {
            Phase::Selecting
        } else {
            state.phase
        };
        Context {
            phase,
            mode: state.live.policy.mode,
            layout: &self.0.layout,
            eligibility: state.live.eligibility,
            focused: state.live.focused,
        }
    }

    fn event(w: WPARAM, l: LPARAM) -> Option<PhysicalEvent> {
        let vk = u32::try_from(w.0).ok()?;
        let flags = l.0 as u32;
        Some(PhysicalEvent {
            vk,
            flags,
            press: current_key_down(vk, flags),
        })
    }

    fn proposed(raw: &str, press: Press) -> Option<String> {
        let mut next = raw.to_owned();
        match press.key {
            PhysicalKey::Text(ch) if ch.is_ascii_graphic() && raw.len() < 64 => next.push(ch),
            PhysicalKey::Space if !raw.is_empty() && raw.len() < 64 => next.push(' '),
            PhysicalKey::Backspace if !raw.is_empty() => {
                next.pop();
            }
            PhysicalKey::Escape if !raw.is_empty() => next.clear(),
            _ => return None,
        }
        Some(next)
    }

    fn preview(&self, state: &State, live: Live, event: PhysicalEvent) -> bool {
        match state
            .host
            .test_down(live, self.key_context(state, event.press), event)
        {
            Down::Host | Down::Offer(Route::Host) => false,
            Down::Offer(Route::Composition) => event
                .press
                .and_then(|press| Self::proposed(&state.raw, press))
                .is_some(),
            _ => true,
        }
    }

    /// Advance one bounded event-loop step, never from a key or edit
    /// callback. The controller remains owned by the same COM driver.
    ///
    /// # Safety
    /// Caller owns the original apartment and active client ID; must
    /// serialize event-loop calls and deliver TSF messages separately.
    /// No nested message pump or synchronous service wait.
    pub unsafe fn tick(&self) -> Result<SelectionProgress> {
        let Some(mut taken) = self.take() else {
            return Ok(SelectionProgress::Waiting);
        };
        let state = taken.state.as_mut().ok_or_else(failed)?;
        let result = (|| {
            if self.live(&self.0.context, state)?.is_none() {
                state.host.revoke();
                return state.host.poll(state.live);
            }
            // No service revision exists before the first completed edit.
            if !state.initialized {
                return Ok(SelectionProgress::Waiting);
            }
            let progress = state.host.poll(state.live)?;
            match progress {
                SelectionProgress::Recorded(HostOutcome::Applied) => {
                    state.raw.clear();
                    state.phase = Phase::Composing;
                }
                SelectionProgress::Recorded(_) | SelectionProgress::Retired => {
                    state.host.revoke();
                }
                SelectionProgress::Waiting if state.host.blocks_input() => {
                    let authority = self.0.authority.clone();
                    let revision = state.live.revision;
                    state.host.start_selection(state.live, move |cookie| {
                        authority(revision, Some(cookie))
                    })?;
                }
                SelectionProgress::Waiting => {}
            }
            Ok(progress)
        })();
        if result.is_err() {
            state.host.revoke();
        }
        result
    }

    /// Owned display-only snapshot; never hold a controller borrow over
    /// rendering, hit testing or a COM call. Validate the token again on
    /// every UI event. The actual candidate is still reserved by C2.
    pub fn visible(&self) -> Result<Option<(View, Vec<String>)>> {
        let Some(mut taken) = self.take() else {
            return Ok(None);
        };
        let state = taken.state.as_mut().ok_or_else(failed)?;
        let result = (|| {
            let Some(live) = self.live(&self.0.context, state)? else {
                return Ok(None);
            };
            if !state.initialized {
                return Ok(None);
            }
            Ok(state.host.visible(live)?.map(|(view, rows)| {
                (
                    view,
                    rows.iter()
                        .map(|row| row.candidate.surface.clone())
                        .collect(),
                )
            }))
        })();
        if result.is_err() {
            state.host.revoke();
        }
        result
    }

    pub(crate) fn confirm_layout(&self, view: View, columns: u8) -> Result<bool> {
        let Some(mut taken) = self.take() else {
            return Ok(false);
        };
        let state = taken.state.as_mut().ok_or_else(failed)?;
        let Some(live) = self.live(&self.0.context, state)? else {
            return Ok(false);
        };
        if !state.initialized {
            return Ok(false);
        }
        state.host.confirm_layout(live, view, columns)
    }

    /// Resolve actual settings, layout, hints and system appearance in
    /// the existing presenter. No rendering or COM call while borrowed.
    pub fn model(
        &self,
        request_id: u64,
        system: SystemAppearance,
    ) -> Result<Option<moxu_ui_spike::Model>> {
        let Some(mut taken) = self.take() else {
            return Ok(None);
        };
        let state = taken.state.as_mut().ok_or_else(failed)?;
        let result = (|| {
            let Some(live) = self.live(&self.0.context, state)? else {
                return Ok(None);
            };
            if !state.initialized {
                return Ok(None);
            }
            let context = self.key_context(state, None);
            state.host.model(live, context, request_id, system)
        })();
        if result.is_err() {
            state.host.revoke();
        }
        result
    }

    pub fn mouse_down(&self, token: Presentation, index: u32) -> Result<bool> {
        let Some(mut taken) = self.take() else {
            return Ok(false);
        };
        let state = taken.state.as_mut().ok_or_else(failed)?;
        let result = (|| {
            let Some(live) = self.live(&self.0.context, state)? else {
                state.host.revoke();
                return Ok(false);
            };
            if !state.initialized {
                return Ok(false);
            }
            state.host.mouse_down(live, token, index)
        })();
        if result.is_err() {
            state.host.revoke();
        }
        result
    }

    pub fn mouse_up(&self, token: Presentation, index: u32) -> Result<Navigation> {
        let Some(mut taken) = self.take() else {
            return Ok(Navigation::Ignored);
        };
        let state = taken.state.as_mut().ok_or_else(failed)?;
        let result = (|| {
            let Some(live) = self.live(&self.0.context, state)? else {
                state.host.revoke();
                return Ok(Navigation::Ignored);
            };
            if !state.initialized {
                return Ok(Navigation::Ignored);
            }
            let navigation = state.host.mouse_up(live, token, index)?;
            if navigation == Navigation::Reserving {
                state.phase = Phase::Selecting;
            }
            Ok(navigation)
        })();
        if result.is_err() {
            state.host.revoke();
        }
        result
    }

    /// Read-only fixture diagnostic under a granted read or write cookie.
    /// # Safety
    /// Caller owns the original apartment and context cookie.
    #[doc(hidden)]
    pub unsafe fn fixture_owned_caret(&self, cookie: u32) -> Result<Option<(bool, bool)>> {
        let taken = self.take().ok_or_else(failed)?;
        let state = taken.state.as_ref().ok_or_else(failed)?;
        state.host.fixture_owned_caret(cookie)
    }

    /// Diagnostic status for the disposable integration fixture. No text,
    /// cookie, grant or authority leaves the controller.
    #[doc(hidden)]
    pub fn fixture_edit_status(&self) -> Option<(crate::async_edit::EditStatus, bool)> {
        let taken = self.take()?;
        let state = taken.state.as_ref()?;
        let ticket = state.host.ticket()?;
        Some((ticket.status(), ticket.retired()))
    }

    /// Immediately revoke, then poll retirement from the original
    /// apartment. None means a callback/worker is still outstanding.
    /// Some(None) means fully retired with no composition to reconcile.
    pub(crate) fn retire_owner(&self) -> Option<Option<crate::composition::Composition>> {
        self.revoke();
        let mut taken = self.take()?;
        let state = taken.state.as_mut()?;
        if !state.host.try_reap() {
            return None;
        }
        Some(state.host.take_retired_composition())
    }

    pub(crate) fn current(&self) -> bool {
        self.0.revoker.current()
    }

    /// Transfer back to the detached fixture/event-loop owner only once
    /// every sink/driver clone is gone. Does not undo a document mutation
    /// or reauthorize a revoked owner. Raw/phase are not transferred;
    /// intended for handing off to the existing transaction test.
    #[doc(hidden)]
    pub fn into_controller(self) -> Result<(HostController, Live)> {
        let shared = Rc::try_unwrap(self.0).map_err(|_| failed())?;
        let state = shared.state.into_inner().ok_or_else(failed)?;
        Ok((state.host, state.live))
    }
}

impl KeyDriver for HostKeyDriver {
    fn revoke(&self) {
        self.0.revoker.revoke();
    }

    fn focus_changed(&self, _: bool) -> Result<()> {
        // Never regain authority using the same epoch.
        self.revoke();
        Ok(())
    }

    fn test_down(&self, context: &ITfContext, w: WPARAM, l: LPARAM) -> Result<bool> {
        let Some(taken) = self.take() else {
            return Ok(false);
        };
        let state = taken.state.as_ref().ok_or_else(failed)?;
        let Some(live) = self.live(context, state)? else {
            return Ok(false);
        };
        Ok(Self::event(w, l).is_some_and(|event| self.preview(state, live, event)))
    }

    fn down(&self, context: &ITfContext, w: WPARAM, l: LPARAM) -> Result<bool> {
        let Some(mut taken) = self.take() else {
            self.revoke();
            return Ok(false);
        };
        let state = taken.state.as_mut().ok_or_else(failed)?;
        let Some(live) = self.live(context, state)? else {
            state.host.revoke();
            return Ok(false);
        };
        let Some(event) = Self::event(w, l) else {
            state.host.revoke();
            return Ok(false);
        };
        if !self.preview(state, live, event) {
            state.host.revoke();
            return Ok(false);
        }
        let key_context = self.key_context(state, event.press);
        match state.host.physical_down(live, key_context, event)? {
            PhysicalDispatch::Host => Ok(false),
            PhysicalDispatch::Suppressed => Ok(true),
            PhysicalDispatch::Candidate(navigation) => {
                state.phase = if navigation == Navigation::Cancel {
                    Phase::Composing
                } else {
                    Phase::Selecting
                };
                Ok(true)
            }
            PhysicalDispatch::Composition(press) => {
                let raw = Self::proposed(&state.raw, press).ok_or_else(failed)?;
                let revision = live
                    .revision
                    .get()
                    .checked_add(1)
                    .and_then(NonZeroU64::new)
                    .ok_or_else(failed)?;
                let proposed = Live { revision, ..live };
                let authority = self.0.authority.clone();
                let deadline = Instant::now() + Duration::from_secs(3);
                // Move the owner into the one-shot callback holder. The
                // outer Taken restores it even on a denied write lock.
                let holder = Rc::new(Cell::new(taken.state.take()));
                let returned = holder.clone();
                let accepted = Rc::new(Cell::new(false));
                let applied = accepted.clone();
                let write = unsafe {
                    request_sync_write(context, self.0.client_id, move |cookie| {
                        let mut local = EditTaken {
                            state: returned.take(),
                            holder: returned,
                        };
                        let state = local.state.as_mut().ok_or_else(failed)?;
                        let result = state.host.physical_preedit(
                            proposed,
                            cookie,
                            &raw,
                            deadline,
                            || authority(revision, Some(cookie)),
                        )?;
                        if result != PreeditResult::Rejected {
                            applied.set(true);
                            state.live = proposed;
                            state.raw = raw;
                            state.phase = Phase::Composing;
                            state.initialized = true;
                        }
                        Ok(())
                    })
                };
                // Both a called callback and a denied lock leave the
                // state in holder. Never expose it on the COM stack.
                taken.state = holder.take();
                let state = taken.state.as_mut().ok_or_else(failed)?;
                if write.is_err() || !accepted.get() {
                    state.host.revoke();
                }
                // An accepted mutation remains consumed even if the host
                // reports an error after the callback; never replay.
                if accepted.get() {
                    Ok(true)
                } else {
                    write.map(|_| false)
                }
            }
        }
    }

    fn test_up(&self, context: &ITfContext, w: WPARAM, l: LPARAM) -> Result<bool> {
        let Some(taken) = self.take() else {
            return Ok(false);
        };
        let state = taken.state.as_ref().ok_or_else(failed)?;
        let Some(live) = self.live(context, state)? else {
            return Ok(false);
        };
        Ok(u32::try_from(w.0)
            .ok()
            .is_some_and(|vk| state.host.test_up(live, vk, l.0 as u32)))
    }

    fn up(&self, context: &ITfContext, w: WPARAM, l: LPARAM) -> Result<bool> {
        let Some(mut taken) = self.take() else {
            self.revoke();
            return Ok(false);
        };
        let state = taken.state.as_mut().ok_or_else(failed)?;
        let Some(live) = self.live(context, state)? else {
            state.host.revoke();
            return Ok(false);
        };
        Ok(u32::try_from(w.0)
            .ok()
            .is_some_and(|vk| state.host.physical_up(live, vk, l.0 as u32)))
    }
}
