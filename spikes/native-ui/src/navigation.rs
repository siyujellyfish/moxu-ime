//! A/C/D candidate navigation, independent of HWND and transport.
//! Caller must establish legal selection state, focus/privacy, and an
//! immutable candidate snapshot. This module never consumes raw host keys.
use super::Orientation;

const MAX_TOTAL: u32 = 100_000;
pub(crate) const MAX_COLUMNS: u8 = 4;

/// Session must not be reused across connections or compositions. A caller
/// recreating this controller within the same scope must supply a fresh,
/// monotonically increasing presentation version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Presentation {
    pub session: u64,
    pub revision: u64,
    pub generation: u64,
    pub settings_revision: u64,
    pub version: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View {
    pub token: Presentation,
    pub orientation: Orientation,
    pub expanded: bool,
    pub offset: u32,
    pub count: u32,
    pub selected: u32,
    pub rows: u8,
    pub columns: u8,
}

impl View {
    pub fn active_column(self) -> u32 {
        (self.selected - self.offset) / u32::from(self.rows)
    }

    /// Number labels only on the current expanded column (or normal page).
    pub fn number(self, absolute: u32) -> Option<u8> {
        if absolute < self.offset || absolute >= self.offset + self.count {
            return None;
        }
        let local = absolute - self.offset;
        let rows = u32::from(self.rows);
        if self.expanded && local / rows != self.active_column() {
            return None;
        }
        Some((local % rows + 1) as u8)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Left,
    Right,
    Up,
    Down,
    PageUp,
    PageDown,
    Escape,
    Confirm,
    Digit(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub token: Presentation,
    pub absolute_index: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Ignored,
    /// Existing verified window is still usable under the new presentation.
    Changed(View),
    /// Load the exact window from the same immutable candidate snapshot.
    Load(View),
    Selected(Selection),
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hints {
    pub left: bool,
    pub right: bool,
    pub up: bool,
    pub down: bool,
    pub digits: u8,
    pub confirm: bool,
    pub previous_page: bool,
    pub next_page: bool,
    pub collapse: bool,
}

/// Only one current presentation and at most one one-shot selection. The
/// renderer must not display actionable rows until publish succeeds.
pub struct Navigation {
    view: View,
    total: u32,
    expanded_columns: u8,
    prefix: u32,
    ready: bool,
    closed: bool,
    armed: Option<Selection>,
}

impl Navigation {
    pub fn new(
        token: Presentation,
        total: u32,
        orientation: Orientation,
        configured_rows: u8,
        expanded_columns: u8,
    ) -> Option<Self> {
        if token.session == 0
            || token.revision == 0
            || token.generation == 0
            || token.settings_revision == 0
            || token.version == 0
            || !(1..=MAX_TOTAL).contains(&total)
            || !(1..=16).contains(&configured_rows)
            || !(1..=MAX_COLUMNS).contains(&expanded_columns)
        {
            return None;
        }
        let rows = configured_rows.min(9);
        Some(Self {
            view: View {
                token,
                orientation,
                expanded: false,
                offset: 0,
                count: total.min(u32::from(rows)),
                selected: 0,
                rows,
                columns: 1,
            },
            total,
            expanded_columns,
            prefix: 0,
            ready: false,
            closed: false,
            armed: None,
        })
    }

    pub fn view(&self) -> View {
        self.view
    }

    /// A transport adapter must first assemble and validate every candidate
    /// in this exact window, including immutable snapshot identity, offsets
    /// and stable IDs. Multiple short IPC pages may be needed. This is only
    /// a presentation acknowledgement, not transport/content validation.
    pub fn publish(&mut self, loaded: View) -> bool {
        if self.closed || self.ready || loaded != self.view {
            return false;
        }
        self.ready = true;
        true
    }

    /// Only the next explicit expansion may use a new column budget.
    /// Keep the current D group and its page boundaries stable until Esc.
    pub fn confirm_layout(&mut self, shown: View, columns: u8) -> bool {
        if !self.ready() || shown != self.view || !(1..=MAX_COLUMNS).contains(&columns) {
            return false;
        }
        if !shown.expanded {
            self.expanded_columns = columns;
        }
        true
    }

    pub fn ready(&self) -> bool {
        self.ready && !self.closed
    }

    pub fn invalidate(&mut self) {
        self.closed = true;
        self.ready = false;
        self.armed = None;
    }

    fn span(&self, expanded: bool) -> u32 {
        u32::from(self.view.rows)
            * if expanded {
                u32::from(self.expanded_columns)
            } else {
                1
            }
    }

    fn count(&self, expanded: bool, offset: u32, prefix: u32) -> u32 {
        let capacity = if expanded && offset == 0 && prefix != 0 {
            prefix
        } else {
            self.span(expanded)
        };
        capacity.min(self.total - offset)
    }

    fn change(&mut self, expanded: bool, offset: u32, selected: u32, prefix: u32) -> Action {
        let count = self.count(expanded, offset, prefix);
        if selected < offset || selected >= offset + count {
            return Action::Ignored;
        }
        if expanded == self.view.expanded
            && offset == self.view.offset
            && selected == self.view.selected
        {
            return Action::Ignored;
        }
        let Some(version) = self.view.token.version.checked_add(1) else {
            self.invalidate();
            return Action::Cancel;
        };
        let reusable = self.ready() && offset == self.view.offset && count == self.view.count;
        self.view.token.version = version;
        self.view.expanded = expanded;
        self.view.offset = offset;
        self.view.count = count;
        self.view.selected = selected;
        self.view.columns = if expanded {
            count.div_ceil(u32::from(self.view.rows)) as u8
        } else {
            1
        };
        self.prefix = prefix;
        self.armed = None;
        self.ready = reusable;
        if reusable {
            Action::Changed(self.view)
        } else {
            Action::Load(self.view)
        }
    }

    fn previous_offset(&self) -> Option<u32> {
        let view = self.view;
        if view.offset == 0 {
            return None;
        }
        // Expanding from a middle normal page starts D at that page. A
        // shortened leading group prevents overlap when paging backwards.
        Some(if view.expanded && view.offset == self.prefix {
            0
        } else {
            view.offset.saturating_sub(self.span(view.expanded))
        })
    }

    fn next_offset(&self) -> Option<u32> {
        let end = self.view.offset + self.view.count;
        (end < self.total).then_some(end)
    }

    fn direction(&self, key: Key) -> Option<u32> {
        let view = self.view;
        let local = view.selected - view.offset;
        if view.expanded {
            let rows = u32::from(view.rows);
            let column = local / rows;
            let row = local % rows;
            let columns = u32::from(view.columns);
            match key {
                Key::Up if row > 0 => Some(view.selected - 1),
                Key::Down if row + 1 < rows && local + 1 < view.count => Some(view.selected + 1),
                Key::Left if column > 0 => Some(view.selected - rows),
                Key::Right if column + 1 < columns => {
                    let target = (column + 1) * rows + row;
                    Some(view.offset + target.min(view.count - 1))
                }
                _ => None,
            }
        } else {
            match (view.orientation, key) {
                (Orientation::Horizontal, Key::Left) | (Orientation::Vertical, Key::Up)
                    if local > 0 =>
                {
                    Some(view.selected - 1)
                }
                (Orientation::Horizontal, Key::Right) | (Orientation::Vertical, Key::Down)
                    if local + 1 < view.count =>
                {
                    Some(view.selected + 1)
                }
                _ => None,
            }
        }
    }

    fn expands(&self, key: Key) -> bool {
        !self.view.expanded
            && matches!(
                (self.view.orientation, key),
                (Orientation::Horizontal, Key::Down) | (Orientation::Vertical, Key::Right)
            )
    }

    fn digit_index(&self, digit: u8) -> Option<u32> {
        if !(1..=self.view.rows).contains(&digit) {
            return None;
        }
        let column = if self.view.expanded {
            self.view.active_column()
        } else {
            0
        };
        let local = column * u32::from(self.view.rows) + u32::from(digit - 1);
        (local < self.view.count).then_some(self.view.offset + local)
    }

    pub fn hints(&self) -> Hints {
        let ready = self.ready();
        let available = |key| ready && (self.expands(key) || self.direction(key).is_some());
        Hints {
            left: available(Key::Left),
            right: available(Key::Right),
            up: available(Key::Up),
            down: available(Key::Down),
            digits: if ready {
                (1..=self.view.rows)
                    .take_while(|&digit| self.digit_index(digit).is_some())
                    .count() as u8
            } else {
                0
            },
            confirm: ready,
            previous_page: ready && self.previous_offset().is_some(),
            next_page: ready && self.next_offset().is_some(),
            collapse: !self.closed && self.view.expanded,
        }
    }

    fn select(&mut self, absolute_index: u32) -> Action {
        if !self.ready()
            || absolute_index < self.view.offset
            || absolute_index >= self.view.offset + self.view.count
        {
            return Action::Ignored;
        }
        let selection = Selection {
            token: self.view.token,
            absolute_index,
        };
        self.invalidate();
        Action::Selected(selection)
    }

    /// Receives semantic selection keys only, after host/keymap arbitration.
    /// Stale UI versions or unavailable rows must never commit text.
    pub fn key(&mut self, token: Presentation, key: Key) -> Action {
        if self.closed || token != self.view.token {
            return Action::Ignored;
        }
        let view = self.view;
        if key == Key::Escape {
            if view.expanded {
                let rows = u32::from(view.rows);
                return self.change(false, view.selected / rows * rows, view.selected, 0);
            }
            self.invalidate();
            return Action::Cancel;
        }
        if !self.ready() {
            return Action::Ignored;
        }
        // Any semantic keyboard action disarms a pending mouse press.
        self.armed = None;
        match key {
            Key::Confirm => self.select(view.selected),
            Key::Digit(digit) => self
                .digit_index(digit)
                .map_or(Action::Ignored, |index| self.select(index)),
            Key::PageUp | Key::PageDown => {
                let offset = if key == Key::PageUp {
                    self.previous_offset()
                } else {
                    self.next_offset()
                };
                let Some(offset) = offset else {
                    return Action::Ignored;
                };
                let count = self.count(view.expanded, offset, self.prefix);
                let selected = offset + (view.selected - view.offset).min(count - 1);
                self.change(view.expanded, offset, selected, self.prefix)
            }
            _ if self.expands(key) => {
                let prefix = view.offset % self.span(true);
                self.change(true, view.offset, view.selected, prefix)
            }
            _ => self.direction(key).map_or(Action::Ignored, |selected| {
                self.change(view.expanded, view.offset, selected, self.prefix)
            }),
        }
    }

    pub fn mouse_down(&mut self, token: Presentation, absolute_index: u32) -> bool {
        self.armed = None;
        if !self.ready()
            || token != self.view.token
            || absolute_index < self.view.offset
            || absolute_index >= self.view.offset + self.view.count
        {
            return false;
        }
        self.armed = Some(Selection {
            token,
            absolute_index,
        });
        true
    }

    pub fn mouse_up(&mut self, token: Presentation, absolute_index: u32) -> Action {
        let expected = Selection {
            token,
            absolute_index,
        };
        if self.armed.take() != Some(expected) || token != self.view.token {
            return Action::Ignored;
        }
        self.select(absolute_index)
    }
}
