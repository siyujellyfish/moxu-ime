//! Bind one native candidate HWND to a live driver presentation.
//! The owning apartment supplies fresh TSF screen geometry and pumps its
//! own messages. Never wait, request an edit lock, or commit in WndProc.
use crate::{key_driver::HostKeyDriver, key_sink::KeyDriver, layout::validate_screen_rect};
use moxu_ipc_spike::query::host_query::Navigation;
use moxu_ui_spike::{navigation::View, system_theme::SystemTheme, Popup, Stamp};
use windows::Win32::Foundation::{E_UNEXPECTED, HWND, RECT};
use windows_core::{Error, Result};

fn failed() -> Error {
    Error::from_hresult(E_UNEXPECTED)
}

#[derive(Clone, Copy)]
struct Shown {
    stamp: Stamp,
    view: View,
    anchor: RECT,
}

/// One popup per owning apartment; the existing renderer owns thread-local
/// state. This bridge does not install a timer or advise a registered TIP.
pub struct CandidatePopup {
    driver: HostKeyDriver,
    popup: Popup,
    shown: Option<Shown>,
    last_request: u64,
}

impl CandidatePopup {
    pub fn new(driver: HostKeyDriver) -> Result<Self> {
        Ok(Self::with_popup(driver, Popup::new()?))
    }

    /// The caller must supply the independently verified original
    /// application HWND and retain it for this popup's lifetime.
    pub fn new_owned(driver: HostKeyDriver, owner: HWND) -> Result<Self> {
        Ok(Self::with_popup(driver, Popup::new_owned(owner)?))
    }

    fn with_popup(driver: HostKeyDriver, popup: Popup) -> Self {
        Self {
            driver,
            popup,
            shown: None,
            last_request: 0,
        }
    }

    pub fn hide(&mut self) {
        self.shown = None;
        self.popup.hide();
    }

    fn appearance_valid(&mut self) -> bool {
        if self.popup.take_appearance_change() {
            // Old appearance and hit-test geometry are no longer valid.
            // Recreate only under a new independently authorized epoch.
            self.driver.revoke();
            self.hide();
            false
        } else {
            true
        }
    }

    /// Refresh from a fresh, independently validated TSF caret rectangle
    /// in physical screen coordinates. None/clipped/invalid layout hides
    /// and discards old input; never fall back to the mouse position.
    pub fn refresh(&mut self, anchor: Option<RECT>) -> Result<bool> {
        let result = self.refresh_inner(anchor);
        if result.is_err() {
            self.driver.revoke();
            self.hide();
        }
        result
    }

    fn refresh_inner(&mut self, anchor: Option<RECT>) -> Result<bool> {
        if !self.appearance_valid() {
            return Ok(false);
        }
        let Some(anchor) = anchor.and_then(|rect| validate_screen_rect(rect, false)) else {
            self.hide();
            return Ok(false);
        };
        let Some((view, _)) = self.driver.visible()? else {
            self.hide();
            return Ok(false);
        };
        if self.shown.is_some_and(|shown| {
            shown.view == view && shown.anchor == anchor && self.popup.visible()
        }) {
            return Ok(true);
        }
        self.hide();
        self.last_request = self.last_request.checked_add(1).ok_or_else(failed)?;
        let stamp = Stamp {
            revision: view.token.revision,
            generation: view.token.generation,
            request_id: self.last_request,
            offset: view.offset,
        };
        let Some(model) = self
            .driver
            .model(stamp.request_id, SystemTheme::read()?.into())?
        else {
            return Ok(false);
        };
        if model.view() != Some(view) {
            return Err(failed());
        }
        self.popup.present_at(stamp, model, anchor)?;
        // Rendering calls external window procedures. Never retain the
        // pre-render authorization if reentrancy revoked the driver.
        if !self.appearance_valid() || self.driver.visible()?.map(|(view, _)| view) != Some(view) {
            self.hide();
            return Ok(false);
        }
        self.shown = Some(Shown {
            stamp,
            view,
            anchor,
        });
        Ok(true)
    }

    /// Consume an actual completed HWND click after the outer apartment
    /// loop dispatched its messages. Call refresh with current geometry
    /// first. No arbitrary text or row from WndProc reaches the document.
    pub fn take_click(&mut self) -> Result<Navigation> {
        let result = self.take_click_inner();
        if result.is_err() {
            self.driver.revoke();
            self.hide();
        }
        result
    }

    fn take_click_inner(&mut self) -> Result<Navigation> {
        if !self.appearance_valid() {
            return Ok(Navigation::Ignored);
        }
        let Some(shown) = self.shown else {
            return Ok(Navigation::Ignored);
        };
        if self.driver.visible()?.map(|(view, _)| view) != Some(shown.view) {
            self.hide();
            return Ok(Navigation::Ignored);
        }
        let Some(intent) = self.popup.take_mouse_intent(shown.stamp) else {
            return Ok(Navigation::Ignored);
        };
        self.hide();
        let index = intent.absolute_index;
        if intent.stamp != shown.stamp
            || index < shown.view.offset
            || index >= shown.view.offset + shown.view.count
        {
            return Err(failed());
        }
        // WndProc already matched down/up in the exact rendered model.
        // Repeat the local presenter validation and reserve via C2.
        if !self.driver.mouse_down(shown.view.token, index)? {
            return Ok(Navigation::Ignored);
        }
        self.driver.mouse_up(shown.view.token, index)
    }

    pub fn visible(&self) -> bool {
        self.shown.is_some() && self.popup.visible()
    }

    #[doc(hidden)]
    pub fn fixture_work_area(&self) -> Result<RECT> {
        self.popup.work_area()
    }

    #[doc(hidden)]
    pub fn fixture_queue_click(&self, local_index: u32) -> bool {
        self.shown.is_some_and(|shown| {
            self.popup
                .fixture_queue_click_candidate(shown.stamp, local_index)
                .is_some()
        })
    }
}
