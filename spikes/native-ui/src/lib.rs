//! Native candidate display feasibility, not a production renderer.
#![cfg(windows)]
use std::{
    cell::{Cell, RefCell},
    marker::PhantomData,
    rc::Rc,
};
pub mod appearance;
mod geometry;
pub mod navigation;
mod renderer;
pub mod system_theme;
use appearance::{Appearance, Palette, Rgb};
use geometry::{candidate_cell, expanded_cell, hit_test_candidate, place, scale_dip};
use renderer::Renderer;
thread_local! {
    static RENDERER: RefCell<Renderer> = RefCell::new(Renderer::default());
    static ACTIVE_MODEL: RefCell<Option<Model>> = const { RefCell::new(None) };
    static APPEARANCE_DIRTY: Cell<bool> = const { Cell::new(false) };
    static CLICKED_INDEX: Cell<Option<u32>> = const { Cell::new(None) };
    static CLICK_ARMED: Cell<Option<u32>> = const { Cell::new(None) };
    static SELECTED_INDEX: Cell<Option<u32>> = const { Cell::new(None) };
}
use windows::Win32::{
    Foundation::{COLORREF, E_FAIL, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::{
        BeginPaint, DrawTextW, EndPaint, FillRect, GetMonitorInfoW, GetSysColor, GetSysColorBrush,
        InvalidateRect, MonitorFromRect, MonitorFromWindow, RestoreDC, SaveDC, SetBkMode,
        SetTextColor, UpdateWindow, COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT, COLOR_WINDOW,
        COLOR_WINDOWTEXT, DT_CENTER, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, MONITORINFO,
        MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, TRANSPARENT,
    },
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        HiDpi::{
            AreDpiAwarenessContextsEqual, GetDpiForWindow, GetWindowDpiAwarenessContext,
            SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT,
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        },
        Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture},
        WindowsAndMessaging::*,
    },
};
use windows_core::{w, Error, Result, PCWSTR};

const MAX_TEXT: usize = 16 * 1024;
const MESSAGE_BUDGET: usize = 64;
const DISCARD_BUDGET: usize = 256;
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

#[derive(Clone)]
pub struct Model {
    stamp: Stamp,
    total: u32,
    count: u32,
    orientation: Orientation,
    view: Option<navigation::View>,
    header: String,
    footer: String,
    appearance: Appearance,
    items: Vec<String>,
    text: String,
}
fn fail() -> Error {
    Error::from_hresult(E_FAIL)
}
struct DpiContextGuard(DPI_AWARENESS_CONTEXT);
impl DpiContextGuard {
    unsafe fn enter() -> Result<Self> {
        let previous = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        if previous.is_invalid() {
            return Err(Error::from_thread());
        }
        Ok(Self(previous))
    }
}
impl Drop for DpiContextGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = SetThreadDpiAwarenessContext(self.0);
        }
    }
}
fn monitor_work_area(rect: RECT) -> Result<RECT> {
    unsafe {
        let monitor = MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST);
        if monitor.is_invalid() {
            return Err(fail());
        }
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return Err(Error::from_thread());
        }
        Ok(info.rcWork)
    }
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
        Self::build(stamp, total, surfaces, orientation, None, 16, "")
    }

    /// The caller independently verifies every row in the window and maps
    /// the unique popup request ID to the full presentation token.
    pub fn from_view(
        stamp: Stamp,
        total: u32,
        surfaces: &[String],
        view: navigation::View,
    ) -> Result<Self> {
        Self::from_view_with_hints(stamp, total, surfaces, view, 9, "")
    }

    pub fn from_view_with_hints(
        stamp: Stamp,
        total: u32,
        surfaces: &[String],
        view: navigation::View,
        digits: u8,
        footer: &str,
    ) -> Result<Self> {
        if digits > 9
            || view.token.session == 0
            || view.token.settings_revision == 0
            || view.token.version == 0
            || view.token.revision != stamp.revision
            || view.token.generation != stamp.generation
            || view.offset != stamp.offset
            || view.count as usize != surfaces.len()
            || !(1..=9).contains(&view.rows)
            || !(1..=4).contains(&view.columns)
            || view.selected < view.offset
            || view
                .offset
                .checked_add(view.count)
                .is_none_or(|end| view.selected >= end)
            || (view.expanded
                && view.count.div_ceil(u32::from(view.rows)) != u32::from(view.columns))
            || (!view.expanded && (view.columns != 1 || view.count > u32::from(view.rows)))
        {
            return Err(fail());
        }
        Self::build(
            stamp,
            total,
            surfaces,
            view.orientation,
            Some(view),
            digits,
            footer,
        )
    }

    fn build(
        stamp: Stamp,
        total: u32,
        surfaces: &[String],
        orientation: Orientation,
        view: Option<navigation::View>,
        digits: u8,
        footer: &str,
    ) -> Result<Self> {
        if footer.encode_utf16().count() > 96
            || footer.lines().count() > 2
            || footer.chars().any(|c| c.is_control() && c != '\n')
            || stamp.revision == 0
            || stamp.generation == 0
            || stamp.request_id == 0
            || total > 100_000
            || surfaces.is_empty()
            || surfaces.len() > if view.is_some() { 36 } else { 16 }
            || stamp
                .offset
                .checked_add(surfaces.len() as u32)
                .is_none_or(|n| n > total)
        {
            return Err(fail());
        }
        for s in surfaces {
            if s.is_empty() || s.len() > 256 || s.chars().any(char::is_control) {
                return Err(fail());
            }
        }
        let header = format!(
            "{}–{} / {}",
            stamp.offset + 1,
            stamp.offset + surfaces.len() as u32,
            total
        );
        let items = surfaces
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let number =
                    view.map_or(Some((i + 1) as u8), |v| v.number(stamp.offset + i as u32));
                number
                    .filter(|&n| n <= digits)
                    .map_or_else(|| format!("  {s}"), |n| format!("{n} {s}"))
            })
            .collect::<Vec<_>>();
        let mut text = format!("{header}\n");
        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                text.push_str(
                    if view.is_some_and(|v| v.expanded) || orientation == Orientation::Vertical {
                        "\n"
                    } else {
                        "    "
                    },
                );
            }
            text.push_str(item);
        }
        if !footer.is_empty() {
            text.push('\n');
            text.push_str(footer);
        }
        if text.encode_utf16().count() >= MAX_TEXT {
            return Err(fail());
        }
        Ok(Self {
            stamp,
            total,
            count: surfaces.len() as u32,
            orientation,
            view,
            header,
            footer: footer.to_owned(),
            appearance: Appearance::default(),
            items,
            text,
        })
    }

    pub fn selection(&self, current: Stamp, local_index: u32) -> Option<Intent> {
        (self.stamp == current && local_index < self.count).then(|| Intent {
            stamp: self.stamp,
            absolute_index: self.stamp.offset + local_index,
        })
    }

    pub fn view(&self) -> Option<navigation::View> {
        self.view
    }

    fn initial_selection(&self) -> Option<u32> {
        self.view.map(|view| view.selected - view.offset)
    }

    // Estimate one em per displayed character including the key label.
    // Keep every string intact, including combining and joined sequences.
    fn column_dip(&self) -> i32 {
        let longest = self
            .items
            .iter()
            .map(|s| s.chars().count())
            .max()
            .unwrap_or(0);
        180.max(longest as i32 * self.appearance.font_dip() + 16)
    }

    fn expansion_columns(&self, work_width: i32, dpi: u32) -> Option<u8> {
        let cell = scale_dip(self.column_dip(), dpi)?;
        Some((work_width / cell).clamp(1, i32::from(navigation::MAX_COLUMNS)) as u8)
    }

    pub fn hint_text(&self) -> &str {
        &self.footer
    }

    /// Apply a resolved immutable appearance before publishing this model.
    /// The host must allocate a fresh presentation/request identity on reload.
    pub fn with_appearance(mut self, appearance: Appearance) -> Self {
        self.appearance = appearance;
        self
    }

    pub fn appearance(&self) -> Appearance {
        self.appearance
    }

    fn header_dip(&self) -> i32 {
        self.appearance.header_dip()
    }

    fn footer_dip(&self) -> i32 {
        if self.footer.is_empty() {
            0
        } else {
            self.header_dip() * 2
        }
    }

    fn candidate_area(&self, mut client: RECT, header: i32) -> Option<RECT> {
        if !self.footer.is_empty() {
            client.bottom = client.bottom.checked_sub(header.checked_mul(2)?)?;
        }
        (client.bottom > client.top).then_some(client)
    }

    fn cell(&self, client: RECT, header: i32, index: u32) -> Option<RECT> {
        let client = self.candidate_area(client, header)?;
        match self.view {
            Some(view) if view.expanded => expanded_cell(client, view, header, index),
            _ => candidate_cell(client, self.orientation, self.count, header, index),
        }
    }

    fn hit_test(&self, client: RECT, point: POINT, header: i32) -> Option<u32> {
        if !self.view.is_some_and(|view| view.expanded) {
            return hit_test_candidate(
                self.candidate_area(client, header)?,
                point,
                self.orientation,
                self.count,
                header,
            );
        }
        (0..self.count).find(|&index| {
            self.cell(client, header, index).is_some_and(|cell| {
                point.x >= cell.left
                    && point.x < cell.right
                    && point.y >= cell.top
                    && point.y < cell.bottom
            })
        })
    }

    pub fn total(&self) -> u32 {
        self.total
    }
}

