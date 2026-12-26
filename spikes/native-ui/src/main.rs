//! Standalone Win32 no-activate smoke, not the final candidate renderer.
#[cfg(windows)]
fn main() -> windows_core::Result<()> {
    use windows::Win32::{
        Foundation::{HWND, E_FAIL},
        Graphics::{
            Direct2D::{D2D1CreateFactory, ID2D1Factory, D2D1_FACTORY_TYPE_SINGLE_THREADED},
            DirectWrite::{DWriteCreateFactory, IDWriteFactory, DWRITE_FACTORY_TYPE_SHARED},
        },
        UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, GetForegroundWindow, GetWindowLongPtrW,
            IsWindowVisible, SetWindowPos, GWL_EXSTYLE, SWP_NOACTIVATE,
            SWP_SHOWWINDOW, SWP_NOZORDER, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
        },
    };
    use windows_core::{w, Error};

    struct Window(HWND);
    impl Drop for Window {
        fn drop(&mut self) {
            let _ = unsafe { DestroyWindow(self.0) };
        }
    }
    unsafe {
        // STATIC is a built-in control; this deliberately uses system rendering
        // instead of claiming Direct2D fallback has been implemented.
        let before = GetForegroundWindow();
        let candidate = Window(CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            w!("STATIC"), w!("1 命    2 名    3 明"), WS_POPUP,
            24, 24, 260, 48, None, None, None, None,
        )?);
        let style = GetWindowLongPtrW(candidate.0, GWL_EXSTYLE) as u32;
        if style & WS_EX_NOACTIVATE.0 == 0 {
            return Err(Error::from_hresult(E_FAIL));
        }
        SetWindowPos(candidate.0, None, 24, 24, 260, 48,
            SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW)?;
        if !IsWindowVisible(candidate.0).as_bool() || GetForegroundWindow() == candidate.0 {
            return Err(Error::from_hresult(E_FAIL));
        }
        let after = GetForegroundWindow();
        println!("candidate shown without foreground activation; foreground unchanged={}", before == after);
        // Factory creation is evidence of API availability, not GPU rendering.
        let _d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let _dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        println!("Direct2D and DirectWrite factories created");
    }
    Ok(())
}
#[cfg(not(windows))]
fn main() {
    eprintln!("Windows required");
    std::process::exit(1);
}
