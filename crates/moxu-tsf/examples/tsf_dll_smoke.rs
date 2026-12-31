//! Load the actual built DLL in a separate process, without registration.
#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::{ffi::c_void, os::windows::ffi::OsStrExt};
    use windows::Win32::{
        Foundation::{
            FreeLibrary, CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, S_FALSE, S_OK,
        },
        System::{
            Com::{
                CoCreateInstance, CoInitializeEx, CoUninitialize, IClassFactory,
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
            },
            LibraryLoader::{
                GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
            },
        },
        UI::TextServices::{
            CLSID_TF_ThreadMgr, ITfKeystrokeMgr, ITfTextInputProcessor, ITfTextInputProcessorEx,
            ITfThreadMgr,
        },
    };
    use windows_core::{s, IUnknown, Interface, GUID, HRESULT, PCWSTR};
    type GetFactory =
        unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut c_void) -> HRESULT;
    type CanUnload = unsafe extern "system" fn() -> HRESULT;
    let path = std::path::PathBuf::from(std::env::args_os().nth(1).ok_or("expected DLL path")?)
        .canonicalize()?;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() }
        }
    }
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let _apartment = Apartment;
        let module = LoadLibraryExW(
            PCWSTR(wide.as_ptr()),
            None,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
        )?;
        // If any assertion fails, process exit releases the DLL rather than unloading
        // code with potentially live COM objects.
        let get: GetFactory = std::mem::transmute(
            GetProcAddress(module, s!("DllGetClassObject")).ok_or("missing factory export")?,
        );
        let can: CanUnload = std::mem::transmute(
            GetProcAddress(module, s!("DllCanUnloadNow")).ok_or("missing unload export")?,
        );
        assert_eq!(can(), S_OK);
        let mut out = std::ptr::null_mut();
        assert_eq!(
            get(&GUID::zeroed(), &IClassFactory::IID, &mut out),
            CLASS_E_CLASSNOTAVAILABLE
        );
        assert!(out.is_null());
        let clsid = GUID::from_u128(0x73bb6c39_2d4e_4db9_92c1_5847a65f19c3);
        get(&clsid, &IClassFactory::IID, &mut out).ok()?;
        assert!(!out.is_null());
        let factory = IClassFactory::from_raw(out);
        assert_eq!(can(), S_FALSE);
        factory.LockServer(true)?;
        let processor: ITfTextInputProcessorEx = factory.CreateInstance(None::<&IUnknown>)?;
        let outer: IUnknown = processor.cast()?;
        let aggregate: windows_core::Result<ITfTextInputProcessorEx> =
            factory.CreateInstance(Some(&outer));
        match aggregate {
            Err(error) => assert_eq!(error.code(), CLASS_E_NOAGGREGATION),
            Ok(_) => panic!("aggregation unexpectedly accepted"),
        }
        drop(outer);
        // Verify the real unregistered system manager's available interface.
        // Direct factory construction does not provide a TSF-assigned TIP
        // activation. Do not attempt to substitute an application client ID.
        let manager: ITfThreadMgr =
            CoCreateInstance(&CLSID_TF_ThreadMgr, None::<&IUnknown>, CLSCTX_INPROC_SERVER)?;
        assert_ne!(manager.Activate()?, 0);
        drop(manager.cast::<ITfKeystrokeMgr>()?);
        manager.Deactivate()?;
        drop(manager);

        // Invoke the actual loaded DLL against an explicitly controlled COM
        // manager. Positive and fault paths use the same production entry
        // points; this is NOT evidence of registered Windows activation.
        fixture::exercise(&processor)?;
        drop(processor.cast::<ITfTextInputProcessor>()?);
        drop(processor);
        factory.LockServer(false)?;
        drop(factory);
        assert_eq!(can(), S_OK);
        FreeLibrary(module)?;
        println!("Actual DLL cleanup and unload: PASS");
    }
    println!("Actual DLL factory, ABI, controlled COM lifecycle and unload: PASS; registered TIP activation P5 pending");
    Ok(())
}