fn colorref(rgb: Rgb) -> COLORREF {
    COLORREF(u32::from(rgb.0) | (u32::from(rgb.1) << 8) | (u32::from(rgb.2) << 16))
}

/// Resolve the classic Win32 system colors. Full system dark-mode and
/// high-contrast preference monitoring remains a host responsibility.
pub fn system_palette() -> Palette {
    fn rgb(color: u32) -> Rgb {
        Rgb(color as u8, (color >> 8) as u8, (color >> 16) as u8)
    }
    unsafe {
        Palette {
            paper: rgb(GetSysColor(COLOR_WINDOW)),
            ink: rgb(GetSysColor(COLOR_WINDOWTEXT)),
            selection: rgb(GetSysColor(COLOR_HIGHLIGHT)),
            selection_ink: rgb(GetSysColor(COLOR_HIGHLIGHTTEXT)),
        }
    }
}

unsafe fn draw_gdi(
    dc: windows::Win32::Graphics::Gdi::HDC,
    client: RECT,
    model: &Model,
    selected: Option<u32>,
    dpi: u32,
) -> bool {
    use windows::Win32::Graphics::Gdi::{
        CreateFontW, CreateSolidBrush, DeleteObject, SelectObject, CLIP_DEFAULT_PRECIS,
        DEFAULT_CHARSET, DEFAULT_QUALITY, HGDIOBJ, OUT_DEFAULT_PRECIS,
    };
    let Some(header_height) = scale_dip(model.header_dip(), dpi) else {
        return false;
    };
    let Some(font_height) = scale_dip(model.appearance.font_dip(), dpi) else {
        return false;
    };
    if dpi == 0 {
        return false;
    }
    let palette = model.appearance.palette();
    let paper = CreateSolidBrush(colorref(palette.paper));
    let highlight = CreateSolidBrush(colorref(palette.selection));
    let font = CreateFontW(
        -font_height,
        0,
        0,
        0,
        400,
        0,
        0,
        0,
        DEFAULT_CHARSET,
        OUT_DEFAULT_PRECIS,
        CLIP_DEFAULT_PRECIS,
        DEFAULT_QUALITY,
        0,
        w!("Microsoft JhengHei"),
    );
    let saved = SaveDC(dc);
    let usable = !paper.is_invalid() && !highlight.is_invalid() && !font.is_invalid() && saved != 0;
    let mut old_font = HGDIOBJ::default();
    let mut ready = usable;
    if usable {
        old_font = SelectObject(dc, HGDIOBJ(font.0));
        ready = !old_font.is_invalid()
            && old_font.0 as isize != -1
            && FillRect(dc, &client, paper) != 0;
    }
    if !ready {
        if saved != 0 {
            let _ = RestoreDC(dc, saved);
        }
        for handle in [paper.0, highlight.0, font.0] {
            if !handle.is_null() {
                let _ = DeleteObject(HGDIOBJ(handle));
            }
        }
        return false;
    }
    let _ = SetBkMode(dc, TRANSPARENT);
    let _ = SetTextColor(dc, colorref(palette.ink));
    let header: Vec<u16> = model.header.encode_utf16().collect();
    let mut header_rect = RECT {
        left: client.left + 8,
        top: client.top + 4,
        right: client.right - 8,
        bottom: client.top + header_height,
    };
    let mut header_text = header.clone();
    let header_ok = DrawTextW(
        dc,
        &mut header_text,
        &mut header_rect,
        DT_NOPREFIX | DT_SINGLELINE,
    ) > 0;
    let mut ok = header_ok;
    for (index, item) in model.items.iter().enumerate() {
        let Some(cell) = model.cell(client, header_height, index as u32) else {
            ok = false;
            break;
        };
        if selected == Some(index as u32) && FillRect(dc, &cell, highlight) == 0 {
            ok = false;
            break;
        }
        let _ = SetTextColor(
            dc,
            colorref(if selected == Some(index as u32) {
                palette.selection_ink
            } else {
                palette.ink
            }),
        );
        let mut item_rect = RECT {
            left: cell.left + 4,
            top: cell.top + 2,
            right: cell.right - 4,
            bottom: cell.bottom - 2,
        };
        let mut text: Vec<u16> = item.encode_utf16().collect();
        if DrawTextW(
            dc,
            &mut text,
            &mut item_rect,
            DT_NOPREFIX | DT_SINGLELINE | DT_CENTER | DT_VCENTER,
        ) <= 0
        {
            ok = false;
            break;
        }
    }
    if !model.footer.is_empty() {
        let _ = SetTextColor(dc, colorref(palette.ink));
        let start = client.bottom - 2 * header_height;
        for (index, line) in model.footer.lines().enumerate() {
            let top = start + index as i32 * header_height;
            let mut rect = RECT {
                left: client.left + 8,
                top,
                right: client.right - 8,
                bottom: top + header_height,
            };
            let mut text: Vec<u16> = line.encode_utf16().collect();
            if DrawTextW(
                dc,
                &mut text,
                &mut rect,
                DT_NOPREFIX | DT_SINGLELINE | DT_VCENTER,
            ) <= 0
            {
                ok = false;
            }
        }
    }
    let _ = SelectObject(dc, old_font);
    ok &= RestoreDC(dc, saved).as_bool();
    for handle in [paper.0, highlight.0, font.0] {
        ok &= DeleteObject(HGDIOBJ(handle)).as_bool();
    }
    ok
}

