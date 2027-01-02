//! Passive TSF activation. No document mutation.
use crate::{
    privacy::{activation_hint, desktop_hint, ActivationHint},
    session_gate::{FocusSubscription, SessionGate},
};
use moxu_ipc_spike::{
    supervisor::{RuntimeHandle, RuntimeState, RuntimeStop},
    worker::Worker,
};
use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    io,
    process::Command,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Mutex,
    },
};
use windows::Win32::{
    Foundation::{
        CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_POINTER, E_UNEXPECTED, S_FALSE, S_OK,
    },
    System::Com::{IClassFactory, IClassFactory_Impl},
    UI::TextServices::{
        ITfKeyEventSink, ITfKeystrokeMgr, ITfTextInputProcessorEx, ITfTextInputProcessorEx_Impl,
        ITfTextInputProcessor_Impl, ITfThreadMgr,
    },
};
use windows_core::{implement, Error, IUnknown, Interface, Ref, Result, BOOL, GUID, HRESULT};

pub const CLSID: GUID = GUID::from_u128(0x73bb6c39_2d4e_4db9_92c1_5847a65f19c3);
#[cfg(test)]
pub(crate) static COM_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
static LIVE: AtomicUsize = AtomicUsize::new(0);
static LOCKS: AtomicUsize = AtomicUsize::new(0);
pub(crate) struct Lifetime;
impl Lifetime {
    pub(crate) fn new() -> Self {
        LIVE.fetch_add(1, Ordering::SeqCst);
        Self
    }
}
impl Drop for Lifetime {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, Ordering::SeqCst);
    }
}

// A detached runtime must not outlive the DLL's COM unload permission.
// The bounded retired list is checked only by a nonblocking unload probe.
const MAX_RETIRED_RUNTIMES: usize = 8;
static RETIRED: Mutex<Vec<RuntimeEntry>> = Mutex::new(Vec::new());
static UNLOAD_UNCERTAIN: AtomicBool = AtomicBool::new(false);

struct RuntimeEntry {
    runtime: RuntimeHandle,
    joined: bool,
    _life: Lifetime,
}

impl RuntimeEntry {
    fn finished(&mut self) -> bool {
        if self.joined {
            return true;
        }
        if !self.runtime.reap() {
            return false;
        }
        self.joined = true;
        if self.runtime.state() != RuntimeState::Stopped {
            // A failed supervisor may have lost join ownership of an
            // underlying worker. Do not claim safe unload in that case.
            UNLOAD_UNCERTAIN.store(true, Ordering::SeqCst);
        }
        true
    }
}

/// Apartment-owned runtime with a COM unload lifetime. Creation requires
/// independent trusted launch and policy; it is not called by passive TIP
/// activation. No process handle or waiting occurs in its Drop path.
/// This protects cooperative COM unload, not arbitrary FreeLibrary calls.
pub struct ActivationRuntime(Option<RuntimeEntry>);

impl ActivationRuntime {
    pub fn spawn(
        first: u64,
        authorized: impl FnMut(u64) -> bool + Send + 'static,
        launch: impl FnMut(u64) -> io::Result<(Command, String)> + Send + 'static,
    ) -> io::Result<Self> {
        // Acquire before a thread can enter code in this module.
        let life = Lifetime::new();
        let runtime = RuntimeHandle::spawn(first, authorized, launch)?;
        Ok(Self(Some(RuntimeEntry {
            runtime,
            joined: false,
            _life: life,
        })))
    }

    pub fn state(&self) -> RuntimeState {
        self.0.as_ref().unwrap().runtime.state()
    }

    pub fn try_take_worker(&mut self) -> io::Result<Option<Worker>> {
        self.0.as_mut().unwrap().runtime.try_take_worker()
    }

    pub fn stop_handle(&self) -> Option<RuntimeStop> {
        self.0.as_ref().unwrap().runtime.stop_handle()
    }

    pub fn stop(&self) {
        self.0.as_ref().unwrap().runtime.stop();
    }

    /// Only joins a finished supervisor; successful cleanup is separately
    /// indicated by Stopped. The apartment owner still holds its lifetime.
    pub fn reap(&mut self) -> bool {
        self.0.as_mut().unwrap().finished()
    }
}

