//! Prototype operations on an owned composition, never invoked by the passive key sink.
use std::{cell::Cell, rc::Rc};
use windows::Win32::{
    Foundation::E_UNEXPECTED,
    UI::TextServices::{
        ITfComposition, ITfCompositionSink, ITfCompositionSink_Impl, ITfContext,
        ITfContextComposition, ITfRange,
    },
};
use windows_core::{implement, Error, Interface, Ref, Result};

use crate::server::Lifetime;

#[implement(ITfCompositionSink)]
struct Termination {
    _life: Lifetime,
    ended: Rc<Cell<bool>>,
}

impl ITfCompositionSink_Impl for Termination_Impl {
    fn OnCompositionTerminated(&self, _: u32, _: Ref<'_, ITfComposition>) -> Result<()> {
        self.ended.set(true);
        Ok(())
    }
}

/// Thread-affine, owns exactly one TSF composition. Not a selection replacement API.
pub struct Composition {
    inner: ITfComposition,
    ended: Rc<Cell<bool>>,
    poisoned: bool,
}

impl Composition {
    /// Start on an empty range belonging to the supplied context.
    ///
    /// # Safety
    /// Only call inside a granted write edit session, on the owning TSF thread.
    /// Caller must verify focus, eligibility and generation and retain the returned
    /// object until commit/cancel or external termination. Never use a stale cookie.
    pub unsafe fn start(context: &ITfContext, range: &ITfRange, cookie: u32) -> Result<Self> {
        if !range.IsEmpty(cookie)?.as_bool() || range.GetContext()? != *context {
            return Err(Error::from_hresult(E_UNEXPECTED));
        }
        let ended = Rc::new(Cell::new(false));
        let sink: ITfCompositionSink = Termination {
            _life: Lifetime::new(),
            ended: Rc::clone(&ended),
        }
        .into();
        let owner: ITfContextComposition = context.cast()?;
        let inner = owner.StartComposition(cookie, range, &sink)?;
        Ok(Self {
            inner,
            ended,
            poisoned: false,
        })
    }

    pub fn is_active(&self) -> bool {
        !self.ended.get()
    }

    /// # Safety
    /// Caller must hold a current write cookie for the original context and
    /// verify focus/generation. On error, do not replay the input.
    pub unsafe fn replace(&mut self, cookie: u32, text: &str) -> Result<()> {
        if !self.is_active() || self.poisoned {
            return Err(Error::from_hresult(E_UNEXPECTED));
        }
        let range = self.inner.GetRange()?;
        let utf16: Vec<u16> = text.encode_utf16().collect();
        if let Err(error) = range.SetText(cookie, 0, &utf16) {
            self.poisoned = true;
            return Err(error);
        }
        if !self.is_active() {
            self.poisoned = true;
            return Err(Error::from_hresult(E_UNEXPECTED));
        }
        Ok(())
    }

    /// End without modifying document text, including after uncertain mutation.
    ///
    /// # Safety
    /// Current write cookie for original context required.
    pub unsafe fn commit(&mut self, cookie: u32) -> Result<()> {
        if !self.is_active() {
            return Ok(());
        }
        self.inner.EndComposition(cookie)?;
        self.ended.set(true);
        Ok(())
    }

    /// Clear only our owned composition and end it. On partial failure caller
    /// must reconcile with the host, not retry the original key.
    ///
    /// # Safety
    /// Current write cookie and validated focus/generation required.
    pub unsafe fn cancel(&mut self, cookie: u32) -> Result<()> {
        if !self.is_active() {
            return Ok(());
        }
        self.replace(cookie, "")?;
        self.commit(cookie)
    }
}
