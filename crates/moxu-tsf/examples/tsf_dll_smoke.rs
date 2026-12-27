//! Load the actual built DLL in a separate process, without registration.
#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::{ffi::c_void, os::windows::ffi::OsStrExt};
    use windows::Win32::{
        Foundation::{
            FreeLibrary, CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, S_FALSE, S_OK,
        },
        System::{
            Com::IClassFactory,
            LibraryLoader::{
                GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
            },
        },
        UI::TextServices::{ITfTextInputProcessor, ITfTextInputProcessorEx},
    };
    use windows_core::{s, IUnknown, Interface, GUID, HRESULT, PCWSTR};
    type GetFactory =
        unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut c_void) -> HRESULT;
    type CanUnload = unsafe extern "system" fn() -> HRESULT;
    let path = std::path::PathBuf::from(std::env::args_os().nth(1).ok_or("expected DLL path")?)
        .canonicalize()?;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    unsafe {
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
        drop(processor.cast::<ITfTextInputProcessor>()?);
        drop(processor);
        factory.LockServer(false)?;
        drop(factory);
        assert_eq!(can(), S_OK);
        FreeLibrary(module)?;
    }
    println!("Actual DLL factory, interface, aggregation and unload checks passed");
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Windows required");
    std::process::exit(1);
}
