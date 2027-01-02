//! Read-only x64 COM registration evidence for the MoXu class.
//! Never load a DLL, expand registry data or follow a path read here.
use crate::profile_transaction::Observation;
use std::{
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
};
use windows::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
    System::Registry::*,
};
use windows_core::{w, Owned, PCWSTR};

fn open(parent: HKEY, name: PCWSTR) -> Result<Option<Owned<HKEY>>, Observation> {
    let mut key = HKEY::default();
    // Only fixed names below, and only handles returned by Open are owned.
    match unsafe { RegOpenKeyExW(parent, name, None, KEY_READ | KEY_WOW64_64KEY, &mut key) } {
        ERROR_FILE_NOT_FOUND => Ok(None),
        ERROR_SUCCESS => Ok(Some(unsafe { Owned::new(key) })),
        _ => Err(Observation::Unknown),
    }
}

fn shape(key: HKEY, expected: (u32, u32)) -> Result<(), Observation> {
    let (mut children, mut values) = (0, 0);
    unsafe {
        RegQueryInfoKeyW(
            key,
            None,
            None,
            None,
            Some(&mut children),
            None,
            None,
            Some(&mut values),
            None,
            None,
            None,
            None,
        )
    }
    .ok()
    .map_err(|_| Observation::Unknown)?;
    if (children, values) != expected {
        return Err(Observation::Conflicting);
    }
    Ok(())
}

fn string(key: HKEY, name: PCWSTR) -> Result<OsString, Observation> {
    let mut value = vec![0u16; 32768];
    let mut bytes = (value.len() * 2) as u32;
    let mut kind = REG_VALUE_TYPE::default();
    unsafe {
        RegQueryValueExW(
            key,
            name,
            None,
            Some(&mut kind),
            Some(value.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    }
    .ok()
    .map_err(|_| Observation::Unknown)?;
    let words = value
        .get(..bytes as usize / 2)
        .and_then(|v| v.strip_suffix(&[0]))
        .ok_or(Observation::Conflicting)?;
    if kind != REG_SZ || bytes % 2 != 0 || words.is_empty() || words.contains(&0) {
        return Err(Observation::Conflicting);
    }
    Ok(OsString::from_wide(words))
}

/// Only an independently verified absolute TIP path may establish a match.
/// The returned observation is never sufficient to grant ownership.
pub fn observe_com(expected_tip: Option<&Path>) -> Observation {
    fn inspect() -> Result<Option<PathBuf>, Observation> {
        let class = w!("Software\\Classes\\CLSID\\{73BB6C39-2D4E-4DB9-92C1-5847A65F19C3}");
        if open(HKEY_LOCAL_MACHINE, class)?.is_some() {
            return Err(Observation::Conflicting);
        }
        let Some(user) = open(HKEY_CURRENT_USER, class)? else {
            return Ok(None);
        };
        shape(*user, (1, 0))?;
        let server = open(*user, w!("InprocServer32"))?.ok_or(Observation::Conflicting)?;
        shape(*server, (0, 2))?;
        if string(*server, w!("ThreadingModel"))? != "Apartment" {
            return Err(Observation::Conflicting);
        }
        Ok(Some(PathBuf::from(string(*server, PCWSTR::null())?)))
    }
    match inspect() {
        Ok(None) => Observation::Absent,
        Ok(Some(path)) => compare_path(&path, expected_tip),
        Err(result) => result,
    }
}

fn compare_path(observed: &Path, expected: Option<&Path>) -> Observation {
    if !observed.is_absolute()
        || observed
            .file_name()
            .is_none_or(|name| name != "moxu_tsf.dll")
    {
        return Observation::Conflicting;
    }
    match expected {
        None => Observation::Unknown,
        Some(path) if observed.as_os_str() == path.as_os_str() => Observation::Matching,
        Some(_) => Observation::Conflicting,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_filename_does_not_prove_installation_identity() {
        let tip = Path::new(r"C:\MoXu\moxu_tsf.dll");
        assert_eq!(compare_path(tip, None), Observation::Unknown);
        assert_eq!(compare_path(tip, Some(tip)), Observation::Matching);
        for path in [
            r"D:\MoXu\moxu_tsf.dll",
            "moxu_tsf.dll",
            r"C:\MoXu\..\MoXu\moxu_tsf.dll",
        ] {
            assert_eq!(
                compare_path(Path::new(path), Some(tip)),
                Observation::Conflicting
            );
        }
    }
}
