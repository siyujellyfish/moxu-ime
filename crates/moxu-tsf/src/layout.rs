//! Read the active TSF caret's screen-space extent for candidate-window anchoring.
use windows::Win32::{
    Foundation::RECT,
    UI::TextServices::{ITfContext, TS_E_NOLAYOUT},
};
use windows_core::{BOOL, Result};

/// Accept a visible, unclipped caret rectangle. A collapsed caret may have zero width,
/// but must have positive height; TSF uses a zero rectangle for minimized/invisible text.
pub fn validate_screen_rect(rect: RECT, clipped: bool) -> Option<RECT> {
    (!clipped && rect.right >= rect.left && rect.bottom > rect.top).then_some(rect)
}

/// Query the active view's caret extent under a read-only TSF edit cookie.
///
/// Returns None when layout is unavailable, clipped, or the view reports an empty rectangle.
/// The returned RECT uses the screen-coordinate space supplied by the active TSF view.
///
/// # Safety
/// The caller must hold a valid read-only edit cookie for this context on its owning
/// TSF apartment. The caller remains responsible for focus, input-scope/privacy checks,
/// and ensuring screen coordinates are normalized for the candidate HWND's DPI context.
pub unsafe fn caret_screen_rect(context: &ITfContext, cookie: u32) -> Result<Option<RECT>> {
    let view = unsafe { context.GetActiveView()? };
    let range = unsafe { crate::composition::caret_range(context, cookie)? };
    let mut rect = RECT::default();
    let mut clipped = BOOL(0);
    match unsafe { view.GetTextExt(cookie, &range, &mut rect, &mut clipped) } {
        Ok(()) => Ok(validate_screen_rect(rect, clipped.as_bool())),
        Err(error) if error.code() == TS_E_NOLAYOUT => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn accepts_zero_width_caret_and_rejects_hidden_or_clipped_rects() {
        assert_eq!(
            validate_screen_rect(rect(640, 480, 640, 504), false),
            Some(rect(640, 480, 640, 504))
        );
        assert_eq!(
            validate_screen_rect(rect(-120, 40, -120, 64), false),
            Some(rect(-120, 40, -120, 64))
        );
        assert_eq!(validate_screen_rect(RECT::default(), false), None);
        assert_eq!(validate_screen_rect(rect(1, 10, 1, 10), false), None);
        assert_eq!(validate_screen_rect(rect(2, 10, 1, 20), false), None);
        assert_eq!(validate_screen_rect(rect(1, 10, 2, 20), true), None);
    }
}