// PeekMessage can retrieve WM_QUIT despite the message-range filter.
// Never dispatch it here. Preserve the exit code even if a sent-message
// callback changes the queue between the peek and the remove.
unsafe fn next_popup_message(hwnd: HWND, min: u32, max: u32) -> Option<MSG> {
    let mut message = MSG::default();
    if !PeekMessageW(&mut message, Some(hwnd), min, max, PM_NOREMOVE).as_bool()
        || message.message == WM_QUIT
    {
        return None;
    }
    if !PeekMessageW(&mut message, Some(hwnd), min, max, PM_REMOVE).as_bool() {
        return None;
    }
    if message.message == WM_QUIT {
        PostQuitMessage(message.wParam.0 as i32);
        return None;
    }
    Some(message)
}

unsafe fn discard_old_mouse(hwnd: HWND) -> bool {
    for _ in 0..DISCARD_BUDGET {
        if next_popup_message(hwnd, WM_MOUSEFIRST, WM_MOUSELAST).is_none() {
            let mut message = MSG::default();
            return !PeekMessageW(
                &mut message,
                Some(hwnd),
                WM_MOUSEFIRST,
                WM_MOUSELAST,
                PM_NOREMOVE,
            )
            .as_bool();
        }
    }
    false
}

unsafe fn release_own_capture(hwnd: HWND) {
    if GetCapture() == hwnd {
        let _ = ReleaseCapture();
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        // Do not activate the popup, but allow its mouse messages to be delivered.
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONDOWN => {
            let packed = lparam.0 as u32;
            let point = POINT {
                x: (packed as u16 as i16) as i32,
                y: ((packed >> 16) as u16 as i16) as i32,
            };
            let model = ACTIVE_MODEL.with(|active| active.borrow().clone());
            let mut client = RECT::default();
            let index = if let Some(model) = model {
                if GetClientRect(hwnd, &mut client).is_ok() {
                    let dpi = GetDpiForWindow(hwnd);
                    scale_dip(model.header_dip(), dpi)
                        .and_then(|header| model.hit_test(client, point, header))
                } else {
                    None
                }
            } else {
                None
            };
            let capture = GetCapture();
            let index = if capture.is_invalid() || capture == hwnd {
                index
            } else {
                None
            };
            CLICK_ARMED.with(|armed| armed.set(index));
            CLICKED_INDEX.with(|clicked| clicked.set(None));
            SELECTED_INDEX.with(|selected| selected.set(index));
            if index.is_some() {
                let _ = SetCapture(hwnd);
            } else {
                release_own_capture(hwnd);
            }
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let armed = CLICK_ARMED.with(Cell::take);
            if armed.is_some() {
                release_own_capture(hwnd);
            }
            let packed = lparam.0 as u32;
            let point = POINT {
                x: (packed as u16 as i16) as i32,
                y: ((packed >> 16) as u16 as i16) as i32,
            };
            let model = ACTIVE_MODEL.with(|active| active.borrow().clone());
            let mut client = RECT::default();
            let released = if let Some(model) = model {
                if GetClientRect(hwnd, &mut client).is_ok() {
                    let dpi = GetDpiForWindow(hwnd);
                    scale_dip(model.header_dip(), dpi)
                        .and_then(|header| model.hit_test(client, point, header))
                } else {
                    None
                }
            } else {
                None
            };
            let index = (armed == released).then_some(released).flatten();
            CLICKED_INDEX.with(|clicked| clicked.set(index));
            SELECTED_INDEX.with(|selected| selected.set(index));
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            CLICK_ARMED.with(|armed| armed.set(None));
            SELECTED_INDEX.with(|selected| selected.set(None));
            LRESULT(0)
        }
        WM_CANCELMODE => {
            release_own_capture(hwnd);
            CLICK_ARMED.with(|armed| armed.set(None));
            CLICKED_INDEX.with(|clicked| clicked.set(None));
            SELECTED_INDEX.with(|selected| selected.set(None));
            LRESULT(0)
        }
        WM_THEMECHANGED | WM_SYSCOLORCHANGE | WM_SETTINGCHANGE => {
            // No registry reads or host callbacks from the WndProc.
            APPEARANCE_DIRTY.with(|dirty| dirty.set(true));
            ACTIVE_MODEL.with(|active| *active.borrow_mut() = None);
            CLICK_ARMED.with(|armed| armed.set(None));
            CLICKED_INDEX.with(|clicked| clicked.set(None));
            SELECTED_INDEX.with(|selected| selected.set(None));
            release_own_capture(hwnd);
            let _ = ShowWindow(hwnd, SW_HIDE);
            let _ = RENDERER.try_with(|r| {
                if let Ok(mut renderer) = r.try_borrow_mut() {
                    renderer.invalidate_resources();
                }
            });
            LRESULT(0)
        }
        WM_DPICHANGED => {
            CLICK_ARMED.with(|armed| armed.set(None));
            CLICKED_INDEX.with(|clicked| clicked.set(None));
            SELECTED_INDEX.with(|selected| selected.set(None));
            release_own_capture(hwnd);
            if IsWindowVisible(hwnd).as_bool() && lparam.0 != 0 {
                let suggested = *(lparam.0 as *const RECT);
                let width = suggested.right.saturating_sub(suggested.left);
                let height = suggested.bottom.saturating_sub(suggested.top);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    suggested.left,
                    suggested.top,
                    width,
                    height,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
            }
            let _ = RENDERER.try_with(|r| {
                if let Ok(mut renderer) = r.try_borrow_mut() {
                    renderer.invalidate_resources();
                }
            });
            let _ = InvalidateRect(Some(hwnd), None, true);
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            let mut backend = None;
            if !dc.is_invalid() {
                let mut rect = RECT::default();
                if GetClientRect(hwnd, &mut rect).is_ok() {
                    let model = ACTIVE_MODEL.with(|active| active.borrow().clone());
                    if let Some(model) = model {
                        let selected = SELECTED_INDEX
                            .with(Cell::get)
                            .or_else(|| model.initial_selection());
                        backend = RENDERER
                            .try_with(|r| {
                                r.try_borrow_mut().ok().and_then(|mut renderer| {
                                    renderer.paint(hwnd, rect, &model, selected)
                                })
                            })
                            .ok()
                            .flatten();
                        if backend.is_none() {
                            let dpi = GetDpiForWindow(hwnd);
                            if draw_gdi(dc, rect, &model, selected, dpi) {
                                backend = Some(Backend::Gdi);
                            }
                        }
                    } else if FillRect(dc, &rect, GetSysColorBrush(COLOR_WINDOW)) != 0 {
                        backend = Some(Backend::Gdi);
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
        Self::create(None)
    }

    /// Use the actual application window as owner, never the foreground
    /// window of another application. The caller retains that HWND on
    /// this apartment until the popup is destroyed.
    pub fn new_owned(owner: HWND) -> Result<Self> {
        if owner.is_invalid() || !unsafe { IsWindow(Some(owner)) }.as_bool() {
            return Err(fail());
        }
        Self::create(Some(owner))
    }

    fn create(owner: Option<HWND>) -> Result<Self> {
        unsafe {
            let _dpi = DpiContextGuard::enter()?;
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
                owner,
                None,
                Some(module),
                None,
            ) {
                Ok(hwnd) => {
                    RENDERER.with(|r| r.borrow_mut().reset(RenderPolicy::Automatic));
                    APPEARANCE_DIRTY.with(|dirty| dirty.set(false));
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
        ACTIVE_MODEL.with(|active| *active.borrow_mut() = None);
        CLICKED_INDEX.with(|clicked| clicked.set(None));
        unsafe { release_own_capture(self.hwnd) };
        CLICK_ARMED.with(|armed| armed.set(None));
        SELECTED_INDEX.with(|selected| selected.set(None));
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
            let _ = SetWindowTextW(self.hwnd, w!(""));
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
        }
    }

    /// Consume a coalesced appearance change. The caller must invalidate
    /// its Presenter and resolve a fresh system/settings snapshot before
    /// publishing under a new presentation/request ID.
    pub fn take_appearance_change(&mut self) -> bool {
        if !APPEARANCE_DIRTY.with(Cell::get) {
            return false;
        }
        self.hide();
        APPEARANCE_DIRTY.with(|dirty| dirty.set(false));
        true
    }

    /// Disposable fixture only: exercise the real notification handler,
    /// without changing system settings.
    pub fn fixture_theme_changed(&self) {
        unsafe {
            SendMessageW(self.hwnd, WM_THEMECHANGED, None, None);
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

    /// Default fixture anchor: current pointer. Production TSF should pass GetTextExt.
    pub fn present(&mut self, current: Stamp, model: Model) -> Result<()> {
        let _dpi = unsafe { DpiContextGuard::enter()? };
        let mut point = POINT::default();
        unsafe {
            GetCursorPos(&mut point)?;
        }
        let anchor = RECT {
            left: point.x,
            top: point.y,
            right: point.x.saturating_add(1),
            bottom: point.y.saturating_add(1),
        };
        self.present_at_inner(current, model, anchor).map(|_| ())
    }
    /// Anchor is a physical screen-coordinate rectangle supplied by a PMv2-aware TSF view.
    /// Returns the column budget for the next expansion on this monitor.
    pub fn present_at(&mut self, current: Stamp, model: Model, anchor: RECT) -> Result<u8> {
        let _dpi = unsafe { DpiContextGuard::enter()? };
        self.present_at_inner(current, model, anchor)
    }
    fn present_at_inner(&mut self, current: Stamp, model: Model, anchor: RECT) -> Result<u8> {
        if APPEARANCE_DIRTY.with(Cell::get)
            || model.stamp != current
            || current.request_id <= self.last_request
            || anchor.right < anchor.left
            || anchor.bottom <= anchor.top
        {
            self.hide();
            return Err(fail());
        }
        self.hide();
        let before = unsafe { GetForegroundWindow() };
        let work = monitor_work_area(anchor)?;
        unsafe {
            SetWindowPos(
                self.hwnd,
                None,
                anchor.left,
                anchor.top,
                1,
                1,
                SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOREDRAW,
            )?;
        }
        let dpi = unsafe { GetDpiForWindow(self.hwnd) };
        if dpi == 0 {
            self.hide();
            return Err(fail());
        }
        let columns = model
            .expansion_columns(work.right.checked_sub(work.left).ok_or_else(fail)?, dpi)
            .ok_or_else(fail)?;
        let (width_dip, height_dip) = if let Some(view) = model.view.filter(|view| view.expanded) {
            (
                model.column_dip() * i32::from(view.columns),
                model.header_dip() + 16 + model.appearance.row_dip() * i32::from(view.rows),
            )
        } else {
            match model.orientation {
                Orientation::Horizontal => {
                    (640, model.header_dip() + 3 * model.appearance.row_dip())
                }
                Orientation::Vertical => (
                    420,
                    model.header_dip() + 16 + model.appearance.row_dip() * model.count as i32,
                ),
            }
        };
        let width_dip = if model.footer.is_empty() {
            width_dip
        } else {
            width_dip.max(420)
        };
        let width = scale_dip(width_dip, dpi).ok_or_else(fail)?;
        let height = scale_dip(height_dip + model.footer_dip(), dpi).ok_or_else(fail)?;
        let gap = scale_dip(8, dpi).ok_or_else(fail)?;
        let placement = place(anchor, work, width, height, gap).ok_or_else(fail)?;
        if let Some(view) = model.view {
            let (columns, rows) = if view.expanded {
                (i32::from(view.columns), i32::from(view.rows))
            } else if view.orientation == Orientation::Horizontal {
                (view.count as i32, 1)
            } else {
                (1, view.count as i32)
            };
            let min_width = scale_dip(48, dpi)
                .ok_or_else(fail)?
                .checked_mul(columns)
                .ok_or_else(fail)?;
            let min_height = scale_dip(
                model.header_dip() + model.footer_dip() + model.appearance.row_dip() * rows,
                dpi,
            )
            .ok_or_else(fail)?;
            if placement.rect.right - placement.rect.left < min_width
                || placement.rect.bottom - placement.rect.top < min_height
            {
                return Err(fail());
            }
        }
        let text: Vec<u16> = model.text.encode_utf16().chain(Some(0)).collect();
        // A queued click belongs to the previously visible page, not the new model.
        // Discard only our HWND's old mouse input while hidden, with a finite budget.
        if !unsafe { discard_old_mouse(self.hwnd) } {
            self.hide();
            return Err(fail());
        }
        ACTIVE_MODEL.with(|active| *active.borrow_mut() = Some(model.clone()));
        CLICKED_INDEX.with(|clicked| clicked.set(None));
        SELECTED_INDEX.with(|selected| selected.set(None));
        unsafe {
            if SetWindowTextW(self.hwnd, PCWSTR(text.as_ptr())).is_err() {
                self.hide();
                return Err(fail());
            }
            if SetWindowPos(
                self.hwnd,
                None,
                placement.rect.left,
                placement.rect.top,
                placement.rect.right - placement.rect.left,
                placement.rect.bottom - placement.rect.top,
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
            if before != GetForegroundWindow() {
                self.hide();
                return Err(fail());
            }
            let mut actual = RECT::default();
            if GetWindowRect(self.hwnd, &mut actual).is_err() {
                self.hide();
                return Err(fail());
            }
            if actual.left != placement.rect.left
                || actual.top != placement.rect.top
                || actual.right != placement.rect.right
                || actual.bottom != placement.rect.bottom
                || actual.left < work.left
                || actual.top < work.top
                || actual.right > work.right
                || actual.bottom > work.bottom
            {
                self.hide();
                return Err(fail());
            }
            let mut actual_text = [0u16; MAX_TEXT];
            let n = GetWindowTextW(self.hwnd, &mut actual_text);
            if n < 0 || actual_text[..n as usize] != text[..text.len() - 1] {
                self.hide();
                return Err(fail());
            }
            if SendMessageW(self.hwnd, WM_MOUSEACTIVATE, None, None).0 != MA_NOACTIVATE as isize {
                self.hide();
                return Err(fail());
            }
        }
        if APPEARANCE_DIRTY.with(Cell::get) {
            self.hide();
            return Err(fail());
        }
        self.last_request = current.request_id;
        self.model = Some(model);
        Ok(columns)
    }
    pub fn window_rect(&self) -> Result<RECT> {
        let _dpi = unsafe { DpiContextGuard::enter()? };
        let mut rect = RECT::default();
        unsafe {
            GetWindowRect(self.hwnd, &mut rect)?;
        }
        Ok(rect)
    }
    pub fn work_area(&self) -> Result<RECT> {
        let _dpi = unsafe { DpiContextGuard::enter()? };
        let monitor = unsafe { MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST) };
        if monitor.is_invalid() {
            return Err(fail());
        }
        unsafe {
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                return Err(Error::from_thread());
            }
            Ok(info.rcWork)
        }
    }
    pub fn dpi(&self) -> u32 {
        unsafe { GetDpiForWindow(self.hwnd) }
    }
    pub fn per_monitor_v2(&self) -> bool {
        unsafe {
            AreDpiAwarenessContextsEqual(
                GetWindowDpiAwarenessContext(self.hwnd),
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            )
            .as_bool()
        }
    }

    /// Consume the single mouse selection produced by WM_LBUTTONUP.
    /// The caller must pump the owning thread's Windows message queue.
    pub fn take_mouse_intent(&mut self, current: Stamp) -> Option<Intent> {
        let index = CLICKED_INDEX.with(Cell::take)?;
        self.select(current, index)
    }

    /// Dispatch only this popup's queued messages. Other windows' messages remain
    /// in the host queue. Call on the HWND-owning thread and consume the one-shot intent.
    pub fn pump_messages(&mut self, current: Stamp) -> Option<Intent> {
        unsafe {
            for _ in 0..MESSAGE_BUDGET {
                let Some(message) = next_popup_message(self.hwnd, 0, 0) else {
                    break;
                };
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
                if let Some(intent) = self.take_mouse_intent(current) {
                    return Some(intent);
                }
            }
        }
        None
    }

    /// Fixture only: enqueue a click without dispatch, to model a page transition.
    pub fn fixture_queue_click_candidate(&self, current: Stamp, local_index: u32) -> Option<()> {
        let model = self.model.as_ref()?;
        model.selection(current, local_index)?;
        let mut client = RECT::default();
        unsafe {
            GetClientRect(self.hwnd, &mut client).ok()?;
        }
        let header = scale_dip(model.header_dip(), unsafe { GetDpiForWindow(self.hwnd) })?;
        let cell = model.cell(client, header, local_index)?;
        let x = cell.left + (cell.right - cell.left) / 2;
        let y = cell.top + (cell.bottom - cell.top) / 2;
        let packed = LPARAM(((x as u16 as u32) | ((y as u16 as u32) << 16)) as isize);
        unsafe {
            PostMessageW(Some(self.hwnd), WM_LBUTTONDOWN, WPARAM(1), packed).ok()?;
            PostMessageW(Some(self.hwnd), WM_LBUTTONUP, WPARAM(0), packed).ok()?;
        }
        Some(())
    }

    /// Fixture only: prove the popup pump leaves the owning thread's quit message
    /// and exit code available to the outer message loop.
    pub fn fixture_quit_preserved(&mut self, current: Stamp) -> bool {
        unsafe { PostQuitMessage(73) };
        let no_intent = self.pump_messages(current).is_none();
        let mut message = MSG::default();
        let found =
            unsafe { PeekMessageW(&mut message, None, WM_QUIT, WM_QUIT, PM_REMOVE) }.as_bool();
        no_intent && found && message.message == WM_QUIT && message.wParam.0 == 73
    }

    /// Post down/up messages to the HWND queue and dispatch them through the real WndProc.
    /// This fixture validates queue delivery, not physical mouse input.
    pub fn fixture_post_click_points(
        &mut self,
        current: Stamp,
        down: POINT,
        up: POINT,
    ) -> Option<Intent> {
        let before = unsafe { GetForegroundWindow() };
        if unsafe { SendMessageW(self.hwnd, WM_MOUSEACTIVATE, None, None).0 }
            != MA_NOACTIVATE as isize
        {
            return None;
        }
        let pack = |point: POINT| {
            let value = (point.x as u16 as u32) | ((point.y as u16 as u32) << 16);
            LPARAM(value as isize)
        };
        unsafe {
            PostMessageW(Some(self.hwnd), WM_LBUTTONDOWN, WPARAM(1), pack(down)).ok()?;
            PostMessageW(Some(self.hwnd), WM_LBUTTONUP, WPARAM(0), pack(up)).ok()?;
        }
        let intent = self.pump_messages(current);
        if unsafe { GetForegroundWindow() } != before {
            self.hide();
            return None;
        }
        intent
    }

    pub fn fixture_post_click_at(&mut self, current: Stamp, point: POINT) -> Option<Intent> {
        self.fixture_post_click_points(current, point, point)
    }

    /// Disposable fixture: post a click inside the rendered hint footer.
    pub fn fixture_post_click_footer(&mut self, current: Stamp) -> Option<Intent> {
        let model = self.model.as_ref()?;
        if model.hint_text().is_empty() {
            return None;
        }
        let mut client = RECT::default();
        unsafe {
            GetClientRect(self.hwnd, &mut client).ok()?;
        }
        self.fixture_post_click_at(
            current,
            POINT {
                x: client.left + (client.right - client.left) / 2,
                y: client.bottom - 2,
            },
        )
    }

    pub fn fixture_post_click_candidate(
        &mut self,
        current: Stamp,
        local_index: u32,
    ) -> Option<Intent> {
        let model = self.model.as_ref()?;
        model.selection(current, local_index)?;
        let mut client = RECT::default();
        unsafe {
            GetClientRect(self.hwnd, &mut client).ok()?;
        }
        let header = scale_dip(model.header_dip(), unsafe { GetDpiForWindow(self.hwnd) })?;
        let cell = model.cell(client, header, local_index)?;
        self.fixture_post_click_at(
            current,
            POINT {
                x: cell.left + (cell.right - cell.left) / 2,
                y: cell.top + (cell.bottom - cell.top) / 2,
            },
        )
    }

    pub fn fixture_post_drag_candidates(
        &mut self,
        current: Stamp,
        down_index: u32,
        up_index: u32,
    ) -> Option<Intent> {
        let model = self.model.as_ref()?;
        model.selection(current, down_index)?;
        model.selection(current, up_index)?;
        let mut client = RECT::default();
        unsafe {
            GetClientRect(self.hwnd, &mut client).ok()?;
        }
        let header = scale_dip(model.header_dip(), unsafe { GetDpiForWindow(self.hwnd) })?;
        let down = model.cell(client, header, down_index)?;
        let up = model.cell(client, header, up_index)?;
        self.fixture_post_click_points(
            current,
            POINT {
                x: down.left + (down.right - down.left) / 2,
                y: down.top + (down.bottom - down.top) / 2,
            },
            POINT {
                x: up.left + (up.right - up.left) / 2,
                y: up.top + (up.bottom - up.top) / 2,
            },
        )
    }

    /// Fixture-only synchronous click. It exercises WM_MOUSEACTIVATE and the real
    /// WndProc hit-test without pretending to validate an external app's message pump.
    pub fn fixture_click_at(&mut self, current: Stamp, point: POINT) -> Option<Intent> {
        let before = unsafe { GetForegroundWindow() };
        if unsafe { SendMessageW(self.hwnd, WM_MOUSEACTIVATE, None, None).0 }
            != MA_NOACTIVATE as isize
        {
            return None;
        }
        let packed = (point.x as u16 as u32) | ((point.y as u16 as u32) << 16);
        unsafe {
            SendMessageW(
                self.hwnd,
                WM_LBUTTONDOWN,
                Some(WPARAM(1)),
                Some(LPARAM(packed as isize)),
            );
            SendMessageW(
                self.hwnd,
                WM_LBUTTONUP,
                Some(WPARAM(0)),
                Some(LPARAM(packed as isize)),
            );
        }
        if unsafe { GetForegroundWindow() } != before {
            self.hide();
            return None;
        }
        self.take_mouse_intent(current)
    }

    pub fn fixture_click_candidate(&mut self, current: Stamp, local_index: u32) -> Option<Intent> {
        let model = self.model.as_ref()?;
        model.selection(current, local_index)?;
        let mut client = RECT::default();
        unsafe {
            GetClientRect(self.hwnd, &mut client).ok()?;
        }
        let dpi = unsafe { GetDpiForWindow(self.hwnd) };
        let header = scale_dip(model.header_dip(), dpi)?;
        let cell = model.cell(client, header, local_index)?;
        self.fixture_click_at(
            current,
            POINT {
                x: cell.left + (cell.right - cell.left) / 2,
                y: cell.top + (cell.bottom - cell.top) / 2,
            },
        )
    }

    pub fn select(&mut self, current: Stamp, local_index: u32) -> Option<Intent> {
        if APPEARANCE_DIRTY.with(Cell::get) {
            self.hide();
            return None;
        }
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
        self.hide();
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

        use navigation::{Action, Key, Navigation, Presentation};
        let token = Presentation {
            session: 1,
            revision: 2,
            generation: 7,
            settings_revision: 1,
            version: 1,
        };
        let mut nav = Navigation::new(token, 32, Orientation::Horizontal, 16, 3).unwrap();
        let first = nav.view();
        assert_eq!(first.count, 9);
        assert_eq!(nav.key(token, Key::Confirm), Action::Ignored);
        assert!(nav.publish(first));
        assert!(!nav.publish(first));
        assert_eq!(nav.key(token, Key::Up), Action::Ignored);
        assert!(matches!(nav.key(token, Key::Right), Action::Changed(_)));
        let current = nav.view();
        assert_eq!(current.selected, 1);
        assert_eq!(nav.key(token, Key::Confirm), Action::Ignored);
        assert!(matches!(
            nav.key(current.token, Key::PageDown),
            Action::Load(_)
        ));
        let page = nav.view();
        assert_eq!((page.offset, page.selected), (9, 10));
        assert!(!nav.publish(first));
        assert!(nav.publish(page));
        assert!(matches!(nav.key(page.token, Key::Down), Action::Load(_)));
        let expanded = nav.view();
        assert_eq!(
            (expanded.offset, expanded.count, expanded.columns),
            (9, 23, 3)
        );
        assert_eq!(expanded.selected, 10);
        assert!(nav.publish(expanded));
        assert_eq!(expanded.number(10), Some(2));
        assert_eq!(expanded.number(19), None);
        assert!(matches!(
            nav.key(expanded.token, Key::Right),
            Action::Changed(_)
        ));
        let second = nav.view();
        assert_eq!(second.selected, 19);
        assert_eq!(second.number(10), None);
        assert_eq!(second.number(19), Some(2));
        // A mouse press cannot survive a presentation change.
        assert!(nav.mouse_down(second.token, 19));
        assert!(matches!(
            nav.key(second.token, Key::Down),
            Action::Changed(_)
        ));
        let third = nav.view();
        assert_eq!(nav.mouse_up(second.token, 19), Action::Ignored);
        assert!(matches!(nav.key(third.token, Key::PageUp), Action::Load(_)));
        let prefix = nav.view();
        assert_eq!((prefix.offset, prefix.count), (0, 9));
        assert!(nav.publish(prefix));
        assert!(matches!(
            nav.key(prefix.token, Key::PageDown),
            Action::Load(_)
        ));
        let page = nav.view();
        assert_eq!((page.offset, page.count), (9, 23));
        assert!(nav.publish(page));
        assert!(matches!(
            nav.key(page.token, Key::Right),
            Action::Changed(_)
        ));
        let page = nav.view();
        assert!(matches!(
            nav.key(page.token, Key::Right),
            Action::Changed(_)
        ));
        let tail = nav.view();
        assert_eq!(tail.selected, 31);
        assert_eq!(nav.hints().digits, 5);
        assert_eq!(nav.key(tail.token, Key::Digit(6)), Action::Ignored);
        assert!(matches!(nav.key(tail.token, Key::Escape), Action::Load(_)));
        let collapsed = nav.view();
        assert_eq!(
            (collapsed.offset, collapsed.count, collapsed.selected),
            (27, 5, 31)
        );
        assert!(nav.publish(collapsed));
        assert!(nav.mouse_down(collapsed.token, 31));
        assert_eq!(nav.mouse_up(collapsed.token, 30), Action::Ignored);
        assert!(nav.mouse_down(collapsed.token, 31));
        assert!(matches!(
            nav.mouse_up(collapsed.token, 31),
            Action::Selected(_)
        ));
        assert_eq!(nav.key(collapsed.token, Key::Confirm), Action::Ignored);
        assert!(!nav.publish(collapsed));

        let token = Presentation {
            session: 2,
            ..token
        };
        let mut vertical = Navigation::new(token, 20, Orientation::Vertical, 7, 4).unwrap();
        assert!(vertical.publish(vertical.view()));
        assert_eq!(model.expansion_columns(800, 96), Some(4));
        let long =
            Model::new(s, 33, &["較長的候選文字測試".into()], Orientation::Vertical).unwrap();
        assert_eq!(long.expansion_columns(800, 96), Some(3));
        let columns = model.expansion_columns(800, 192).unwrap();
        assert_eq!(columns, 2);
        assert!(vertical.confirm_layout(vertical.view(), columns));
        assert!(!vertical.confirm_layout(first, 4));
        assert_eq!(vertical.key(token, Key::Left), Action::Ignored);
        assert!(matches!(vertical.key(token, Key::Down), Action::Changed(_)));
        let current = vertical.view();
        assert_eq!(current.selected, 1);
        assert!(matches!(
            vertical.key(current.token, Key::Right),
            Action::Load(_)
        ));
        let expanded = vertical.view();
        assert!(vertical.publish(expanded));
        assert_eq!((expanded.columns, expanded.count), (2, 14));
        assert!(vertical.confirm_layout(expanded, 1));
        assert_eq!(vertical.view(), expanded);
        assert!(matches!(
            vertical.key(expanded.token, Key::Right),
            Action::Changed(_)
        ));
        let active = vertical.view();
        assert_eq!(active.selected, 8);
        let surfaces: Vec<String> = (0..active.count).map(|i| format!("候選{i}")).collect();
        let stamp = Stamp {
            revision: active.token.revision,
            generation: active.token.generation,
            request_id: 20,
            offset: active.offset,
        };
        let model = Model::from_view(stamp, 20, &surfaces, active).unwrap();
        assert_eq!(model.view(), Some(active));
        assert_eq!(model.initial_selection(), Some(8));
        assert_eq!(model.items[0], "  候選0");
        assert_eq!(model.items[8], "2 候選8");
        let client = RECT {
            left: 0,
            top: 0,
            right: 400,
            bottom: 234,
        };
        let cell = model.cell(client, 24, 8).unwrap();
        assert_eq!(cell.left, 200);
        assert_eq!(cell.top, 54);
        assert_eq!(model.hit_test(client, POINT { x: 201, y: 55 }, 24), Some(8));
        assert!(Model::from_view(Stamp { offset: 1, ..stamp }, 20, &surfaces, active).is_err());
        let hinted =
            Model::from_view_with_hints(stamp, 20, &surfaces, active, 0, "←→ 移動\nEsc 收合")
                .unwrap();
        assert_eq!(hinted.items[8], "  候選8");
        assert_eq!(hinted.hint_text(), "←→ 移動\nEsc 收合");
        assert_eq!(hinted.hit_test(client, POINT { x: 201, y: 220 }, 24), None);
        assert!(hinted.cell(client, 24, 8).unwrap().bottom <= client.bottom - 48);
        assert!(Model::from_view_with_hints(stamp, 20, &surfaces, active, 10, "").is_err());
        let dark = Palette::DARK.with_accent(Rgb::parse_hex("#F0F0F0").unwrap());
        assert_eq!(dark.selection_ink, Rgb(0, 0, 0));
        assert_eq!(
            Palette::LIGHT.with_accent(Rgb(0, 0, 0)).selection_ink,
            Rgb(255, 255, 255)
        );
        assert!(Rgb::parse_hex("#12345G").is_none());
        assert!(Appearance::new(37, false, dark).is_none());
        let compact = Appearance::new(24, true, dark).unwrap();
        let styled = hinted.with_appearance(compact);
        assert_eq!(styled.appearance(), compact);
        assert_eq!(styled.header_dip(), 30);
        assert_eq!(styled.footer_dip(), 60);
        assert_eq!(styled.hit_test(client, POINT { x: 201, y: 220 }, 30), None);
        let tail = navigation::View { count: 9, ..active };
        let tail_model = Model::from_view(stamp, 9, &surfaces[..9], tail).unwrap();
        assert_eq!(
            tail_model.hit_test(client, POINT { x: 201, y: 100 }, 24),
            None
        );
        assert!(matches!(
            vertical.key(active.token, Key::Digit(2)),
            Action::Selected(selection) if selection.absolute_index == 8
        ));
    }
}