impl Drop for ActivationRuntime {
    fn drop(&mut self) {
        let Some(entry) = self.0.take() else {
            return;
        };
        entry.runtime.stop();
        // Explicit reap already established the terminal result (and
        // set the permanent veto if it was not a clean stop).
        if entry.joined {
            return;
        }
        // Never join here, even a thread that appears finished. The
        // unload probe is the dedicated retirement collection point.
        if let Ok(mut retired) = RETIRED.try_lock() {
            if retired.len() < MAX_RETIRED_RUNTIMES {
                retired.push(entry);
                return;
            }
        }
        // Contention, poisoned lock or full queue: retain a process-local
        // permanent COM unload veto before dropping the nonblocking handle.
        // This trades unloadability for safety; no unbounded queue.
        UNLOAD_UNCERTAIN.store(true, Ordering::SeqCst);
    }
}

fn collect_retired() -> bool {
    let Ok(mut retired) = RETIRED.try_lock() else {
        return false;
    };
    retired.retain_mut(|entry| !entry.finished());
    retired.is_empty() && !UNLOAD_UNCERTAIN.load(Ordering::SeqCst)
}

// COM calls may re-enter this object before the outer call returns.
struct Transition<'a>(&'a Cell<bool>);
impl<'a> Transition<'a> {
    fn enter(flag: &'a Cell<bool>) -> Result<Self> {
        if flag.replace(true) {
            return Err(Error::from_hresult(E_UNEXPECTED));
        }
        Ok(Self(flag))
    }
}
impl Drop for Transition<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

// Track each COM subscription independently. A successful unadvise
// must never be repeated just because the other subscription failed.
struct DetachProgress {
    focus_pending: bool,
    key_pending: bool,
}

impl DetachProgress {
    fn attempt(pending: &mut bool, detach: impl FnOnce() -> Result<()>) -> Result<()> {
        if *pending {
            detach()?;
            *pending = false;
        }
        Ok(())
    }

    fn run(
        &mut self,
        focus: impl FnOnce() -> Result<()>,
        key: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let focus = Self::attempt(&mut self.focus_pending, focus);
        let key = Self::attempt(&mut self.key_pending, key);
        focus.and(key)
    }
}

struct Active {
    keys: ITfKeystrokeMgr,
    tid: u32,
    _sink: ITfKeyEventSink,
    gate: SessionGate,
    focus: Option<FocusSubscription>,
    detach: DetachProgress,
}

#[implement(ITfTextInputProcessorEx)]
struct Processor {
    _life: Lifetime,
    transitioning: Cell<bool>,
    active: RefCell<Option<Active>>,
}

impl Processor_Impl {
    fn activate_passive(
        &self,
        manager: Ref<'_, ITfThreadMgr>,
        tid: u32,
        flags: Option<u32>,
    ) -> Result<()> {
        let _transition = Transition::enter(&self.transitioning)?;
        let manager = manager
            .as_ref()
            .ok_or_else(|| Error::from_hresult(E_POINTER))?;
        if self
            .active
            .try_borrow()
            .map_err(|_| Error::from_hresult(E_UNEXPECTED))?
            .is_some()
        {
            return Err(Error::from_hresult(E_UNEXPECTED));
        }
        let keys: ITfKeystrokeMgr = manager
            .cast()
            .map_err(|error| Error::new(error.code(), "MoXu: query ITfKeystrokeMgr"))?;
        let gate = SessionGate::default();
        let sink = gate.passive_key_sink();
        // Do not install a focus subscription until the mandatory key sink
        // succeeds. In particular, a rejected client ID must not leave a
        // second COM subscription to clean up. Keep the original HRESULT.
        // No RefCell borrow held during external COM calls.
        unsafe {
            keys.AdviseKeyEventSink(tid, &sink, true)
                .map_err(|error| Error::new(error.code(), "MoXu: AdviseKeyEventSink"))?;
        }
        // Subscribe only for the supported desktop hint. Failure leaves
        // this activation passive; there is no lease publication path yet.
        let focus = if unsafe { activation_hint(manager, flags) } == ActivationHint::DesktopHint
            && unsafe { desktop_hint() } == ActivationHint::DesktopHint
        {
            unsafe { gate.subscribe(manager) }.ok()
        } else {
            None
        };
        let detach = DetachProgress {
            focus_pending: focus.is_some(),
            key_pending: true,
        };
        *self
            .active
            .try_borrow_mut()
            .map_err(|_| Error::from_hresult(E_UNEXPECTED))? = Some(Active {
            keys,
            tid,
            _sink: sink,
            gate,
            focus,
            detach,
        });
        Ok(())
    }
}

