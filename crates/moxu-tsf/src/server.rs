//! Passive TSF activation. No document mutation.
use crate::{
    privacy::{activation_hint, desktop_hint, ActivationHint},
    session_gate::{FocusSubscription, SessionGate},
};
use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    sync::atomic::{AtomicUsize, Ordering},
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

struct Active {
    keys: ITfKeystrokeMgr,
    tid: u32,
    _sink: ITfKeyEventSink,
    gate: SessionGate,
    focus: Option<FocusSubscription>,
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
        let sink = crate::key_sink::new_sink(gate.focus_invalidator());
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
        *self
            .active
            .try_borrow_mut()
            .map_err(|_| Error::from_hresult(E_UNEXPECTED))? = Some(Active {
            keys,
            tid,
            _sink: sink,
            gate,
            focus,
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
            // Revoke before any external COM call, including failed detach.
            active.gate.invalidate();
            let detached = active
                .focus
                .as_mut()
                .map_or(Ok(()), FocusSubscription::detach);
            let result =
                detached.and_then(|()| unsafe { active.keys.UnadviseKeyEventSink(active.tid) });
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
    if LIVE.load(Ordering::SeqCst) == 0 && LOCKS.load(Ordering::SeqCst) == 0 {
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
