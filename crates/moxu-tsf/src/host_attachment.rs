//! Staged apartment owner. The registered processor does not call this.
//! Trusted setup supplies a verified launch factory and explicit consent.
//! No process creation, resource load or wait from key/edit callbacks.
use crate::{
    authority::HostAuthority,
    candidate_popup::CandidatePopup,
    composition::Composition,
    host_controller::HostController,
    key_driver::HostKeyDriver,
    key_sink::KeyDriver,
    reserved_edit::SelectionProgress,
    session_gate::{FocusSubscription, Lease, SessionGate, SessionStamp},
    ActivationRuntime,
};
use moxu_core::phonetic::ZhuyinLayout;
use moxu_ipc_spike::{
    query::{
        host_keys::Policy,
        host_query::HostQuery,
        settings_binding::{Binding, LaunchAuthority},
    },
    supervisor::RuntimeState,
};
use std::{
    io,
    panic::{catch_unwind, AssertUnwindSafe},
    process::Command,
    rc::Rc,
    sync::Arc,
};
use windows::Win32::{
    Foundation::{E_UNEXPECTED, HWND, RECT},
    UI::TextServices::{ITfContext, ITfKeyEventSink, ITfThreadMgr},
};
use windows_core::{Error, IUnknown, Interface, Result};

fn denied() -> Error {
    Error::from_hresult(E_UNEXPECTED)
}

fn checked<T>(result: io::Result<T>) -> Result<T> {
    result.map_err(|_| denied())
}

pub struct HostTarget {
    pub manager: ITfThreadMgr,
    pub context: ITfContext,
    pub client_id: u32,
    pub activation_flags: Option<u32>,
    pub stamp: SessionStamp,
    pub epoch: u64,
    pub layout: ZhuyinLayout,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachmentState {
    Starting,
    AwaitingAdmission,
    Active,
    Retiring,
    Retired,
}

struct Pending {
    host: HostController,
    authority: Rc<HostAuthority>,
}

/// Retain this owner until poll_retirement returns a terminal result.
/// If a composition remains, the original apartment must reconcile it
/// under an independently valid cookie; no replay or automatic commit.
#[must_use]
pub struct HostAttachment {
    target: HostTarget,
    binding: Binding,
    consent: LaunchAuthority,
    permission: Arc<dyn Fn() -> bool + Send + Sync>,
    gate: SessionGate,
    events: FocusSubscription,
    startup: Lease,
    runtime: ActivationRuntime,
    pending: Option<Pending>,
    driver: Option<HostKeyDriver>,
    popup: Option<CandidatePopup>,
    state: AttachmentState,
    clean_retirement: bool,
}

impl HostAttachment {
    /// Called in setup outside a key/edit callback. The launch factory
    /// must retain its verified executable guard and trusted resources.
    /// Neither consent nor this setup proves field eligibility.
    /// # Safety
    /// Own the active TSF apartment and exact original context/client ID.
    /// Permission must be an independent, nonblocking policy snapshot.
    /// It also runs on the supervisor thread. Never query COM or a document
    /// from it. Actual focus and field checks stay on the owning apartment.
    pub unsafe fn start(
        target: HostTarget,
        binding: Binding,
        consent: LaunchAuthority,
        permission: impl Fn() -> bool + Send + Sync + 'static,
        launch: impl FnMut(u64) -> io::Result<(Command, String)> + Send + 'static,
    ) -> Result<Self> {
        let permit = consent.permit();
        let withdrawal = permit.clone();
        let permission = Arc::new(move || {
            if !catch_unwind(AssertUnwindSafe(&permission)).unwrap_or(false) {
                withdrawal.revoke();
                return false;
            }
            true
        });
        if !consent.matches_binding(&binding)
            || !permit.current(target.stamp.connection)
            || !permission()
        {
            return Err(denied());
        }
        checked(Policy::from_settings(
            &binding,
            target.epoch,
            target.stamp.connection,
            target.stamp.generation,
        ))?;
        let gate = SessionGate::default();
        let events = gate.subscribe(&target.manager)?;
        let startup = gate
            .publish_launch(target.stamp, permit.clone())
            .ok_or_else(denied)?;
        if !startup.focused(&target.manager, &target.context)? || !permission() {
            return Err(denied());
        }
        // This attachment admits one exact connection. Recovery may not
        // attach a new host epoch behind this apartment's back.
        let first = target.stamp.connection;
        let supervisor_permission = permission.clone();
        let runtime = checked(ActivationRuntime::spawn(
            first,
            move |id| {
                id == first && permit.current(id) && supervisor_permission() && permit.current(id)
            },
            launch,
        ))?;
        Ok(Self {
            target,
            binding,
            consent,
            permission,
            gate,
            events,
            startup,
            runtime,
            pending: None,
            driver: None,
            popup: None,
            state: AttachmentState::Starting,
            clean_retirement: false,
        })
    }