impl ITfTextInputProcessor_Impl for Processor_Impl {
    fn Activate(&self, manager: Ref<'_, ITfThreadMgr>, tid: u32) -> Result<()> {
        self.activate_passive(manager, tid, None)
    }

    fn Deactivate(&self) -> Result<()> {
        let _transition = Transition::enter(&self.transitioning)?;
        let old = self
            .active
            .try_borrow_mut()
            .map_err(|_| Error::from_hresult(E_UNEXPECTED))?
            .take();
        if let Some(mut active) = old {
            // Permanently close before any external COM call. A failed
            // detach retains only a retired activation for cleanup retry.
            active.gate.close();
            let Active {
                keys,
                tid,
                focus,
                detach,
                ..
            } = &mut active;
            let result = detach.run(
                || focus.as_mut().map_or(Ok(()), FocusSubscription::detach),
                || unsafe { keys.UnadviseKeyEventSink(*tid) },
            );
            if let Err(error) = result {
                *self
                    .active
                    .try_borrow_mut()
                    .map_err(|_| Error::from_hresult(E_UNEXPECTED))? = Some(active);
                return Err(error);
            }
        }
        Ok(())
    }
}
impl ITfTextInputProcessorEx_Impl for Processor_Impl {
    fn ActivateEx(&self, manager: Ref<'_, ITfThreadMgr>, tid: u32, flags: u32) -> Result<()> {
        self.activate_passive(manager, tid, Some(flags))
    }
}

#[implement(IClassFactory)]
struct Factory {
    _life: Lifetime,
}
impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(
        &self,
        outer: Ref<'_, IUnknown>,
        iid: *const GUID,
        out: *mut *mut c_void,
    ) -> Result<()> {
        if out.is_null() {
            return Err(Error::from_hresult(E_POINTER));
        }
        unsafe {
            *out = std::ptr::null_mut();
        }
        if iid.is_null() {
            return Err(Error::from_hresult(E_POINTER));
        }
        if outer.as_ref().is_some() {
            return Err(Error::from_hresult(CLASS_E_NOAGGREGATION));
        }
        let processor: ITfTextInputProcessorEx = Processor {
            _life: Lifetime::new(),
            transitioning: Cell::new(false),
            active: RefCell::new(None),
        }
        .into();
        unsafe { processor.query(iid, out).ok() }
    }
    fn LockServer(&self, lock: BOOL) -> Result<()> {
        if lock.as_bool() {
            LOCKS.fetch_add(1, Ordering::SeqCst);
        } else {
            LOCKS
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .map_err(|_| Error::from_hresult(E_UNEXPECTED))?;
        }
        Ok(())
    }
}

/// # Safety
/// COM caller must supply valid pointers according to DllGetClassObject ABI.
#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(
    clsid: *const GUID,
    iid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    *out = std::ptr::null_mut();
    if clsid.is_null() || iid.is_null() {
        return E_POINTER;
    }
    if *clsid != CLSID {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    std::panic::catch_unwind(|| {
        let factory: IClassFactory = Factory {
            _life: Lifetime::new(),
        }
        .into();
        factory.query(iid, out)
    })
    .unwrap_or(E_UNEXPECTED)
}

