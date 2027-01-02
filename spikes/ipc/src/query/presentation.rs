//! Bind validated P2/S2 windows to A/C/D navigation without host I/O.
use super::{
    invalid, key_policy,
    snapshot_page::{Request, Row, Scope, Window},
};
use crate::Frame;
use moxu_core::snapshot::Stamp;
use moxu_settings_spike::{Density, HintLevel, Snapshot, Theme};
use moxu_ui_spike::{
    appearance::{Appearance, Palette, Rgb},
    navigation::{Action, Key, Navigation, Presentation, Selection, View},
    Orientation,
};
use std::{
    io,
    num::{NonZeroU32, NonZeroU64},
};

fn scope(view: View) -> Option<Scope> {
    Some(Scope {
        session: view.token.session,
        stamp: Stamp {
            revision: NonZeroU64::new(view.token.revision)?,
            generation: NonZeroU32::new(u32::try_from(view.token.generation).ok()?)?,
        },
        presentation: view.token.version,
    })
}

/// Selection is a local intent, not authority to edit or learn. The
/// service must reserve the exact candidate before any document mutation.
#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    Ignored,
    Changed(View),
    Load(View),
    Selected(Selection, Row),
    Cancel,
}

/// Resolved by the host outside the key callback. High contrast takes
/// precedence over explicit theme/accent. The host must refresh this
/// value and revoke the old presentation on an OS appearance change.
#[derive(Clone, Copy)]
pub struct SystemAppearance {
    pub palette: Palette,
    pub high_contrast: bool,
}

impl From<moxu_ui_spike::system_theme::SystemTheme> for SystemAppearance {
    fn from(value: moxu_ui_spike::system_theme::SystemTheme) -> Self {
        Self {
            palette: value.palette,
            high_contrast: value.high_contrast,
        }
    }
}

pub struct Presenter {
    nav: Navigation,
    total: u32,
    truncated: bool,
    window: Option<Window>,
    rows: Vec<Row>,
    pending: Option<(u64, Request)>,
    last_id: u64,
}

impl Presenter {
    pub fn new(
        token: Presentation,
        total: u32,
        truncated: bool,
        orientation: Orientation,
        configured_rows: u8,
        expanded_columns: u8,
    ) -> io::Result<Self> {
        let nav = Navigation::new(token, total, orientation, configured_rows, expanded_columns)
            .ok_or_else(invalid)?;
        let mut this = Self {
            nav,
            total,
            truncated,
            window: None,
            rows: Vec::new(),
            pending: None,
            last_id: 0,
        };
        this.load(this.nav.view())?;
        Ok(this)
    }

    /// Use the immutable settings snapshot as the layout authority.
    pub fn from_settings(
        token: Presentation,
        total: u32,
        truncated: bool,
        snapshot: &Snapshot,
        expanded_columns: u8,
    ) -> io::Result<Self> {
        if token.settings_revision != snapshot.revision || snapshot.settings.schema != 1 {
            return Err(invalid());
        }
        let orientation = match snapshot.settings.orientation {
            moxu_settings_spike::Orientation::Horizontal => Orientation::Horizontal,
            moxu_settings_spike::Orientation::Vertical => Orientation::Vertical,
        };
        Self::new(
            token,
            total,
            truncated,
            orientation,
            snapshot.settings.page_size,
            expanded_columns,
        )
    }

    /// The host calls this before forwarding any key/mouse intent after
    /// polling the settings worker. A changed revision revokes all rows
    /// and pending page requests; re-create under a fresh version.
    pub fn revoke_changed_settings(&mut self, current: &Snapshot) -> bool {
        if self.nav.view().token.settings_revision == current.revision {
            return false;
        }
        self.invalidate();
        true
    }

