//! Owned composition operations and the shared synchronous host edit boundary.
//! No authorization, candidate lookup, IPC or learning is performed here.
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

/// A host-owned intent, not a raw key or wire message. Commit text must be
/// resolved from the current independently reserved candidate by the caller.
#[derive(Clone, Copy)]
pub enum EditIntent<'a> {
    Update(&'a str),
    Commit(&'a str),
    Cancel,
}

impl EditIntent<'_> {
    fn valid(&self) -> bool {
        match self {
            Self::Update(text) => {
                !text.is_empty()
                    && text.len() <= 64
                    && text.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
            }
            Self::Commit(text) => {
                !text.is_empty() && text.len() <= 2048 && !text.chars().any(char::is_control)
            }
            Self::Cancel => true,
        }
    }
}

/// Apply exactly one already-resolved composition intent inside the granted
/// synchronous edit session. False means no mutation was attempted. Errors
/// after an attempted mutation are indeterminate and must never be replayed.
/// Keep any still-owned composition for explicit cleanup on the original
/// context; never silently replace an uncertain composition with a new one.
///
/// # Safety
/// Caller owns the TSF apartment and current write cookie. The independent
/// authorization callback must recheck the exact live focus, revision,
/// privacy, settings and service lease; a hint alone is not authorization.
/// It must not mutate the composition or re-enter this transaction. Caller
/// must retire its input/session on error or false and must consume an
/// already-applied edit even if focus changes before returning to TSF.
/// Do not hold a RefCell borrow across the external COM calls.
pub unsafe fn apply_owned(
    slot: &mut Option<Composition>,
    context: &ITfContext,
    cookie: u32,
    intent: EditIntent<'_>,
    mut authorize: impl FnMut() -> Result<bool>,
) -> Result<bool> {
    if !intent.valid() || !authorize()? {
        return Ok(false);
    }
    let at = caret_range(context, cookie)?;
    if let Some(owner) = slot.as_ref() {
        if !owner.caret_at_end(&at, cookie)? {
            return Ok(false);
        }
    } else if !matches!(intent, EditIntent::Update(_)) {
        return Ok(false);
    }
    if !authorize()? {
        return Ok(false);
    }
    // From this point any error is conservatively indeterminate. Never
    // drop an existing owner when a later host operation fails.
    let result = (|| -> Result<()> {
        if slot.is_none() {
            *slot = Some(Composition::start(context, &at, cookie)?);
        }
        let owner = slot
            .as_mut()
            .ok_or_else(|| Error::from_hresult(E_UNEXPECTED))?;
        let check = |authorize: &mut dyn FnMut() -> Result<bool>| {
            if authorize()? {
                Ok(())
            } else {
                Err(Error::from_hresult(E_UNEXPECTED))
            }
        };
        check(&mut authorize)?;
        match intent {
            EditIntent::Update(text) => {
                owner.replace(cookie, text)?;
                check(&mut authorize)?;
                owner.place_caret_at_end(context, cookie)?;
            }
            EditIntent::Commit(text) => {
                owner.replace(cookie, text)?;
                check(&mut authorize)?;
                owner.place_caret_at_end(context, cookie)?;
                check(&mut authorize)?;
                owner.commit(cookie)?;
            }
            EditIntent::Cancel => {
                owner.replace(cookie, "")?;
                check(&mut authorize)?;
                owner.commit(cookie)?;
            }
        }
        Ok(())
    })();
    if let Err(error) = result {
        if let Some(owner) = slot.as_mut() {
            owner.poisoned = true;
        }
        return Err(error);
    }
    if !matches!(intent, EditIntent::Update(_)) {
        *slot = None;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intent_bounds_do_not_accept_arbitrary_control_text() {
        assert!(EditIntent::Update("au/4").valid());
        assert!(EditIntent::Update("ming ").valid());
        assert!(!EditIntent::Update("").valid());
        assert!(!EditIntent::Update("命").valid());
        assert!(!EditIntent::Update(&"a".repeat(65)).valid());
        assert!(EditIntent::Commit("命👩‍💻").valid());
        assert!(!EditIntent::Commit("a\nb").valid());
        assert!(!EditIntent::Commit(&"a".repeat(2049)).valid());
        assert!(EditIntent::Cancel.valid());
    }
}
