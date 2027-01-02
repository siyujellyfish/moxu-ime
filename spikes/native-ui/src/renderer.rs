//! Fixture renderer: retain resources for unchanged size, drop failed targets.
use super::appearance::{Appearance, Rgb};
use super::geometry::scale_dip;
use super::{fail, Backend, Model, RenderPolicy};
use windows::Win32::{
    Foundation::{HWND, RECT},
    Graphics::{
        Direct2D::{
            Common::{D2D1_COLOR_F, D2D_RECT_F, D2D_SIZE_U},
            D2D1CreateFactory, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1SolidColorBrush,
            D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
            D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_PROPERTIES,
            D2D1_RENDER_TARGET_TYPE_HARDWARE, D2D1_RENDER_TARGET_TYPE_SOFTWARE,
        },
        DirectWrite::{
            DWriteCreateFactory, IDWriteFactory, IDWriteFontCollection, IDWriteTextFormat,
            DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_WEIGHT_NORMAL, DWRITE_MEASURING_MODE_NATURAL,
        },
    },
    UI::HiDpi::GetDpiForWindow,
};
use windows_core::{w, Result};

fn color(rgb: Rgb) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: f32::from(rgb.0) / 255.0,
        g: f32::from(rgb.1) / 255.0,
        b: f32::from(rgb.2) / 255.0,
        a: 1.0,
    }
}

// Factory objects contain no candidate text or HWND-bound drawing state.
struct Factories {
    d2d: ID2D1Factory,
    write: IDWriteFactory,
}

impl Factories {
    unsafe fn new() -> Result<Self> {
        Ok(Self {
            d2d: D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?,
            write: DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?,
        })
    }
}

struct Resources {
    target: ID2D1HwndRenderTarget,
    brush: ID2D1SolidColorBrush,
    highlight: ID2D1SolidColorBrush,
    selection_ink: ID2D1SolidColorBrush,
    appearance: Appearance,
    format: IDWriteTextFormat,
    backend: Backend,
    size: (u32, u32),
    hwnd: HWND,
    dpi: u32,
}