    pub fn model_from_settings(
        &mut self,
        request_id: u64,
        token: Presentation,
        context: key_policy::Context<'_>,
        snapshot: &Snapshot,
        system: SystemAppearance,
    ) -> io::Result<Option<moxu_ui_spike::Model>> {
        if self.revoke_changed_settings(snapshot) {
            return Ok(None);
        }
        let settings = &snapshot.settings;
        let view = self.nav.view();
        let orientation = match settings.orientation {
            moxu_settings_spike::Orientation::Horizontal => Orientation::Horizontal,
            moxu_settings_spike::Orientation::Vertical => Orientation::Vertical,
        };
        if settings.schema != 1
            || view.orientation != orientation
            || view.rows != settings.numbered_rows()
        {
            return Err(invalid());
        }
        let mut palette = if system.high_contrast {
            system.palette
        } else {
            match settings.theme {
                Theme::System => system.palette,
                Theme::Light => Palette::LIGHT,
                Theme::Dark => Palette::DARK,
            }
        };
        if !system.high_contrast {
            if let Some(accent) = &settings.accent {
                palette = palette.with_accent(Rgb::parse_hex(accent).ok_or_else(invalid)?);
            }
        }
        let appearance = Appearance::new(
            settings.font_size,
            settings.density == Density::Compact,
            palette,
        )
        .ok_or_else(invalid)?;
        let hints = match settings.hints {
            HintLevel::Off => key_policy::HintLevel::Off,
            HintLevel::Basic => key_policy::HintLevel::Basic,
            HintLevel::Full => key_policy::HintLevel::Full,
        };
        Ok(self
            .model_with_hints(request_id, token, context, hints)?
            .map(|model| model.with_appearance(appearance)))
    }

    pub fn view(&self) -> View {
        self.nav.view()
    }

    pub(super) fn confirm_layout(&mut self, view: View, columns: u8) -> bool {
        self.nav.confirm_layout(view, columns)
    }

    /// Never expose a partial window to the renderer or hit test.
    pub fn visible(&self) -> Option<(View, &[Row])> {
        self.nav
            .ready()
            .then_some((self.nav.view(), self.rows.as_slice()))
    }

    /// Render exactly the current verified window, in core order.
    /// The host allocates the unique popup request ID and binds it to
    /// the returned model's complete presentation token.
    pub fn model(&self, request_id: u64) -> io::Result<Option<moxu_ui_spike::Model>> {
        let Some((view, rows)) = self.visible() else {
            return Ok(None);
        };
        let stamp = moxu_ui_spike::Stamp {
            revision: view.token.revision,
            generation: view.token.generation,
            request_id,
            offset: view.offset,
        };
        let surfaces: Vec<_> = rows
            .iter()
            .map(|row| row.candidate.surface.clone())
            .collect();
        moxu_ui_spike::Model::from_view(stamp, self.total, &surfaces, view)
            .map(Some)
            .map_err(|_| invalid())
    }

    /// Actual hint availability and number labels share the same arbitration.
    /// The caller still owns the settings revision and focus/privacy lease.
    pub fn model_with_hints(
        &self,
        request_id: u64,
        token: Presentation,
        context: key_policy::Context<'_>,
        level: key_policy::HintLevel,
    ) -> io::Result<Option<moxu_ui_spike::Model>> {
        let Some((view, rows)) = self.visible() else {
            return Ok(None);
        };
        if token != view.token
            || !context.focused
            || context.eligibility != moxu_core::input::Eligibility::Allowed
            || context.mode == moxu_core::input::InputMode::English
        {
            return Ok(None);
        }
        let hints = self.effective_hints(token, context);
        let stamp = moxu_ui_spike::Stamp {
            revision: view.token.revision,
            generation: view.token.generation,
            request_id,
            offset: view.offset,
        };
        let surfaces: Vec<_> = rows
            .iter()
            .map(|row| row.candidate.surface.clone())
            .collect();
        moxu_ui_spike::Model::from_view_with_hints(
            stamp,
            self.total,
            &surfaces,
            view,
            hints.digits,
            &hints.label(view, level),
        )
        .map(Some)
        .map_err(|_| invalid())
    }

    pub fn invalidate(&mut self) {
        self.nav.invalidate();
        self.window = None;
        self.pending = None;
        self.rows.clear();
    }

