//! Native candidate display feasibility, not a production renderer.
#![cfg(windows)]
use std::{cell::RefCell, marker::PhantomData, rc::Rc};
mod renderer;
use renderer::Renderer;
thread_local! { static RENDERER: RefCell<Renderer> = RefCell::new(Renderer::default()); }
use windows::Win32::{
    Foundation::{E_FAIL, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::{
        BeginPaint, DrawTextW, EndPaint, FillRect, GetSysColorBrush, InvalidateRect, UpdateWindow,
        COLOR_WINDOW, DT_NOPREFIX, DT_WORDBREAK, PAINTSTRUCT,
    },
    System::LibraryLoader::GetModuleHandleW,
    UI::WindowsAndMessaging::*,
};
use windows_core::{w, Error, Result, PCWSTR};

const MAX_TEXT: usize = 8192;
const CLASS: PCWSTR = w!("MoXuCandidateFixtureV1");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub revision: u64,
    pub generation: u64,
    pub request_id: u64,
    pub offset: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Orientation {
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(isize)]
pub enum Backend {
    Hardware = 1,
    Software = 2,
    Gdi = 3,
}

/// Fault injection is only used by this disposable prototype.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RenderPolicy {
    #[default]
    Automatic,
    RejectHardware,
    RejectDirect2D,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Intent {
    pub stamp: Stamp,
    pub absolute_index: u32,
}

pub struct Model {
    stamp: Stamp,
    total: u32,
    count: u32,
    orientation: Orientation,
    text: String,
}
fn fail() -> Error {
    Error::from_hresult(E_FAIL)
}

impl Model {
    /// The transport caller must first validate the reply and context.
    /// This view does not accept raw keys or perform document writes.
    pub fn new(
        stamp: Stamp,
        total: u32,
        surfaces: &[String],
        orientation: Orientation,
    ) -> Result<Self> {
        if stamp.revision == 0
            || stamp.generation == 0
            || stamp.request_id == 0
            || total > 100_000
            || surfaces.is_empty()
            || surfaces.len() > 16
            || stamp
                .offset
                .checked_add(surfaces.len() as u32)
                .is_none_or(|n| n > total)
        {
            return Err(fail());
        }
        let mut text = format!(
            "{}–{} / {}\n",
            stamp.offset + 1,
            stamp.offset + surfaces.len() as u32,
            total
        );
        for (i, s) in surfaces.iter().enumerate() {
            if s.is_empty() || s.len() > 256 || s.chars().any(char::is_control) {
                return Err(fail());
            }
            if i > 0 {
                text.push_str(if orientation == Orientation::Vertical {
                    "\n"
                } else {
                    "    "
                });
            }
            text.push_str(&format!("{} {}", i + 1, s));
        }
        if text.encode_utf16().count() >= MAX_TEXT {
            return Err(fail());
        }
        Ok(Self {
            stamp,
            total,
            count: surfaces.len() as u32,
            orientation,
            text,
        })
    }

    pub fn selection(&self, current: Stamp, local_index: u32) -> Option<Intent> {
        (self.stamp == current && local_index < self.count).then(|| Intent {
            stamp: self.stamp,
            absolute_index: self.stamp.offset + local_index,
        })
    }

    pub fn total(&self) -> u32 {
        self.total
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        // Mouse selection is not wired in this fixture. Eat the activation click.
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATEANDEAT as isize),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            let mut backend = None;
            if !dc.is_invalid() {
                let mut rect = RECT::default();
                let mut text = [0u16; MAX_TEXT];
                let n = GetWindowTextW(hwnd, &mut text);
                if n > 0 && GetClientRect(hwnd, &mut rect).is_ok() {
                    backend = RENDERER
                        .try_with(|r| {
                            r.try_borrow_mut()
                                .ok()
                                .and_then(|mut r| r.paint(hwnd, rect, &text[..n as usize]))
                        })
                        .ok()
                        .flatten();
                    if backend.is_none() {
                        let filled = FillRect(dc, &rect, GetSysColorBrush(COLOR_WINDOW)) != 0;
                        rect.left += 8;
                        rect.top += 6;
                        rect.right -= 8;
                        rect.bottom -= 6;
                        let drawn = DrawTextW(
                            dc,
                            &mut text[..n as usize],
                            &mut rect,
                            DT_NOPREFIX | DT_WORDBREAK,
                        );
                        if filled && drawn > 0 {
                            backend = Some(Backend::Gdi);
                        }
                    }
                }
            }
            let ended = EndPaint(hwnd, &ps).as_bool();
            SetWindowLongPtrW(
                hwnd,
                GWLP_USERDATA,
                if ended {
                    backend.map_or(0, |b| b as isize)
                } else {
                    0
                },
            );
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Single instance per disposable child process; thread-affine HWND ownership.
pub struct Popup {
    hwnd: HWND,
    module: HINSTANCE,
    model: Option<Model>,
    last_request: u64,
    _thread: PhantomData<Rc<()>>,
}

impl Popup {
    pub fn new() -> Result<Self> {
        unsafe {
            let module = HINSTANCE(GetModuleHandleW(None)?.0);
            let class = WNDCLASSW {
                hInstance: module,
                lpfnWndProc: Some(window_proc),
                lpszClassName: CLASS,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                return Err(Error::from_thread());
            }
            match CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                CLASS,
                w!(""),
                WS_POPUP,
                24,
                24,
                640,
                120,
                None,
                None,
                Some(module),
                None,
            ) {
                Ok(hwnd) => {
                    RENDERER.with(|r| r.borrow_mut().reset(RenderPolicy::Automatic));
                    Ok(Self {
                        hwnd,
                        module,
                        model: None,
                        last_request: 0,
                        _thread: PhantomData,
                    })
                }
                Err(e) => {
                    let _ = UnregisterClassW(CLASS, Some(module));
                    Err(e)
                }
            }
        }
    }

    pub fn hide(&mut self) {
        self.model = None;
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
            let _ = SetWindowTextW(self.hwnd, w!(""));
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
        }
    }

    /// Test-only policy reset. Releases any prior render target.
    pub fn fixture_policy(&mut self, policy: RenderPolicy) {
        self.hide();
        RENDERER.with(|r| r.borrow_mut().reset(policy));
    }

    pub fn backend(&self) -> Option<Backend> {
        match unsafe { GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) } {
            1 => Some(Backend::Hardware),
            2 => Some(Backend::Software),
            3 => Some(Backend::Gdi),
            _ => None,
        }
    }

    pub fn present(&mut self, current: Stamp, model: Model) -> Result<()> {
        // Unique monotonically increasing request IDs within this one fixture connection.
        if model.stamp != current || current.request_id <= self.last_request {
            self.hide();
            return Err(fail());
        }
        self.hide();
        let before = unsafe { GetForegroundWindow() };
        let size = match model.orientation {
            Orientation::Horizontal => (640, 120),
            Orientation::Vertical => (420, 40 + 24 * model.count as i32),
        };
        let text: Vec<u16> = model.text.encode_utf16().chain(Some(0)).collect();
        unsafe {
            if SetWindowTextW(self.hwnd, PCWSTR(text.as_ptr())).is_err() {
                self.hide();
                return Err(fail());
            }
            if SetWindowPos(
                self.hwnd,
                None,
                24,
                24,
                size.0,
                size.1,
                SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW,
            )
            .is_err()
            {
                self.hide();
                return Err(fail());
            }
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            if !InvalidateRect(Some(self.hwnd), None, true).as_bool()
                || !UpdateWindow(self.hwnd).as_bool()
                || self.backend().is_none()
                || !IsWindowVisible(self.hwnd).as_bool()
                || GetForegroundWindow() == self.hwnd
            {
                self.hide();
                return Err(fail());
            }
            let after = GetForegroundWindow();
            if before != after {
                self.hide();
                return Err(fail());
            }
            let mut actual = [0u16; MAX_TEXT];
            let n = GetWindowTextW(self.hwnd, &mut actual);
            if n < 0 || actual[..n as usize] != text[..text.len() - 1] {
                self.hide();
                return Err(fail());
            }
            if SendMessageW(self.hwnd, WM_MOUSEACTIVATE, None, None).0
                != MA_NOACTIVATEANDEAT as isize
            {
                self.hide();
                return Err(fail());
            }
        }
        self.last_request = current.request_id;
        self.model = Some(model);
        Ok(())
    }

    pub fn select(&mut self, current: Stamp, local_index: u32) -> Option<Intent> {
        let intent = self
            .model
            .as_ref()
            .and_then(|m| m.selection(current, local_index));
        // Selection intent is single-use; UI never commits text itself.
        self.hide();
        intent
    }

    pub fn visible(&self) -> bool {
        unsafe { IsWindowVisible(self.hwnd).as_bool() }
    }
}
impl Drop for Popup {
    fn drop(&mut self) {
        RENDERER.with(|r| r.borrow_mut().reset(RenderPolicy::Automatic));
        unsafe {
            let _ = DestroyWindow(self.hwnd);
            let _ = UnregisterClassW(CLASS, Some(self.module));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn stamp() -> Stamp {
        Stamp {
            revision: 2,
            generation: 7,
            request_id: 9,
            offset: 32,
        }
    }
    #[test]
    fn model_rejects_malformed_and_stale_selection() {
        let s = stamp();
        let entries = vec!["命".to_owned(), "名".to_owned()];
        let model = Model::new(s, 34, &entries, Orientation::Vertical).unwrap();
        assert_eq!(model.total(), 34);
        assert_eq!(model.selection(s, 1).unwrap().absolute_index, 33);
        assert!(model.selection(Stamp { revision: 3, ..s }, 0).is_none());
        assert!(model
            .selection(
                Stamp {
                    request_id: 10,
                    ..s
                },
                0
            )
            .is_none());
        assert!(model.selection(s, 2).is_none());
        assert!(Model::new(s, 33, &entries, Orientation::Horizontal).is_err());
        assert!(Model::new(s, 34, &["a\n".into()], Orientation::Horizontal).is_err());
        assert!(Model::new(s, 34, &[], Orientation::Horizontal).is_err());
    }
}
