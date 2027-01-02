//! Test-only in-memory ITextStoreACP. Uses Windows' real TSF manager, never registers an IME
//! or edits another application's document. It is not a general application text store.
#[cfg(windows)]
mod probe {
    use moxu_core::{
        input::{Eligibility, Engine, InputMode, InputSession, Key, KeyResult},
        lexicon::Lexicon,
    };
    use moxu_ipc_spike::{
        client::Client,
        query::{snapshot_page, snapshot_service},
        selection,
        worker::{Stamp as WorkerStamp, Worker},
        Frame,
    };
    use moxu_tsf::{
        async_edit::{EditStatus, EditTicket},
        authority::HostAuthority,
        candidate_popup::CandidatePopup,
        composition::{apply_owned, caret_range, Composition, EditIntent},
        host_attachment::{AttachmentState, HostAttachment, HostTarget},
        host_controller::{HostController, PhysicalDispatch, PhysicalEvent},
        host_edit::{HostEdit, HostOutcome, HostReceipt},
        key_driver::HostKeyDriver,
        key_sink::{detached_sink, KeyDriver},
        layout::caret_screen_rect,
        privacy::{inspect, ScopeHint},
        reserved_edit::SelectionProgress,
        session_gate::{Lease, SessionGate, SessionStamp},
        ActivationRuntime,
    };
    use moxu_ui_spike::{Intent, Model, Orientation, Popup, Stamp};
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };

    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::{
        Foundation::{
            E_INVALIDARG, E_NOTIMPL, E_POINTER, E_UNEXPECTED, HINSTANCE, HWND, LPARAM, POINT, RECT,
            S_OK, WPARAM,
        },
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, IDataObject, CLSCTX_INPROC_SERVER,
            COINIT_APARTMENTTHREADED, FORMATETC,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            TextServices::*,
            WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, DispatchMessageW, GetForegroundWindow, ShowWindow,
                TranslateMessage, MSG, PM_REMOVE, SW_SHOWNOACTIVATE, WINDOW_EX_STYLE, WM_QUIT,
                WS_OVERLAPPEDWINDOW,
            },
        },
    };
    use windows_core::{
        implement, w, Error, IUnknown, Interface, Ref, Result, BOOL, GUID, HRESULT, PCWSTR, PWSTR,
    };

    fn fail(code: HRESULT) -> Error {
        Error::from_hresult(code)
    }
    fn wire<T>(result: std::io::Result<T>) -> Result<T> {
        result.map_err(|_| Error::new(E_UNEXPECTED, "fixture pipe exchange failed"))
    }

    struct Bridge {
        worker: Option<Worker>,
        retained: bool,
        runtime_generation: Option<u32>,
    }

    fn open_bridge() -> Result<Bridge> {
        let mut args = std::env::args().skip(1);
        let Some(mode) = args.next() else {
            return Ok(Bridge {
                worker: None,
                retained: false,
                runtime_generation: None,
            });
        };
        let endpoint = args.next().ok_or_else(|| fail(E_INVALIDARG))?;
        let pid = args
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .ok_or_else(|| fail(E_INVALIDARG))?;
        let runtime_generation = if mode == "retained-runtime" {
            Some(
                args.next()
                    .and_then(|s| s.parse::<u32>().ok())
                    .filter(|&generation| generation != 0)
                    .ok_or_else(|| fail(E_INVALIDARG))?,
            )
        } else {
            None
        };
        let retained = mode == "retained-bridge" || runtime_generation.is_some();
        if (mode != "bridge" && !retained)
            || !endpoint.starts_with(r"\\.\pipe\MoXu-spike-")
            || pid == 0
            || args.next().is_some()
        {
            return Err(fail(E_INVALIDARG));
        }
        // Open during fixture setup, never from a TSF key/edit callback.
        let client = wire(Client::open(&endpoint, pid))?;
        let worker = wire(Worker::spawn_monitored(
            if retained { 2 } else { 1 },
            client,
            Client::exchange,
            Client::check_idle,
        ))?;
        Ok(Bridge {
            worker: Some(worker),
            retained,
            runtime_generation,
        })
    }

    fn unsupported<T>() -> Result<T> {
        Err(fail(E_NOTIMPL))
    }

    #[derive(Default)]
    struct Data {
        text: Vec<u16>,
        selection: TS_SELECTION_ACP,
        layout_rect: Option<RECT>,
        layout_clipped: bool,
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
        window: HWND,
        data: Rc<RefCell<Data>>,
        sink: RefCell<Option<ITextStoreACPSink>>,
        locked: Cell<u32>,
        deny_lock: Rc<Cell<bool>>,
        scope: Option<InputScope>,
        requested_scope: Cell<Option<bool>>,
    }

    // App-owned scope object, returned only from this synthetic store.
    #[implement(ITfInputScope)]
    struct FixtureScope(InputScope);

    impl ITfInputScope_Impl for FixtureScope_Impl {
        fn GetInputScopes(&self, out: *mut *mut InputScope, count: *mut u32) -> Result<()> {
            if out.is_null() || count.is_null() {
                return Err(fail(E_POINTER));
            }
            unsafe {
                *out = std::ptr::null_mut();
                *count = 0;
                let ptr =
                    windows::Win32::System::Com::CoTaskMemAlloc(std::mem::size_of::<InputScope>())
                        .cast::<InputScope>();
                if ptr.is_null() {
                    return Err(fail(windows::Win32::Foundation::E_OUTOFMEMORY));
                }
                ptr.write(self.0);
                *out = ptr;
                *count = 1;
            }
            Ok(())
        }

        fn GetPhrase(&self, _: *mut *mut windows_core::BSTR, _: *mut u32) -> Result<()> {
            unsupported()
        }

        fn GetRegularExpression(&self) -> Result<windows_core::BSTR> {
            unsupported()
        }

        fn GetSRGS(&self) -> Result<windows_core::BSTR> {
            unsupported()
        }

        fn GetXML(&self) -> Result<windows_core::BSTR> {
            unsupported()
        }
    }

    impl MemoryStore_Impl {
        fn request_scope(&self, flags: u32, count: u32, filter: *const GUID) -> Result<()> {
            self.requested_scope.set(None);
            if count > 64 || (count != 0 && filter.is_null()) {
                return Err(fail(E_INVALIDARG));
            }
            if self.scope.is_some()
                && (count == 0
                    || unsafe { std::slice::from_raw_parts(filter, count as usize) }
                        .contains(&GUID_PROP_INPUTSCOPE))
            {
                self.requested_scope
                    .set(Some(flags & TS_ATTR_FIND_WANT_VALUE != 0));
            }
            Ok(())
        }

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
        fn RequestSupportedAttrs(&self, flags: u32, count: u32, filter: *const GUID) -> Result<()> {
            self.request_scope(flags, count, filter)
        }
        fn RequestAttrsAtPosition(
            &self,
            _: i32,
            count: u32,
            filter: *const GUID,
            flags: u32,
        ) -> Result<()> {
            self.request_scope(flags, count, filter)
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
            count: u32,
            attrs: *mut TS_ATTRVAL,
            fetched: *mut u32,
        ) -> Result<()> {
            unsafe { put(fetched, 0)? };
            if count == 0 {
                return Ok(());
            }
            if attrs.is_null() {
                return Err(fail(E_POINTER));
            }
            if let (Some(want_value), Some(scope)) = (self.requested_scope.take(), self.scope) {
                let value = if want_value {
                    let scope: ITfInputScope = FixtureScope(scope).into();
                    VARIANT::from(IUnknown::from(scope))
                } else {
                    VARIANT::default()
                };
                unsafe {
                    put(
                        attrs,
                        TS_ATTRVAL {
                            idAttr: GUID_PROP_INPUTSCOPE,
                            dwOverlapId: 0,
                            varValue: value,
                        },
                    )?;
                    put(fetched, 1)?;
                }
            }
            Ok(())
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
        fn GetTextExt(
            &self,
            _: u32,
            start: i32,
            end: i32,
            rect_out: *mut RECT,
            clipped_out: *mut BOOL,
        ) -> Result<()> {
            self.require(false)?;
            let data = self.data.try_borrow().map_err(|_| fail(E_UNEXPECTED))?;
            data.span(start, end)?;
            let Some(rect) = data.layout_rect else {
                return Err(fail(TS_E_NOLAYOUT));
            };
            unsafe {
                put(rect_out, rect)?;
                put(clipped_out, BOOL(if data.layout_clipped { 1 } else { 0 }))
            }
        }
        fn GetScreenExt(&self, _: u32) -> Result<RECT> {
            unsupported()
        }
        fn GetWnd(&self, _: u32) -> Result<HWND> {
            Ok(self.window)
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

    /// Request a read-only TSF edit session for APIs that require a read cookie.
    fn edit_read(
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
        let hr =
            unsafe { context.RequestEditSession(tid, &session, TF_ES_ASYNCDONTCARE | TF_ES_READ)? };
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

    // The driver is deliberately example-only. Its allow decision is bound
    // to this owned text store; the COM adapter is the shared library sink.
    #[derive(Clone, Copy)]
    enum FixtureAction {
        Edit(Key),
        Commit,
    }

    struct FixtureKeys {
        context: ITfContext,
        tid: u32,
        engine: Rc<Engine>,
        session: Rc<RefCell<InputSession>>,
        slot: Rc<RefCell<Option<Composition>>>,
        focused: Rc<Cell<bool>>,
    }

    impl FixtureKeys {
        fn action(&self, context: &ITfContext, w: WPARAM, l: LPARAM) -> Option<FixtureAction> {
            // lParam=1 is the harness's deliberately restricted event format.
            // This is not a Windows keyboard layout/modifier decoder.
            if !self.focused.get() || context != &self.context || l.0 != 1 {
                return None;
            }
            let session = self.session.try_borrow().ok()?;
            let raw = session.snapshot().raw;
            match w.0 {
                0x41..=0x5a if raw.len() < 64 => Some(FixtureAction::Edit(Key::Character(
                    (w.0 as u8 + 32) as char,
                ))),
                0xbf if raw.len() < 64 => Some(FixtureAction::Edit(Key::Character('/'))),
                8 if !raw.is_empty() => Some(FixtureAction::Edit(Key::Backspace)),
                27 if !raw.is_empty() => Some(FixtureAction::Edit(Key::Escape)),
                13 if !raw.is_empty() => Some(FixtureAction::Commit),
                _ => None,
            }
        }
    }

    impl KeyDriver for FixtureKeys {
        fn revoke(&self) {
            self.focused.set(false);
        }

        fn focus_changed(&self, foreground: bool) -> Result<()> {
            // A focus loss invalidates the selection immediately; the fixture
            // owner, not this callback, must settle any outstanding composition.
            self.focused.set(false);
            self.session
                .borrow_mut()
                .reset(Eligibility::Unknown, InputMode::Auto);
            if foreground {
                if self.slot.borrow().is_some() {
                    return Err(fail(E_UNEXPECTED));
                }
                self.session
                    .borrow_mut()
                    .reset(Eligibility::Allowed, InputMode::Auto);
                self.focused.set(true);
            }
            Ok(())
        }

        fn test_down(&self, context: &ITfContext, w: WPARAM, l: LPARAM) -> Result<bool> {
            // Query only; do not create composition, advance generation or mutate text.
            Ok(self.action(context, w, l).is_some())
        }

        fn down(&self, context: &ITfContext, w: WPARAM, l: LPARAM) -> Result<bool> {
            let Some(action) = self.action(context, w, l) else {
                return Ok(false);
            };
            let ctx = self.context.clone();
            let state = self.session.clone();
            let slot = self.slot.clone();
            let engine = self.engine.clone();
            let focused = self.focused.clone();
            let handled = Rc::new(Cell::new(false));
            let result = handled.clone();
            // The synthetic store grants a synchronous callback in this harness.
            // Never edit or advance session state before the granted callback.
            edit(&self.context, self.tid, move |cookie| {
                let at = unsafe { caret_range(&ctx, cookie) };
                let allowed = at.as_ref().is_ok_and(|at| {
                    focused.get()
                        && unsafe { inspect(&ctx, at, cookie) } != ScopeHint::Restricted
                        && slot
                            .borrow()
                            .as_ref()
                            .is_none_or(|c| unsafe { c.caret_at_end(at, cookie) }.unwrap_or(false))
                });
                if !allowed {
                    focused.set(false);
                    state
                        .borrow_mut()
                        .reset(Eligibility::Unknown, InputMode::Auto);
                    return Ok(());
                }
                let at = at?;
                // Missing metadata is accepted ONLY here, for the private
                // fixture. The shared edit boundary has no bypass of its own.
                let text;
                let intent = match action {
                    FixtureAction::Edit(key) => {
                        if state.borrow_mut().key(key, &engine) != KeyResult::Changed {
                            return Ok(());
                        }
                        text = state.borrow().snapshot().raw;
                        if text.is_empty() {
                            EditIntent::Cancel
                        } else {
                            EditIntent::Update(&text)
                        }
                    }
                    FixtureAction::Commit => {
                        let ready = state.borrow().snapshot();
                        text = state
                            .borrow_mut()
                            .select(ready.revision, 0)
                            .ok_or_else(|| fail(E_UNEXPECTED))?;
                        EditIntent::Commit(&text)
                    }
                };
                // Move the owner out before COM; restore on every result.
                // Reentrant callbacks may revoke focus, but cannot replay.
                let mut current = slot.borrow_mut().take();
                let applied = unsafe {
                    apply_owned(&mut current, &ctx, cookie, intent, || {
                        Ok(focused.get() && inspect(&ctx, &at, cookie) != ScopeHint::Restricted)
                    })
                };
                *slot.borrow_mut() = current;
                if !matches!(applied, Ok(true)) {
                    focused.set(false);
                    state
                        .borrow_mut()
                        .reset(Eligibility::Unknown, InputMode::Auto);
                }
                result.set(applied?);
                Ok(())
            })?;
            Ok(handled.get())
        }
    }

    // Set an ACP selection inside the private synthetic document via TSF,
    // not by mutating the text store's internal selection without notification.
    fn set_fixture_selection(context: &ITfContext, tid: u32, start: i32, len: i32) -> Result<()> {
        let ctx = context.clone();
        edit(context, tid, move |cookie| unsafe {
            let range = ctx.GetStart(cookie)?;
            let acp: ITfRangeACP = range.cast()?;
            acp.SetExtent(start, len)?;
            let selection = TF_SELECTION {
                range: std::mem::ManuallyDrop::new(Some(range)),
                style: TF_SELECTIONSTYLE {
                    ase: TF_AE_END,
                    fInterimChar: BOOL(0),
                },
            };
            let result = ctx.SetSelection(cookie, std::slice::from_ref(&selection));
            drop(std::mem::ManuallyDrop::into_inner(selection.range));
            result
        })
    }

    // Settle initial application/TSF messages before the first composition.
    // The standalone fixture has already exercised its outer message loop;
    // a fresh cross-process child must not postpone that loop until a
    // candidate click. Bounded, no input injection and no driver callback.
    unsafe fn settle_fixture_messages(manager: &ITfThreadMgr) -> Result<u32> {
        let pump: ITfMessagePump = manager.cast()?;
        for count in 0..256 {
            let mut msg = MSG::default();
            let mut available = BOOL(0);
            pump.PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE.0, &mut available)?;
            if !available.as_bool() {
                return Ok(count);
            }
            if msg.message == WM_QUIT {
                return Err(fail(E_UNEXPECTED));
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        Err(Error::new(
            E_UNEXPECTED,
            "fixture startup queue did not settle",
        ))
    }

    // Only this disposable fixture owns the entire thread message queue.
    // Production TSF callbacks must return without a nested wait/pump.
    unsafe fn await_fixture_edit(
        manager: &ITfThreadMgr,
        ticket: &EditTicket,
    ) -> Result<EditStatus> {
        let pump: ITfMessagePump = manager.cast()?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !ticket.retired() && std::time::Instant::now() < deadline {
            let mut msg = MSG::default();
            let mut available = BOOL(0);
            pump.PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE.0, &mut available)?;
            if available.as_bool() {
                if msg.message == WM_QUIT {
                    return Err(fail(E_UNEXPECTED));
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            } else {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        if !ticket.retired() {
            ticket.cancel();
            return Err(fail(E_UNEXPECTED));
        }
        Ok(ticket.status())
    }

    // Only the disposable application owns this outer fixture message loop.
    // The DLL must not nest a wait/pump in a key or edit callback.
    unsafe fn exchange_fixture(
        manager: &ITfThreadMgr,
        worker: &mut Worker,
        stamp: WorkerStamp,
        request: Frame,
        validate: impl Fn() -> Result<bool>,
    ) -> Result<Frame> {
        let pump: ITfMessagePump = manager.cast()?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        if !validate()? {
            worker.invalidate();
            return Err(fail(E_UNEXPECTED));
        }
        wire(worker.submit(stamp, request, deadline))?;
        let mut pending = false;
        loop {
            if !validate()? {
                worker.invalidate();
                return Err(fail(E_UNEXPECTED));
            }
            if let Some(response) = wire(worker.poll(stamp))? {
                if pending {
                    println!("Fixture host serviced nonblocking worker poll before reply: PASS");
                }
                return Ok(response);
            }
            pending = true;
            let mut msg = MSG::default();
            let mut available = BOOL(0);
            pump.PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE.0, &mut available)?;
            if available.as_bool() {
                if msg.message == WM_QUIT {
                    worker.invalidate();
                    return Err(fail(E_UNEXPECTED));
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            } else {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
    }

    unsafe fn exercise_key_callbacks(
        manager: &ITfThreadMgr,
        context: &ITfContext,
        tid: u32,
        data: &Rc<RefCell<Data>>,
        deny_lock: &Rc<Cell<bool>>,
        mut bridge: Option<&mut Worker>,
    ) -> Result<()> {
        let engine = Rc::new(Engine::new(
            Lexicon::from_tsv(include_str!("../../../resources/fixtures/lexicon.tsv"))
                .map_err(|_| fail(E_UNEXPECTED))?,
            &["hello", "test"],
        ));
        let state = Rc::new(RefCell::new(InputSession::default()));
        let slot = Rc::new(RefCell::new(None));
        let focus = Rc::new(Cell::new(false));
        let sink = detached_sink(FixtureKeys {
            context: context.clone(),
            tid,
            engine,
            session: state.clone(),
            slot: slot.clone(),
            focused: focus.clone(),
        });
        let before = String::from_utf16_lossy(&data.borrow().text);
        let down = |vk| sink.OnKeyDown(context, WPARAM(vk), LPARAM(1));
        let test = |vk| sink.OnTestKeyDown(context, WPARAM(vk), LPARAM(1));
        if test(0x41)?.as_bool() || down(0x41)?.as_bool() {
            return Err(fail(E_UNEXPECTED));
        }
        sink.OnSetFocus(true)?;
        let initial = state.borrow().snapshot();
        if !test(0x41)?.as_bool()
            || !test(0x41)?.as_bool()
            || state.borrow().snapshot() != initial
            || String::from_utf16_lossy(&data.borrow().text) != before
        {
            return Err(fail(E_UNEXPECTED));
        }
        deny_lock.set(true);
        let denied = down(0x41);
        deny_lock.set(false);
        if denied.is_ok()
            || state.borrow().snapshot() != initial
            || String::from_utf16_lossy(&data.borrow().text) != before
            || focus.get()
            || test(0x41)?.as_bool()
            || down(0x41)?.as_bool()
        {
            return Err(fail(E_UNEXPECTED));
        }
        // The shared COM sink revokes on every failed dispatch. The
        // private fixture can establish a fresh epoch only because no
        // composition was created and it owns the synthetic store.
        assert!(slot.borrow().is_none());
        sink.OnSetFocus(true)?;
        assert!(test(0x41)?.as_bool());
        println!("Shared COM denied lock revokes old input; explicit fixture focus renewal: PASS");
        for vk in [0x41, 0x55, 0xbf, 8, 0xbf] {
            if !test(vk)?.as_bool() || !down(vk)?.as_bool() {
                return Err(fail(E_UNEXPECTED));
            }
        }
        if String::from_utf16_lossy(&data.borrow().text) != format!("{before}au/")
            || !down(13)?.as_bool()
            || slot.borrow().is_some()
            || !state.borrow().snapshot().raw.is_empty()
        {
            return Err(fail(E_UNEXPECTED));
        }
        let expected = format!("{before}命");
        if String::from_utf16_lossy(&data.borrow().text) != expected {
            return Err(fail(E_UNEXPECTED));
        }
        for vk in [0x4d, 0x49, 27] {
            if !down(vk)?.as_bool() {
                return Err(fail(E_UNEXPECTED));
            }
        }
        if String::from_utf16_lossy(&data.borrow().text) != expected || slot.borrow().is_some() {
            return Err(fail(E_UNEXPECTED));
        }
        // Lose focus with a live composition: callback invalidates, owner cancels
        // under a valid cookie, no stale key or selection can mutate the document.
        if !down(0x41)?.as_bool() {
            return Err(fail(E_UNEXPECTED));
        }
        let stale = state.borrow().snapshot();
        sink.OnSetFocus(false)?;
        let pending_text = data.borrow().text.clone();
        if test(13)?.as_bool()
            || down(13)?.as_bool()
            || down(0x55)?.as_bool()
            || state.borrow_mut().select(stale.revision, 0).is_some()
            || data.borrow().text != pending_text
            || sink.OnSetFocus(true).is_ok()
        {
            return Err(fail(E_UNEXPECTED));
        }
        let saved = slot.clone();
        edit(context, tid, move |cookie| {
            let mut comp = saved
                .borrow_mut()
                .take()
                .ok_or_else(|| fail(E_UNEXPECTED))?;
            comp.cancel(cookie)
        })?;
        if String::from_utf16_lossy(&data.borrow().text) != expected {
            return Err(fail(E_UNEXPECTED));
        }
        sink.OnSetFocus(true)?;
        let cm: ITfCompartmentMgr = context.cast()?;
        let disabled = cm.GetCompartment(&GUID_COMPARTMENT_KEYBOARD_DISABLED)?;
        disabled.SetValue(tid, &VARIANT::from(1i32))?;
        let refused = down(0x41);
        disabled.SetValue(tid, &VARIANT::from(0i32))?;
        cm.ClearCompartment(tid, &GUID_COMPARTMENT_KEYBOARD_DISABLED)?;
        if refused?.as_bool()
            || focus.get()
            || !state.borrow().snapshot().raw.is_empty()
            || String::from_utf16_lossy(&data.borrow().text) != expected
        {
            return Err(fail(E_UNEXPECTED));
        }
        println!("Shared owned edit boundary -> TSF preedit/commit/cancel; test-only purity, denied lock, focus loss and disabled context: PASS");
        // Start the next composition at a nonempty document's actual interior caret.
        set_fixture_selection(context, tid, 1, 0)?;
        sink.OnSetFocus(true)?;
        for vk in [0x41, 0x55, 0xbf, 13] {
            if !down(vk)?.as_bool() {
                return Err(fail(E_UNEXPECTED));
            }
        }
        let mut inserted = expected.encode_utf16().collect::<Vec<_>>();
        inserted.splice(1..1, "命".encode_utf16());
        if data.borrow().text != inserted
            || data.borrow().selection.acpStart != 2
            || data.borrow().selection.acpEnd != 2
        {
            return Err(fail(E_UNEXPECTED));
        }
        // Nonempty selection is never replaced by this prototype.
        set_fixture_selection(context, tid, 1, 1)?;
        sink.OnSetFocus(true)?;
        let selection = data.borrow().selection;
        if down(0x41)?.as_bool()
            || focus.get()
            || !state.borrow().snapshot().raw.is_empty()
            || data.borrow().text != inserted
            || data.borrow().selection.acpStart != selection.acpStart
            || data.borrow().selection.acpEnd != selection.acpEnd
        {
            return Err(fail(E_UNEXPECTED));
        }
        // Move the caret out of an active composition. Reject stale commit and
        // let the private fixture owner end it without changing text.
        set_fixture_selection(context, tid, 2, 0)?;
        sink.OnSetFocus(true)?;
        if !down(0x41)?.as_bool() {
            return Err(fail(E_UNEXPECTED));
        }
        let old = state.borrow().snapshot();
        set_fixture_selection(context, tid, 0, 0)?;
        let pending = data.borrow().text.clone();
        if down(13)?.as_bool()
            || focus.get()
            || data.borrow().text != pending
            || state.borrow_mut().select(old.revision, 0).is_some()
        {
            return Err(fail(E_UNEXPECTED));
        }
        let saved = slot.clone();
        edit(context, tid, move |cookie| unsafe {
            let mut comp = saved
                .borrow_mut()
                .take()
                .ok_or_else(|| fail(E_UNEXPECTED))?;
            comp.commit(cookie)
        })?;
        if data.borrow().text != pending {
            return Err(fail(E_UNEXPECTED));
        }
        println!("Real TSF fixture caret insertion, selection refusal, external caret move invalidation: PASS");
        // Actual HWND backed by this fixture's live core snapshot. The popup
        // returns an index, never arbitrary text; only the host owns the edit.
        set_fixture_selection(context, tid, pending.len() as i32, 0)?;
        sink.OnSetFocus(true)?;
        for vk in [0x4d, 0x49, 0x4e, 0x47] {
            if !down(vk)?.as_bool() {
                return Err(fail(E_UNEXPECTED));
            }
        }
        let popup_stamp = Cell::new(None::<Stamp>);
        let gate = SessionGate::default();
        let _events = if bridge.is_some() {
            Some(gate.subscribe(manager)?)
        } else {
            None
        };
        let bridge_lease = RefCell::new(None::<Lease>);
        let bridge_scope = Cell::new(None::<snapshot_page::Scope>);
        let bridge_deadline = Cell::new(None::<std::time::Instant>);
        let mut popup = Popup::new()?;
        // The synthetic host supplies a screen-coordinate caret rectangle near
        // the work-area edge. This exercises the full TSF -> HWND placement path.
        let work = popup.work_area()?;
        let layout_anchor = RECT {
            left: work.right - 1,
            top: work.bottom - 24,
            right: work.right,
            bottom: work.bottom,
        };
        {
            let mut host = data.borrow_mut();
            host.layout_rect = Some(layout_anchor);
            host.layout_clipped = false;
        }
        let show = |popup: &mut Popup,
                    request_id: u64,
                    pipe: Option<&mut Worker>|
         -> Result<(Stamp, u32)> {
            let snap = state.borrow().snapshot();
            let mut surfaces = snap
                .candidates
                .iter()
                .map(|c| c.surface.clone())
                .collect::<Vec<_>>();
            if let Some(pipe) = pipe {
                // The independent local oracle verifies every wire row and
                // dictionary identity. The actual edit still uses host-owned
                // InputSession, never a surface supplied by the transport.
                use moxu_core::snapshot::{Stamp as CoreStamp, VersionedEngine};
                use std::num::{NonZeroU32, NonZeroU64};
                let scope = snapshot_page::Scope {
                    session: 1,
                    stamp: CoreStamp {
                        revision: NonZeroU64::new(snap.revision)
                            .ok_or_else(|| fail(E_UNEXPECTED))?,
                        generation: NonZeroU32::new(7).unwrap(),
                    },
                    presentation: request_id,
                };
                let begin = snapshot_service::Begin {
                    scope,
                    mode: InputMode::Pinyin,
                    raw: snap.raw.clone(),
                };
                let lease = bridge_lease
                    .borrow()
                    .clone()
                    .ok_or_else(|| fail(E_UNEXPECTED))?;
                let worker_stamp = WorkerStamp {
                    connection: 1,
                    revision: snap.revision,
                    generation: 7,
                };
                let validate = || {
                    Ok(state.borrow().snapshot().revision == snap.revision
                        && lease.focused(manager, context)?)
                };
                let initial_id = request_id
                    .checked_sub(1)
                    .ok_or_else(|| fail(E_UNEXPECTED))?;
                let response = exchange_fixture(
                    manager,
                    pipe,
                    worker_stamp,
                    wire(begin.encode(initial_id))?,
                    validate,
                )?;
                let meta = wire(begin.accept(&response, initial_id))?;
                let lex =
                    Lexicon::from_tsv(include_str!("../../../resources/fixtures/lexicon.tsv"))
                        .map_err(|_| fail(E_UNEXPECTED))?;
                let oracle = VersionedEngine::from_lexicon(scope.stamp.generation, lex, &[]);
                let expected = oracle.query(scope.stamp.revision, &begin.raw, begin.mode);
                let local = expected
                    .page(scope.stamp, 0, 16)
                    .ok_or_else(|| fail(E_UNEXPECTED))?;
                if meta.total as usize != local.total
                    || meta.truncated
                    || local.truncated
                    || meta.rows.len() != 1
                    || &meta.rows[0].candidate != local.items[0].candidate()
                    || meta.rows[0].dictionary_id != local.items[0].dictionary_id()
                {
                    return Err(fail(E_UNEXPECTED));
                }
                let q = snapshot_page::Request {
                    scope,
                    offset: 0,
                    limit: 16,
                };
                let response = exchange_fixture(
                    manager,
                    pipe,
                    worker_stamp,
                    wire(q.encode(request_id))?,
                    validate,
                )?;
                let page = wire(snapshot_page::accept(&response, request_id, q))?;
                if page.total != meta.total
                    || page.truncated != meta.truncated
                    || page.rows.len() != local.items.len()
                    || page.rows.len() != page.total as usize
                    || page.rows.iter().zip(local.items).any(|(a, b)| {
                        &a.candidate != b.candidate() || a.dictionary_id != b.dictionary_id()
                    })
                    || page
                        .rows
                        .iter()
                        .enumerate()
                        .any(|(i, a)| surfaces.get(i) != Some(&a.candidate.surface))
                {
                    return Err(fail(E_UNEXPECTED));
                }
                surfaces.truncate(page.rows.len());
                bridge_scope.set(Some(scope));
            }
            let index = surfaces
                .iter()
                .position(|s| s == "名")
                .ok_or_else(|| fail(E_UNEXPECTED))? as u32;
            if index == 0 {
                return Err(fail(E_UNEXPECTED));
            }
            let stamp = Stamp {
                revision: snap.revision,
                generation: 7,
                request_id,
                offset: 0,
            };
            popup_stamp.set(None);
            let anchor = Rc::new(Cell::new(None::<RECT>));
            let anchor_out = anchor.clone();
            let ctx = context.clone();
            edit_read(context, tid, move |cookie| {
                anchor_out.set(unsafe { caret_screen_rect(&ctx, cookie)? });
                Ok(())
            })
            .map_err(|error| {
                Error::new(
                    error.code(),
                    format!("Popup {request_id} layout read: {error}"),
                )
            })?;
            let model = Model::new(
                stamp,
                surfaces.len() as u32,
                &surfaces,
                Orientation::Horizontal,
            )?;
            if let Some(anchor) = anchor.get() {
                popup.present_at(stamp, model, anchor)?;
                let actual = popup.window_rect()?;
                let work = popup.work_area()?;
                if actual.left < work.left
                    || actual.top < work.top
                    || actual.right > work.right
                    || actual.bottom > work.bottom
                    || !popup.per_monitor_v2()
                    || popup.dpi() == 0
                {
                    return Err(fail(E_UNEXPECTED));
                }
            } else {
                popup.present(stamp, model)?;
            }
            popup_stamp.set(Some(stamp));
            Ok((stamp, index))
        };
        // Both the original synchronous fixture and the queued path consume
        // exactly one host-owned candidate intent; the action checks again under the cookie.
        let prepare = |intent: Intent| -> Option<Box<dyn FnOnce(u32) -> Result<bool>>> {
            if popup_stamp.take() != Some(intent.stamp)
                || !focus.get()
                || intent.stamp.generation != 7
                || intent.stamp.offset != 0
                || intent.stamp.revision != state.borrow().snapshot().revision
            {
                return None;
            }
            let ctx = context.clone();
            let slot = slot.clone();
            let state = state.clone();
            let focus = focus.clone();
            let lease = if intent.stamp.request_id == 5 {
                bridge_lease.borrow().clone()
            } else {
                None
            };
            let manager = manager.clone();
            Some(Box::new(move |cookie| unsafe {
                if let Some(lease) = lease {
                    if !lease.focused(&manager, &ctx)? {
                        return Ok(false);
                    }
                }
                if !focus.get() || intent.stamp.revision != state.borrow().snapshot().revision {
                    return Ok(false);
                }
                let at = caret_range(&ctx, cookie)?;
                if inspect(&ctx, &at, cookie) == ScopeHint::Restricted {
                    return Ok(false);
                }
                let mut owner = slot.borrow_mut();
                let Some(comp) = owner.as_mut() else {
                    return Ok(false);
                };
                if !comp.caret_at_end(&at, cookie)? {
                    return Ok(false);
                }
                let Some(surface) = state
                    .borrow_mut()
                    .select(intent.stamp.revision, intent.absolute_index as usize)
                else {
                    return Ok(false);
                };
                comp.replace(cookie, &surface)?;
                comp.place_caret_at_end(&ctx, cookie)?;
                comp.commit(cookie)?;
                *owner = None;
                Ok(true)
            }))
        };
        let submit = |intent: Intent| -> Result<bool> {
            let Some(action) = prepare(intent) else {
                return Ok(false);
            };
            let done = Rc::new(Cell::new(false));
            let result = done.clone();
            edit(context, tid, move |cookie| {
                result.set(action(cookie)?);
                Ok(())
            })?;
            Ok(done.get())
        };
        let queue = |intent: Intent, selection_id: u64| -> Result<HostEdit> {
            let deadline = if intent.stamp.request_id == 5 && bridge_scope.get().is_some() {
                bridge_deadline.get().ok_or_else(|| fail(E_UNEXPECTED))?
            } else {
                std::time::Instant::now() + std::time::Duration::from_secs(3)
            };
            let action = prepare(intent).ok_or_else(|| fail(E_UNEXPECTED))?;
            HostEdit::request(context, tid, selection_id, deadline, action)
        };
        let (stamp, index) = show(&mut popup, 1, None)?;
        let stale = popup
            .select(stamp, index)
            .ok_or_else(|| fail(E_UNEXPECTED))?;
        if !down(0x47)?.as_bool() {
            return Err(fail(E_UNEXPECTED));
        }
        let changed = state.borrow().snapshot();
        let changed_text = data.borrow().text.clone();
        if submit(stale)?
            || changed != state.borrow().snapshot()
            || changed_text != data.borrow().text
        {
            return Err(fail(E_UNEXPECTED));
        }
        if !down(8)?.as_bool() {
            return Err(fail(E_UNEXPECTED));
        }
        data.borrow_mut().layout_clipped = true;
        let (stamp, index) = show(&mut popup, 2, None)?;
        data.borrow_mut().layout_clipped = false;
        let denied_intent = popup
            .select(stamp, index)
            .ok_or_else(|| fail(E_UNEXPECTED))?;
        let snapshot = state.borrow().snapshot();
        let text = data.borrow().text.clone();
        deny_lock.set(true);
        let denied = submit(denied_intent);
        deny_lock.set(false);
        if denied.is_ok()
            || popup_stamp.get().is_some()
            || state.borrow().snapshot() != snapshot
            || data.borrow().text != text
        {
            return Err(fail(E_UNEXPECTED));
        }
        println!("Async selection fixture: prior stale and denied checks passed");
        let (stamp, index) = show(&mut popup, 3, None)?;
        println!("Async selection fixture: cancellation popup visible");
        let selected = popup
            .fixture_post_click_candidate(stamp, index)
            .ok_or_else(|| fail(E_UNEXPECTED))?;
        println!("Async selection fixture: queued mouse hit resolved");
        let mut cancelled = queue(selected, 3)?;
        assert!(cancelled.take_receipt().is_none());
        println!(
            "Async cancellation initial status: {:?}",
            cancelled.ticket().status()
        );
        if cancelled.ticket().status() != EditStatus::Pending
            || !cancelled.cancel()
            || data.borrow().text != text
            || state.borrow().snapshot() != snapshot
        {
            return Err(fail(E_UNEXPECTED));
        }

        if await_fixture_edit(manager, cancelled.ticket())? != EditStatus::Cancelled
            || data.borrow().text != text
            || state.borrow().snapshot() != snapshot
        {
            return Err(fail(E_UNEXPECTED));
        }
        assert_eq!(
            cancelled.take_receipt(),
            Some(HostReceipt {
                selection_id: 3,
                outcome: HostOutcome::NotApplied,
            })
        );
        assert!(cancelled.take_receipt().is_none());
        println!("Async cancellation before grant and callback retirement: PASS");
        let (stamp, index) = show(&mut popup, 4, None)?;
        let selected = popup
            .fixture_post_click_candidate(stamp, index)
            .ok_or_else(|| fail(E_UNEXPECTED))?;
        let mut stale_focus = queue(selected, 4)?;
        assert!(stale_focus.take_receipt().is_none());
        println!(
            "Async focus initial status: {:?}",
            stale_focus.ticket().status()
        );
        if stale_focus.ticket().status() != EditStatus::Pending {
            return Err(fail(E_UNEXPECTED));
        }
        focus.set(false);
        let outcome = await_fixture_edit(manager, stale_focus.ticket())?;
        println!("Async stale-focus callback outcome: {outcome:?}");
        focus.set(true);
        if outcome != EditStatus::Skipped
            || data.borrow().text != text
            || state.borrow().snapshot() != snapshot
        {
            return Err(fail(E_UNEXPECTED));
        }

        assert_eq!(
            stale_focus.take_receipt(),
            Some(HostReceipt {
                selection_id: 4,
                outcome: HostOutcome::NotApplied,
            })
        );
        assert!(stale_focus.take_receipt().is_none());
        println!("Async stale focus no mutation: PASS");
        if bridge.is_some() {
            let stamp = SessionStamp {
                connection: 1,
                revision: state.borrow().snapshot().revision,
                generation: 7,
            };
            let lease = gate.publish(stamp).ok_or_else(|| fail(E_UNEXPECTED))?;
            if !lease.focused(manager, context)? {
                return Err(fail(E_UNEXPECTED));
            }
            *bridge_lease.borrow_mut() = Some(lease);
        }
        let (stamp, index) = show(&mut popup, 5, bridge.as_deref_mut())?;
        let selected = popup
            .fixture_post_click_candidate(stamp, index)
            .ok_or_else(|| fail(E_UNEXPECTED))?;
        let selection_id = if let Some(pipe) = bridge.as_deref_mut() {
            let choice = snapshot_service::Choice {
                scope: bridge_scope.take().ok_or_else(|| fail(E_UNEXPECTED))?,
                index: selected.absolute_index,
            };
            // Conservative local bound starts before sending the reservation.
            bridge_deadline.set(Some(
                std::time::Instant::now() + std::time::Duration::from_secs(3),
            ));
            bridge_scope.set(Some(choice.scope));
            let lease = bridge_lease
                .borrow()
                .clone()
                .ok_or_else(|| fail(E_UNEXPECTED))?;
            let worker_stamp = WorkerStamp {
                connection: 1,
                revision: stamp.revision,
                generation: stamp.generation,
            };
            let receipt =
                exchange_fixture(manager, pipe, worker_stamp, wire(choice.encode(6))?, || {
                    Ok(state.borrow().snapshot().revision == stamp.revision
                        && lease.focused(manager, context)?)
                })?;
            if wire(selection::Receipt::accept(&receipt, 6, 6))? != selection::Receipt::Reserved {
                return Err(fail(E_UNEXPECTED));
            }
            6
        } else {
            5
        };
        let mut applied = queue(selected, selection_id)?;
        assert!(applied.take_receipt().is_none());
        println!(
            "Async selection initial status: {:?}",
            applied.ticket().status()
        );
        if applied.ticket().status() != EditStatus::Pending
            || data.borrow().text != text
            || state.borrow().snapshot() != snapshot
            || popup.visible()
            || popup.select(stamp, index).is_some()
            || await_fixture_edit(manager, applied.ticket())? != EditStatus::Applied
            || slot.borrow().is_some()
            || !state.borrow().snapshot().raw.is_empty()
            || cancelled.ticket().status() != EditStatus::Cancelled
        {
            return Err(fail(E_UNEXPECTED));
        }
        let mut wanted = pending.clone();
        wanted.extend("名".encode_utf16());
        if data.borrow().text != wanted || data.borrow().selection.acpEnd != wanted.len() as i32 {
            return Err(fail(E_UNEXPECTED));
        }
        // Even a forged duplicate in the owned test process has no pending ticket.
        if submit(Intent {
            stamp,
            absolute_index: index,
        })? || data.borrow().text != wanted
        {
            return Err(fail(E_UNEXPECTED));
        }
        let receipt = applied.take_receipt().ok_or_else(|| fail(E_UNEXPECTED))?;
        assert_eq!(
            receipt,
            HostReceipt {
                selection_id,
                outcome: HostOutcome::Applied
            }
        );
        if let Some(pipe) = bridge {
            let ack = selection::Ack {
                selection_id: receipt.selection_id,
                outcome: match receipt.outcome {
                    HostOutcome::Applied => selection::Outcome::Applied,
                    HostOutcome::NotApplied => selection::Outcome::NotApplied,
                    HostOutcome::Indeterminate => selection::Outcome::Indeterminate,
                },
            };
            // A commit advances/clears the input revision. The receipt reports
            // the old transaction, not a new authorization to edit.
            gate.invalidate();
            let worker_stamp = WorkerStamp {
                connection: 1,
                revision: stamp.revision,
                generation: stamp.generation,
            };
            let recorded =
                exchange_fixture(manager, pipe, worker_stamp, wire(ack.encode(7))?, || {
                    Ok(true)
                })?;
            if wire(selection::Receipt::accept(&recorded, 7, selection_id))?
                != selection::Receipt::Recorded
            {
                return Err(fail(E_UNEXPECTED));
            }
            println!("Actual Q2/P2/C2/A1 nonblocking Worker/Overlapped Pipe -> HWND click -> lease-checked TSF commit -> Applied acknowledgement: PASS");
        }
        assert!(applied.take_receipt().is_none());
        println!("Native HWND queued mouse selection -> asynchronous TSF edit -> 名; cancellation, stale focus, denied/replayed intents: PASS");

        // No write is attempted by these standalone deadline/error probes.
        // The sleep is confined to this disposable fixture, never the DLL.
        let mut expired = HostEdit::request(
            context,
            tid,
            6,
            std::time::Instant::now() + std::time::Duration::from_millis(100),
            |_| panic!("expired callback must not execute"),
        )?;
        std::thread::sleep(std::time::Duration::from_millis(150));
        assert_eq!(
            await_fixture_edit(manager, expired.ticket())?,
            EditStatus::Skipped
        );
        assert_eq!(
            expired.take_receipt(),
            Some(HostReceipt {
                selection_id: 6,
                outcome: HostOutcome::NotApplied,
            })
        );
        assert!(expired.take_receipt().is_none());
        assert_eq!(data.borrow().text, wanted);

        let mut failed = HostEdit::request(
            context,
            tid,
            7,
            std::time::Instant::now() + std::time::Duration::from_secs(3),
            |_| Err(fail(E_UNEXPECTED)),
        )?;
        assert_eq!(
            await_fixture_edit(manager, failed.ticket())?,
            EditStatus::Failed(E_UNEXPECTED)
        );
        assert_eq!(
            failed.take_receipt(),
            Some(HostReceipt {
                selection_id: 7,
                outcome: HostOutcome::Indeterminate,
            })
        );
        assert!(failed.take_receipt().is_none());
        assert_eq!(data.borrow().text, wanted);
        println!("Host outcome one-shot receipt: cancellation, stale focus, actual commit, expired grant, uncertain failure: PASS");

        // The TSF manager asks the host text store for screen coordinates under
        // a read-only cookie. This fixture first has no layout, then supplies
        // deterministic layout metadata, and finally exercises clipped/zero rects.
        {
            let mut host = data.borrow_mut();
            host.layout_rect = None;
            host.layout_clipped = false;
        }
        let no_layout = Rc::new(Cell::new(false));
        let no_layout_result = no_layout.clone();
        let ctx = context.clone();
        edit_read(context, tid, move |cookie| {
            if caret_screen_rect(&ctx, cookie)?.is_some() {
                return Err(fail(E_UNEXPECTED));
            }
            no_layout_result.set(true);
            Ok(())
        })?;
        if !no_layout.get() {
            return Err(fail(E_UNEXPECTED));
        }

        let expected = RECT {
            left: 640,
            top: 480,
            right: 640,
            bottom: 504,
        };
        {
            let mut host = data.borrow_mut();
            host.layout_rect = Some(expected);
            host.layout_clipped = false;
        }
        let actual = Rc::new(Cell::new(None::<RECT>));
        let actual_result = actual.clone();
        let ctx = context.clone();
        edit_read(context, tid, move |cookie| {
            actual_result.set(caret_screen_rect(&ctx, cookie)?);
            Ok(())
        })?;
        if actual.get() != Some(expected) {
            return Err(fail(E_UNEXPECTED));
        }

        data.borrow_mut().layout_clipped = true;
        let clipped = Rc::new(Cell::new(false));
        let clipped_result = clipped.clone();
        let ctx = context.clone();
        edit_read(context, tid, move |cookie| {
            if caret_screen_rect(&ctx, cookie)?.is_none() {
                clipped_result.set(true);
            }
            Ok(())
        })?;
        if !clipped.get() {
            return Err(fail(E_UNEXPECTED));
        }

        {
            let mut host = data.borrow_mut();
            host.layout_rect = Some(RECT::default());
            host.layout_clipped = false;
        }
        let zero = Rc::new(Cell::new(false));
        let zero_result = zero.clone();
        let ctx = context.clone();
        edit_read(context, tid, move |cookie| {
            if caret_screen_rect(&ctx, cookie)?.is_none() {
                zero_result.set(true);
            }
            Ok(())
        })?;
        if !zero.get() {
            return Err(fail(E_UNEXPECTED));
        }
        {
            let mut host = data.borrow_mut();
            host.layout_rect = None;
            host.layout_clipped = false;
        }
        println!(
            "TSF GetTextExt -> PMv2 HWND present_at; clipped layout falls back to pointer: PASS"
        );
        println!("ITfContextView::GetTextExt read-lock screen rect, TS_E_NOLAYOUT, clipped and zero-rect fallback: PASS");
        Ok(())
    }

    // The real TSF document and shared C2/A1 controller, with a disposable
    // local service Session. The fixture alone grants absent scope metadata.
    fn fixture_owned_stage(
        context: &ITfContext,
        tid: u32,
        driver: &HostKeyDriver,
        stage: &'static str,
    ) -> Result<()> {
        let diagnostic = driver.clone();
        edit_read(context, tid, move |cookie| {
            println!("RETAINED_OWNED {stage}={:?}", unsafe {
                diagnostic.fixture_owned_caret(cookie)?
            });
            Ok(())
        })
    }

    unsafe fn exercise_reserved_edit(
        manager: &ITfThreadMgr,
        context: &ITfContext,
        tid: u32,
        data: &Rc<RefCell<Data>>,
        mut remote: Option<Worker>,
        runtime_generation: Option<u32>,
    ) -> Result<()> {
        use moxu_core::snapshot::VersionedEngine;
        use moxu_ipc_spike::query::{
            host_keys::Policy,
            host_query::{HostQuery, Live, Navigation},
            key_ownership::Down,
            key_policy::{Context as KeyContext, Modifiers, Phase, Press, Route},
            settings_binding::{Binding, Store},
            snapshot_service::Session,
        };
        use std::{
            num::{NonZeroU32, NonZeroU64},
            sync::{mpsc, Arc},
            time::{Duration, Instant},
        };
        let remote_only = remote.is_some();
        for scenario in if remote_only { 3..4 } else { 0..5 } {
            let generation = NonZeroU32::new(runtime_generation.unwrap_or(7)).unwrap();
            let settings = Arc::new(Store::default());
            if runtime_generation.is_some() {
                settings
                    .reload_bytes(moxu_ipc_spike::bridge_fixture::RUNTIME_SETTINGS)
                    .map_err(|_| fail(E_UNEXPECTED))?;
            }
            let binding = wire(Binding::capture(settings))?;
            let policy = wire(Policy::from_settings(
                &binding,
                1,
                2,
                u64::from(generation.get()),
            ))?;
            let initial = Live {
                policy,
                revision: NonZeroU64::new(1).unwrap(),
                focused: true,
                eligibility: Eligibility::Allowed,
            };
            let mut service = wire(Session::new(2, generation))?;
            // Synthetic mixed page for the local digit selection only.
            let (lexicon, target) = if scenario == 0 {
                ("pinyin\tming\t命\t100\npinyin\tming\t👩‍⚕️\t90", "👩‍⚕️")
            } else {
                ("pinyin\tming\t命\t100", "命")
            };
            let engine = VersionedEngine::from_lexicon(
                generation,
                Lexicon::from_tsv(lexicon).map_err(|_| fail(E_UNEXPECTED))?,
                &[],
            );
            let (sent, reports) = mpsc::channel();
            let worker = if let Some(worker) = remote.take() {
                worker
            } else {
                wire(Worker::spawn(2, move |frame, _| {
                    if frame.payload.starts_with(b"C2") || frame.payload.starts_with(b"A1") {
                        let (reply, confirmed) = service.control(&frame, Eligibility::Allowed)?;
                        if let Some(event) = confirmed {
                            sent.send(event.outcome)
                                .map_err(|_| std::io::Error::other("fixture report"))?;
                        }
                        Ok(reply)
                    } else {
                        service.dispatch(&frame, Eligibility::Allowed, |begin| {
                            Ok(engine.query(begin.scope.stamp.revision, &begin.raw, begin.mode))
                        })
                    }
                }))?
            };
            let host = wire(HostQuery::new(worker, binding, policy))?;
            let before = data.borrow().text.clone();
            set_fixture_selection(context, tid, before.len() as i32, 0)?;
            let gate = SessionGate::default();
            let controller = HostController::new(host, context.clone(), tid);
            let stamp = SessionStamp {
                connection: 2,
                revision: 1,
                generation: u64::from(generation.get()),
            };
            let lease = gate
                .publish_host(stamp, controller.revoker())
                .ok_or_else(|| fail(E_UNEXPECTED))?;
            let deadline = Instant::now() + Duration::from_secs(2);
            let ctx = context.clone();
            let mgr = manager.clone();
            let initial_lease = lease.clone();
            let authority_checks = Rc::new(Cell::new(0u32));
            let checked = authority_checks.clone();
            let driver = HostKeyDriver::new(
                controller,
                context.clone(),
                tid,
                initial,
                moxu_core::phonetic::ZhuyinLayout::default(),
                move |revision, cookie| {
                    let mut current = Live {
                        revision,
                        ..initial
                    };
                    current.focused = initial_lease.focused(&mgr, &ctx)?;
                    // Fixture-only independent authority for its own store.
                    // Real application admission cannot use missing metadata.
                    if let Some(cookie) = cookie {
                        checked.set(checked.get().saturating_add(1));
                        let at = caret_range(&ctx, cookie)?;
                        if inspect(&ctx, &at, cookie) == ScopeHint::Restricted {
                            current.eligibility = Eligibility::Sensitive;
                        }
                    }
                    Ok(current)
                },
            );
            let sink = detached_sink(driver.clone());
            assert_eq!(driver.tick()?, SelectionProgress::Waiting);
            assert!(driver.visible()?.is_none());
            // Actual current Windows layout decoding, no keyboard injection
            // or layout switching. Require the known CI fixture input.
            let mut final_key_start = Instant::now();
            let mut final_key_done = final_key_start;
            for (vk, scan) in [(0x4d, 0x32), (0x49, 0x17), (0x4e, 0x31), (0x47, 0x22)] {
                let w = WPARAM(vk);
                let flags = (scan << 16) | 1;
                let l = LPARAM(flags);
                let before_key = data.borrow().text.clone();
                final_key_start = Instant::now();
                assert!(sink.OnTestKeyDown(context, w, l)?.as_bool());
                assert!(sink.OnTestKeyDown(context, w, l)?.as_bool());
                assert_eq!(data.borrow().text, before_key);
                assert!(sink.OnKeyDown(context, w, l)?.as_bool());
                let up = LPARAM((flags as u32 | 0xc000_0000) as isize);
                assert!(sink.OnTestKeyUp(context, w, up)?.as_bool());
                assert!(sink.OnKeyUp(context, w, up)?.as_bool());
                assert!(!sink.OnKeyUp(context, w, up)?.as_bool());
                final_key_done = Instant::now();
            }
            let mut expected_preedit = before.clone();
            expected_preedit.extend("ming".encode_utf16());
            assert_eq!(data.borrow().text, expected_preedit);
            if scenario == 4 {
                let (view, _) = loop {
                    assert_eq!(driver.tick()?, SelectionProgress::Waiting);
                    if let Some(visible) = driver.visible()? {
                        break visible;
                    }
                    assert!(Instant::now() < deadline);
                    std::thread::yield_now();
                };
                // Simulate the application/TSF terminating the owned
                // composition while a previously valid page is visible.
                let owner: ITfContextOwnerCompositionServices = context.cast()?;
                owner.TerminateComposition(None::<&ITfCompositionView>)?;
                let after = data.borrow().text.clone();
                assert!(driver.visible()?.is_none());
                assert!(!driver.mouse_down(view.token, view.offset)?);
                assert_eq!(
                    driver.mouse_up(view.token, view.offset)?,
                    Navigation::Ignored
                );
                assert!(!sink
                    .OnTestKeyDown(context, WPARAM(0x4d), LPARAM(0x0032_0001))?
                    .as_bool());
                assert!(!sink
                    .OnKeyDown(context, WPARAM(0x4d), LPARAM(0x0032_0001))?
                    .as_bool());
                assert_eq!(driver.tick()?, SelectionProgress::Retired);
                assert_eq!(data.borrow().text, after);
                assert!(reports.try_recv().is_err());
                gate.invalidate();
                drop(sink);
                let (mut controller, _) = driver.into_controller()?;
                let retire_deadline = Instant::now() + Duration::from_secs(2);
                while !controller.try_reap() {
                    assert!(Instant::now() < retire_deadline);
                    std::thread::yield_now();
                }
                let mut owner = controller
                    .take_retired_composition()
                    .ok_or_else(|| fail(E_UNEXPECTED))?;
                assert!(!owner.is_active());
                edit(context, tid, move |cookie| owner.cancel(cookie))?;
                assert_eq!(data.borrow().text, after);
                println!("Externally terminated preedit hides candidates and rejects stale selection before C2: PASS");
                continue;
            }
            if scenario == 3 {
                // New integrated path keeps the same COM sink and driver
                // throughout query, reservation, deferred edit and A1.
                let (view, surfaces) = loop {
                    assert_eq!(driver.tick()?, SelectionProgress::Waiting);
                    if let Some(visible) = driver.visible()? {
                        break visible;
                    }
                    assert!(Instant::now() < deadline);
                    std::thread::yield_now();
                };
                let candidate_ready = Instant::now();
                let index = view.offset
                    + surfaces
                        .iter()
                        .position(|surface| surface == "命")
                        .ok_or_else(|| fail(E_UNEXPECTED))? as u32;
                let foreground = GetForegroundWindow();
                let mut popup = if remote_only {
                    CandidatePopup::new_owned(driver.clone(), context.GetActiveView()?.GetWnd()?)?
                } else {
                    CandidatePopup::new(driver.clone())?
                };
                let work = popup.fixture_work_area()?;
                let anchor = RECT {
                    left: work.right - 1,
                    top: work.bottom - 24,
                    right: work.right,
                    bottom: work.bottom,
                };
                {
                    let mut store = data.borrow_mut();
                    store.layout_rect = Some(anchor);
                    store.layout_clipped = false;
                }
                let rect = Rc::new(Cell::new(None));
                let out = rect.clone();
                let ctx = context.clone();
                let diagnostic = driver.clone();
                edit_read(context, tid, move |cookie| {
                    out.set(caret_screen_rect(&ctx, cookie)?);
                    if remote_only {
                        println!(
                            "RETAINED_OWNED before_hwnd={:?}",
                            diagnostic.fixture_owned_caret(cookie)?
                        );
                    }
                    Ok(())
                })?;
                assert_eq!(rect.get(), Some(anchor));
                assert!(popup.refresh(rect.get())?);
                assert!(popup.visible());
                let presented = Instant::now();
                // Diagnostic only: includes duplicate test callbacks, key-up,
                // host poll and first HWND construction. No physical key or
                // compositor/pixel visibility measurement, no percentile.
                println!(
                    "HOST_CANDIDATE_TIMING transport={} samples=1 callbacks_us={} ready_us={} first_hwnd_us={} total_us={}",
                    if remote_only { "pipe" } else { "thread" },
                    final_key_done.duration_since(final_key_start).as_micros(),
                    candidate_ready.duration_since(final_key_done).as_micros(),
                    presented.duration_since(candidate_ready).as_micros(),
                    presented.duration_since(final_key_start).as_micros()
                );
                if remote_only {
                    fixture_owned_stage(context, tid, &driver, "shown")?;
                }
                let local = index - view.offset;
                // Queue a click on the old geometry, then lose layout.
                // Republishing must discard that queued mouse input.
                assert!(popup.fixture_queue_click(local));
                assert!(!popup.refresh(None)?);
                assert!(!popup.visible());
                let republish_start = Instant::now();
                assert!(popup.refresh(rect.get())?);
                println!(
                    "HOST_CANDIDATE_REPUBLISH transport={} samples=1 total_us={}",
                    if remote_only { "pipe" } else { "thread" },
                    republish_start.elapsed().as_micros()
                );
                assert_eq!(popup.take_click()?, Navigation::Ignored);
                if remote_only {
                    fixture_owned_stage(context, tid, &driver, "republished")?;
                }
                assert!(popup.fixture_queue_click(local));
                let pump: ITfMessagePump = manager.cast()?;
                loop {
                    let mut msg = MSG::default();
                    let mut available = BOOL(0);
                    pump.PeekMessageW(
                        &mut msg,
                        HWND::default(),
                        0,
                        0,
                        PM_REMOVE.0,
                        &mut available,
                    )?;
                    if available.as_bool() {
                        assert_ne!(msg.message, WM_QUIT);
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    match popup.take_click()? {
                        Navigation::Reserving => break,
                        Navigation::Ignored => {}
                        _ => return Err(fail(E_UNEXPECTED)),
                    }
                    assert!(Instant::now() < deadline);
                    std::thread::yield_now();
                }
                assert!(!popup.visible());
                assert!(driver.visible()?.is_none());
                if remote_only {
                    fixture_owned_stage(context, tid, &driver, "after_click_before_destroy")?;
                    assert_eq!(GetForegroundWindow(), foreground);
                }
                // Retain the hidden, nonactivating HWND through the
                // deferred edit and receipt. Destruction is not part of
                // a candidate-selection transaction.
                // The candidate HWND is gone, but the document geometry is
                // still valid until the deferred edit has retired. Do not
                // introduce an artificial layout loss during the write.
                let before_edit_checks = authority_checks.get();
                let mut last_status = None;
                loop {
                    let status = driver.fixture_edit_status();
                    if remote_only && status.is_some() && status != last_status {
                        println!(
                            "RETAINED_EDIT_STATUS {:?} authority_checks={}",
                            status,
                            authority_checks.get().saturating_sub(before_edit_checks)
                        );
                        last_status = status;
                    }
                    match driver.tick()? {
                        SelectionProgress::Recorded(HostOutcome::Applied) => break,
                        SelectionProgress::Waiting => {}
                        SelectionProgress::Recorded(outcome) => {
                            eprintln!("RETAINED_EDIT_REJECTED {outcome:?}");
                            return Err(fail(E_UNEXPECTED));
                        }
                        SelectionProgress::Retired => return Err(fail(E_UNEXPECTED)),
                    }
                    assert!(Instant::now() < deadline);
                    let mut msg = MSG::default();
                    let mut available = BOOL(0);
                    pump.PeekMessageW(
                        &mut msg,
                        HWND::default(),
                        0,
                        0,
                        PM_REMOVE.0,
                        &mut available,
                    )?;
                    if available.as_bool() {
                        if msg.message == WM_QUIT {
                            return Err(fail(E_UNEXPECTED));
                        }
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    } else {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
                drop(popup);
                data.borrow_mut().layout_rect = None;
                if !remote_only {
                    assert_eq!(reports.try_recv().unwrap(), selection::Outcome::Applied);
                }
                assert!(reports.try_recv().is_err());
                let mut committed = before.clone();
                committed.extend("命".encode_utf16());
                assert_eq!(data.borrow().text, committed);
                assert!(driver.visible()?.is_none());
                // Start another composition in the same epoch; the prior
                // raw must not leak into the new preedit. Then cancel it.
                for (vk, scan) in [(0x4d, 0x32), (0x1b, 0x01)] {
                    let w = WPARAM(vk);
                    let flags = (scan << 16) | 1;
                    let l = LPARAM(flags);
                    assert!(sink.OnTestKeyDown(context, w, l)?.as_bool());
                    assert!(sink.OnKeyDown(context, w, l)?.as_bool());
                    let up = LPARAM((flags as u32 | 0xc000_0000) as isize);
                    assert!(sink.OnKeyUp(context, w, up)?.as_bool());
                    if vk == 0x4d {
                        let mut next = committed.clone();
                        next.extend("m".encode_utf16());
                        assert_eq!(data.borrow().text, next);
                    }
                }
                assert_eq!(data.borrow().text, committed);
                assert!(reports.try_recv().is_err());
                gate.invalidate();
                sink.OnSetFocus(false)?;
                drop(sink);
                let (mut controller, live) = driver.into_controller()?;
                assert_eq!(live.revision.get(), 7);
                let retire_deadline = Instant::now() + Duration::from_secs(2);
                while !controller.try_reap() {
                    assert!(Instant::now() < retire_deadline);
                    std::thread::yield_now();
                }
                assert!(controller.take_retired_composition().is_none());
                println!("HostKeyDriver retained COM sink -> TSF caret/HWND click/C2/async edit/A1 -> fresh preedit/cancel: PASS");
                if remote_only {
                    println!("Retained COM HWND authenticated pipe fixture completed: PASS");
                }
                continue;
            }
            drop(sink);
            let (mut controller, live) = driver.into_controller()?;
            assert_eq!(live.revision.get(), 5);
            println!(
                "HostKeyDriver actual layout -> COM preview/down/up -> owned TSF preedit: PASS"
            );
            let (view, index) = loop {
                controller.poll(live)?;
                if let Some((view, rows)) = controller.visible(live)? {
                    if scenario == 0 {
                        assert!(rows.iter().any(|row| row.candidate.surface == "命"));
                    }
                    let index = rows
                        .iter()
                        .position(|row| row.candidate.surface == target)
                        .ok_or_else(|| fail(E_UNEXPECTED))? as u32
                        + view.offset;
                    break (view, index);
                }
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            };
            // Keep mouse coverage for two scenarios, and exercise the
            // same physical ledger with a real Windows-style digit event.
            if scenario == 0 {
                let layout = moxu_core::phonetic::ZhuyinLayout::default();
                let context = KeyContext {
                    phase: Phase::Selecting,
                    mode: live.policy.mode,
                    layout: &layout,
                    eligibility: live.eligibility,
                    focused: live.focused,
                };
                let digit = index - view.offset + 1;
                assert!((1..=9).contains(&digit));
                let vk = u32::from(b'0') + digit;
                let flags = ((digit + 1) << 16) | 1;
                let translated = char::from_u32(vk);
                let event = PhysicalEvent {
                    vk,
                    flags,
                    press: Press::from_windows_key_down(
                        vk,
                        flags,
                        Modifiers::default(),
                        translated,
                    ),
                };
                let route = Route::Candidate(moxu_ui_spike::navigation::Key::Digit(digit as u8));
                assert_eq!(
                    controller.test_down(live, context, event),
                    Down::Offer(route)
                );
                assert_eq!(
                    controller.test_down(live, context, event),
                    Down::Offer(route)
                );
                assert_eq!(
                    controller.physical_down(live, context, event)?,
                    PhysicalDispatch::Candidate(Navigation::Reserving)
                );
                let repeat_flags = flags | 0x4000_0000;
                let repeated = PhysicalEvent {
                    vk,
                    flags: repeat_flags,
                    press: Press::from_windows_key_down(
                        vk,
                        repeat_flags,
                        Modifiers::default(),
                        translated,
                    ),
                };
                assert_eq!(
                    controller.physical_down(live, context, repeated)?,
                    PhysicalDispatch::Suppressed
                );
                let up = flags | 0xc000_0000;
                assert!(controller.test_up(live, vk, up));
                assert!(controller.test_up(live, vk, up));
                assert!(controller.physical_up(live, vk, up));
                assert!(!controller.physical_up(live, vk, up));
                println!("Unified physical digit ledger: pure preview, one reservation, repeat suppression, one release: PASS");
            } else {
                assert!(controller.mouse_down(live, view.token, index)?);
                assert_eq!(
                    controller.mouse_up(live, view.token, index)?,
                    Navigation::Reserving
                );
            }
            assert!(controller.blocks_input());
            loop {
                controller.poll(live)?;
                let manager = manager.clone();
                let ctx = context.clone();
                let lease = lease.clone();
                if controller.start_selection(live, move |cookie| {
                    let mut current = live;
                    current.focused = lease.focused(&manager, &ctx)?;
                    let at = caret_range(&ctx, cookie)?;
                    if inspect(&ctx, &at, cookie) == ScopeHint::Restricted {
                        current.eligibility = Eligibility::Sensitive;
                    }
                    Ok(current)
                })? {
                    break;
                }
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            let ticket = controller.ticket().ok_or_else(|| fail(E_UNEXPECTED))?;
            assert_eq!(ticket.status(), EditStatus::Pending);
            assert_eq!(controller.poll(live)?, SelectionProgress::Waiting);
            assert!(controller.blocks_input());
            let preedit = data.borrow().text.clone();
            if scenario != 0 {
                // Live snapshot deliberately unchanged. The gate's
                // revocation must itself reach the retained controller.
                if scenario == 1 {
                    gate.invalidate();
                    assert!(!lease.current());
                    assert!(!controller.revoker().current());
                    assert!(gate.publish_host(stamp, controller.revoker()).is_none());
                    println!("Bound host gate revokes deferred edit and cannot revive old controller: PASS");
                } else {
                    controller.revoke();
                    assert!(!controller.try_reap());
                    assert!(controller.blocks_input());
                }
                let ticket = controller.ticket().ok_or_else(|| fail(E_UNEXPECTED))?;
                let expected = if scenario == 1 {
                    EditStatus::Skipped
                } else {
                    EditStatus::Cancelled
                };
                assert_eq!(await_fixture_edit(manager, ticket)?, expected);
                assert_eq!(controller.poll(live)?, SelectionProgress::Retired);
                assert!(controller.blocks_input());
                assert_eq!(data.borrow().text, preedit);
                assert!(reports.try_recv().is_err());
                let retire_deadline = Instant::now() + Duration::from_secs(2);
                while !controller.try_reap() {
                    assert!(Instant::now() < retire_deadline);
                    std::thread::yield_now();
                }
                let mut owner = controller
                    .take_retired_composition()
                    .ok_or_else(|| fail(E_UNEXPECTED))?;
                edit(context, tid, move |cookie| owner.cancel(cookie))?;
                assert_eq!(data.borrow().text, before);
            } else {
                let ticket = controller.ticket().ok_or_else(|| fail(E_UNEXPECTED))?;
                assert_eq!(await_fixture_edit(manager, ticket)?, EditStatus::Applied);
                assert_eq!(controller.poll(live)?, SelectionProgress::Waiting);
                assert!(controller.blocks_input());
                loop {
                    match controller.poll(live)? {
                        SelectionProgress::Recorded(HostOutcome::Applied) => break,
                        SelectionProgress::Waiting => {}
                        _ => return Err(fail(E_UNEXPECTED)),
                    }
                    assert!(Instant::now() < deadline);
                    std::thread::yield_now();
                }
                assert!(!controller.blocks_input());
                assert_eq!(controller.poll(live)?, SelectionProgress::Waiting);
                assert_eq!(reports.try_recv().unwrap(), selection::Outcome::Applied);
                assert!(reports.try_recv().is_err());
                let mut expected = before;
                expected.extend(target.encode_utf16());
                assert_eq!(data.borrow().text, expected);
                println!("Mixed candidate digit commit preserves UTF-16 ZWJ and variation selector: PASS");
            }
            gate.invalidate();
            controller.revoke();
            let deadline = Instant::now() + Duration::from_secs(2);
            while !controller.try_reap() {
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            assert!(controller.take_retired_composition().is_none());
        }
        println!("HostController preedit -> Q2/P2/C2 -> SelectionOwner -> real TSF -> A1; revoke/cancel retain callback through retirement: PASS");
        Ok(())
    }

    unsafe fn exercise_focus_gate(
        manager: &ITfThreadMgr,
        doc: &ITfDocumentMgr,
        context: &ITfContext,
        tid: u32,
        data: &Rc<RefCell<Data>>,
    ) -> Result<()> {
        // This fixture acts as the application, not the text service.
        let other_doc = manager.CreateDocumentMgr()?;
        let store: ITextStoreACP = MemoryStore {
            window: HWND::default(),
            data: Rc::new(RefCell::new(Data::default())),
            sink: RefCell::new(None),
            locked: Cell::new(0),
            deny_lock: Rc::new(Cell::new(false)),
            scope: None,
            requested_scope: Cell::new(None),
        }
        .into();
        let mut other = None;
        let mut owner_cookie = 0;
        other_doc.CreateContext(tid, 0, &store, &mut other, &mut owner_cookie)?;
        let other = other.ok_or_else(|| fail(E_UNEXPECTED))?;
        other_doc.Push(&other)?;
        let result = (|| -> Result<()> {
            manager.SetFocus(doc)?;
            let gate = SessionGate::default();
            let mut events = gate.subscribe(manager)?;
            let stamp = SessionStamp {
                connection: 1,
                revision: 2,
                generation: 7,
            };
            let first = gate.publish(stamp).ok_or_else(|| fail(E_UNEXPECTED))?;
            assert!(first.focused(manager, context)?);
            assert!(!first.focused(manager, &other)?);
            assert!(!first.current());
            let first = gate.publish(stamp).ok_or_else(|| fail(E_UNEXPECTED))?;
            manager.SetFocus(&other_doc)?;
            println!(
                "Synthetic focus event observed before explicit check: {}",
                !first.current()
            );
            assert!(!first.focused(manager, context)?);
            assert!(!first.current());
            manager.SetFocus(doc)?;
            assert!(!first.focused(manager, context)?);

            let lease = gate.publish(stamp).ok_or_else(|| fail(E_UNEXPECTED))?;
            let check = lease.clone();
            let mgr = manager.clone();
            let ctx = context.clone();
            let before = data.borrow().text.clone();
            let mut ticket = HostEdit::request(
                context,
                tid,
                100,
                std::time::Instant::now() + std::time::Duration::from_secs(3),
                move |_| {
                    if !check.focused(&mgr, &ctx)? {
                        return Ok(false);
                    }
                    Err(fail(E_UNEXPECTED))
                },
            )?;
            assert_eq!(ticket.ticket().status(), EditStatus::Pending);
            manager.SetFocus(&other_doc)?;
            assert!(!lease.focused(manager, context)?);
            assert!(!lease.current());
            manager.SetFocus(doc)?;
            let fresh = gate.publish(stamp).ok_or_else(|| fail(E_UNEXPECTED))?;
            assert!(fresh.focused(manager, context)?);
            assert!(!lease.current());
            assert_eq!(
                await_fixture_edit(manager, ticket.ticket())?,
                EditStatus::Skipped
            );
            assert_eq!(
                ticket.take_receipt(),
                Some(HostReceipt {
                    selection_id: 100,
                    outcome: HostOutcome::NotApplied
                })
            );
            assert_eq!(data.borrow().text, before);
            events.detach()?;
            assert!(!fresh.current());
            // This synthetic store has no affirmative input scope.
            // Independent fixture permission cannot override missing metadata.
            use moxu_ipc_spike::query::{
                host_keys::Policy,
                settings_binding::{Binding, Store},
            };
            let binding = wire(Binding::capture(std::sync::Arc::new(Store::default())))?;
            let policy = wire(Policy::from_settings(&binding, 1, 1, 7))?;
            let lease = gate.publish(stamp).ok_or_else(|| fail(E_UNEXPECTED))?;
            let authority = HostAuthority::new(
                manager.clone(),
                context.clone(),
                Some(0),
                lease.clone(),
                binding,
                policy,
                || true,
            );
            let check = lease.clone();
            let ctx = context.clone();
            let before = data.borrow().text.clone();
            edit_read(context, tid, move |cookie| {
                let at = caret_range(&ctx, cookie)?;
                assert_ne!(inspect(&ctx, &at, cookie), ScopeHint::OrdinaryHint);
                assert!(authority.admit(cookie).is_err());
                assert!(!check.current());
                assert!(authority.admit(cookie).is_err());
                Ok(())
            })?;
            assert!(!lease.current());
            assert_eq!(data.borrow().text, before);
            println!("Strict host admission rejects missing scope without editing: PASS");
            println!("Real TSF observed focus mismatch revokes stale epoch after regain; subscription attach/detach: PASS");
            Ok(())
        })();
        let restore = manager.SetFocus(doc);
        let cleanup = other_doc.Pop(TF_POPF_ALL);
        result?;
        restore?;
        cleanup?;
        Ok(())
    }

    // Independent disposable pipe peer, using the same executable only
    // for this fixture. Never launches the registered TIP or user service.
    fn runtime_focus_peer() -> moxu_ipc_spike::server::AnyResult<()> {
        use moxu_core::snapshot::VersionedEngine;
        use moxu_ipc_spike::server::{current_sid, Pipe, NORMAL};
        use std::{io, num::NonZeroU32};

        let mut args = std::env::args().skip(2);
        let endpoint = args.next().ok_or("missing endpoint")?;
        let peer: u32 = args.next().ok_or("missing peer")?.parse()?;
        let session = if endpoint == format!(r"\\.\pipe\MoXu-spike-runtime-{peer}-8") {
            8
        } else if endpoint == format!(r"\\.\pipe\MoXu-spike-runtime-{peer}-9") {
            9
        } else if endpoint == format!(r"\\.\pipe\MoXu-spike-runtime-{peer}-10") {
            10
        } else if endpoint == format!(r"\\.\pipe\MoXu-spike-runtime-{peer}-11") {
            11
        } else if endpoint == format!(r"\\.\pipe\MoXu-spike-runtime-{peer}-12") {
            12
        } else {
            return Err("invalid runtime focus endpoint".into());
        };
        if peer == 0 || args.next().is_some() {
            return Err("invalid runtime focus fixture".into());
        }
        let mut pipe = Pipe::create(&endpoint, &current_sid()?)?;
        pipe.connect()?;
        pipe.verify_client(peer)?;
        let generation = NonZeroU32::new(7).unwrap();
        let engine = VersionedEngine::from_lexicon(
            generation,
            Lexicon::from_tsv("pinyin\tming\t命\t100")?,
            &[],
        );
        let mut session = snapshot_service::Session::new(session, generation)?;
        loop {
            pipe.reset_deadline(NORMAL);
            let frame = match Frame::read_from(&mut pipe) {
                Ok(frame) => frame,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::BrokenPipe | io::ErrorKind::UnexpectedEof
                    ) =>
                {
                    return Ok(());
                }
                Err(error) => return Err(error.into()),
            };
            let reply = if frame.payload.starts_with(b"C2") || frame.payload.starts_with(b"A1") {
                let (reply, confirmed) = session.control(&frame, Eligibility::Allowed)?;
                if let Some(confirmed) = confirmed {
                    assert_eq!(confirmed.outcome, selection::Outcome::Applied);
                    println!("Strict attachment peer received Applied: PASS");
                }
                reply
            } else {
                session.dispatch(&frame, Eligibility::Allowed, |begin| {
                    Ok(engine.query(begin.scope.stamp.revision, &begin.raw, begin.mode))
                })?
            };
            reply.write_to(&mut pipe)?;
        }
    }

    fn focus_worker(connection: u64) -> Result<(ActivationRuntime, Worker)> {
        use std::{
            process::Command,
            time::{Duration, Instant},
        };

        let executable = wire(std::env::current_exe())?;
        let mut runtime = wire(ActivationRuntime::spawn(
            connection,
            move |id| id == connection,
            move |id| {
                let endpoint = format!(r"\\.\pipe\MoXu-spike-runtime-{}-{id}", std::process::id());
                let mut command = Command::new(&executable);
                command
                    .arg("runtime-focus-peer")
                    .arg(&endpoint)
                    .arg(std::process::id().to_string());
                Ok((command, endpoint))
            },
        ))?;
        let deadline = Instant::now() + Duration::from_secs(7);
        let worker = loop {
            if let Some(worker) = wire(runtime.try_take_worker())? {
                break worker;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        };
        Ok((runtime, worker))
    }

    fn exercise_transport_identity(
        context: &ITfContext,
        tid: u32,
        data: &Rc<RefCell<Data>>,
    ) -> Result<()> {
        use moxu_ipc_spike::{
            query::{
                host_keys::Policy,
                host_query::HostQuery,
                settings_binding::{Binding, Store},
            },
            supervisor::RuntimeState,
        };
        use std::{
            sync::{mpsc, Arc},
            time::{Duration, Instant},
        };

        let before = data.borrow().text.clone();
        let stamp = SessionStamp {
            connection: 8,
            revision: 1,
            generation: 7,
        };
        let settings = Arc::new(Store::default());
        let binding = wire(Binding::capture(settings.clone()))?;
        let policy = wire(Policy::from_settings(
            &binding,
            1,
            stamp.connection,
            stamp.generation,
        ))?;
        let (sent, observed) = mpsc::channel();
        let local = || -> Result<HostController> {
            let sent = sent.clone();
            let worker = wire(Worker::spawn(stamp.connection, move |_, _| {
                let _ = sent.send(());
                Err(std::io::ErrorKind::InvalidData.into())
            }))?;
            let host = wire(HostQuery::new(worker, binding.clone(), policy))?;
            Ok(HostController::new(host, context.clone(), tid))
        };
        let gate = SessionGate::default();
        for stale in [
            SessionStamp {
                connection: 7,
                ..stamp
            },
            SessionStamp {
                generation: 6,
                ..stamp
            },
        ] {
            let mut host = local()?;
            assert!(host.revoker().current());
            assert!(gate.publish_host(stale, host.revoker()).is_none());
            assert!(host.blocks_input());
            let end = Instant::now() + Duration::from_secs(2);
            while !host.try_reap() {
                assert!(Instant::now() < end);
                std::thread::yield_now();
            }
        }

        // Both endpoints are live with identical numeric identity. Only the
        // supervised one is covered by this stop handle.
        let (mut runtime, mut supervised) = focus_worker(stamp.connection)?;
        let stop = runtime.stop_handle().ok_or_else(|| fail(E_UNEXPECTED))?;
        let mut other = local()?;
        assert_eq!(supervised.connection(), stamp.connection);
        assert!(stop.current() && other.revoker().current());
        assert!(gate
            .publish_runtime(stamp, other.revoker(), stop.clone())
            .is_none());
        assert!(!stop.current() && !supervised.health().current());
        assert!(!other.revoker().current() && other.blocks_input());
        assert!(other.ticket().is_none());
        let end = Instant::now() + Duration::from_secs(7);
        while !runtime.reap() || !supervised.reap() || !other.try_reap() {
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(runtime.state(), RuntimeState::Stopped);
        assert!(runtime.try_take_worker().is_err());

        let mut host = local()?;
        let lease = gate
            .publish_host(stamp, host.revoker())
            .ok_or_else(|| fail(E_UNEXPECTED))?;
        assert!(lease.current());
        assert!(settings
            .reload_bytes(moxu_ipc_spike::bridge_fixture::RUNTIME_SETTINGS)
            .unwrap());
        assert!(!lease.current() && !host.revoker().current());
        let end = Instant::now() + Duration::from_secs(2);
        while !host.try_reap() {
            assert!(Instant::now() < end);
            std::thread::yield_now();
        }
        assert!(observed.try_recv().is_err());
        assert_eq!(data.borrow().text, before);
        println!("Exact transport rejects same-ID foreign Worker, stale session/generation and settings: PASS");
        Ok(())
    }

    unsafe fn exercise_runtime_focus(
        manager: &ITfThreadMgr,
        context: &ITfContext,
        tid: u32,
        data: &Rc<RefCell<Data>>,
    ) -> Result<()> {
        use moxu_ipc_spike::{
            query::{
                host_keys::Policy,
                host_query::{HostQuery, Live},
                settings_binding::{Binding, Store},
            },
            supervisor::RuntimeState,
        };
        use std::{
            num::NonZeroU64,
            sync::Arc,
            time::{Duration, Instant},
        };

        let (mut runtime, worker) = focus_worker(9)?;
        let health = worker.health();
        let stop = runtime.stop_handle().ok_or_else(|| fail(E_UNEXPECTED))?;
        let settings = Arc::new(Store::default());
        settings
            .reload_bytes(moxu_ipc_spike::bridge_fixture::RUNTIME_SETTINGS)
            .map_err(|_| fail(E_UNEXPECTED))?;
        let binding = wire(Binding::capture(settings))?;
        let policy = wire(Policy::from_settings(&binding, 1, 9, 7))?;
        let live = Live {
            policy,
            revision: NonZeroU64::new(1).unwrap(),
            focused: true,
            eligibility: Eligibility::Allowed,
        };
        let mut host = wire(HostQuery::new(worker, binding, policy))?;
        let deadline = Instant::now() + Duration::from_secs(2);
        wire(host.update(live, "ming", deadline))?;
        loop {
            wire(host.poll(live))?;
            if let Some((_, rows)) = wire(host.visible(live))? {
                assert_eq!(rows[0].candidate.surface, "命");
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        let mut controller = HostController::new(host, context.clone(), tid);
        let gate = SessionGate::default();
        let mut events = gate.subscribe(manager)?;
        let sink = gate.passive_key_sink();
        let stamp = SessionStamp {
            connection: 9,
            revision: 1,
            generation: 7,
        };
        let revoker = controller.revoker();
        let lease = gate
            .publish_runtime(stamp, revoker.clone(), stop.clone())
            .ok_or_else(|| fail(E_UNEXPECTED))?;
        assert!(lease.focused(manager, context)?);
        assert!(revoker.current() && stop.current() && health.current());
        let before = data.borrow().text.clone();
        let check = lease.clone();
        let mgr = manager.clone();
        let ctx = context.clone();
        let mut ticket = HostEdit::request(
            context,
            tid,
            109,
            Instant::now() + Duration::from_secs(3),
            move |_| {
                if !check.focused(&mgr, &ctx)? {
                    return Ok(false);
                }
                Err(fail(E_UNEXPECTED))
            },
        )?;
        assert_eq!(ticket.ticket().status(), EditStatus::Pending);
        // Invoke the real COM passive sink interface in the synthetic host,
        // independently of unreliable OS event delivery in headless CI.
        sink.OnSetFocus(false)?;
        assert!(!lease.current() && !revoker.current());
        assert!(!stop.current() && !health.current());
        assert!(controller.blocks_input());
        assert!(controller.visible(live)?.is_none());
        assert!(gate.publish_runtime(stamp, revoker, stop).is_none());
        assert_eq!(
            await_fixture_edit(manager, ticket.ticket())?,
            EditStatus::Skipped
        );
        assert_eq!(
            ticket.take_receipt(),
            Some(HostReceipt {
                selection_id: 109,
                outcome: HostOutcome::NotApplied
            })
        );
        assert_eq!(data.borrow().text, before);
        gate.close();
        events.detach()?;
        let end = Instant::now() + Duration::from_secs(7);
        loop {
            let runtime_done = runtime.reap();
            let host_done = controller.try_reap();
            if runtime_done && host_done {
                break;
            }
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(runtime.state(), RuntimeState::Stopped);
        println!(
            "Synthetic COM focus callback -> Runtime stop -> skipped edit and joined worker: PASS"
        );
        Ok(())
    }

    unsafe fn exercise_attachment_denial(
        manager: &ITfThreadMgr,
        context: &ITfContext,
        tid: u32,
        data: &Rc<RefCell<Data>>,
    ) -> Result<()> {
        use moxu_ipc_spike::query::settings_binding::{Binding, LaunchAuthority, Store};
        use std::{
            process::Command,
            sync::Arc,
            time::{Duration, Instant},
        };

        let settings = Arc::new(Store::default());
        let binding = wire(Binding::capture(settings.clone()))?;
        let consent = wire(LaunchAuthority::issue(binding.clone(), 10, 10, true))?;
        let executable = wire(std::env::current_exe())?;
        let mut attachment = HostAttachment::start(
            HostTarget {
                manager: manager.clone(),
                context: context.clone(),
                client_id: tid,
                activation_flags: Some(0),
                stamp: SessionStamp {
                    connection: 10,
                    revision: 1,
                    generation: 7,
                },
                epoch: 1,
                layout: moxu_core::phonetic::ZhuyinLayout::default(),
            },
            binding,
            consent,
            || true,
            move |id| {
                let endpoint = format!(r"\\.\pipe\MoXu-spike-runtime-{}-{id}", std::process::id());
                let mut command = Command::new(&executable);
                command
                    .arg("runtime-focus-peer")
                    .arg(&endpoint)
                    .arg(std::process::id().to_string());
                Ok((command, endpoint))
            },
        )?;
        let end = Instant::now() + Duration::from_secs(7);
        while !attachment.poll_handoff()? {
            assert!(attachment.key_sink().is_none());
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(attachment.state(), AttachmentState::AwaitingAdmission);
        assert!(attachment.key_sink().is_none());
        let attachment = Rc::new(RefCell::new(attachment));
        let pending = attachment.clone();
        let before = data.borrow().text.clone();
        edit_read(context, tid, move |cookie| {
            let mut pending = pending.borrow_mut();
            assert!(pending.admit(cookie).is_err());
            assert_eq!(pending.state(), AttachmentState::Retiring);
            assert!(pending.key_sink().is_none());
            Ok(())
        })?;
        let end = Instant::now() + Duration::from_secs(7);
        loop {
            if let Some(composition) = attachment.borrow_mut().poll_retirement()? {
                assert!(composition.is_none());
                break;
            }
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(attachment.borrow().state(), AttachmentState::Retired);
        assert!(attachment.borrow().key_sink().is_none());
        assert_eq!(data.borrow().text, before);
        println!(
            "HostAttachment: Ready without admission remains passive; denied cookie retires: PASS"
        );

        fn launch(id: u64) -> std::io::Result<(Command, String)> {
            let endpoint = format!(r"\\.\pipe\MoXu-spike-runtime-{}-{id}", std::process::id());
            let mut command = Command::new(std::env::current_exe()?);
            command
                .arg("runtime-focus-peer")
                .arg(&endpoint)
                .arg(std::process::id().to_string());
            Ok((command, endpoint))
        }
        let target = |connection, epoch| HostTarget {
            manager: manager.clone(),
            context: context.clone(),
            client_id: tid,
            activation_flags: Some(0),
            stamp: SessionStamp {
                connection,
                revision: 1,
                generation: 7,
            },
            epoch,
            layout: moxu_core::phonetic::ZhuyinLayout::default(),
        };
        let old = wire(Binding::capture(settings.clone()))?;
        let consent = wire(LaunchAuthority::issue(old.clone(), 12, 12, true))?;
        assert!(attachment
            .borrow_mut()
            .rebuild(
                target(12, 2),
                old,
                consent,
                || true,
                |_| { panic!("unchanged settings must not launch") }
            )
            .is_err());
        settings
            .reload_bytes(moxu_ipc_spike::bridge_fixture::RUNTIME_SETTINGS)
            .map_err(|_| fail(E_UNEXPECTED))?;
        let binding = wire(Binding::capture(settings.clone()))?;
        let consent = wire(LaunchAuthority::issue(binding.clone(), 10, 10, true))?;
        assert!(attachment
            .borrow_mut()
            .rebuild(
                target(10, 2),
                binding.clone(),
                consent,
                || true,
                |_| { panic!("retired identity must not launch") }
            )
            .is_err());
        let consent = wire(LaunchAuthority::issue(binding.clone(), 12, 12, true))?;
        attachment
            .borrow_mut()
            .rebuild(target(12, 2), binding, consent, || true, launch)?;
        let end = Instant::now() + Duration::from_secs(7);
        while !attachment.borrow_mut().poll_handoff()? {
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            attachment.borrow().state(),
            AttachmentState::AwaitingAdmission
        );
        assert!(attachment.borrow().key_sink().is_none());
        let changed = std::str::from_utf8(moxu_ipc_spike::bridge_fixture::RUNTIME_SETTINGS)
            .unwrap()
            .replace("page_size = 9", "page_size = 6");
        settings
            .reload_bytes(changed.as_bytes())
            .map_err(|_| fail(E_UNEXPECTED))?;
        assert!(!attachment.borrow_mut().poll_settings());
        assert_eq!(attachment.borrow().state(), AttachmentState::Retiring);
        let end = Instant::now() + Duration::from_secs(7);
        loop {
            if let Some(composition) = attachment.borrow_mut().poll_retirement()? {
                assert!(composition.is_none());
                break;
            }
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(attachment.borrow().key_sink().is_none());
        assert_eq!(data.borrow().text, before);
        println!("Settings rebuild: new identity, new admission, stale snapshot retirement: PASS");

        // Independent policy can disappear while setup is in the factory,
        // even with live settings and unchanged TSF focus. Never spawn.
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            mpsc,
        };
        let binding = wire(Binding::capture(settings))?;
        let consent = wire(LaunchAuthority::issue(binding.clone(), 13, 13, true))?;
        let permit = consent.permit();
        let allowed = Arc::new(AtomicBool::new(true));
        let policy = allowed.clone();
        let (entered, waiting) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        attachment.borrow_mut().rebuild(
            target(13, 3),
            binding,
            consent,
            move || policy.load(Ordering::Acquire),
            move |id| {
                entered.send(()).unwrap();
                blocked.recv_timeout(Duration::from_secs(3)).unwrap();
                Ok((
                    Command::new("must-not-launch-without-permission"),
                    format!(r"\\.\pipe\MoXu-spike-runtime-denied-{id}"),
                ))
            },
        )?;
        waiting.recv_timeout(Duration::from_secs(2)).unwrap();
        allowed.store(false, Ordering::Release);
        release.send(()).unwrap();
        let end = Instant::now() + Duration::from_secs(7);
        while permit.current(13) {
            assert!(Instant::now() < end);
            std::thread::yield_now();
        }
        allowed.store(true, Ordering::Release);
        assert!(!attachment.borrow_mut().poll_settings());
        while attachment.borrow_mut().poll_retirement()?.is_none() {
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(attachment.borrow().state(), AttachmentState::Retired);
        assert_eq!(data.borrow().text, before);
        println!("Independent permission withdrawn during launch prevents spawn and revival: PASS");
        Ok(())
    }

    // This is a separate app-owned document with affirmative metadata.
    // No production authority is overridden, even on headless runners.
    unsafe fn exercise_attachment_positive(
        manager: &ITfThreadMgr,
        original_doc: &ITfDocumentMgr,
        tid: u32,
    ) -> Result<()> {
        use moxu_ipc_spike::query::settings_binding::{Binding, LaunchAuthority, Store};
        use std::{
            process::Command,
            sync::Arc,
            time::{Duration, Instant},
        };

        struct Window(HWND);
        impl Drop for Window {
            fn drop(&mut self) {
                let _ = unsafe { DestroyWindow(self.0) };
            }
        }
        let window = Window(CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!("MoXu strict scope fixture"),
            WS_OVERLAPPEDWINDOW,
            32,
            32,
            480,
            200,
            None,
            None,
            Some(HINSTANCE(GetModuleHandleW(None)?.0)),
            None,
        )?);
        let doc = manager.CreateDocumentMgr()?;
        let data = Rc::new(RefCell::new(Data::default()));
        let store: ITextStoreACP = MemoryStore {
            window: window.0,
            data: data.clone(),
            sink: RefCell::new(None),
            locked: Cell::new(0),
            deny_lock: Rc::new(Cell::new(false)),
            scope: Some(IS_TEXT),
            requested_scope: Cell::new(None),
        }
        .into();
        let mut context = None;
        let mut owner_cookie = 0;
        doc.CreateContext(tid, 0, &store, &mut context, &mut owner_cookie)?;
        let context = context.ok_or_else(|| fail(E_UNEXPECTED))?;
        doc.Push(&context)?;
        let result = (|| -> Result<()> {
            manager.SetFocus(&doc)?;
            let cm: ITfCompartmentMgr = context.cast()?;
            for guid in [
                GUID_COMPARTMENT_KEYBOARD_DISABLED,
                GUID_COMPARTMENT_EMPTYCONTEXT,
            ] {
                cm.GetCompartment(&guid)?
                    .SetValue(tid, &VARIANT::from(0i32))?;
            }
            let ctx = context.clone();
            edit_read(&context, tid, move |cookie| {
                let at = caret_range(&ctx, cookie)?;
                assert_eq!(inspect(&ctx, &at, cookie), ScopeHint::OrdinaryHint);
                Ok(())
            })?;
            println!("App-owned TSF InputScope and explicit ordinary metadata: PASS");
            if !HostAuthority::environment_candidate(manager, Some(0)) {
                println!(
                    "Strict attachment positive edit: PENDING (desktop or activation metadata)"
                );
                return Ok(());
            }
            let settings = Arc::new(Store::default());
            settings
                .reload_bytes(moxu_ipc_spike::bridge_fixture::RUNTIME_SETTINGS)
                .map_err(|_| fail(E_UNEXPECTED))?;
            let binding = wire(Binding::capture(settings))?;
            let consent = wire(LaunchAuthority::issue(binding.clone(), 11, 11, true))?;
            let executable = wire(std::env::current_exe())?;
            let mut attachment = HostAttachment::start(
                HostTarget {
                    manager: manager.clone(),
                    context: context.clone(),
                    client_id: tid,
                    activation_flags: Some(0),
                    stamp: SessionStamp {
                        connection: 11,
                        revision: 1,
                        generation: 7,
                    },
                    epoch: 1,
                    layout: moxu_core::phonetic::ZhuyinLayout::default(),
                },
                binding,
                consent,
                || true,
                move |id| {
                    let endpoint =
                        format!(r"\\.\pipe\MoXu-spike-runtime-{}-{id}", std::process::id());
                    let mut command = Command::new(&executable);
                    command
                        .arg("runtime-focus-peer")
                        .arg(&endpoint)
                        .arg(std::process::id().to_string());
                    Ok((command, endpoint))
                },
            )?;
            let end = Instant::now() + Duration::from_secs(7);
            while !attachment.poll_handoff()? {
                assert!(Instant::now() < end);
                std::thread::sleep(Duration::from_millis(10));
            }
            let attachment = Rc::new(RefCell::new(attachment));
            let pending = attachment.clone();
            edit_read(&context, tid, move |cookie| {
                pending.borrow_mut().admit(cookie)
            })?;
            assert_eq!(attachment.borrow().state(), AttachmentState::Active);
            let sink = attachment
                .borrow()
                .key_sink()
                .ok_or_else(|| fail(E_UNEXPECTED))?;
            attachment.borrow_mut().open_popup(window.0)?;
            for (vk, scan) in [(0x4d, 0x32), (0x49, 0x17), (0x4e, 0x31), (0x47, 0x22)] {
                let w = WPARAM(vk);
                let flags = (scan << 16) | 1;
                let l = LPARAM(flags);
                assert!(sink.OnTestKeyDown(&context, w, l)?.as_bool());
                assert!(sink.OnKeyDown(&context, w, l)?.as_bool());
                let up = LPARAM((flags as u32 | 0xc000_0000) as isize);
                assert!(sink.OnKeyUp(&context, w, up)?.as_bool());
            }
            assert_eq!(
                data.borrow().text,
                "ming".encode_utf16().collect::<Vec<_>>()
            );
            // Geometry is application-owned fixture data. No pointer fallback.
            let anchor = Some(RECT {
                left: 64,
                top: 64,
                right: 65,
                bottom: 84,
            });
            let end = Instant::now() + Duration::from_secs(2);
            loop {
                attachment.borrow_mut().tick(anchor)?;
                if attachment.borrow().popup_visible() {
                    break;
                }
                assert!(Instant::now() < end);
                std::thread::yield_now();
            }
            let w = WPARAM(0x0d);
            let l = LPARAM(0x001c_0001);
            assert!(sink.OnTestKeyDown(&context, w, l)?.as_bool());
            assert!(sink.OnKeyDown(&context, w, l)?.as_bool());
            let end = Instant::now() + Duration::from_secs(3);
            loop {
                settle_fixture_messages(manager)?;
                let progress = attachment.borrow_mut().tick(anchor)?;
                if progress == SelectionProgress::Recorded(HostOutcome::Applied) {
                    break;
                }
                assert!(Instant::now() < end);
                std::thread::yield_now();
            }
            assert_eq!(data.borrow().text, "命".encode_utf16().collect::<Vec<_>>());
            sink.OnSetFocus(false)?;
            attachment.borrow_mut().retire();
            let end = Instant::now() + Duration::from_secs(7);
            loop {
                if let Some(composition) = attachment.borrow_mut().poll_retirement()? {
                    assert!(composition.is_none());
                    break;
                }
                assert!(Instant::now() < end);
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(attachment.borrow().key_sink().is_none());
            assert!(!sink.OnTestKeyDown(&context, w, l)?.as_bool());
            println!("Strict attachment positive edit and retirement: PASS");
            Ok(())
        })();
        let restore = manager.SetFocus(original_doc);
        let cleanup = doc.Pop(TF_POPF_ALL);
        result?;
        restore?;
        cleanup?;
        Ok(())
    }

    pub fn run() -> Result<()> {
        if std::env::args().nth(1).as_deref() == Some("runtime-focus-peer") {
            return runtime_focus_peer().map_err(|_| fail(E_UNEXPECTED));
        }
        let mut bridge = open_bridge()?;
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
            // A fresh retained child models an application with a real
            // top-level window. Do not activate another application or
            // change system focus policy. The ordinary fixture remains
            // unchanged and exercises the windowless synthetic store.
            struct FixtureWindow(HWND);
            impl Drop for FixtureWindow {
                fn drop(&mut self) {
                    if !self.0.is_invalid() {
                        let _ = unsafe { DestroyWindow(self.0) };
                    }
                }
            }
            let window = FixtureWindow(if bridge.retained {
                let hwnd = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("STATIC"),
                    w!("MoXu disposable TSF host"),
                    WS_OVERLAPPEDWINDOW,
                    32,
                    32,
                    480,
                    200,
                    None,
                    None,
                    Some(HINSTANCE(GetModuleHandleW(None)?.0)),
                    None,
                )?;
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                hwnd
            } else {
                HWND::default()
            });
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
                layout_rect: None,
                layout_clipped: false,
            }));
            let deny_lock = Rc::new(Cell::new(false));
            let store: ITextStoreACP = MemoryStore {
                window: window.0,
                data: data.clone(),
                sink: RefCell::new(None),
                locked: Cell::new(0),
                deny_lock: deny_lock.clone(),
                scope: None,
                requested_scope: Cell::new(None),
            }
            .into();
            let mut context = None;
            let mut owner_cookie = 0;
            doc.CreateContext(tid, 0, &store, &mut context, &mut owner_cookie)?;
            let context = context.ok_or_else(|| fail(E_UNEXPECTED))?;
            doc.Push(&context)?;
            let result = (|| -> Result<()> {
                if bridge.retained {
                    manager.SetFocus(&doc)?;
                    // Initialize the fresh synthetic context exactly as
                    // in the ordinary regression path. No privacy bypass
                    // is granted to an actual application.
                    let cm: ITfCompartmentMgr = context.cast()?;
                    cm.GetCompartment(&GUID_COMPARTMENT_KEYBOARD_DISABLED)?
                        .SetValue(tid, &VARIANT::from(0i32))?;
                    let ctx = context.clone();
                    edit_read(&context, tid, move |cookie| {
                        let at = caret_range(&ctx, cookie)?;
                        if inspect(&ctx, &at, cookie) != ScopeHint::Unknown {
                            return Err(fail(E_UNEXPECTED));
                        }
                        Ok(())
                    })?;
                    let drained = settle_fixture_messages(&manager)?;
                    // Revalidate the actual focused context after startup
                    // messages, before any input or lease publication.
                    let top = manager.GetFocus()?.GetTop()?;
                    let actual: IUnknown = top.cast()?;
                    let expected: IUnknown = context.cast()?;
                    assert!(actual == expected);
                    assert_eq!(context.GetActiveView()?.GetWnd()?, window.0);
                    println!("RETAINED_FRESH_CONTEXT_READY drained={drained} owned_hwnd=true");
                    return exercise_reserved_edit(
                        &manager,
                        &context,
                        tid,
                        &data,
                        bridge.worker.take(),
                        bridge.runtime_generation,
                    );
                }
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
                // The fixture acts as the application and owns document focus.
                if bridge.worker.is_some() {
                    manager.SetFocus(&doc)?;
                }
                exercise_key_callbacks(
                    &manager,
                    &context,
                    tid,
                    &data,
                    &deny_lock,
                    bridge.worker.as_mut(),
                )?;
                manager.SetFocus(&doc)?;
                exercise_reserved_edit(&manager, &context, tid, &data, None, None)?;
                exercise_focus_gate(&manager, &doc, &context, tid, &data)?;
                // Only the standalone synthetic host runs the new peer;
                // existing externally owned bridge transactions are unchanged.
                if bridge.worker.is_none() {
                    exercise_transport_identity(&context, tid, &data)?;
                    exercise_runtime_focus(&manager, &context, tid, &data)?;
                    exercise_attachment_denial(&manager, &context, tid, &data)?;
                    exercise_attachment_positive(&manager, &doc, tid)?;
                }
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
