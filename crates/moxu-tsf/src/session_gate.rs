//! Apartment-local invalidation gate. Does not authorize input or own a document.
//! All transition sources must invalidate before publishing a new selection.
use crate::host_controller::Revoker;
use moxu_ipc_spike::{query::settings_binding::LaunchPermit, supervisor::RuntimeStop};
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};
use windows::Win32::{
    Foundation::E_UNEXPECTED,
    UI::TextServices::{
        ITfContext, ITfDocumentMgr, ITfSource, ITfThreadMgr, ITfThreadMgrEventSink,
        ITfThreadMgrEventSink_Impl,
    },
};
use windows_core::{implement, Error, IUnknown, Interface, Ref, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionStamp {
    pub connection: u64,
    pub revision: u64,
    pub generation: u64,
}

struct Epoch {
    serial: Cell<u64>,
    closed: Cell<bool>,
    active: Cell<Option<SessionStamp>>,
    host: Cell<Option<Revoker>>,
    runtime: RefCell<Option<RuntimeStop>>,
    launch: RefCell<Option<LaunchPermit>>,
}

impl Epoch {
    fn invalidate(&self) {
        self.active.set(None);
        if let Some(launch) = self.launch.borrow_mut().take() {
            launch.revoke();
        }
        if let Some(host) = self.host.take() {
            host.revoke();
        }
        let runtime = self.runtime.borrow_mut().take();
        if let Some(runtime) = runtime {
            runtime.stop();
        }
    }
}

/// Own on one TSF apartment. Dropping the owner invalidates every lease.
/// No input text, cookie, or COM pointer is retained by this gate.
pub struct SessionGate(Rc<Epoch>);

/// Weak, revocation-only handle for the passive key sink. It cannot
/// publish a lease or keep an old activation alive.
pub(crate) struct FocusInvalidator(Weak<Epoch>);

impl FocusInvalidator {
    pub(crate) fn invalidate(&self) {
        if let Some(epoch) = self.0.upgrade() {
            epoch.invalidate();
        }
    }
}

#[derive(Clone)]
pub struct Lease {
    epoch: Weak<Epoch>,
    serial: u64,
    stamp: SessionStamp,
}

impl Default for SessionGate {
    fn default() -> Self {
        Self(Rc::new(Epoch {
            serial: Cell::new(0),
            closed: Cell::new(false),
            active: Cell::new(None),
            host: Cell::new(None),
            runtime: RefCell::new(None),
            launch: RefCell::new(None),
        }))
    }
}

impl SessionGate {
    pub(crate) fn focus_invalidator(&self) -> FocusInvalidator {
        FocusInvalidator(Rc::downgrade(&self.0))
    }

    /// Passive COM sink for the owning apartment. Its focus callbacks
    /// can only retire this gate; every ordinary key is passed through.
    pub fn passive_key_sink(&self) -> windows::Win32::UI::TextServices::ITfKeyEventSink {
        crate::key_sink::new_sink(self.focus_invalidator())
    }

    pub(crate) fn driver_sink(
        &self,
        driver: crate::key_driver::HostKeyDriver,
    ) -> windows::Win32::UI::TextServices::ITfKeyEventSink {
        crate::key_sink::bound_sink(self.focus_invalidator(), driver)
    }

    /// Every publish, including the same stamp after focus regain, creates a
    /// new epoch. Overflow fails permanently closed rather than wrapping.
    /// Call only after independent privacy and host eligibility checks.
    pub fn publish(&self, stamp: SessionStamp) -> Option<Lease> {
        self.publish_inner(stamp, None, None, None)
    }

    /// Bind revocation before the supervisor is spawned. Focus loss
    /// retires the exact launch permit even before a Worker exists.
    pub(crate) fn publish_launch(
        &self,
        stamp: SessionStamp,
        launch: LaunchPermit,
    ) -> Option<Lease> {
        self.publish_inner(stamp, None, None, Some(launch))
    }

    /// Attach a handed-off transport to the still-current startup epoch.
    /// Do not invalidate and republish: that would revoke the launch
    /// permit or accidentally replace an invalidated startup authority.
    pub(crate) fn promote_runtime(
        &self,
        startup: &Lease,
        host: Revoker,
        runtime: RuntimeStop,
    ) -> Option<Lease> {
        let same_gate = startup
            .epoch
            .upgrade()
            .is_some_and(|epoch| Rc::ptr_eq(&epoch, &self.0));
        let previous = self.0.host.take();
        let empty = previous.is_none();
        self.0.host.set(previous);
        if !same_gate
            || !startup.current()
            || self.0.launch.borrow().is_none()
            || !empty
            || self.0.runtime.borrow().is_some()
            || !host.current()
            || runtime.connection() != startup.stamp.connection
            || !runtime.current()
        {
            host.revoke();
            runtime.stop();
            self.invalidate();
            return None;
        }
        self.0.host.set(Some(host));
        *self.0.runtime.borrow_mut() = Some(runtime);
        Some(startup.clone())
    }

    /// Bind an independently authorized host owner to this epoch.
    /// All existing gate invalidation sources revoke the same owner.
    /// This never grants privacy, focus or settings permission and never
    /// revives a retired controller. Use a fresh owner for a new epoch.
    pub fn publish_host(&self, stamp: SessionStamp, host: Revoker) -> Option<Lease> {
        self.publish_inner(stamp, Some(host), None, None)
    }

    /// Bind the exact independently authorized runtime handoff to the
    /// apartment epoch. Focus events and activation close retire both
    /// owners before COM teardown. No launch, wait or process handle
    /// crosses into this gate. The external owner must reap the runtime.
    /// A replacement requires fresh authority and a fresh runtime lifetime.
    pub fn publish_runtime(
        &self,
        stamp: SessionStamp,
        host: Revoker,
        runtime: RuntimeStop,
    ) -> Option<Lease> {
        self.publish_inner(stamp, Some(host), Some(runtime), None)
    }

    fn publish_inner(
        &self,
        stamp: SessionStamp,
        host: Option<Revoker>,
        runtime: Option<RuntimeStop>,
        launch: Option<LaunchPermit>,
    ) -> Option<Lease> {
        self.invalidate();
        let serial = self.0.serial.get().checked_add(1);
        let admitted = !self.0.closed.get()
            && stamp.connection != 0
            && stamp.revision != 0
            && stamp.generation != 0
            && host.as_ref().is_none_or(Revoker::current)
            && launch
                .as_ref()
                .is_none_or(|launch| launch.current(stamp.connection))
            && runtime.as_ref().is_none_or(|runtime| {
                runtime.connection() == stamp.connection && runtime.current()
            });
        let serial = match serial {
            Some(serial) if admitted => serial,
            _ => {
                if let Some(launch) = launch {
                    launch.revoke();
                }
                if let Some(host) = host {
                    host.revoke();
                }
                if let Some(runtime) = runtime {
                    runtime.stop();
                }
                return None;
            }
        };
        self.0.serial.set(serial);
        self.0.active.set(Some(stamp));
        self.0.host.set(host);
        *self.0.runtime.borrow_mut() = runtime;
        *self.0.launch.borrow_mut() = launch;
        Some(Lease {
            epoch: Rc::downgrade(&self.0),
            serial,
            stamp,
        })
    }

    /// Called on focus loss, context change, deactivation, composition end,
    /// resource reload, disconnect, or new input. Does not undo a running edit.
    pub fn invalidate(&self) {
        self.0.invalidate();
    }

    /// Retire this activation permanently before COM teardown. A later
    /// activation requires a new gate, even if cleanup must be retried.
    pub fn close(&self) {
        self.0.closed.set(true);
        self.invalidate();
    }
}

impl Drop for SessionGate {
    fn drop(&mut self) {
        self.close();
    }
}

struct Listener {
    epoch: Weak<Epoch>,
    enabled: Cell<bool>,
}

impl Listener {
    fn invalidate(&self) {
        if self.enabled.get() {
            self.revoke();
        }
    }

    fn revoke(&self) {
        if let Some(epoch) = self.epoch.upgrade() {
            epoch.invalidate();
        }
    }
}

#[implement(ITfThreadMgrEventSink)]
struct FocusEvents {
    _life: crate::server::Lifetime,
    listener: Rc<Listener>,
}

// Conservatively invalidate on every document/context transition, even
// unrelated pushes. Callbacks do not perform COM queries, writes or IPC.
impl ITfThreadMgrEventSink_Impl for FocusEvents_Impl {
    fn OnInitDocumentMgr(&self, _: Ref<'_, ITfDocumentMgr>) -> Result<()> {
        self.listener.invalidate();
        Ok(())
    }
    fn OnUninitDocumentMgr(&self, _: Ref<'_, ITfDocumentMgr>) -> Result<()> {
        self.listener.invalidate();
        Ok(())
    }
    fn OnSetFocus(&self, _: Ref<'_, ITfDocumentMgr>, _: Ref<'_, ITfDocumentMgr>) -> Result<()> {
        self.listener.invalidate();
        Ok(())
    }
    fn OnPushContext(&self, _: Ref<'_, ITfContext>) -> Result<()> {
        self.listener.invalidate();
        Ok(())
    }
    fn OnPopContext(&self, _: Ref<'_, ITfContext>) -> Result<()> {
        self.listener.invalidate();
        Ok(())
    }
}

/// Own on the TSF apartment. Explicitly detach before deactivation.
/// Failure to unadvise is reported; the retained callback is disabled.
#[must_use]
pub struct FocusSubscription {
    source: ITfSource,
    cookie: Option<u32>,
    listener: Rc<Listener>,
}

impl SessionGate {
    /// Attach before publishing any lease. Does not authorize input.
    /// # Safety
    /// The manager must be activated on the owning TSF apartment.
    pub unsafe fn subscribe(&self, manager: &ITfThreadMgr) -> Result<FocusSubscription> {
        if self.0.closed.get() {
            return Err(Error::from_hresult(E_UNEXPECTED));
        }
        self.invalidate();
        let source: ITfSource = manager.cast()?;
        let listener = Rc::new(Listener {
            epoch: Rc::downgrade(&self.0),
            enabled: Cell::new(true),
        });
        let sink: ITfThreadMgrEventSink = FocusEvents {
            _life: crate::server::Lifetime::new(),
            listener: listener.clone(),
        }
        .into();
        let unknown: IUnknown = sink.cast()?;
        let cookie = unsafe { source.AdviseSink(&ITfThreadMgrEventSink::IID, &unknown)? };
        Ok(FocusSubscription {
            source,
            cookie: Some(cookie),
            listener,
        })
    }
}

impl FocusSubscription {
    pub fn detach(&mut self) -> Result<()> {
        if let Some(cookie) = self.cookie {
            self.listener.enabled.set(false);
            self.listener.revoke();
            unsafe {
                self.source.UnadviseSink(cookie)?;
            }
            self.cookie = None;
        }
        Ok(())
    }
}

impl Drop for FocusSubscription {
    fn drop(&mut self) {
        let _ = self.detach();
    }
}

impl Lease {
    pub fn stamp(&self) -> SessionStamp {
        self.stamp
    }

    pub fn current(&self) -> bool {
        self.epoch.upgrade().is_some_and(|epoch| {
            !epoch.closed.get()
                && epoch.serial.get() == self.serial
                && epoch.active.get() == Some(self.stamp)
                && epoch
                    .launch
                    .borrow()
                    .as_ref()
                    .is_none_or(|launch| launch.current(self.stamp.connection))
                && epoch
                    .runtime
                    .borrow()
                    .as_ref()
                    .is_none_or(RuntimeStop::current)
        })
    }

    pub(crate) fn revoke(&self) {
        if let Some(epoch) = self.epoch.upgrade() {
            if epoch.serial.get() == self.serial {
                epoch.invalidate();
            }
        }
    }

    /// Revalidate actual focused top-context COM identity, not a cached BOOL.
    /// A mismatch or query failure revokes this epoch. This does not detect
    /// an unobserved switch away and back; caller must track all transitions.
    /// The second epoch check covers reentrant COM calls during the focus query.
    ///
    /// # Safety
    /// Caller is on the owning activated TSF apartment. Focus is not proof of
    /// privacy eligibility, secure desktop status, or composition ownership.
    pub unsafe fn focused(&self, manager: &ITfThreadMgr, context: &ITfContext) -> Result<bool> {
        if !self.current() {
            return Ok(false);
        }
        let matches = (|| -> Result<bool> {
            let top = unsafe { manager.GetFocus()?.GetTop()? };
            let actual: IUnknown = top.cast()?;
            let expected: IUnknown = context.cast()?;
            Ok(actual == expected)
        })();
        // An observed mismatch or query failure permanently revokes this lease,
        // without revoking a replacement published during a reentrant COM call.
        if !matches.as_ref().is_ok_and(|matched| *matched) {
            self.revoke();
        }
        matches.map(|matched| matched && self.current())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp() -> SessionStamp {
        SessionStamp {
            connection: 1,
            revision: 2,
            generation: 3,
        }
    }

    #[test]
    fn invalidation_and_same_stamp_republish_never_revive_old_leases() {
        let gate = SessionGate::default();
        let a = gate.publish(stamp()).unwrap();
        assert!(a.current());
        gate.invalidate();
        assert!(!a.current());
        let b = gate.publish(stamp()).unwrap();
        assert!(b.current());
        assert!(!a.current());
        drop(gate);
        assert!(!b.current());
    }

    #[test]
    fn replacement_and_invalid_stamp_fail_closed() {
        let gate = SessionGate::default();
        let a = gate.publish(stamp()).unwrap();
        for next in [
            SessionStamp {
                connection: 2,
                ..stamp()
            },
            SessionStamp {
                revision: 3,
                ..stamp()
            },
            SessionStamp {
                generation: 4,
                ..stamp()
            },
        ] {
            let previous = gate.publish(stamp()).unwrap();
            let fresh = gate.publish(next).unwrap();
            assert!(!previous.current());
            assert!(fresh.current());
            assert_eq!(fresh.stamp(), next);
        }
        assert!(!a.current());
        let b = gate.publish(stamp()).unwrap();
        assert!(gate
            .publish(SessionStamp {
                connection: 0,
                ..stamp()
            })
            .is_none());
        assert!(!b.current());
    }

    #[test]
    fn direct_com_events_revoke_and_disabled_listener_cannot_revoke() {
        let _serial = crate::server::COM_TEST_LOCK.lock().unwrap();
        let gate = SessionGate::default();
        let listener = Rc::new(Listener {
            epoch: Rc::downgrade(&gate.0),
            enabled: Cell::new(true),
        });
        let sink: ITfThreadMgrEventSink = FocusEvents {
            _life: crate::server::Lifetime::new(),
            listener: listener.clone(),
        }
        .into();
        let lease = gate.publish(stamp()).unwrap();
        unsafe {
            sink.OnSetFocus(None::<&ITfDocumentMgr>, None::<&ITfDocumentMgr>)
                .unwrap();
        }
        assert!(!lease.current());
        let lease = gate.publish(stamp()).unwrap();
        unsafe {
            sink.OnPushContext(None::<&ITfContext>).unwrap();
        }
        assert!(!lease.current());
        let passive = crate::key_sink::new_sink(gate.focus_invalidator());
        let before_focus = gate.publish(stamp()).unwrap();
        unsafe {
            passive.OnSetFocus(false).unwrap();
        }
        assert!(!before_focus.current());
        let before_regain = gate.publish(stamp()).unwrap();
        unsafe {
            passive.OnSetFocus(true).unwrap();
        }
        assert!(!before_regain.current());
        let fresh = gate.publish(stamp()).unwrap();
        lease.revoke();
        assert!(fresh.current());
        listener.enabled.set(false);
        unsafe {
            sink.OnPopContext(None::<&ITfContext>).unwrap();
        }
        assert!(fresh.current());
    }

    #[test]
    fn focus_revokes_startup_before_factory_can_spawn() {
        use moxu_ipc_spike::{
            query::settings_binding::{Binding, LaunchAuthority, Store},
            supervisor::{RuntimeHandle, RuntimeState},
        };
        use std::{
            process::Command,
            sync::{mpsc, Arc},
            thread,
            time::{Duration, Instant},
        };

        let _serial = crate::server::COM_TEST_LOCK.lock().unwrap();
        let gate = SessionGate::default();
        let binding = Binding::capture(Arc::new(Store::default())).unwrap();
        let owner = LaunchAuthority::issue(binding, 1, 1, true).unwrap();
        let permit = owner.permit();
        let lease = gate.publish_launch(stamp(), permit.clone()).unwrap();
        let (entered, waiting) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        let mut runtime = RuntimeHandle::spawn(
            1,
            move |id| permit.current(id),
            move |_| {
                entered.send(()).unwrap();
                blocked.recv_timeout(Duration::from_secs(3)).unwrap();
                // Would fail if actually spawned. No real child is needed.
                Ok((
                    Command::new("must-not-spawn-invalid-executable"),
                    r"\\.\pipe\MoXu-spike-runtime-startup-revoke".into(),
                ))
            },
        )
        .unwrap();
        waiting.recv_timeout(Duration::from_secs(2)).unwrap();
        let sink = gate.passive_key_sink();
        unsafe { sink.OnSetFocus(false).unwrap() };
        assert!(!lease.current());
        assert!(!owner.permit().current(1));
        release.send(()).unwrap();
        let end = Instant::now() + Duration::from_secs(3);
        while !runtime.reap() {
            assert!(Instant::now() < end);
            thread::yield_now();
        }
        assert_eq!(runtime.state(), RuntimeState::Stopped);
        assert!(runtime.try_take_worker().is_err());
        assert!(gate.publish_launch(stamp(), owner.permit()).is_none());
    }

    #[test]
    fn closed_activation_never_publishes_again() {
        let gate = SessionGate::default();
        let invalidator = gate.focus_invalidator();
        let lease = gate.publish(stamp()).unwrap();
        gate.close();
        assert!(!lease.current());
        assert!(gate.publish(stamp()).is_none());
        invalidator.invalidate();
        gate.close();
        assert!(gate.publish(stamp()).is_none());
        let fresh = SessionGate::default();
        assert!(fresh.publish(stamp()).unwrap().current());
    }

    #[test]
    fn serial_exhaustion_never_wraps() {
        let gate = SessionGate::default();
        gate.0.serial.set(u64::MAX - 1);
        let a = gate.publish(stamp()).unwrap();
        assert!(a.current());
        assert!(gate.publish(stamp()).is_none());
        assert!(!a.current());
        assert!(gate.publish(stamp()).is_none());
    }
}