    fn load(&mut self, view: View) -> io::Result<()> {
        self.rows.clear();
        self.pending = None;
        self.window = Some(
            Window::new(
                scope(view).ok_or_else(invalid)?,
                view.offset,
                view.count,
                self.total,
                self.truncated,
            )
            .ok_or_else(invalid)?,
        );
        Ok(())
    }

    /// IDs must also be monotonic across presenters on the connection.
    /// Worker owns actual transport submission and absolute deadlines.
    pub fn request(&mut self, id: u64) -> io::Result<Option<Frame>> {
        if self.pending.is_some() {
            return Ok(None);
        }
        let Some(request) = self.window.as_ref().and_then(Window::next_request) else {
            return Ok(None);
        };
        if id <= self.last_id {
            self.invalidate();
            return Err(invalid());
        }
        let frame = request.encode(id)?;
        self.last_id = id;
        self.pending = Some((id, request));
        Ok(Some(frame))
    }

    /// Only deliver after connection and deadline validation by Worker.
    /// An unexpected reply invalidates the entire presentation.
    pub fn accept(&mut self, frame: &Frame) -> io::Result<bool> {
        let result = self.accept_inner(frame);
        if result.is_err() {
            self.invalidate();
        }
        result
    }

    fn accept_inner(&mut self, frame: &Frame) -> io::Result<bool> {
        let (id, request) = self.pending.take().ok_or_else(invalid)?;
        let window = self.window.as_mut().ok_or_else(invalid)?;
        window.append(frame, id, request)?;
        if window.next_request().is_some() {
            return Ok(false);
        }
        let rows = self
            .window
            .take()
            .and_then(Window::finish)
            .ok_or_else(invalid)?;
        let view = self.nav.view();
        if scope(view) != Some(request.scope)
            || rows.len() != view.count as usize
            || !self.nav.publish(view)
        {
            return Err(invalid());
        }
        self.rows = rows;
        Ok(true)
    }

    fn apply(&mut self, action: Action) -> io::Result<Event> {
        match action {
            Action::Ignored => Ok(Event::Ignored),
            Action::Changed(view) => Ok(Event::Changed(view)),
            Action::Load(view) => {
                // Escape can replace an unfinished D window. The caller
                // must abandon/drain the old transport transaction first.
                if self.load(view).is_err() {
                    self.invalidate();
                    return Err(invalid());
                }
                Ok(Event::Load(view))
            }
            Action::Selected(selection) => {
                let view = self.nav.view();
                let row = selection
                    .absolute_index
                    .checked_sub(view.offset)
                    .and_then(|index| {
                        std::mem::take(&mut self.rows)
                            .into_iter()
                            .nth(index as usize)
                    });
                self.invalidate();
                Ok(Event::Selected(selection, row.ok_or_else(invalid)?))
            }
            Action::Cancel => {
                self.invalidate();
                Ok(Event::Cancel)
            }
        }
    }

    /// Evaluate raw-key intent without mutation. The real host must first
    /// translate the keyboard event and validate its focus/privacy lease.
    pub fn route_key(
        &self,
        token: Presentation,
        context: key_policy::Context<'_>,
        press: key_policy::Press,
    ) -> key_policy::Route {
        if token != self.nav.view().token || (!self.nav.ready() && self.window.is_none()) {
            return key_policy::Route::Host;
        }
        key_policy::route(context, self.nav.hints(), press)
    }

    pub fn effective_hints(
        &self,
        token: Presentation,
        context: key_policy::Context<'_>,
    ) -> key_policy::EffectiveHints {
        if token != self.nav.view().token || (!self.nav.ready() && self.window.is_none()) {
            return key_policy::EffectiveHints::default();
        }
        key_policy::effective(context, self.nav.hints())
    }

    pub fn key(&mut self, token: Presentation, key: Key) -> io::Result<Event> {
        let action = self.nav.key(token, key);
        self.apply(action)
    }

    pub fn mouse_down(&mut self, token: Presentation, absolute_index: u32) -> bool {
        self.nav.mouse_down(token, absolute_index)
    }

    pub fn mouse_up(&mut self, token: Presentation, absolute_index: u32) -> io::Result<Event> {
        let action = self.nav.mouse_up(token, absolute_index);
        self.apply(action)
    }
}