impl Resources {
    unsafe fn new(
        hwnd: HWND,
        size: (u32, u32),
        backend: Backend,
        dpi: u32,
        appearance: Appearance,
        factories: &Factories,
    ) -> Result<Self> {
        let kind = match backend {
            Backend::Hardware => D2D1_RENDER_TARGET_TYPE_HARDWARE,
            Backend::Software => D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            Backend::Gdi => return Err(fail()),
        };
        // Target size is physical pixels; text layout remains in DIPs.
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: kind,
            dpiX: dpi as f32,
            dpiY: dpi as f32,
            ..Default::default()
        };
        let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd,
            pixelSize: D2D_SIZE_U {
                width: size.0,
                height: size.1,
            },
            ..Default::default()
        };
        let target = factories.d2d.CreateHwndRenderTarget(&props, &hwnd_props)?;
        let format = factories.write.CreateTextFormat(
            w!("Microsoft JhengHei"),
            None::<&IDWriteFontCollection>,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            appearance.font_dip() as f32,
            w!("zh-TW"),
        )?;
        let palette = appearance.palette();
        let brush = target.CreateSolidColorBrush(&color(palette.ink), None)?;
        let highlight = target.CreateSolidColorBrush(&color(palette.selection), None)?;
        let selection_ink = target.CreateSolidColorBrush(&color(palette.selection_ink), None)?;
        Ok(Self {
            target,
            brush,
            highlight,
            selection_ink,
            appearance,
            format,
            backend,
            size,
            hwnd,
            dpi,
        })
    }

    unsafe fn paint(&self, client: RECT, model: &Model, selected: Option<u32>) -> Result<()> {
        let dip_per_pixel = 96.0 / self.dpi as f32;
        let width = self.size.0 as f32 * dip_per_pixel;
        let header_rect = D2D_RECT_F {
            left: 8.0,
            top: 4.0,
            right: width - 8.0,
            bottom: model.header_dip() as f32,
        };
        let header: Vec<u16> = model.header.encode_utf16().collect();
        let header_px = scale_dip(model.header_dip(), self.dpi).ok_or_else(fail)?;
        self.target.BeginDraw();
        self.target
            .Clear(Some(&color(self.appearance.palette().paper)));
        self.target.DrawText(
            &header,
            &self.format,
            &header_rect,
            &self.brush,
            D2D1_DRAW_TEXT_OPTIONS_NONE,
            DWRITE_MEASURING_MODE_NATURAL,
        );
        for (index, item) in model.items.iter().enumerate() {
            let cell = model
                .cell(client, header_px, index as u32)
                .ok_or_else(fail)?;
            let rect = D2D_RECT_F {
                left: cell.left as f32 * dip_per_pixel + 4.0,
                top: cell.top as f32 * dip_per_pixel + 2.0,
                right: cell.right as f32 * dip_per_pixel - 4.0,
                bottom: cell.bottom as f32 * dip_per_pixel - 2.0,
            };
            if selected == Some(index as u32) {
                self.target.FillRectangle(&rect, &self.highlight);
            }
            let text: Vec<u16> = item.encode_utf16().collect();
            self.target.DrawText(
                &text,
                &self.format,
                &rect,
                if selected == Some(index as u32) {
                    &self.selection_ink
                } else {
                    &self.brush
                },
                D2D1_DRAW_TEXT_OPTIONS_NONE,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
        if !model.footer.is_empty() {
            let start = (client.bottom - 2 * header_px) as f32 * dip_per_pixel;
            for (index, line) in model.footer.lines().enumerate() {
                let top = start + index as f32 * header_px as f32 * dip_per_pixel;
                let rect = D2D_RECT_F {
                    left: 8.0,
                    top,
                    right: width - 8.0,
                    bottom: top + header_px as f32 * dip_per_pixel,
                };
                let text: Vec<u16> = line.encode_utf16().collect();
                self.target.DrawText(
                    &text,
                    &self.format,
                    &rect,
                    &self.brush,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
            }
        }
        self.target.EndDraw(None, None)
    }
}

#[derive(Default)]
pub struct Renderer {
    resources: Option<Resources>,
    factories: Option<Factories>,
    policy: RenderPolicy,
    // Sticky degradation until the fixture explicitly resets the policy.
    floor: u8,
}

impl Renderer {
    pub fn invalidate_resources(&mut self) {
        self.resources = None;
    }

    pub fn reset(&mut self, policy: RenderPolicy) {
        self.resources = None;
        self.factories = None;
        self.policy = policy;
        self.floor = match policy {
            RenderPolicy::Automatic => 0,
            RenderPolicy::RejectHardware => 1,
            RenderPolicy::RejectDirect2D => 2,
        };
    }

    /// Retain only apartment-local factories across ordinary target rebuilds.
    /// Reset and backend failure release them; no render target or brush is
    /// reused across a changed size, DPI, appearance or HWND.
    unsafe fn factories(&mut self) -> Result<&Factories> {
        if self.factories.is_none() {
            self.factories = Some(Factories::new()?);
        }
        self.factories.as_ref().ok_or_else(fail)
    }

    /// Returns None when GDI should perform the same frame. Actual success
    /// is recorded only after EndDraw succeeds; all failed targets are dropped.
    pub unsafe fn paint(
        &mut self,
        hwnd: HWND,
        rect: RECT,
        model: &Model,
        selected: Option<u32>,
    ) -> Option<Backend> {
        let width = rect.right.checked_sub(rect.left)?;
        let height = rect.bottom.checked_sub(rect.top)?;
        if !(17..=8192).contains(&width) || !(13..=8192).contains(&height) {
            return None;
        }
        let size = (width as u32, height as u32);
        let dpi = GetDpiForWindow(hwnd);
        if dpi == 0 {
            return None;
        }
        for (index, backend) in [Backend::Hardware, Backend::Software]
            .into_iter()
            .enumerate()
        {
            if index < self.floor as usize {
                continue;
            }
            if self.resources.as_ref().is_none_or(|res| {
                res.backend != backend
                    || res.size != size
                    || res.hwnd != hwnd
                    || res.dpi != dpi
                    || res.appearance != model.appearance
            }) {
                self.resources = None;
                let resources = self.factories().and_then(|factories| {
                    Resources::new(hwnd, size, backend, dpi, model.appearance, factories)
                });
                self.resources = resources.ok();
            }
            if let Some(res) = &self.resources {
                if res.paint(rect, model, selected).is_ok() {
                    return Some(backend);
                }
            }
            self.resources = None;
            self.factories = None;
            self.floor = index as u8 + 1;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn factory_lifetime_is_separate_from_target_and_policy_reset() {
        let mut renderer = Renderer::default();
        assert!(renderer.factories.is_none());
        let (d2d, write) = unsafe {
            let factories = renderer.factories().unwrap();
            (factories.d2d.clone(), factories.write.clone())
        };
        renderer.invalidate_resources();
        assert!(renderer.resources.is_none());
        let factories = unsafe { renderer.factories().unwrap() };
        assert!(factories.d2d == d2d);
        assert!(factories.write == write);
        renderer.reset(RenderPolicy::RejectDirect2D);
        assert!(renderer.resources.is_none());
        assert!(renderer.factories.is_none());
        assert_eq!(renderer.floor, 2);
    }
}
