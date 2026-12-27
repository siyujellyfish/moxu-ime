//! Test-only in-memory ITextStoreACP. Uses Windows' real TSF manager, never registers an IME
//! or edits another application's document. It is not a general application text store.
#[cfg(windows)]
mod probe {
    use moxu_core::{
        input::{Eligibility, Engine, InputMode, InputSession, Key, KeyResult},
        lexicon::Lexicon,
    };
    use moxu_tsf::{
        composition::Composition,
        privacy::{inspect, ScopeHint},
    };
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::{
        Foundation::{E_INVALIDARG, E_NOTIMPL, E_POINTER, E_UNEXPECTED, HWND, POINT, RECT, S_OK},
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, IDataObject, CLSCTX_INPROC_SERVER,
            COINIT_APARTMENTTHREADED, FORMATETC,
        },
        UI::TextServices::*,
    };
    use windows_core::{
        implement, Error, IUnknown, Interface, Ref, Result, BOOL, GUID, HRESULT, PCWSTR, PWSTR,
    };

    fn fail(code: HRESULT) -> Error {
        Error::from_hresult(code)
    }
    fn unsupported<T>() -> Result<T> {
        Err(fail(E_NOTIMPL))
    }

    #[derive(Default)]
    struct Data {
        text: Vec<u16>,
        selection: TS_SELECTION_ACP,
    }
    impl Data {
        fn span(&self, start: i32, end: i32) -> Result<(usize, usize)> {
            let end = if end == -1 {
                self.text.len() as i32
            } else {
                end
            };
            if start < 0 || end < start || end as usize > self.text.len() {
                return Err(fail(TS_E_INVALIDPOS));
            }
            Ok((start as usize, end as usize))
        }
        fn replace(&mut self, start: i32, end: i32, inserted: &[u16]) -> Result<TS_TEXTCHANGE> {
            let (a, b) = self.span(start, end)?;
            if self.text.len() - (b - a) + inserted.len() > 1024 {
                return Err(fail(E_INVALIDARG));
            }
            let new_end = a + inserted.len();
            self.text.splice(a..b, inserted.iter().copied());
            self.selection.acpStart = new_end as i32;
            self.selection.acpEnd = new_end as i32;
            Ok(TS_TEXTCHANGE {
                acpStart: a as i32,
                acpOldEnd: b as i32,
                acpNewEnd: new_end as i32,
            })
        }
    }

    #[implement(ITextStoreACP)]
    struct MemoryStore {
        data: Rc<RefCell<Data>>,
        sink: RefCell<Option<ITextStoreACPSink>>,
        locked: Cell<u32>,
        deny_lock: Rc<Cell<bool>>,
    }
    impl MemoryStore_Impl {
        fn require(&self, write: bool) -> Result<()> {
            let required = if write {
                TS_LF_READWRITE.0
            } else {
                TS_LF_READ.0
            };
            if self.locked.get() & required != required {
                return Err(fail(TS_E_NOLOCK));
            }
            Ok(())
        }
    }
    // The ABI provides pointer validity; explicitly validate nulls and buffer sizes.
    unsafe fn put<T>(out: *mut T, value: T) -> Result<()> {
        if out.is_null() {
            return Err(fail(E_POINTER));
        }
        out.write(value);
        Ok(())
    }
    unsafe fn input<'a>(ptr: PCWSTR, count: u32) -> Result<&'a [u16]> {
        if count == 0 {
            return Ok(&[]);
        }
        if ptr.0.is_null() || count > 1024 {
            return Err(fail(E_INVALIDARG));
        }
        Ok(std::slice::from_raw_parts(ptr.0, count as usize))
    }

    impl ITextStoreACP_Impl for MemoryStore_Impl {
        fn AdviseSink(&self, iid: *const GUID, punk: Ref<'_, IUnknown>, _: u32) -> Result<()> {
            if iid.is_null() || unsafe { *iid } != ITextStoreACPSink::IID {
                return Err(fail(E_INVALIDARG));
            }
            let sink: ITextStoreACPSink = punk.as_ref().ok_or_else(|| fail(E_POINTER))?.cast()?;
            let mut current = self.sink.try_borrow_mut().map_err(|_| fail(E_UNEXPECTED))?;
            if let Some(existing) = current.as_ref() {
                if existing.cast::<IUnknown>()? != sink.cast::<IUnknown>()? {
                    return Err(fail(E_UNEXPECTED));
                }
            } else {
                *current = Some(sink);
            }
            Ok(())
        }
        fn UnadviseSink(&self, punk: Ref<'_, IUnknown>) -> Result<()> {
            let mut current = self.sink.try_borrow_mut().map_err(|_| fail(E_UNEXPECTED))?;
            let expected = current
                .as_ref()
                .ok_or_else(|| fail(E_UNEXPECTED))?
                .cast::<IUnknown>()?;
            if punk.as_ref() != Some(&expected) {
                return Err(fail(E_INVALIDARG));
            }
            let old = current.take();
            drop(current);
            drop(old);
            Ok(())
        }
        fn RequestLock(&self, flags: u32) -> Result<HRESULT> {
            // This bounded test host has no asynchronous queue or nested edit requests.
            if self.locked.get() != 0 || self.deny_lock.get() {
                return Ok(TS_E_SYNCHRONOUS);
            }
            let sink = self
                .sink
                .try_borrow()
                .map_err(|_| fail(E_UNEXPECTED))?
                .as_ref()
                .ok_or_else(|| fail(E_UNEXPECTED))?
                .clone();
            let access = flags & TS_LF_READWRITE.0;
            if access != TS_LF_READ.0 && access != TS_LF_READWRITE.0 {
                return Err(fail(E_INVALIDARG));
            }
            self.locked.set(access);
            struct Reset<'a>(&'a Cell<u32>);
            impl Drop for Reset<'_> {
                fn drop(&mut self) {
                    self.0.set(0);
                }
            }
            let _reset = Reset(&self.locked);
            Ok(
                match unsafe { sink.OnLockGranted(TEXT_STORE_LOCK_FLAGS(access)) } {
                    Ok(()) => S_OK,
                    Err(error) => error.code(),
                },
            )
        }
        fn GetStatus(&self) -> Result<TS_STATUS> {
            Ok(TS_STATUS::default())
        }
        fn QueryInsert(
            &self,
            start: i32,
            end: i32,
            count: u32,
            a: *mut i32,
            b: *mut i32,
        ) -> Result<()> {
            let data = self.data.try_borrow().map_err(|_| fail(E_UNEXPECTED))?;
            let (start, end) = data.span(start, end)?;
            if count > 1024 || data.text.len() - (end - start) + count as usize > 1024 {
                return Err(fail(E_INVALIDARG));
            }
            unsafe {
                put(a, start as i32)?;
                put(b, end as i32)
            }
        }
        fn GetSelection(
            &self,
            index: u32,
            count: u32,
            selection: *mut TS_SELECTION_ACP,
            fetched: *mut u32,
        ) -> Result<()> {
            self.require(false)?;
            unsafe {
                put(fetched, 0)?;
                if count == 0 || (index != 0 && index != TS_DEFAULT_SELECTION) {
                    return Ok(());
                }
                put(
                    selection,
                    self.data
                        .try_borrow()
                        .map_err(|_| fail(E_UNEXPECTED))?
                        .selection,
                )?;
                put(fetched, 1)
            }
        }
        fn SetSelection(&self, count: u32, selection: *const TS_SELECTION_ACP) -> Result<()> {
            self.require(true)?;
            if count != 1 || selection.is_null() {
                return Err(fail(E_INVALIDARG));
            }
            let selection = unsafe { *selection };
            let mut data = self.data.try_borrow_mut().map_err(|_| fail(E_UNEXPECTED))?;
            data.span(selection.acpStart, selection.acpEnd)?;
            if selection.acpEnd < 0 {
                return Err(fail(TS_E_INVALIDPOS));
            }
            data.selection = selection;
            Ok(())
        }
        fn GetText(
            &self,
            start: i32,
            end: i32,
            plain: PWSTR,
            plain_cap: u32,
            plain_len: *mut u32,
            run: *mut TS_RUNINFO,
            run_cap: u32,
            run_len: *mut u32,
            next: *mut i32,
        ) -> Result<()> {
            self.require(false)?;
            let data = self.data.try_borrow().map_err(|_| fail(E_UNEXPECTED))?;
            let (a, b) = data.span(start, end)?;
            let n = if plain_cap != 0 {
                (b - a).min(plain_cap as usize)
            } else if run_cap != 0 {
                b - a
            } else {
                0
            };
            unsafe {
                put(plain_len, 0)?;
                put(run_len, 0)?;
                if plain_cap != 0 && n != 0 {
                    if plain.0.is_null() {
                        return Err(fail(E_POINTER));
                    }
                    std::ptr::copy_nonoverlapping(data.text[a..a + n].as_ptr(), plain.0, n);
                    put(plain_len, n as u32)?;
                }
                if run_cap != 0 && n != 0 {
                    put(
                        run,
                        TS_RUNINFO {
                            uCount: n as u32,
                            r#type: TS_RT_PLAIN,
                        },
                    )?;
                    put(run_len, 1)?;
                }
                put(next, (a + n) as i32)
            }
        }
        fn SetText(
            &self,
            _: u32,
            start: i32,
            end: i32,
            text: &PCWSTR,
            count: u32,
        ) -> Result<TS_TEXTCHANGE> {
            self.require(true)?;
            let inserted = unsafe { input(*text, count)? };
            self.data
                .try_borrow_mut()
                .map_err(|_| fail(E_UNEXPECTED))?
                .replace(start, end, inserted)
        }
        fn GetFormattedText(&self, _: i32, _: i32) -> Result<IDataObject> {
            unsupported()
        }
        fn GetEmbedded(&self, _: i32, _: *const GUID, _: *const GUID) -> Result<IUnknown> {
            unsupported()
        }
        fn QueryInsertEmbedded(&self, _: *const GUID, _: *const FORMATETC) -> Result<BOOL> {
            Ok(BOOL(0))
        }
        fn InsertEmbedded(
            &self,
            _: u32,
            _: i32,
            _: i32,
            _: Ref<'_, IDataObject>,
        ) -> Result<TS_TEXTCHANGE> {
            unsupported()
        }
        fn InsertTextAtSelection(
            &self,
            flags: u32,
            text: &PCWSTR,
            count: u32,
            start: *mut i32,
            end: *mut i32,
            change: *mut TS_TEXTCHANGE,
        ) -> Result<()> {
            let query = flags & TS_IAS_QUERYONLY != 0;
            self.require(!query)?;
            let mut data = self.data.try_borrow_mut().map_err(|_| fail(E_UNEXPECTED))?;
            let a = data.selection.acpStart;
            let b = data.selection.acpEnd;
            if count > 1024 {
                return Err(fail(E_INVALIDARG));
            }
            let result = if query {
                let (a, b) = data.span(a, b)?;
                if data.text.len() - (b - a) + count as usize > 1024 {
                    return Err(fail(E_INVALIDARG));
                }
                TS_TEXTCHANGE {
                    acpStart: a as i32,
                    acpOldEnd: b as i32,
                    acpNewEnd: a as i32 + count as i32,
                }
            } else {
                data.replace(a, b, unsafe { input(*text, count)? })?
            };
            unsafe {
                if !start.is_null() {
                    put(start, result.acpStart)?;
                }
                if !end.is_null() {
                    put(end, result.acpNewEnd)?;
                }
                if !change.is_null() {
                    put(change, result)?;
                }
            }
            Ok(())
        }
        fn InsertEmbeddedAtSelection(
            &self,
            _: u32,
            _: Ref<'_, IDataObject>,
            _: *mut i32,
            _: *mut i32,
            _: *mut TS_TEXTCHANGE,
        ) -> Result<()> {
            unsupported()
        }
        fn RequestSupportedAttrs(&self, _: u32, _: u32, _: *const GUID) -> Result<()> {
            Ok(())
        }
        fn RequestAttrsAtPosition(&self, _: i32, _: u32, _: *const GUID, _: u32) -> Result<()> {
            Ok(())
        }
        fn RequestAttrsTransitioningAtPosition(
            &self,
            _: i32,
            _: u32,
            _: *const GUID,
            _: u32,
        ) -> Result<()> {
            Ok(())
        }
        fn FindNextAttrTransition(
            &self,
            _: i32,
            halt: i32,
            _: u32,
            _: *const GUID,
            _: u32,
            next: *mut i32,
            found: *mut BOOL,
            offset: *mut i32,
        ) -> Result<()> {
            unsafe {
                put(next, halt)?;
                put(found, BOOL(0))?;
                put(offset, 0)
            }
        }
        fn RetrieveRequestedAttrs(
            &self,
            _: u32,
            _: *mut TS_ATTRVAL,
            fetched: *mut u32,
        ) -> Result<()> {
            unsafe { put(fetched, 0) }
        }
        fn GetEndACP(&self) -> Result<i32> {
            self.require(false)?;
            Ok(self
                .data
                .try_borrow()
                .map_err(|_| fail(E_UNEXPECTED))?
                .text
                .len() as i32)
        }
        fn GetActiveView(&self) -> Result<u32> {
            Ok(1)
        }
        fn GetACPFromPoint(&self, _: u32, _: *const POINT, _: u32) -> Result<i32> {
            unsupported()
        }
        fn GetTextExt(&self, _: u32, _: i32, _: i32, _: *mut RECT, _: *mut BOOL) -> Result<()> {
            Err(fail(TS_E_NOLAYOUT))
        }
        fn GetScreenExt(&self, _: u32) -> Result<RECT> {
            unsupported()
        }
        fn GetWnd(&self, _: u32) -> Result<HWND> {
            Ok(HWND::default())
        }
    }

    type Action = Box<dyn FnOnce(u32) -> Result<()>>;
    #[implement(ITfEditSession)]
    struct Session {
        action: RefCell<Option<Action>>,
        called: Rc<Cell<bool>>,
    }
    impl ITfEditSession_Impl for Session_Impl {
        fn DoEditSession(&self, cookie: u32) -> Result<()> {
            let action = self
                .action
                .try_borrow_mut()
                .map_err(|_| fail(E_UNEXPECTED))?
                .take()
                .ok_or_else(|| fail(E_UNEXPECTED))?;
            self.called.set(true);
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| action(cookie)))
                .unwrap_or_else(|_| Err(fail(E_UNEXPECTED)))
        }
    }
    fn edit(
        context: &ITfContext,
        tid: u32,
        action: impl FnOnce(u32) -> Result<()> + 'static,
    ) -> Result<()> {
        let called = Rc::new(Cell::new(false));
        let session: ITfEditSession = Session {
            action: RefCell::new(Some(Box::new(action))),
            called: called.clone(),
        }
        .into();
        // Outside a keystroke callback, do not demand TF_ES_SYNC. The synthetic host grants
        // synchronously; unexpected async scheduling fails this smoke without editing real data.
        let hr = unsafe {
            context.RequestEditSession(tid, &session, TF_ES_ASYNCDONTCARE | TF_ES_READWRITE)?
        };
        hr.ok()?;
        if !called.get() || hr != S_OK {
            return Err(fail(E_UNEXPECTED));
        }
        Ok(())
    }

    // Test-only adapter: explicit fixture eligibility, no actual keystroke interception.
    // The selection is consumed only after TSF grants a lock and the composition is live.
    unsafe fn exercise_engine(
        context: &ITfContext,
        tid: u32,
        data: &Rc<RefCell<Data>>,
        deny_lock: &Rc<Cell<bool>>,
    ) -> Result<()> {
        let lexicon = Lexicon::from_tsv(include_str!("../../../resources/fixtures/lexicon.tsv"))
            .map_err(|_| fail(E_UNEXPECTED))?;
        let engine = Engine::new(lexicon, &["hello", "test"]);
        let state = Rc::new(RefCell::new(InputSession::default()));
        let before = String::from_utf16_lossy(&data.borrow().text);
        let mut expected = before.clone();

        for (raw, mode, wanted) in [
            ("au/", InputMode::Auto, "命"),
            ("ming", InputMode::Pinyin, "命"),
            ("ripu", InputMode::Zhuyin, "今"),
            ("Hello", InputMode::Auto, "Hello"),
        ] {
            state.borrow_mut().reset(Eligibility::Allowed, mode);
            let slot = Rc::new(RefCell::new(None::<Composition>));
            for key in raw.chars() {
                if state.borrow_mut().key(Key::Character(key), &engine) != KeyResult::Changed {
                    return Err(fail(E_UNEXPECTED));
                }
                let raw_display = state.borrow().snapshot().raw;
                let saved = slot.clone();
                let ctx = context.clone();
                edit(context, tid, move |cookie| {
                    let current = saved.borrow_mut().take();
                    let mut comp = match current {
                        Some(comp) => comp,
                        None => Composition::start(&ctx, &ctx.GetEnd(cookie)?, cookie)?,
                    };
                    comp.replace(cookie, &raw_display)?;
                    *saved.borrow_mut() = Some(comp);
                    Ok(())
                })?;
            }
            if String::from_utf16_lossy(&data.borrow().text) != format!("{expected}{raw}") {
                return Err(fail(E_UNEXPECTED));
            }
            let chosen = state.borrow().snapshot();
            let index = chosen
                .candidates
                .iter()
                .position(|c| c.surface == wanted)
                .ok_or_else(|| fail(E_UNEXPECTED))?;
            let rev = chosen.revision;
            let saved = slot.clone();
            let session = state.clone();
            edit(context, tid, move |cookie| {
                let mut comp = saved
                    .borrow_mut()
                    .take()
                    .ok_or_else(|| fail(E_UNEXPECTED))?;
                if !comp.is_active() {
                    session.borrow_mut().reset(Eligibility::Unknown, mode);
                    return Err(fail(E_UNEXPECTED));
                }
                let selected = session
                    .borrow_mut()
                    .select(rev, index)
                    .ok_or_else(|| fail(E_UNEXPECTED))?;
                comp.replace(cookie, &selected)?;
                comp.commit(cookie)?;
                Ok(())
            })?;
            expected.push_str(wanted);
            if state.borrow_mut().select(rev, index).is_some()
                || String::from_utf16_lossy(&data.borrow().text) != expected
            {
                return Err(fail(E_UNEXPECTED));
            }
            println!("Core -> real TSF synthetic composition {raw} -> {wanted}: PASS");
        }

        // No candidate is consumed or applied on denial of the host's edit lock.
        state
            .borrow_mut()
            .reset(Eligibility::Allowed, InputMode::Auto);
        for key in "au/".chars() {
            state.borrow_mut().key(Key::Character(key), &engine);
        }
        let ready = state.borrow().snapshot();
        let rev = ready.revision;
        let session = state.clone();
        let ctx = context.clone();
        deny_lock.set(true);
        let denied = edit(context, tid, move |cookie| {
            let selected = session
                .borrow_mut()
                .select(rev, 0)
                .ok_or_else(|| fail(E_UNEXPECTED))?;
            let mut comp = Composition::start(&ctx, &ctx.GetEnd(cookie)?, cookie)?;
            comp.replace(cookie, &selected)?;
            comp.commit(cookie)
        });
        deny_lock.set(false);
        if denied.is_ok()
            || state.borrow().snapshot() != ready
            || String::from_utf16_lossy(&data.borrow().text) != expected
        {
            return Err(fail(E_UNEXPECTED));
        }
        state
            .borrow_mut()
            .reset(Eligibility::Sensitive, InputMode::Auto);
        if state.borrow_mut().key(Key::Character('p'), &engine) != KeyResult::Pass
            || state.borrow_mut().select(rev, 0).is_some()
            || !state.borrow().snapshot().raw.is_empty()
            || String::from_utf16_lossy(&data.borrow().text) != expected
        {
            return Err(fail(E_UNEXPECTED));
        }
        println!("Core -> TSF denied lock and sensitive fixture reset: PASS");
        Ok(())
    }

    pub fn run() -> Result<()> {
        struct Apartment;
        impl Drop for Apartment {
            fn drop(&mut self) {
                unsafe { CoUninitialize() }
            }
        }
        struct Thread(ITfThreadMgr);
        impl Drop for Thread {
            fn drop(&mut self) {
                let _ = unsafe { self.0.Deactivate() };
            }
        }
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
            let _apartment = Apartment;
            let manager: ITfThreadMgr =
                CoCreateInstance(&CLSID_TF_ThreadMgr, None::<&IUnknown>, CLSCTX_INPROC_SERVER)?;
            let tid = manager.Activate()?;
            let _thread = Thread(manager.clone());
            let doc = manager.CreateDocumentMgr()?;
            let data = Rc::new(RefCell::new(Data {
                text: "前".encode_utf16().collect(),
                selection: TS_SELECTION_ACP {
                    acpStart: 1,
                    acpEnd: 1,
                    style: TS_SELECTIONSTYLE {
                        ase: TS_AE_END,
                        fInterimChar: BOOL(0),
                    },
                },
            }));
            let deny_lock = Rc::new(Cell::new(false));
            let store: ITextStoreACP = MemoryStore {
                data: data.clone(),
                sink: RefCell::new(None),
                locked: Cell::new(0),
                deny_lock: deny_lock.clone(),
            }
            .into();
            let mut context = None;
            let mut owner_cookie = 0;
            doc.CreateContext(tid, 0, &store, &mut context, &mut owner_cookie)?;
            let context = context.ok_or_else(|| fail(E_UNEXPECTED))?;
            doc.Push(&context)?;
            let result = (|| -> Result<()> {
                let cm: ITfCompartmentMgr = context.cast()?;
                let disabled = cm.GetCompartment(&GUID_COMPARTMENT_KEYBOARD_DISABLED)?;
                disabled.SetValue(tid, &VARIANT::from(1i32))?;
                let ctx = context.clone();
                edit(&context, tid, move |cookie| {
                    let at = ctx.GetEnd(cookie)?;
                    if inspect(&ctx, &at, cookie) != ScopeHint::Restricted {
                        return Err(fail(E_UNEXPECTED));
                    }
                    Ok(())
                })?;
                disabled.SetValue(tid, &VARIANT::from(0i32))?;
                let ctx = context.clone();
                edit(&context, tid, move |cookie| {
                    let at = ctx.GetEnd(cookie)?;
                    // This store publishes no input-scope attributes.
                    if inspect(&ctx, &at, cookie) == ScopeHint::OrdinaryHint {
                        return Err(fail(E_UNEXPECTED));
                    }
                    Ok(())
                })?;
                cm.ClearCompartment(tid, &GUID_COMPARTMENT_KEYBOARD_DISABLED)?;
                if String::from_utf16_lossy(&data.borrow().text) != "前" {
                    return Err(fail(E_UNEXPECTED));
                }
                println!(
                    "Real TSF disabled compartment and absent scope never authorize input: PASS"
                );
                let ctx = context.clone();
                edit(&context, tid, move |cookie| {
                    let at = ctx.GetEnd(cookie)?;
                    let mut composition = Composition::start(&ctx, &at, cookie)?;
                    composition.replace(cookie, "ㄅ")?;
                    composition.replace(cookie, "ㄅㄆ")?;
                    composition.commit(cookie)?;
                    Ok(())
                })?;
                if String::from_utf16_lossy(&data.borrow().text) != "前ㄅㄆ" {
                    return Err(fail(E_UNEXPECTED));
                }
                println!("Real TSF synthetic document commit: PASS");
                let ctx = context.clone();
                edit(&context, tid, move |cookie| {
                    let at = ctx.GetEnd(cookie)?;
                    let mut composition = Composition::start(&ctx, &at, cookie)?;
                    composition.replace(cookie, "ㄅ")?;
                    composition.cancel(cookie)?;
                    Ok(())
                })?;
                if String::from_utf16_lossy(&data.borrow().text) != "前ㄅㄆ" {
                    return Err(fail(E_UNEXPECTED));
                }
                println!("Real TSF synthetic document cancel preserves preceding text: PASS");
                // Maintain the same owned composition across separate granted edit sessions.
                let slot = Rc::new(RefCell::new(None::<Composition>));
                let ctx = context.clone();
                let saved = slot.clone();
                edit(&context, tid, move |cookie| {
                    let mut composition = Composition::start(&ctx, &ctx.GetEnd(cookie)?, cookie)?;
                    composition.replace(cookie, "ㄇ")?;
                    *saved.borrow_mut() = Some(composition);
                    Ok(())
                })?;
                let saved = slot.clone();
                edit(&context, tid, move |cookie| {
                    saved
                        .borrow_mut()
                        .as_mut()
                        .ok_or_else(|| fail(E_UNEXPECTED))?
                        .replace(cookie, "ㄇㄈ")
                })?;
                if String::from_utf16_lossy(&data.borrow().text) != "前ㄅㄆㄇㄈ" {
                    return Err(fail(E_UNEXPECTED));
                }
                let saved = slot.clone();
                edit(&context, tid, move |cookie| {
                    saved
                        .borrow_mut()
                        .take()
                        .ok_or_else(|| fail(E_UNEXPECTED))?
                        .cancel(cookie)
                })?;
                if String::from_utf16_lossy(&data.borrow().text) != "前ㄅㄆ" {
                    return Err(fail(E_UNEXPECTED));
                }
                println!("Real TSF multi-session composition update/cancel: PASS");

                // A context-owner termination invokes the composition sink outside our edit callback.
                let ctx = context.clone();
                let saved = slot.clone();
                edit(&context, tid, move |cookie| {
                    let mut composition = Composition::start(&ctx, &ctx.GetEnd(cookie)?, cookie)?;
                    composition.replace(cookie, "ㄉ")?;
                    *saved.borrow_mut() = Some(composition);
                    Ok(())
                })?;
                let owner: ITfContextOwnerCompositionServices = context.cast()?;
                owner.TerminateComposition(None::<&ITfCompositionView>)?;
                if slot
                    .borrow()
                    .as_ref()
                    .ok_or_else(|| fail(E_UNEXPECTED))?
                    .is_active()
                {
                    return Err(fail(E_UNEXPECTED));
                }
                let snapshot = data.borrow().text.clone();
                let saved = slot.clone();
                edit(&context, tid, move |cookie| {
                    let mut comp = saved
                        .borrow_mut()
                        .take()
                        .ok_or_else(|| fail(E_UNEXPECTED))?;
                    if comp.replace(cookie, "stale").is_ok() {
                        return Err(fail(E_UNEXPECTED));
                    }
                    comp.cancel(cookie)?;
                    Ok(())
                })?;
                if data.borrow().text != snapshot {
                    return Err(fail(E_UNEXPECTED));
                }
                println!("Real TSF external termination blocks stale update/cancel: PASS");

                deny_lock.set(true);
                let called = Rc::new(Cell::new(false));
                let observed = called.clone();
                let denied = edit(&context, tid, move |_| {
                    observed.set(true);
                    Ok(())
                });
                deny_lock.set(false);
                if denied.is_ok() || called.get() || data.borrow().text != snapshot {
                    return Err(fail(E_UNEXPECTED));
                }
                println!("Real TSF denied edit session leaves document untouched: PASS");
                exercise_engine(&context, tid, &data, &deny_lock)?;
                Ok(())
            })();
            let cleanup = doc.Pop(TF_POPF_ALL);
            result?;
            cleanup?;
        }
        Ok(())
    }
}

#[cfg(windows)]
fn main() -> windows_core::Result<()> {
    probe::run()
}
#[cfg(not(windows))]
fn main() {
    eprintln!("Windows required");
    std::process::exit(1);
}
