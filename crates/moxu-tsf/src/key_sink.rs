//! Passive callback binding spike: never consumes, stores or logs input.
use crate::{server::Lifetime, session_gate::FocusInvalidator};
use windows::Win32::{
    Foundation::{LPARAM, WPARAM},
    UI::TextServices::{ITfContext, ITfKeyEventSink, ITfKeyEventSink_Impl},
};
use windows_core::{implement, Ref, Result, BOOL, GUID};

#[implement(ITfKeyEventSink)]
struct PassiveSink {
    _life: Lifetime,
    focus: FocusInvalidator,
}

pub(crate) fn new_sink(focus: FocusInvalidator) -> ITfKeyEventSink {
    PassiveSink {
        _life: Lifetime::new(),
        focus,
    }
    .into()
}

impl ITfKeyEventSink_Impl for PassiveSink_Impl {
    fn OnSetFocus(&self, _: BOOL) -> Result<()> {
        self.focus.invalidate();
        Ok(())
    }
    fn OnTestKeyDown(&self, _: Ref<'_, ITfContext>, _: WPARAM, _: LPARAM) -> Result<BOOL> {
        Ok(BOOL(0))
    }
    fn OnTestKeyUp(&self, _: Ref<'_, ITfContext>, _: WPARAM, _: LPARAM) -> Result<BOOL> {
        Ok(BOOL(0))
    }
    fn OnKeyDown(&self, _: Ref<'_, ITfContext>, _: WPARAM, _: LPARAM) -> Result<BOOL> {
        Ok(BOOL(0))
    }
    fn OnKeyUp(&self, _: Ref<'_, ITfContext>, _: WPARAM, _: LPARAM) -> Result<BOOL> {
        Ok(BOOL(0))
    }
    fn OnPreservedKey(&self, _: Ref<'_, ITfContext>, _: *const GUID) -> Result<BOOL> {
        Ok(BOOL(0))
    }
}
