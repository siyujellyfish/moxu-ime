//! Standalone Win32 no-activate smoke, not the final candidate renderer.
#[cfg(windows)]
fn main() -> windows_core::Result<()> {
    use windows::Win32::{
        Foundation::{E_FAIL, HWND},
        Graphics::{
            Direct2D::{
                Common::{D2D1_COLOR_F, D2D_RECT_F, D2D_SIZE_U},
                D2D1CreateFactory, ID2D1Factory, D2D1_DRAW_TEXT_OPTIONS_NONE,
                D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_HWND_RENDER_TARGET_PROPERTIES,
                D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE,
                D2D1_RENDER_TARGET_TYPE_HARDWARE, D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            },
            DirectWrite::{
                DWriteCreateFactory, IDWriteFactory, IDWriteFontCollection,
                DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_WEIGHT_NORMAL, DWRITE_MEASURING_MODE_NATURAL,
            },
            Gdi::{GetDC, ReleaseDC, TextOutW},
        },
        UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, GetForegroundWindow, GetWindowLongPtrW,
            IsWindowVisible, SetWindowPos, GWL_EXSTYLE, SWP_NOACTIVATE, SWP_NOZORDER,
            SWP_SHOWWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
        },
    };
    use windows_core::{w, Error};

    unsafe fn draw_d2d(
        hwnd: HWND,
        factory: &ID2D1Factory,
        write: &IDWriteFactory,
        kind: D2D1_RENDER_TARGET_TYPE,
        text: &[u16],
    ) -> windows_core::Result<()> {
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: kind,
            ..Default::default()
        };
        let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd,
            pixelSize: D2D_SIZE_U {
                width: 260,
                height: 48,
            },
            ..Default::default()
        };
        let target = factory.CreateHwndRenderTarget(&props, &hwnd_props)?;
        let format = write.CreateTextFormat(
            w!("Microsoft JhengHei"),
            None::<&IDWriteFontCollection>,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            18.0,
            w!("zh-TW"),
        )?;
        let brush = target.CreateSolidColorBrush(
            &D2D1_COLOR_F {
                r: 0.1,
                g: 0.1,
                b: 0.1,
                a: 1.0,
            },
            None,
        )?;
        let white = D2D1_COLOR_F {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 1.0,
        };
        let rect = D2D_RECT_F {
            left: 6.0,
            top: 4.0,
            right: 254.0,
            bottom: 44.0,
        };
        target.BeginDraw();
        target.Clear(Some(&white));
        target.DrawText(
            text,
            &format,
            &rect,
            &brush,
            D2D1_DRAW_TEXT_OPTIONS_NONE,
            DWRITE_MEASURING_MODE_NATURAL,
        );
        target.EndDraw(None, None)
    }

    unsafe fn draw_gdi(hwnd: HWND, text: &[u16]) -> windows_core::Result<()> {
        let dc = GetDC(Some(hwnd));
        if dc.is_invalid() {
            return Err(Error::from_thread());
        }
        let drawn = TextOutW(dc, 6, 4, text).as_bool();
        let released = ReleaseDC(Some(hwnd), dc);
        if !drawn || released != 1 {
            return Err(Error::from_hresult(E_FAIL));
        }
        Ok(())
    }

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
            w!("STATIC"),
            w!("1 命    2 名    3 明"),
            WS_POPUP,
            24,
            24,
            260,
            48,
            None,
            None,
            None,
            None,
        )?);
        let style = GetWindowLongPtrW(candidate.0, GWL_EXSTYLE) as u32;
        if style & WS_EX_NOACTIVATE.0 == 0 {
            return Err(Error::from_hresult(E_FAIL));
        }
        SetWindowPos(
            candidate.0,
            None,
            24,
            24,
            260,
            48,
            SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW,
        )?;
        if !IsWindowVisible(candidate.0).as_bool() || GetForegroundWindow() == candidate.0 {
            return Err(Error::from_hresult(E_FAIL));
        }
        let after = GetForegroundWindow();
        println!(
            "candidate shown without foreground activation; foreground unchanged={}",
            before == after
        );
        // Factory creation is evidence of API availability, not GPU rendering.
        let _d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let _dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        println!("Direct2D and DirectWrite factories created");
        let text: Vec<u16> = "1 命    2 名    3 明".encode_utf16().collect();
        // Probe each implementation separately. No false hardware success on fallback.
        for (label, kind) in [
            ("hardware", D2D1_RENDER_TARGET_TYPE_HARDWARE),
            ("software", D2D1_RENDER_TARGET_TYPE_SOFTWARE),
        ] {
            match draw_d2d(candidate.0, &_d2d, &_dwrite, kind, &text) {
                Ok(()) => println!("Direct2D {label} DrawText/EndDraw: PASS"),
                Err(error) => println!("Direct2D {label} DrawText/EndDraw: UNAVAILABLE ({error})"),
            }
        }
        // Exercise actual GDI even when D2D succeeds.
        draw_gdi(candidate.0, &text)?;
        println!("GDI TextOutW: PASS");
        if GetForegroundWindow() == candidate.0 {
            return Err(Error::from_hresult(E_FAIL));
        }
    }
    Ok(())
}
#[cfg(not(windows))]
fn main() {
    eprintln!("Windows required");
    std::process::exit(1);
}
