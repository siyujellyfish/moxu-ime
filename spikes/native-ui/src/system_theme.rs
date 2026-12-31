//! Read-only Windows appearance snapshot. Call outside the key callback.
//! No registry writes, system setting changes, hooks or background polling.
use crate::{appearance::Palette, system_palette};
use windows::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS},
    System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD},
    UI::{
        Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
        WindowsAndMessaging::{
            SystemParametersInfoW, SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
        },
    },
};
use windows_core::{w, Error, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SystemTheme {
    pub palette: Palette,
    pub high_contrast: bool,
}

impl SystemTheme {
    /// Snapshot the current user's app color mode, not the shell mode.
    /// Missing personalization value means light; invalid or inaccessible
    /// data is an error, not a silent downgrade of accessibility settings.
    pub fn read() -> Result<Self> {
        let mut high = HIGHCONTRASTW {
            cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
            ..Default::default()
        };
        let result = unsafe {
            SystemParametersInfoW(
                SPI_GETHIGHCONTRAST,
                high.cbSize,
                Some((&mut high as *mut HIGHCONTRASTW).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        };
        // Only consume flags. Although the HIGHCONTRASTW reference says to
        // free lpszDefaultScheme, WinForms' SystemParametersInfo wrapper
        // explicitly documents that SPI_GETHIGHCONTRAST returns a stable
        // system-owned pointer. Do not dereference, retain, or free it.
        // https://source.dot.net/System.Private.Windows.Core/Windows/Win32/PInvokeCore.SystemParametersInfo.cs.html
        result?;
        if high.dwFlags.0 & HCF_HIGHCONTRASTON.0 != 0 {
            return Ok(Self {
                palette: system_palette(),
                high_contrast: true,
            });
        }
        let mut value = 1u32;
        let mut size = std::mem::size_of::<u32>() as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
                w!("AppsUseLightTheme"),
                RRF_RT_REG_DWORD,
                None,
                Some((&mut value as *mut u32).cast()),
                Some(&mut size),
            )
        };
        let palette = if status == ERROR_FILE_NOT_FOUND || status == ERROR_PATH_NOT_FOUND {
            Palette::LIGHT
        } else if status == ERROR_SUCCESS && size == 4 {
            match value {
                0 => Palette::DARK,
                1 => Palette::LIGHT,
                _ => return Err(crate::fail()),
            }
        } else if status == ERROR_SUCCESS {
            return Err(crate::fail());
        } else {
            return Err(Error::from_hresult(status.to_hresult()));
        };
        Ok(Self {
            palette,
            high_contrast: false,
        })
    }
}
