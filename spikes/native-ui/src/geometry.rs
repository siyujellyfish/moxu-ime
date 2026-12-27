//! Pure, deterministic candidate-window scaling and work-area placement.
use windows::Win32::Foundation::RECT;
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub rect: RECT,
    pub above_anchor: bool,
}
pub fn scale_dip(value: i32, dpi: u32) -> Option<i32> {
    if value < 0 || dpi == 0 {
        return None;
    }
    let scaled = (value as i64).checked_mul(dpi as i64)?.checked_add(48)? / 96;
    i32::try_from(scaled).ok()
}
pub fn place(anchor: RECT, work: RECT, width: i32, height: i32, gap: i32) -> Option<Placement> {
    if anchor.right < anchor.left
        || anchor.bottom <= anchor.top
        || width <= 0
        || height <= 0
        || gap < 0
    {
        return None;
    }
    let ww = work.right.checked_sub(work.left)?;
    let wh = work.bottom.checked_sub(work.top)?;
    if ww <= 0 || wh <= 0 {
        return None;
    }
    let width = width.min(ww);
    let height = height.min(wh);
    let left_max = work.right.checked_sub(width)?;
    let top_max = work.bottom.checked_sub(height)?;
    let x = anchor.left.clamp(work.left, left_max) as i64;
    let below = anchor.bottom as i64 + gap as i64;
    let above = anchor.top as i64 - gap as i64 - height as i64;
    let bottom = work.bottom as i64;
    let top = work.top as i64;
    let (y, above_anchor) = if below + height as i64 <= bottom {
        (below, false)
    } else if above >= top {
        (above, true)
    } else {
        let bs = (bottom - below).max(0);
        let aspace = (anchor.top as i64 - gap as i64 - top).max(0);
        if bs >= aspace {
            (below.clamp(top, top_max as i64), false)
        } else {
            (above.clamp(top, top_max as i64), true)
        }
    };
    let left = i32::try_from(x).ok()?;
    let top = i32::try_from(y).ok()?;
    Some(Placement {
        rect: RECT {
            left,
            top,
            right: left.checked_add(width)?,
            bottom: top.checked_add(height)?,
        },
        above_anchor,
    })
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
    fn scales_logical_sizes_at_common_dpis() {
        assert_eq!(scale_dip(640, 96), Some(640));
        assert_eq!(scale_dip(640, 120), Some(800));
        assert_eq!(scale_dip(640, 144), Some(960));
        assert_eq!(scale_dip(640, 192), Some(1280));
        assert_eq!(scale_dip(1, 120), Some(1));
        assert_eq!(scale_dip(1, 144), Some(2));
        assert_eq!(scale_dip(-1, 144), None);
        assert_eq!(scale_dip(10, 0), None);
    }
    #[test]
    fn prefers_below_then_flips_above() {
        let work = rect(0, 0, 1920, 1080);
        let below = place(rect(100, 100, 120, 120), work, 640, 120, 8).unwrap();
        assert_eq!(below.rect, rect(100, 128, 740, 248));
        assert!(!below.above_anchor);
        let above = place(rect(100, 1000, 120, 1020), work, 640, 120, 8).unwrap();
        assert_eq!(above.rect, rect(100, 872, 740, 992));
        assert!(above.above_anchor);
    }
    #[test]
    fn clamps_to_negative_coordinate_monitor_work_area() {
        let work = rect(-1920, -40, 0, 1040);
        let p = place(rect(-2, 1020, 0, 1040), work, 640, 120, 8).unwrap();
        assert_eq!(p.rect, rect(-640, 892, 0, 1012));
        assert!(p.above_anchor);
        assert!(p.rect.left >= work.left && p.rect.right <= work.right);
        assert!(p.rect.top >= work.top && p.rect.bottom <= work.bottom);
    }
    #[test]
    fn clips_oversized_windows_and_rejects_invalid_geometry() {
        let work = rect(-100, 0, 300, 200);
        let p = place(rect(500, 100, 510, 110), work, 900, 500, 8).unwrap();
        assert_eq!(p.rect, rect(-100, 0, 300, 200));
        assert!(place(rect(0, 0, -1, 1), work, 20, 20, 8).is_none());
        assert!(place(rect(0, 0, 0, 0), work, 20, 20, 8).is_none());
        assert!(place(rect(0, 0, 1, 0), work, 20, 20, 8).is_none());
        assert!(place(rect(0, 0, 1, 1), rect(0, 0, 0, 20), 20, 20, 8).is_none());
        assert!(place(rect(0, 0, 1, 1), work, 20, 20, -1).is_none());
    }
}