// Example-only COM test double. No registration, production bypass, or
// fabricated OS client identity. Unsupported calls fail explicitly.
#[cfg(windows)]
mod fixture {
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };
    use windows::Win32::{
        Foundation::{E_ACCESSDENIED, E_FAIL, E_INVALIDARG, E_NOTIMPL, HWND, LPARAM, WPARAM},
        UI::TextServices::*,
    };
    use windows_core::{implement, Error, Ref, Result, BOOL, BSTR, GUID, PCWSTR};

    const TID: u32 = 17;

    #[derive(Default)]
    struct State {
        sink: RefCell<Option<ITfKeyEventSink>>,
        reject_advise: Cell<bool>,
        reject_unadvise: Cell<bool>,
        advised: Cell<u32>,
        unadvised: Cell<u32>,
    }

    fn unsupported<T>() -> Result<T> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    #[implement(ITfThreadMgr, ITfKeystrokeMgr)]
    struct Manager(Rc<State>);

    impl ITfThreadMgr_Impl for Manager_Impl {
        fn Activate(&self) -> Result<u32> {
            unsupported()
        }
        fn Deactivate(&self) -> Result<()> {
            unsupported()
        }
        fn CreateDocumentMgr(&self) -> Result<ITfDocumentMgr> {
            unsupported()
        }
        fn EnumDocumentMgrs(&self) -> Result<IEnumTfDocumentMgrs> {
            unsupported()
        }
        fn GetFocus(&self) -> Result<ITfDocumentMgr> {
            unsupported()
        }
        fn SetFocus(&self, _: Ref<'_, ITfDocumentMgr>) -> Result<()> {
            unsupported()
        }
        fn AssociateFocus(&self, _: HWND, _: Ref<'_, ITfDocumentMgr>) -> Result<ITfDocumentMgr> {
            unsupported()
        }
        fn IsThreadFocus(&self) -> Result<BOOL> {
            unsupported()
        }
        fn GetFunctionProvider(&self, _: *const GUID) -> Result<ITfFunctionProvider> {
            unsupported()
        }
        fn EnumFunctionProviders(&self) -> Result<IEnumTfFunctionProviders> {
            unsupported()
        }
        fn GetGlobalCompartment(&self) -> Result<ITfCompartmentMgr> {
            unsupported()
        }
    }

    impl ITfKeystrokeMgr_Impl for Manager_Impl {
        fn AdviseKeyEventSink(
            &self,
            tid: u32,
            sink: Ref<'_, ITfKeyEventSink>,
            foreground: BOOL,
        ) -> Result<()> {
            if tid != TID || !foreground.as_bool() || self.0.sink.borrow().is_some() {
                return Err(Error::from_hresult(E_INVALIDARG));
            }
            if self.0.reject_advise.get() {
                return Err(Error::from_hresult(E_ACCESSDENIED));
            }
            let sink = sink
                .as_ref()
                .ok_or_else(|| Error::from_hresult(E_INVALIDARG))?
                .clone();
            *self.0.sink.borrow_mut() = Some(sink);
            self.0.advised.set(self.0.advised.get() + 1);
            Ok(())
        }
        fn UnadviseKeyEventSink(&self, tid: u32) -> Result<()> {
            if tid != TID || self.0.sink.borrow().is_none() {
                return Err(Error::from_hresult(E_INVALIDARG));
            }
            if self.0.reject_unadvise.get() {
                return Err(Error::from_hresult(E_FAIL));
            }
            self.0.sink.borrow_mut().take();
            self.0.unadvised.set(self.0.unadvised.get() + 1);
            Ok(())
        }
        fn GetForeground(&self) -> Result<GUID> {
            unsupported()
        }
        fn TestKeyDown(&self, _: WPARAM, _: LPARAM) -> Result<BOOL> {
            unsupported()
        }
        fn TestKeyUp(&self, _: WPARAM, _: LPARAM) -> Result<BOOL> {
            unsupported()
        }
        fn KeyDown(&self, _: WPARAM, _: LPARAM) -> Result<BOOL> {
            unsupported()
        }
        fn KeyUp(&self, _: WPARAM, _: LPARAM) -> Result<BOOL> {
            unsupported()
        }
        fn GetPreservedKey(
            &self,
            _: Ref<'_, ITfContext>,
            _: *const TF_PRESERVEDKEY,
        ) -> Result<GUID> {
            unsupported()
        }
        fn IsPreservedKey(&self, _: *const GUID, _: *const TF_PRESERVEDKEY) -> Result<BOOL> {
            unsupported()
        }
        fn PreserveKey(
            &self,
            _: u32,
            _: *const GUID,
            _: *const TF_PRESERVEDKEY,
            _: &PCWSTR,
            _: u32,
        ) -> Result<()> {
            unsupported()
        }
        fn UnpreserveKey(&self, _: *const GUID, _: *const TF_PRESERVEDKEY) -> Result<()> {
            unsupported()
        }
        fn SetPreservedKeyDescription(&self, _: *const GUID, _: &PCWSTR, _: u32) -> Result<()> {
            unsupported()
        }
        fn GetPreservedKeyDescription(&self, _: *const GUID) -> Result<BSTR> {
            unsupported()
        }
        fn SimulatePreservedKey(&self, _: Ref<'_, ITfContext>, _: *const GUID) -> Result<BOOL> {
            unsupported()
        }
    }

    pub(super) unsafe fn exercise(processor: &ITfTextInputProcessorEx) -> Result<()> {
        let state = Rc::new(State::default());
        let manager: ITfThreadMgr = Manager(state.clone()).into();

        // A deliberate fault, distinct from the earlier OS E_INVALIDARG.
        state.reject_advise.set(true);
        assert_eq!(
            processor.Activate(&manager, TID).unwrap_err().code(),
            E_ACCESSDENIED
        );
        processor.Deactivate()?;
        assert!(state.sink.borrow().is_none());
        assert_eq!(state.advised.get(), 0);
        assert_eq!(state.unadvised.get(), 0);

        state.reject_advise.set(false);
        processor.Activate(&manager, TID)?;
        assert_eq!(state.advised.get(), 1);
        assert!(processor.Activate(&manager, TID).is_err());
        let sink = state.sink.borrow().as_ref().unwrap().clone();
        sink.OnSetFocus(true)?;
        sink.OnSetFocus(false)?;
        drop(sink);

        state.reject_unadvise.set(true);
        assert_eq!(processor.Deactivate().unwrap_err().code(), E_FAIL);
        assert!(state.sink.borrow().is_some());
        assert!(processor.Activate(&manager, TID).is_err());
        state.reject_unadvise.set(false);
        processor.Deactivate()?;
        processor.Deactivate()?;
        assert!(state.sink.borrow().is_none());
        assert_eq!(state.unadvised.get(), 1);

        processor.ActivateEx(&manager, TID, TF_TMAE_SECUREMODE)?;
        processor.Deactivate()?;
        assert_eq!(state.advised.get(), 2);
        assert_eq!(state.unadvised.get(), 2);
        assert!(state.sink.borrow().is_none());
        println!("Controlled COM fixture: advise failure, activation, duplicate rejection, detach retry, secure flag: PASS");
        Ok(())
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Windows required");
    std::process::exit(1);
}
