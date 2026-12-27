//! Prototype operations on an owned composition, never invoked by the passive key sink.
use std::{cell::Cell, mem::ManuallyDrop, rc::Rc};
use windows::Win32::{
    Foundation::E_UNEXPECTED,
    UI::TextServices::{
        ITfComposition, ITfCompositionSink, ITfCompositionSink_Impl, ITfContext,
        ITfContextComposition, ITfRange, TF_AE_END, TF_ANCHOR_END, TF_SELECTION, TF_SELECTIONSTYLE,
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

/// Read a single collapsed selection from the current context. The default
/// selection alone does not establish that no other selections exist.
/// # Safety
/// Valid read or write cookie on the owning TSF apartment. The caller
/// must independently authorize the focused context. No text is read.
pub unsafe fn caret_range(context: &ITfContext, cookie: u32) -> Result<ITfRange> {
    let mut selections = [TF_SELECTION::default(), TF_SELECTION::default()];
    let mut fetched = 0;
    context.GetSelection(cookie, 0, &mut selections, &mut fetched)?;
    let [first, second] = selections;
    let first_range = ManuallyDrop::into_inner(first.range);
    let second_range = ManuallyDrop::into_inner(second.range);
    if fetched != 1 || second_range.is_some() || first.style.fInterimChar.as_bool() {
        return Err(Error::from_hresult(E_UNEXPECTED));
    }
    let range = first_range.ok_or_else(|| Error::from_hresult(E_UNEXPECTED))?;
    if range.GetContext()? != *context || !range.IsEmpty(cookie)?.as_bool() {
        return Err(Error::from_hresult(E_UNEXPECTED));
    }
    Ok(range)
}

impl Composition {
    /// Validate that an existing composition still owns the caret boundary.
    /// # Safety
    /// Both ranges and the cookie belong to the same active context/apartment.
    pub unsafe fn caret_at_end(&self, caret: &ITfRange, cookie: u32) -> Result<bool> {
        if !self.is_active() || self.poisoned {
            return Ok(false);
        }
        let range = self.inner.GetRange()?;
        if range.GetContext()? != caret.GetContext()? || !caret.IsEmpty(cookie)?.as_bool() {
            return Ok(false);
        }
        Ok(caret.IsEqualStart(cookie, &range, TF_ANCHOR_END)?.as_bool())
    }

    /// Place the selection at the end of the current owned range, without
    /// replacing any unrelated selection. Only after a successful mutation.
    /// # Safety
    /// Valid write cookie, original focused context and generation.
    pub unsafe fn place_caret_at_end(&mut self, context: &ITfContext, cookie: u32) -> Result<()> {
        if !self.is_active() || self.poisoned {
            return Err(Error::from_hresult(E_UNEXPECTED));
        }
        let range = self.inner.GetRange()?;
        if range.GetContext()? != *context {
            return Err(Error::from_hresult(E_UNEXPECTED));
        }
        range.Collapse(cookie, TF_ANCHOR_END)?;
        let selection = TF_SELECTION {
            range: ManuallyDrop::new(Some(range)),
            style: TF_SELECTIONSTYLE {
                ase: TF_AE_END,
                fInterimChar: false.into(),
            },
        };
        let result = context.SetSelection(cookie, std::slice::from_ref(&selection));
        drop(ManuallyDrop::into_inner(selection.range));
        if result.is_err() {
            self.poisoned = true;
        }
        result
    }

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
