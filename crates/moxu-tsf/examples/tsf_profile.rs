//! Explicit test-VM profile helper. Never changes the default input method.
#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use moxu_tsf::profile_transaction::{
        reconcile, register, unregister, Observation, Operation, Ownership, ProfileObservation,
        Step,
    };
    use windows::Win32::{
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
            COINIT_APARTMENTTHREADED,
        },
        UI::TextServices::{
            CLSID_TF_CategoryMgr, CLSID_TF_InputProcessorProfiles, ITfCategoryMgr,
            ITfInputProcessorProfiles, GUID_TFCAT_TIP_KEYBOARD, TF_LANGUAGEPROFILE,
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
    // Status is a bounded, read-only TSF view. No registry or installer
    // ownership is inferred from enumeration or profile descriptions.
    const MAX_OBSERVATIONS: usize = 4096;

    unsafe fn observe_guids(
        enumerator: windows_core::Result<windows::Win32::System::Com::IEnumGUID>,
        expected: GUID,
    ) -> Observation {
        let Ok(enumerator) = enumerator else {
            return Observation::Unknown;
        };
        let mut matched = false;
        for _ in 0..MAX_OBSERVATIONS {
            let mut ids = [GUID::zeroed()];
            let mut fetched = 0;
            if enumerator.Next(&mut ids, Some(&mut fetched)).is_err() {
                return Observation::Unknown;
            }
            match fetched {
                0 if matched => return Observation::Matching,
                0 => return Observation::Absent,
                1 if ids[0] == expected && matched => return Observation::Conflicting,
                1 if ids[0] == expected => matched = true,
                1 => {}
                _ => return Observation::Unknown,
            }
        }
        Observation::Unknown
    }

    unsafe fn observe_language(profiles: &ITfInputProcessorProfiles) -> Observation {
        let Ok(enumerator) = profiles.EnumLanguageProfiles(LANG) else {
            return Observation::Unknown;
        };
        let mut matching = false;
        for _ in 0..MAX_OBSERVATIONS {
            let mut rows = [TF_LANGUAGEPROFILE::default()];
            let mut fetched = 0;
            if enumerator.Next(&mut rows, &mut fetched).is_err() {
                return Observation::Unknown;
            }
            match fetched {
                0 => {
                    return if matching {
                        Observation::Matching
                    } else {
                        Observation::Absent
                    };
                }
                1 => {
                    let row = rows[0];
                    if row.clsid == CLSID {
                        if matching
                            || row.guidProfile != PROFILE
                            || row.langid != LANG
                            || row.catid != GUID_TFCAT_TIP_KEYBOARD
                        {
                            return Observation::Conflicting;
                        }
                        matching = true;
                    }
                }
                _ => return Observation::Unknown,
            }
        }
        Observation::Unknown
    }

    unsafe fn status(profiles: &ITfInputProcessorProfiles, categories: &ITfCategoryMgr) {
        let service = observe_guids(profiles.EnumInputProcessorInfo(), CLSID);
        let language_profile = observe_language(profiles);
        let keyboard_category = observe_guids(
            categories.EnumCategoriesInItem(&CLSID),
            GUID_TFCAT_TIP_KEYBOARD,
        );
        // Do not infer absence of enablement metadata from a missing profile.
        let enabled = if language_profile == Observation::Matching {
            match profiles.IsEnabledLanguageProfile(&CLSID, LANG, &PROFILE) {
                Ok(value) if value.as_bool() => Observation::Matching,
                Ok(_) => Observation::Absent,
                Err(_) => Observation::Unknown,
            }
        } else {
            Observation::Unknown
        };
        let observation = ProfileObservation {
            com_server: moxu_tsf::registration::observe_com(None),
            service,
            language_profile,
            keyboard_category,
            enabled,
        };
        println!("COM and TSF observation: {observation:?}");
        println!("ownership: Unproven (no installation inventory)");
        println!(
            "reconciliation: {:?}",
            reconcile(observation, Ownership::Unproven)
        );
        println!("read-only diagnostic; not proof of COM registry absence or ownership");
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
        match cmd {
            "status" => status(&profiles, &categories),
            "register" | "unregister"
                if args.get(1).map(String::as_str) == Some("--disposable-vm") =>
            {
                let exists = match observe_guids(profiles.EnumInputProcessorInfo(), CLSID) {
                    Observation::Matching => true,
                    Observation::Absent => false,
                    _ => return Err("ambiguous TSF service enumeration".into()),
                };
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
