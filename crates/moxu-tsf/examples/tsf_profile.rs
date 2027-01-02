//! Explicit test-VM profile helper. Never changes the default input method.
#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use moxu_tsf::profile_transaction::{register, unregister, Operation, Step};
    use windows::Win32::{
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
            COINIT_APARTMENTTHREADED,
        },
        UI::TextServices::{
            CLSID_TF_CategoryMgr, CLSID_TF_InputProcessorProfiles, ITfCategoryMgr,
            ITfInputProcessorProfiles, GUID_TFCAT_TIP_KEYBOARD,
        },
    };
    use windows_core::{IUnknown, GUID};
    const CLSID: GUID = GUID::from_u128(0x73bb6c39_2d4e_4db9_92c1_5847a65f19c3);
    const PROFILE: GUID = GUID::from_u128(0x0f14a878_87ef_4935_81dd_a01a27ae53eb);
    const LANG: u16 = 0x0404;
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() }
        }
    }
    unsafe fn present(p: &ITfInputProcessorProfiles) -> windows_core::Result<bool> {
        let en = p.EnumInputProcessorInfo()?;
        loop {
            let mut ids = [GUID::zeroed()];
            let mut fetched = 0;
            en.Next(&mut ids, Some(&mut fetched)).ok()?;
            if fetched == 0 {
                return Ok(false);
            }
            if ids[0] == CLSID {
                return Ok(true);
            }
        }
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("status");
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let _apartment = Apartment;
        let profiles: ITfInputProcessorProfiles = CoCreateInstance(
            &CLSID_TF_InputProcessorProfiles,
            None::<&IUnknown>,
            CLSCTX_INPROC_SERVER,
        )?;
        let categories: ITfCategoryMgr = CoCreateInstance(
            &CLSID_TF_CategoryMgr,
            None::<&IUnknown>,
            CLSCTX_INPROC_SERVER,
        )?;
        let exists = present(&profiles)?;
        match cmd {
            "status" => {
                println!("service present: {exists}");
                if exists {
                    let desc = profiles.GetLanguageProfileDescription(&CLSID, LANG, &PROFILE)?;
                    let enabled = profiles.IsEnabledLanguageProfile(&CLSID, LANG, &PROFILE)?;
                    println!("profile: {desc}; enabled: {}", enabled.as_bool());
                }
            }
            "register" | "unregister"
                if args.get(1).map(String::as_str) == Some("--disposable-vm") =>
            {
                if cmd == "register" {
                    if exists {
                        return Err("refusing to overwrite an existing TSF service".into());
                    }
                    let desc: Vec<u16> = "MoXu TSF prototype".encode_utf16().collect();
                    let result =
                        register(|operation, step| match (operation, step) {
                            (Operation::Apply, Step::Service) => profiles.Register(&CLSID),
                            (Operation::Apply, Step::LanguageProfile) => {
                                profiles.AddLanguageProfile(&CLSID, LANG, &PROFILE, &desc, &[], 0)
                            }
                            (Operation::Apply, Step::KeyboardCategory) => categories
                                .RegisterCategory(&CLSID, &GUID_TFCAT_TIP_KEYBOARD, &CLSID),
                            (Operation::Apply, Step::Enabled) => {
                                profiles.EnableLanguageProfile(&CLSID, LANG, &PROFILE, true)
                            }
                            (Operation::Undo, Step::Service) => profiles.Unregister(&CLSID),
                            (Operation::Undo, Step::LanguageProfile) => {
                                profiles.RemoveLanguageProfile(&CLSID, LANG, &PROFILE)
                            }
                            (Operation::Undo, Step::KeyboardCategory) => categories
                                .UnregisterCategory(&CLSID, &GUID_TFCAT_TIP_KEYBOARD, &CLSID),
                            (Operation::Undo, Step::Enabled) => {
                                profiles.EnableLanguageProfile(&CLSID, LANG, &PROFILE, false)
                            }
                        });
                    if let Err(failure) = result {
                        eprintln!(
                            "registration uncertain at {:?}; unresolved confirmed steps: {:?}",
                            failure.uncertain, failure.remaining
                        );
                        if let Some((step, err)) = failure.cleanup_error {
                            eprintln!("rollback stopped at {step:?}: {err}");
                        }
                        eprintln!("verify state separately; restore disposable VM if uncertain");
                        return Err(failure.cause.into());
                    }
                    println!("profile registered; verify in a separate process");
                } else if exists {
                    let result = unregister(|step| match step {
                        Step::Enabled => {
                            profiles.EnableLanguageProfile(&CLSID, LANG, &PROFILE, false)
                        }
                        Step::KeyboardCategory => {
                            categories.UnregisterCategory(&CLSID, &GUID_TFCAT_TIP_KEYBOARD, &CLSID)
                        }
                        Step::LanguageProfile => {
                            profiles.RemoveLanguageProfile(&CLSID, LANG, &PROFILE)
                        }
                        Step::Service => profiles.Unregister(&CLSID),
                    });
                    if let Err(failure) = result {
                        eprintln!(
                            "removal uncertain at {:?}; unresolved steps: {:?}",
                            failure.uncertain, failure.remaining
                        );
                        eprintln!("verify state separately; restore disposable VM if uncertain");
                        return Err(failure.cause.into());
                    }
                    println!("profile removal completed; verify in a separate process");
                }
            }
            _ => {
                return Err(
                    "usage: status | register --disposable-vm | unregister --disposable-vm".into(),
                )
            }
        }
    }
    Ok(())
}
#[cfg(not(windows))]
fn main() {
    eprintln!("Windows required");
    std::process::exit(1);
}