#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    if collect_retired() && LIVE.load(Ordering::SeqCst) == 0 && LOCKS.load(Ordering::SeqCst) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn transition_rejects_reentry_and_releases() {
        let flag = Cell::new(false);
        let guard = Transition::enter(&flag).unwrap();
        assert!(Transition::enter(&flag).is_err());
        drop(guard);
        assert!(!flag.get());
        assert!(Transition::enter(&flag).is_ok());
    }

    #[test]
    fn detach_attempts_both_and_retries_only_pending_subscriptions() {
        use windows::Win32::Foundation::E_FAIL;

        let focus_calls = Cell::new(0);
        let key_calls = Cell::new(0);
        for (focus_fails, key_fails) in [(true, false), (false, true), (true, true)] {
            focus_calls.set(0);
            key_calls.set(0);
            let mut progress = DetachProgress {
                focus_pending: true,
                key_pending: true,
            };
            let first = progress.run(
                || {
                    focus_calls.set(focus_calls.get() + 1);
                    if focus_fails {
                        Err(Error::from_hresult(E_FAIL))
                    } else {
                        Ok(())
                    }
                },
                || {
                    key_calls.set(key_calls.get() + 1);
                    if key_fails {
                        Err(Error::from_hresult(E_UNEXPECTED))
                    } else {
                        Ok(())
                    }
                },
            );
            assert_eq!(
                first.unwrap_err().code(),
                if focus_fails { E_FAIL } else { E_UNEXPECTED }
            );
            assert_eq!((focus_calls.get(), key_calls.get()), (1, 1));
            assert_eq!(progress.focus_pending, focus_fails);
            assert_eq!(progress.key_pending, key_fails);
            progress
                .run(
                    || {
                        focus_calls.set(focus_calls.get() + 1);
                        Ok(())
                    },
                    || {
                        key_calls.set(key_calls.get() + 1);
                        Ok(())
                    },
                )
                .unwrap();
            assert_eq!(focus_calls.get(), 1 + u32::from(focus_fails));
            assert_eq!(key_calls.get(), 1 + u32::from(key_fails));
            progress
                .run(
                    || panic!("focus already detached"),
                    || panic!("key already detached"),
                )
                .unwrap();
        }
    }

    #[test]
    fn runtime_owner_defers_unload_until_supervisor_is_collected() {
        use std::{
            sync::mpsc,
            thread,
            time::{Duration, Instant},
        };

        let _serial = COM_TEST_LOCK.lock().unwrap();
        let (entered, waiting) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        let runtime = ActivationRuntime::spawn(
            1,
            move |_| {
                entered.send(()).unwrap();
                blocked.recv_timeout(Duration::from_secs(3)).unwrap();
                false
            },
            |_| panic!("denied launch"),
        )
        .unwrap();
        waiting.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(DllCanUnloadNow(), S_FALSE);
        drop(runtime);
        assert_eq!(DllCanUnloadNow(), S_FALSE);
        release.send(()).unwrap();
        let end = Instant::now() + Duration::from_secs(3);
        while DllCanUnloadNow() != S_OK {
            assert!(Instant::now() < end);
            thread::yield_now();
        }
    }

    #[test]
    fn joined_runtimes_do_not_consume_retirement_slots() {
        use std::{
            thread,
            time::{Duration, Instant},
        };

        let _serial = COM_TEST_LOCK.lock().unwrap();
        assert_eq!(DllCanUnloadNow(), S_OK);
        for id in 1..=MAX_RETIRED_RUNTIMES as u64 + 2 {
            let mut runtime =
                ActivationRuntime::spawn(id, |_| false, |_| panic!("denied launch")).unwrap();
            let end = Instant::now() + Duration::from_secs(3);
            while !runtime.reap() {
                assert!(Instant::now() < end);
                thread::yield_now();
            }
            assert_eq!(runtime.state(), RuntimeState::Stopped);
            drop(runtime);
            // Do not call the unload collector between successive drops.
            assert!(RETIRED.lock().unwrap().is_empty());
        }
        assert_eq!(DllCanUnloadNow(), S_OK);
    }

    #[test]
    fn factory_lifetime_and_interface() {
        let _serial = COM_TEST_LOCK.lock().unwrap();
        let mut out = std::ptr::null_mut();
        unsafe {
            assert_eq!(
                DllGetClassObject(&GUID::zeroed(), &IClassFactory::IID, &mut out),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(out.is_null());
            assert_eq!(
                DllGetClassObject(&CLSID, &IClassFactory::IID, &mut out),
                S_OK
            );
            assert!(!out.is_null());
            let factory = IClassFactory::from_raw(out);
            assert_eq!(DllCanUnloadNow(), S_FALSE);
            let processor: ITfTextInputProcessorEx = factory
                .CreateInstance(None::<&IUnknown>)
                .expect("create processor");
            assert!(processor
                .cast::<windows::Win32::UI::TextServices::ITfTextInputProcessor>()
                .is_ok());
            drop(factory);
            assert_eq!(DllCanUnloadNow(), S_FALSE);
            drop(processor);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }
}