    pub fn state(&self) -> AttachmentState {
        self.state
    }

    /// Replace only a fully retired, composition-free attachment after
    /// a settings change. Never reuse old authority or input. If retirement
    /// transferred a composition, this route remains closed; the original
    /// context must be reconciled by its separate owner before a new setup.
    /// Failed preconditions leave the old attachment retired.
    /// # Safety
    /// Same active apartment and client ID. The new target and independent
    /// permission must be current; launch must retain verified artifacts.
    pub unsafe fn rebuild(
        &mut self,
        target: HostTarget,
        binding: Binding,
        consent: LaunchAuthority,
        permission: impl Fn() -> bool + Send + Sync + 'static,
        launch: impl FnMut(u64) -> io::Result<(Command, String)> + Send + 'static,
    ) -> Result<()> {
        if self.state != AttachmentState::Retired
            || !self.clean_retirement
            || !binding.supersedes(&self.binding)
            || target.stamp.connection <= self.target.stamp.connection
            || target.stamp.revision != 1
            || target.epoch <= self.target.epoch
            || target.client_id != self.target.client_id
        {
            return Err(denied());
        }
        let old: IUnknown = self.target.manager.cast()?;
        let new: IUnknown = target.manager.cast()?;
        if old != new {
            return Err(denied());
        }
        let next = Self::start(target, binding, consent, permission, launch)?;
        *self = next;
        Ok(())
    }

    /// One nonblocking event-loop step. No driver exists until admission.
    /// # Safety
    /// Called on the original apartment outside key/edit callbacks.
    pub unsafe fn poll_handoff(&mut self) -> Result<bool> {
        if self.state != AttachmentState::Starting {
            return Err(denied());
        }
        if !self.poll_settings() {
            return Err(denied());
        }
        let result = self.handoff_inner();
        if result.is_err() {
            self.retire();
        }
        result
    }

    unsafe fn handoff_inner(&mut self) -> Result<bool> {
        if !self
            .startup
            .focused(&self.target.manager, &self.target.context)?
        {
            return Err(denied());
        }
        let Some(worker) = checked(self.runtime.try_take_worker())? else {
            return Ok(false);
        };
        let stop = self.runtime.stop_handle().ok_or_else(denied)?;
        let stamp = self.target.stamp;
        let policy = checked(Policy::from_settings(
            &self.binding,
            self.target.epoch,
            stamp.connection,
            stamp.generation,
        ))?;
        let host = checked(HostQuery::new(worker, self.binding.clone(), policy))?;
        let host = HostController::new(host, self.target.context.clone(), self.target.client_id);
        let lease = self
            .gate
            .promote_runtime(&self.startup, host.revoker(), stop)
            .ok_or_else(denied)?;
        let permission = self.permission.clone();
        let permit = self.consent.permit();
        let authority = Rc::new(HostAuthority::new(
            self.target.manager.clone(),
            self.target.context.clone(),
            self.target.activation_flags,
            lease,
            self.binding.clone(),
            policy,
            move || permit.current(stamp.connection) && permission(),
        ));
        self.pending = Some(Pending { host, authority });
        self.state = AttachmentState::AwaitingAdmission;
        Ok(true)
    }

    /// Only from the currently granted cookie, never from a timer or
    /// synthetic boolean. No popup creation or IPC inside this method.
    /// # Safety
    /// Cookie belongs to the original context and active apartment.
    pub unsafe fn admit(&mut self, cookie: u32) -> Result<()> {
        if self.state != AttachmentState::AwaitingAdmission {
            return Err(denied());
        }
        let pending = self.pending.as_ref().ok_or_else(denied)?;
        let initial = match pending.authority.admit(cookie) {
            Ok(initial) => initial,
            Err(error) => {
                self.retire();
                return Err(error);
            }
        };
        let Pending { host, authority } = self.pending.take().ok_or_else(denied)?;
        let driver = HostKeyDriver::new(
            host,
            self.target.context.clone(),
            self.target.client_id,
            initial,
            self.target.layout.clone(),
            move |revision, cookie| authority.live(revision, cookie),
        );
        self.driver = Some(driver);
        self.state = AttachmentState::Active;
        Ok(())
    }

    /// Detached COM adapter only. The caller must not advise it in the
    /// registered TIP until the external acceptance gate is satisfied.
    pub fn key_sink(&self) -> Option<ITfKeyEventSink> {
        let driver = self.driver.as_ref()?;
        (self.state == AttachmentState::Active && driver.current())
            .then(|| self.gate.driver_sink(driver.clone()))
    }

    /// Outside a granted edit cookie; caller independently verifies HWND.
    pub fn open_popup(&mut self, owner: HWND) -> Result<()> {
        let result = (|| {
            if self.state != AttachmentState::Active || self.popup.is_some() {
                return Err(denied());
            }
            let driver = self.driver.as_ref().ok_or_else(denied)?;
            if !driver.current() || driver.visible().is_err() {
                return Err(denied());
            }
            self.popup = Some(CandidatePopup::new_owned(driver.clone(), owner)?);
            Ok(())
        })();
        if result.is_err() {
            self.retire();
        }
        result
    }

    /// Diagnostic display state, not a selection or authority grant.
    pub fn popup_visible(&self) -> bool {
        self.popup.as_ref().is_some_and(CandidatePopup::visible)
    }

    /// Retire before admission or while idle on settings or policy loss.
    /// No disk read, COM call or wait. The caller schedules the ordinary
    /// retirement poll, which hides the popup and reaps the runtime.
    pub fn poll_settings(&mut self) -> bool {
        if matches!(
            self.state,
            AttachmentState::Retiring | AttachmentState::Retired
        ) {
            return false;
        }
        if !self.startup.current()
            || !(self.permission)()
            || !self.consent.permit().current(self.target.stamp.connection)
        {
            self.retire();
            return false;
        }
        true
    }

    /// One apartment event-loop step with fresh caret geometry. The
    /// caller pumps messages, never this controller.
    /// # Safety
    /// Original active apartment; anchor independently validated.
    pub unsafe fn tick(&mut self, anchor: Option<RECT>) -> Result<SelectionProgress> {
        if !self.poll_settings() {
            return Ok(SelectionProgress::Retired);
        }
        let result = (|| {
            if self.state != AttachmentState::Active {
                return Err(denied());
            }
            let driver = self.driver.as_ref().ok_or_else(denied)?;
            let progress = driver.tick()?;
            if !driver.current() {
                return Ok(SelectionProgress::Retired);
            }
            if let Some(popup) = &mut self.popup {
                if popup.refresh(anchor)? {
                    popup.take_click()?;
                }
            }
            if !driver.current() {
                return Ok(SelectionProgress::Retired);
            }
            Ok(progress)
        })();
        if !matches!(&result, Ok(progress) if *progress != SelectionProgress::Retired) {
            self.retire();
        }
        result
    }

    /// Immediate authority retirement only. No COM, waits or document
    /// mutation; window hiding and detach occur on the next outer poll.
    pub fn retire(&mut self) {
        if self.state == AttachmentState::Retired {
            return;
        }
        self.state = AttachmentState::Retiring;
        self.gate.close();
        self.consent.revoke();
        self.runtime.stop();
        if let Some(driver) = &self.driver {
            driver.revoke();
        }
    }

    /// None means outstanding cleanup. Some(None) is complete without
    /// a composition; Some(Some(owner)) transfers original reconciliation.
    /// On error retain the owner; never claim successful cleanup.
    pub fn poll_retirement(&mut self) -> Result<Option<Option<Composition>>> {
        if self.state != AttachmentState::Retiring {
            return Err(denied());
        }
        if let Some(mut popup) = self.popup.take() {
            popup.hide();
        }
        self.events.detach()?;
        if !self.runtime.reap() {
            return Ok(None);
        }
        if self.runtime.state() != RuntimeState::Stopped {
            return Err(denied());
        }
        let composition = if let Some(driver) = &self.driver {
            let Some(composition) = driver.retire_owner() else {
                return Ok(None);
            };
            composition
        } else if let Some(pending) = &mut self.pending {
            if !pending.host.try_reap() {
                return Ok(None);
            }
            pending.host.take_retired_composition()
        } else {
            None
        };
        self.pending = None;
        self.driver = None;
        self.clean_retirement = composition.is_none();
        self.state = AttachmentState::Retired;
        Ok(Some(composition))
    }
}

impl Drop for HostAttachment {
    fn drop(&mut self) {
        self.retire();
    }
}
