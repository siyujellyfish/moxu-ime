//! Disposable Rust named-pipe probe; all payloads are synthetic.
#[cfg(windows)]
mod transport {
    use moxu_core::{
        input::{Engine, InputMode},
        lexicon::{Lexicon, Mode},
    };
    use moxu_ipc_spike::{
        client::Client,
        paging,
        query::{accept, reply, Query},
        selection,
        worker::{Stamp as WorkerStamp, Worker},
        Frame,
    };
    use moxu_ui_spike::{Backend, Model, Orientation, Popup, RenderPolicy, Stamp};
    use std::{
        fs::OpenOptions,
        io::{self, Read, Write},
        os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
        process::{Child, Command},
        sync::{
            atomic::{AtomicBool, Ordering},
            mpsc, Arc,
        },
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };
    use windows::Win32::{
        Foundation::{
            CloseHandle, LocalFree, ERROR_BROKEN_PIPE, ERROR_INSUFFICIENT_BUFFER, ERROR_IO_PENDING,
            ERROR_NO_DATA, ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED, HANDLE, HLOCAL, POINT,
            RECT, WAIT_OBJECT_0, WAIT_TIMEOUT,
        },
        Security::{
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            },
            GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
            TOKEN_USER,
        },
        Storage::FileSystem::{
            ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED,
            PIPE_ACCESS_DUPLEX,
        },
        System::{
            Pipes::{
                ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId,
                GetNamedPipeServerProcessId, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_TYPE_BYTE, PIPE_WAIT,
            },
            Threading::{CreateEventW, GetCurrentProcess, OpenProcessToken, WaitForSingleObject},
            IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
        },
    };
    use windows_core::{Error, HRESULT, PCWSTR, PWSTR};

    type AnyResult<T> = Result<T, Box<dyn std::error::Error>>;
    const NORMAL: Duration = Duration::from_secs(3);

    struct Owned(HANDLE);
    impl Drop for Owned {
        fn drop(&mut self) {
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
    struct ChildGuard(Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    fn win_io(error: Error) -> io::Error {
        let code = error.code();
        if [
            ERROR_BROKEN_PIPE.0,
            ERROR_NO_DATA.0,
            ERROR_PIPE_NOT_CONNECTED.0,
        ]
        .iter()
        .any(|v| code == HRESULT::from_win32(*v))
        {
            return io::Error::new(io::ErrorKind::BrokenPipe, error);
        }
        io::Error::other(error)
    }
    fn timeout() -> io::Error {
        io::Error::new(io::ErrorKind::TimedOut, "pipe deadline exceeded")
    }
    fn wait_ms(deadline: Instant) -> io::Result<u32> {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(timeout)?;
        Ok(remaining.as_millis().max(1).min(u32::MAX as u128 - 1) as u32)
    }

    fn current_sid() -> AnyResult<String> {
        unsafe {
            let mut token = HANDLE::default();
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
            let token = Owned(token);
            let mut bytes = 0;
            let error = GetTokenInformation(token.0, TokenUser, None, 0, &mut bytes).unwrap_err();
            if error.code() != HRESULT::from_win32(ERROR_INSUFFICIENT_BUFFER.0)
                || bytes < std::mem::size_of::<TOKEN_USER>() as u32
                || bytes > 65_536
            {
                return Err(error.into());
            }
            let unit = std::mem::size_of::<usize>();
            let mut buffer = vec![0usize; (bytes as usize).div_ceil(unit)];
            GetTokenInformation(
                token.0,
                TokenUser,
                Some(buffer.as_mut_ptr().cast()),
                bytes,
                &mut bytes,
            )?;
            let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
            let mut sid = PWSTR::null();
            ConvertSidToStringSidW(user.User.Sid, &mut sid)?;
            let text = sid.to_string();
            let _ = LocalFree(Some(HLOCAL(sid.0.cast())));
            Ok(text?)
        }
    }

    struct Pipe {
        handle: Owned,
        deadline: Instant,
    }
    impl Pipe {
        fn create(name: &str, sid: &str) -> AnyResult<Self> {
            let sddl: Vec<u16> = format!("D:P(A;;GA;;;{sid})")
                .encode_utf16()
                .chain(Some(0))
                .collect();
            let name: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
            unsafe {
                let mut descriptor = PSECURITY_DESCRIPTOR::default();
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    PCWSTR(sddl.as_ptr()),
                    1,
                    &mut descriptor,
                    None,
                )?;
                let attrs = SECURITY_ATTRIBUTES {
                    nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                    lpSecurityDescriptor: descriptor.0,
                    bInheritHandle: false.into(),
                };
                let h = CreateNamedPipeW(
                    PCWSTR(name.as_ptr()),
                    PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    1,
                    8192,
                    8192,
                    0,
                    Some(&attrs),
                );
                let err = if h.is_invalid() {
                    Some(Error::from_thread())
                } else {
                    None
                };
                let _ = LocalFree(Some(HLOCAL(descriptor.0)));
                if let Some(err) = err {
                    return Err(err.into());
                }
                Ok(Self {
                    handle: Owned(h),
                    deadline: Instant::now() + NORMAL,
                })
            }
        }

        // The event and OVERLAPPED remain alive until the kernel operation has completed,
        // including after CancelIoEx. Never free the caller's buffer on a pending operation.
        fn op(
            &self,
            connect: bool,
            start: impl FnOnce(*mut OVERLAPPED) -> windows_core::Result<()>,
        ) -> io::Result<usize> {
            wait_ms(self.deadline)?;
            let event =
                Owned(unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.map_err(win_io)?);
            let mut ov = OVERLAPPED {
                hEvent: event.0,
                ..Default::default()
            };
            match start(&mut ov) {
                Ok(()) => {}
                Err(error)
                    if connect && error.code() == HRESULT::from_win32(ERROR_PIPE_CONNECTED.0) =>
                {
                    return Ok(0)
                }
                Err(error) if error.code() == HRESULT::from_win32(ERROR_IO_PENDING.0) => {
                    let status = unsafe {
                        WaitForSingleObject(event.0, wait_ms(self.deadline).unwrap_or(0))
                    };
                    if status != WAIT_OBJECT_0 {
                        let wait_error = if status == WAIT_TIMEOUT {
                            timeout()
                        } else {
                            win_io(Error::from_thread())
                        };
                        unsafe {
                            let _ = CancelIoEx(self.handle.0, Some(&ov));
                            let mut ignored = 0;
                            // Cancellation can race completion; drain either way.
                            let _ = GetOverlappedResult(self.handle.0, &ov, &mut ignored, true);
                        }
                        return Err(wait_error);
                    }
                }
                Err(error) => return Err(win_io(error)),
            }
            let mut transferred = 0;
            unsafe { GetOverlappedResult(self.handle.0, &ov, &mut transferred, false) }
                .map_err(win_io)?;
            Ok(transferred as usize)
        }
        fn connect(&self) -> io::Result<()> {
            self.op(true, |ov| unsafe {
                ConnectNamedPipe(self.handle.0, Some(ov))
            })?;
            Ok(())
        }
        fn verify_client(&self, expected: u32) -> AnyResult<()> {
            let mut actual = 0;
            unsafe {
                GetNamedPipeClientProcessId(self.handle.0, &mut actual)?;
            }
            if actual != expected {
                return Err("unexpected test client PID".into());
            }
            Ok(())
        }
        fn reset_deadline(&mut self, duration: Duration) {
            self.deadline = Instant::now() + duration;
        }
    }
    impl Read for Pipe {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            self.op(false, |ov| unsafe {
                ReadFile(self.handle.0, Some(buf), None, Some(ov))
            })
        }
    }
    impl Write for Pipe {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            self.op(false, |ov| unsafe {
                WriteFile(self.handle.0, Some(buf), None, Some(ov))
            })
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn worker_client(mode: &str, endpoint: &str, server_pid: u32) -> AnyResult<()> {
        let mut client = Client::open(endpoint, server_pid)?;
        match mode {
            "client-worker" => {
                let mut worker = Worker::spawn_cancellable(1, move |request, deadline, cancel| {
                    client.exchange(request, deadline, cancel)
                })?;
                let stamp = WorkerStamp {
                    connection: 1,
                    revision: 2,
                    generation: 7,
                };
                let query = Query {
                    revision: 2,
                    mode: InputMode::Pinyin,
                    raw: "ming".into(),
                };
                let deadline = Instant::now() + NORMAL;
                worker.submit(stamp, query.encode(1)?, deadline)?;
                assert_eq!(
                    worker
                        .submit(stamp, query.encode(2)?, deadline)
                        .unwrap_err()
                        .kind(),
                    io::ErrorKind::WouldBlock
                );
                // The server intentionally delays its response. Host returns
                // from poll while the worker owns the blocked pipe read.
                assert!(worker.poll(stamp)?.is_none());
                let response = loop {
                    if let Some(frame) = worker.poll(stamp)? {
                        break frame;
                    }
                    std::thread::sleep(Duration::from_millis(1));
                };
                assert_eq!(
                    accept(&response, 1, 2)?
                        .first()
                        .ok_or("empty candidates")?
                        .surface,
                    "命"
                );
                worker.invalidate();
                assert!(worker.poll(stamp).is_err());
                println!("Worker-owned overlapped pipe: nonblocking poll, busy rejection, typed reply, invalidation: PASS");
            }
            "client-worker-cancel" | "client-worker-timeout" => {
                let cancelled = mode == "client-worker-cancel";
                let pending = Arc::new(AtomicBool::new(false));
                let signal = pending.clone();
                let (done, result) = mpsc::sync_channel(1);
                let mut worker = Worker::spawn_cancellable(1, move |request, deadline, cancel| {
                    let outcome =
                        client.exchange_observed(request, deadline, cancel, Some(&signal));
                    let _ = done.try_send(outcome.as_ref().err().map(io::Error::kind));
                    outcome
                })?;
                let stamp = WorkerStamp {
                    connection: 1,
                    revision: 2,
                    generation: 7,
                };
                let q = Query {
                    revision: 2,
                    mode: InputMode::Pinyin,
                    raw: "ming".into(),
                };
                let deadline = Instant::now()
                    + if cancelled {
                        NORMAL
                    } else {
                        Duration::from_millis(500)
                    };
                worker.submit(stamp, q.encode(1)?, deadline)?;
                let wait = Instant::now() + Duration::from_secs(2);
                while !pending.load(Ordering::Acquire) {
                    assert!(Instant::now() < wait, "client read never became pending");
                    std::thread::sleep(Duration::from_millis(1));
                }
                if cancelled {
                    worker.invalidate();
                }
                // The disposable fixture may wait for evidence; the host never does.
                let expected = if cancelled {
                    io::ErrorKind::ConnectionAborted
                } else {
                    io::ErrorKind::TimedOut
                };
                assert_eq!(result.recv_timeout(Duration::from_secs(2))?, Some(expected));
                worker.invalidate();
                assert!(worker.poll(stamp).is_err());
                let wait = Instant::now() + Duration::from_secs(2);
                while !worker.reap() {
                    assert!(Instant::now() < wait, "worker failed to retire");
                    std::thread::sleep(Duration::from_millis(1));
                }
                println!("Overlapped client pending read cancellation/drain/reap ({mode}): PASS");
            }
            _ => return Err("invalid worker fixture mode".into()),
        }
        Ok(())
    }

    fn snapshot_fixture() -> AnyResult<moxu_core::snapshot::VersionedEngine> {
        let mut tsv = String::new();
        for i in 0..13u32 {
            tsv.push_str(&format!(
                "pinyin\tming\t{}\t100\n",
                char::from_u32(0x4e00 + i).unwrap()
            ));
        }
        Ok(moxu_core::snapshot::VersionedEngine::from_lexicon(
            std::num::NonZeroU32::new(7).unwrap(),
            Lexicon::from_tsv(&tsv)?,
            &[],
        ))
    }

    fn client(mode: &str, endpoint: &str, server_pid: u32) -> AnyResult<()> {
        if mode.starts_with("client-worker") {
            return worker_client(mode, endpoint, server_pid);
        }
        if !endpoint.starts_with(r"\\.\pipe\MoXu-spike-") {
            return Err("invalid test endpoint".into());
        }
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .security_qos_flags(0x0011_0000)
            .open(endpoint)?;
        let mut actual = 0;
        unsafe {
            GetNamedPipeServerProcessId(HANDLE(file.as_raw_handle()), &mut actual)?;
        }
        if actual != server_pid {
            return Err("unexpected test server PID".into());
        }
        match mode {
            "client-stall" => std::thread::sleep(Duration::from_secs(30)),
            "client-crash" => {
                file.write_all(b"M")?; // intentionally truncated frame
                std::thread::sleep(Duration::from_millis(100));
                std::process::exit(0);
            }
            "client-page" => {
                let mut q = paging::Request {
                    revision: 2,
                    generation: 7,
                    mode: Mode::Pinyin,
                    key: "ming".into(),
                    offset: 0,
                    limit: 16,
                };
                let mut all = std::collections::BTreeSet::new();
                let mut popup = Popup::new()?;
                for id in 1..=51 {
                    q.encode(id)?.write_to(&mut file)?;
                    let response = Frame::read_from(&mut file)?;
                    assert!(paging::accept(&response, id, &q, 3, 7).is_err());
                    assert!(paging::accept(&response, id, &q, 2, 8).is_err());
                    let page = paging::accept(&response, id, &q, 2, 7)?;
                    assert_eq!(page.total, 804);
                    let stamp = Stamp {
                        revision: q.revision,
                        generation: q.generation,
                        request_id: id,
                        offset: q.offset,
                    };
                    let entries = page
                        .entries
                        .iter()
                        .map(|i| i.surface.clone())
                        .collect::<Vec<_>>();
                    let orientation = if id % 2 == 0 {
                        Orientation::Vertical
                    } else {
                        Orientation::Horizontal
                    };
                    match id {
                        1 => popup.fixture_policy(RenderPolicy::Automatic),
                        2 => popup.fixture_policy(RenderPolicy::RejectHardware),
                        3 => popup.fixture_policy(RenderPolicy::RejectDirect2D),
                        4 => popup.fixture_policy(RenderPolicy::Automatic),
                        _ => {}
                    }
                    let model = Model::new(stamp, page.total, &entries, orientation)?;
                    if id == 1 {
                        let work = popup.work_area()?;
                        let anchor = RECT {
                            left: work.right - 1,
                            top: work.bottom - 1,
                            right: work.right,
                            bottom: work.bottom,
                        };
                        popup.present_at(stamp, model, anchor)?;
                        let actual = popup.window_rect()?;
                        let dpi = popup.dpi();
                        assert!(popup.per_monitor_v2() && dpi > 0);
                        assert!(
                            actual.left >= work.left
                                && actual.top >= work.top
                                && actual.right <= work.right
                                && actual.bottom <= work.bottom
                        );
                        println!("PMv2 window DPI={dpi}; bottom-right anchor clamped inside work area: PASS");
                    } else {
                        popup.present(stamp, model)?;
                    }
                    assert!(popup.visible());
                    let backend = popup.backend().ok_or("no completed rendering backend")?;
                    match id {
                        1 | 4 => println!("Automatic rendering selected: {backend:?}"),
                        2 => {
                            assert_ne!(backend, Backend::Hardware);
                            println!("Injected hardware failure -> {backend:?}: PASS");
                        }
                        3 => {
                            assert_eq!(backend, Backend::Gdi);
                            println!("Injected hardware/software failure -> actual GDI: PASS");
                        }
                        _ => {}
                    }
                    if id == 1 {
                        assert!(popup
                            .select(
                                Stamp {
                                    revision: stamp.revision + 1,
                                    ..stamp
                                },
                                0
                            )
                            .is_none());
                        assert!(!popup.visible());
                    }
                    if id == 50 {
                        popup
                            .fixture_queue_click_candidate(stamp, 3)
                            .ok_or("queue old page click")?;
                    }
                    if id == 51 {
                        assert!(popup.pump_messages(stamp).is_none());
                        assert!(popup.visible());
                        println!("Queued old-page mouse events discarded before new page: PASS");
                        assert!(popup.fixture_click_candidate(stamp, 16).is_none());
                        assert!(popup.visible());
                        assert!(popup
                            .fixture_post_click_at(stamp, POINT { x: -1, y: -1 })
                            .is_none());
                        assert!(popup.visible());
                        assert!(popup.fixture_post_drag_candidates(stamp, 2, 3).is_none());
                        assert!(popup.visible());
                        let intent = popup
                            .fixture_post_click_candidate(stamp, 3)
                            .ok_or("missing mouse selection")?;
                        assert_eq!(intent.absolute_index, 803);
                        assert!(popup.take_mouse_intent(stamp).is_none());
                        assert!(!popup.visible());
                        println!("queued WM_LBUTTONDOWN/UP + capture-aware pump: outside/invalid/drag-mismatch rejected, absolute index 803 single-use: PASS");
                        assert!(popup.fixture_quit_preserved(stamp));
                        println!("Popup pump preserves outer WM_QUIT and exit code: PASS");
                    }
                    for item in page.entries {
                        assert!(all.insert(item.surface));
                    }
                    match page.next_offset {
                        Some(next) => q.offset = next,
                        None => {
                            assert_eq!(id, 51);
                            break;
                        }
                    }
                }
                assert_eq!(all.len(), 804);
                // Exercise actual Q2/P2/C2/A1 pipe traffic after the legacy
                // pages. A local engine is used only as an independent oracle.
                use moxu_ipc_spike::query::{
                    key_policy::{Context as KeyContext, Phase},
                    presentation::{Event, Presenter, SystemAppearance},
                    snapshot_page, snapshot_service,
                };
                use moxu_ui_spike::navigation::{Key, Presentation};
                use std::num::NonZeroU64;
                let engine = snapshot_fixture()?;
                let mut wire_id = 52;
                let mut popup_id = 52;
                let settings = moxu_settings_spike::Store::default();
                let layout = moxu_core::phonetic::ZhuyinLayout::default();
                let context = KeyContext {
                    phase: Phase::Selecting,
                    mode: InputMode::Pinyin,
                    layout: &layout,
                    eligibility: moxu_core::input::Eligibility::Allowed,
                    focused: true,
                };
                let system = SystemAppearance {
                    palette: moxu_ui_spike::system_palette(),
                    high_contrast: false,
                };
                for (session, policy) in [
                    (1, RenderPolicy::Automatic),
                    (2, RenderPolicy::RejectDirect2D),
                ] {
                    let (theme, font, density) = if session == 1 {
                        ("light", 18, "standard")
                    } else {
                        ("dark", 12, "compact")
                    };
                    let config = format!(
                        "schema = 1\nmode = 'pinyin'\norientation = 'horizontal'\npage_size = 9\nfont_size = {font}\ntheme = '{theme}'\ndensity = '{density}'\nhints = 'full'\naccent = '#4779B8'\nlearning = false\ntranslation = false\n"
                    );
                    settings
                        .reload_bytes(config.as_bytes())
                        .map_err(|_| "fixture settings")?;
                    let snapshot = settings.snapshot().map_err(|_| "fixture snapshot")?;
                    let set = engine.query(NonZeroU64::new(3).unwrap(), "ming", InputMode::Pinyin);
                    let begin = snapshot_service::Begin {
                        scope: snapshot_page::Scope {
                            session,
                            stamp: set.stamp(),
                            presentation: 1,
                        },
                        mode: InputMode::Pinyin,
                        raw: "ming".into(),
                    };
                    begin.encode(wire_id)?.write_to(&mut file)?;
                    let meta = begin.accept(&Frame::read_from(&mut file)?, wire_id)?;
                    wire_id += 1;
                    let first = set.page(set.stamp(), 0, 1).ok_or("snapshot page")?;
                    assert_eq!(meta.total as usize, first.total);
                    assert_eq!(meta.truncated, first.truncated);
                    assert!((10..=17).contains(&first.total));
                    let total = meta.total;
                    let token = Presentation {
                        session,
                        revision: set.stamp().revision.get(),
                        generation: u64::from(set.stamp().generation.get()),
                        settings_revision: snapshot.revision,
                        version: 1,
                    };
                    let mut ui =
                        Presenter::from_settings(token, total, first.truncated, &snapshot, 2)?;
                    let mut fill = |ui: &mut Presenter| -> AnyResult<()> {
                        while let Some(frame) = ui.request(wire_id)? {
                            frame.write_to(&mut file)?;
                            ui.accept(&Frame::read_from(&mut file)?)?;
                            wire_id += 1;
                        }
                        Ok(())
                    };
                    assert!(ui.model(popup_id)?.is_none());
                    fill(&mut ui)?;
                    assert!(matches!(ui.key(token, Key::Down)?, Event::Load(_)));
                    assert!(ui.model(popup_id)?.is_none());
                    fill(&mut ui)?;
                    let old = ui.view();
                    assert!(old.expanded && old.columns == 2 && old.count == total);
                    popup.fixture_policy(policy);
                    let stamp = Stamp {
                        revision: old.token.revision,
                        generation: old.token.generation,
                        request_id: popup_id,
                        offset: old.offset,
                    };
                    let model = ui
                        .model_from_settings(popup_id, old.token, context, &snapshot, system)?
                        .ok_or("expanded model")?;
                    assert_eq!(model.appearance().font_dip(), font);
                    assert!(!model.hint_text().is_empty());
                    popup.present(stamp, model)?;
                    assert!(popup.fixture_post_click_footer(stamp).is_none());
                    assert!(popup.visible());
                    assert!(popup.visible());
                    if policy == RenderPolicy::RejectDirect2D {
                        assert_eq!(popup.backend(), Some(Backend::Gdi));
                    } else {
                        assert!(popup.backend().is_some());
                    }
                    popup
                        .fixture_queue_click_candidate(stamp, 0)
                        .ok_or("queue old column")?;
                    assert!(matches!(ui.key(old.token, Key::Right)?, Event::Changed(_)));
                    let active = ui.view();
                    assert_eq!(active.active_column(), 1);
                    popup_id += 1;
                    let stamp = Stamp {
                        request_id: popup_id,
                        ..stamp
                    };
                    let model = ui
                        .model_from_settings(popup_id, active.token, context, &snapshot, system)?
                        .ok_or("active column model")?;
                    popup.present(stamp, model)?;
                    assert!(popup.pump_messages(stamp).is_none());
                    assert!(popup.visible());
                    assert!(!ui.mouse_down(old.token, 0));
                    assert!(popup.fixture_post_drag_candidates(stamp, 0, 9).is_none());
                    let intent = popup
                        .fixture_post_click_candidate(stamp, total - 1)
                        .ok_or("expanded mouse intent")?;
                    assert_eq!(intent.stamp, stamp);
                    assert_eq!(intent.absolute_index, total - 1);
                    assert!(!popup.visible());
                    assert!(ui.mouse_down(active.token, intent.absolute_index));
                    let Event::Selected(selection, row) =
                        ui.mouse_up(active.token, intent.absolute_index)?
                    else {
                        return Err("expanded presenter selection missing".into());
                    };
                    assert_eq!(selection.absolute_index, intent.absolute_index);
                    let expected = set
                        .page(set.stamp(), total as usize - 1, 1)
                        .ok_or("expected final row")?;
                    assert_eq!(&row.candidate, expected.items[0].candidate());
                    assert_eq!(row.dictionary_id, expected.items[0].dictionary_id());
                    // A navigation-only change advances the local version.
                    // Revalidate the selected row under that exact scope before
                    // C2; the snapshot order is immutable. No host edit here.
                    let scope = snapshot_page::Scope {
                        session,
                        stamp: set.stamp(),
                        presentation: active.token.version,
                    };
                    let request = snapshot_page::Request {
                        scope,
                        offset: selection.absolute_index,
                        limit: 1,
                    };
                    request.encode(wire_id)?.write_to(&mut file)?;
                    let offered =
                        snapshot_page::accept(&Frame::read_from(&mut file)?, wire_id, request)?;
                    assert_eq!(offered.rows.as_slice(), &[row]);
                    wire_id += 1;
                    let choice = snapshot_service::Choice {
                        scope,
                        index: selection.absolute_index,
                    };
                    choice.encode(wire_id)?.write_to(&mut file)?;
                    assert_eq!(
                        selection::Receipt::accept(
                            &Frame::read_from(&mut file)?,
                            wire_id,
                            wire_id
                        )?,
                        selection::Receipt::Reserved
                    );
                    let ack = selection::Ack {
                        selection_id: wire_id,
                        outcome: selection::Outcome::NotApplied,
                    };
                    wire_id += 1;
                    ack.encode(wire_id)?.write_to(&mut file)?;
                    assert_eq!(
                        selection::Receipt::accept(
                            &Frame::read_from(&mut file)?,
                            wire_id,
                            ack.selection_id
                        )?,
                        selection::Receipt::Recorded
                    );
                    wire_id += 1;
                    assert!(ui.model(popup_id)?.is_none());
                    assert!(popup.take_mouse_intent(stamp).is_none());
                    popup_id += 1;
                }
                println!("D expanded Presenter -> HWND automatic/GDI, configured light/dark font/density, nonselectable hint footer, stale column click, drag rejection and exact final row: PASS");
                println!(
                    "Q2/P2/C2/A1 over authenticated named pipe, NotApplied fixture receipt: PASS"
                );
                println!("804 distinct exact candidates across 51 pipe pages: PASS");
                println!("51 native HWND candidate updates, cell hit-testing, no activation, stale and single-use mouse selection: PASS");
            }
            "client-select-timeout" => {
                let q = paging::Request {
                    revision: 2,
                    generation: 7,
                    mode: Mode::Pinyin,
                    key: "ming".into(),
                    offset: 0,
                    limit: 16,
                };
                q.encode(1)?.write_to(&mut file)?;
                let _page = paging::accept(&Frame::read_from(&mut file)?, 1, &q, 2, 7)?;
                let choice = selection::Choice {
                    revision: 2,
                    generation: 7,
                    page_id: 1,
                    offset: 0,
                    index: 3,
                };
                choice.encode(2)?.write_to(&mut file)?;
                assert_eq!(
                    selection::Receipt::accept(&Frame::read_from(&mut file)?, 2, 2)?,
                    selection::Receipt::Reserved
                );
                // No host outcome is sent. The server must close at its absolute
                // reservation deadline, not wait for a new frame indefinitely.
                assert!(Frame::read_from(&mut file).is_err());
                println!("Expired selection connection closed without acknowledgement: PASS");
            }
            "client-select" => {
                let mut q = paging::Request {
                    revision: 2,
                    generation: 7,
                    mode: Mode::Pinyin,
                    key: "ming".into(),
                    offset: 0,
                    limit: 16,
                };
                q.encode(1)?.write_to(&mut file)?;
                let _first = paging::accept(&Frame::read_from(&mut file)?, 1, &q, 2, 7)?;
                q.offset = 800;
                q.encode(2)?.write_to(&mut file)?;
                let page = paging::accept(&Frame::read_from(&mut file)?, 2, &q, 2, 7)?;
                let mut popup = Popup::new()?;
                let stamp = Stamp {
                    revision: 2,
                    generation: 7,
                    request_id: 2,
                    offset: 800,
                };
                let surfaces = page
                    .entries
                    .iter()
                    .map(|i| i.surface.clone())
                    .collect::<Vec<_>>();
                popup.present(
                    stamp,
                    Model::new(stamp, page.total, &surfaces, Orientation::Horizontal)?,
                )?;
                let intent = popup
                    .fixture_post_click_candidate(stamp, 3)
                    .ok_or("missing selection")?;
                let choice = selection::Choice {
                    revision: intent.stamp.revision,
                    generation: intent.stamp.generation,
                    page_id: intent.stamp.request_id,
                    offset: intent.stamp.offset,
                    index: intent.absolute_index,
                };
                assert_eq!(choice.index, 803);
                let mut exchange =
                    |request: Frame, selection_id: u64| -> AnyResult<selection::Receipt> {
                        let id = request.request_id;
                        request.write_to(&mut file)?;
                        Ok(selection::Receipt::accept(
                            &Frame::read_from(&mut file)?,
                            id,
                            selection_id,
                        )?)
                    };
                let old = selection::Choice {
                    page_id: 1,
                    offset: 0,
                    index: 3,
                    ..choice
                };
                assert_eq!(exchange(old.encode(3)?, 3)?, selection::Receipt::Rejected);
                assert_eq!(
                    exchange(choice.encode(4)?, 4)?,
                    selection::Receipt::Reserved
                );
                assert_eq!(
                    exchange(choice.encode(5)?, 5)?,
                    selection::Receipt::Rejected
                );
                // The IPC fixture does not own a TSF document. Report NotApplied,
                // never pretend that reserving a candidate writes the document.
                let ack = selection::Ack {
                    selection_id: 4,
                    outcome: selection::Outcome::NotApplied,
                };
                assert_eq!(exchange(ack.encode(6)?, 4)?, selection::Receipt::Recorded);
                assert_eq!(exchange(ack.encode(7)?, 4)?, selection::Receipt::Rejected);
                println!("Cross-process HWND intent: old-page rejection, one reservation, NotApplied acknowledgement, replay rejected: PASS");
            }
            "client-query" => {
                let mut micros = Vec::new();
                let cases = [
                    (InputMode::Auto, "au/", "命"),
                    (InputMode::Pinyin, "ming", "命"),
                    (InputMode::Zhuyin, "ripu", "今"),
                    (InputMode::Auto, "Hello", "Hello"),
                ];
                for i in 0..100u64 {
                    let (mode, raw, wanted) = cases[i as usize % cases.len()];
                    let q = Query {
                        revision: i + 100,
                        mode,
                        raw: raw.into(),
                    };
                    let request_id = i + 1;
                    let start = Instant::now();
                    q.encode(request_id)?.write_to(&mut file)?;
                    let response = Frame::read_from(&mut file)?;
                    let candidates = accept(&response, request_id, q.revision)?;
                    assert_eq!(
                        candidates.first().ok_or("empty candidates")?.surface,
                        wanted
                    );
                    assert!(accept(&response, request_id, q.revision + 1).is_err());
                    micros.push(start.elapsed().as_micros());
                }
                micros.sort_unstable();
                println!("100 typed candidate round trips and stale revision rejection: PASS; p50_us={} p95_us={}",micros[49],micros[94]);
            }
            "client" => {
                Frame {
                    kind: 1,
                    request_id: 1,
                    payload: b"synthetic-ping".to_vec(),
                }
                .write_to(&mut file)?;
                let reply = Frame::read_from(&mut file)?;
                assert_eq!(
                    reply,
                    Frame {
                        kind: 2,
                        request_id: 1,
                        payload: b"synthetic-ping".to_vec()
                    }
                );
            }
            _ => return Err("unknown client mode".into()),
        }
        Ok(())
    }

    pub fn run() -> AnyResult<()> {
        let mut args = std::env::args().skip(1);
        let mode = args.next().ok_or("expected server or client")?;
        if mode == "server-bridge" {
            let executable = args.next().ok_or("expected TSF fixture path")?;
            if args.next().is_some() {
                return Err("unexpected argument".into());
            }
            let sid = current_sid()?;
            let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
            let name = format!(r"\\.\pipe\MoXu-spike-{}-{stamp}", std::process::id());
            let mut pipe = Pipe::create(&name, &sid)?;
            let mut child = ChildGuard(
                Command::new(executable)
                    .arg("bridge")
                    .arg(&name)
                    .arg(std::process::id().to_string())
                    .spawn()?,
            );
            pipe.connect()?;
            pipe.verify_client(child.0.id())?;
            // Both sides use the original synthetic fixture. The service
            // holds the immutable set and its real dictionary identity.
            use moxu_core::{input::Eligibility, snapshot::VersionedEngine};
            use moxu_ipc_spike::query::{snapshot_page, snapshot_service};
            let lex = Lexicon::from_tsv(include_str!("../../../resources/fixtures/lexicon.tsv"))?;
            let generation = std::num::NonZeroU32::new(7).unwrap();
            let engine = VersionedEngine::from_lexicon(generation, lex, &[]);
            let mut session = snapshot_service::Session::new(1, generation)?;
            pipe.reset_deadline(NORMAL);
            let request = Frame::read_from(&mut pipe)?;
            let begin = snapshot_service::Begin::decode(&request)?;
            assert_eq!(request.request_id, 4);
            assert_eq!(begin.raw, "ming");
            assert_eq!(begin.mode, InputMode::Pinyin);
            let initial = session.dispatch(&request, Eligibility::Allowed, |q| {
                Ok(engine.query(q.scope.stamp.revision, &q.raw, q.mode))
            })?;
            std::thread::sleep(Duration::from_millis(150));
            initial.write_to(&mut pipe)?;
            pipe.reset_deadline(NORMAL);
            let request = Frame::read_from(&mut pipe)?;
            let page = snapshot_page::Request::decode(&request)?;
            assert_eq!(request.request_id, 5);
            assert_eq!(page.scope, begin.scope);
            session
                .dispatch(&request, Eligibility::Allowed, |_| {
                    panic!("paging re-queried engine")
                })?
                .write_to(&mut pipe)?;
            pipe.reset_deadline(NORMAL);
            let request = Frame::read_from(&mut pipe)?;
            let choice = snapshot_service::Choice::decode(&request)?;
            assert_eq!(request.request_id, 6);
            assert_eq!(choice.scope, page.scope);
            assert_eq!(choice.index, 1);
            let (reservation, event) = session.control(&request, Eligibility::Allowed)?;
            assert!(event.is_none());
            assert_eq!(
                selection::Receipt::accept(&reservation, 6, 6)?,
                selection::Receipt::Reserved
            );
            pipe.deadline = pipe.deadline.min(
                session
                    .pending_deadline()
                    .ok_or("missing reservation deadline")?,
            );
            std::thread::sleep(Duration::from_millis(150));
            reservation.write_to(&mut pipe)?;
            pipe.reset_deadline(NORMAL);
            pipe.deadline = pipe.deadline.min(
                session
                    .pending_deadline()
                    .ok_or("missing reservation deadline")?,
            );
            let request = Frame::read_from(&mut pipe)?;
            assert_eq!(request.request_id, 7);
            let ack = selection::Ack::decode(&request)?;
            assert_eq!(ack.selection_id, 6);
            assert_eq!(ack.outcome, selection::Outcome::Applied);
            let (recorded, event) = session.control(&request, Eligibility::Allowed)?;
            assert_eq!(
                selection::Receipt::accept(&recorded, 7, 6)?,
                selection::Receipt::Recorded
            );
            let confirmed = event.ok_or("missing confirmed reservation")?;
            assert_eq!(confirmed.outcome, selection::Outcome::Applied);
            assert_eq!(confirmed.reservation.stamp(), begin.scope.stamp);
            assert_eq!(confirmed.reservation.item().candidate().surface, "名");
            let expected = engine.query(begin.scope.stamp.revision, &begin.raw, begin.mode);
            let expected = expected
                .page(begin.scope.stamp, 1, 1)
                .ok_or("expected row")?;
            assert!(confirmed.reservation.item().dictionary_id().is_some());
            assert_eq!(
                confirmed.reservation.item().dictionary_id(),
                expected.items[0].dictionary_id()
            );
            assert!(session.pending_deadline().is_none());
            session.revoke();
            recorded.write_to(&mut pipe)?;
            assert!(child.0.wait()?.success());
            println!("Verified child TSF fixture completed actual document commit and Applied wire receipt: PASS");
            return Ok(());
        }
        if mode != "server" {
            return client(
                &mode,
                &args.next().ok_or("expected endpoint")?,
                args.next().ok_or("expected server PID")?.parse()?,
            );
        }
        let sid = current_sid()?;
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let name = format!(r"\\.\pipe\MoXu-spike-{}-{stamp}", std::process::id());
        let engine = Engine::new(
            Lexicon::from_tsv(include_str!("../../../resources/fixtures/lexicon.tsv"))?,
            &["hello", "test"],
        );
        for mode in [
            "client",
            "client-stall",
            "client-crash",
            "client",
            "client-query",
            "client-worker",
            "client-worker-cancel",
            "client-worker-timeout",
            "client-page",
            "client-select-timeout",
            "client-select",
        ] {
            let mut pipe = Pipe::create(&name, &sid)?;
            let mut child = ChildGuard(
                Command::new(std::env::current_exe()?)
                    .arg(mode)
                    .arg(&name)
                    .arg(std::process::id().to_string())
                    .spawn()?,
            );
            pipe.connect()?;
            pipe.verify_client(child.0.id())?;
            pipe.reset_deadline(if mode == "client-stall" {
                Duration::from_millis(150)
            } else {
                NORMAL
            });
            if mode == "client-page" {
                let lex = paging::fixture()?;
                for id in 1..=51 {
                    pipe.reset_deadline(NORMAL);
                    let request = Frame::read_from(&mut pipe)?;
                    if request.request_id != id {
                        return Err("unexpected paging ID".into());
                    }
                    paging::reply(&request, &lex, 7)?.write_to(&mut pipe)?;
                }
                use moxu_core::input::Eligibility;
                use moxu_ipc_spike::query::snapshot_service;
                let engine = snapshot_fixture()?;
                let generation = std::num::NonZeroU32::new(7).unwrap();
                let mut expected_id = 52;
                // Two synthetic leases on this disposable fixture transport;
                // production must revoke and reconnect on a lease change.
                for lease in 1..=2 {
                    let mut service = snapshot_service::Session::new(lease, generation)?;
                    let mut confirmed = false;
                    for _ in 0..16 {
                        pipe.reset_deadline(NORMAL);
                        if let Some(deadline) = service.pending_deadline() {
                            pipe.deadline = pipe.deadline.min(deadline);
                        }
                        let request = Frame::read_from(&mut pipe)?;
                        assert_eq!(request.request_id, expected_id);
                        expected_id += 1;
                        let response = if request.payload.starts_with(b"C2")
                            || request.payload.starts_with(b"A1")
                        {
                            let (response, event) =
                                service.control(&request, Eligibility::Allowed)?;
                            if let Some(event) = event {
                                assert_eq!(event.outcome, selection::Outcome::NotApplied);
                                assert_eq!(event.reservation.item().candidate().surface, "ming");
                                assert!(event.reservation.item().dictionary_id().is_none());
                                confirmed = true;
                            }
                            response
                        } else {
                            service.dispatch(&request, Eligibility::Allowed, |begin| {
                                Ok(
                                    engine.query(
                                        begin.scope.stamp.revision,
                                        &begin.raw,
                                        begin.mode,
                                    ),
                                )
                            })?
                        };
                        if let Some(deadline) = service.pending_deadline() {
                            pipe.deadline = pipe.deadline.min(deadline);
                        }
                        response.write_to(&mut pipe)?;
                        if confirmed {
                            break;
                        }
                    }
                    assert!(confirmed);
                    service.revoke();
                }
                assert!(child.0.wait()?.success());
                continue;
            }
            if mode == "client-select-timeout" {
                let lex = paging::fixture()?;
                let mut session = selection::Session::with_timeout(7, Duration::from_millis(500))?;
                let q = Frame::read_from(&mut pipe)?;
                session.page(&q, &lex)?.write_to(&mut pipe)?;
                let choice = Frame::read_from(&mut pipe)?;
                let response = session.control(&choice)?;
                pipe.deadline = session
                    .pending_deadline()
                    .ok_or("missing reservation deadline")?;
                response.write_to(&mut pipe)?;
                let result = Frame::read_from(&mut pipe);
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
                drop(pipe);
                assert!(child.0.wait()?.success());
                println!("Absolute reservation deadline cancels pending pipe read; fresh connection follows: PASS");
                continue;
            }
            if mode == "client-select" {
                let lex = paging::fixture()?;
                let mut session = selection::Session::new(7)?;
                for id in 1..=7 {
                    pipe.reset_deadline(NORMAL);
                    if let Some(deadline) = session.pending_deadline() {
                        pipe.deadline = pipe.deadline.min(deadline);
                    }
                    let request = Frame::read_from(&mut pipe)?;
                    if request.request_id != id {
                        return Err("unexpected selection protocol ID".into());
                    }
                    let response = if id <= 2 {
                        session.page(&request, &lex)?
                    } else {
                        session.control(&request)?
                    };
                    if let Some(deadline) = session.pending_deadline() {
                        pipe.deadline = pipe.deadline.min(deadline);
                    }
                    response.write_to(&mut pipe)?;
                }
                assert!(child.0.wait()?.success());
                println!("Connection-local selection reservation and host outcome receipt: PASS");
                continue;
            }
            if matches!(mode, "client-worker-cancel" | "client-worker-timeout") {
                let request = Frame::read_from(&mut pipe)?;
                assert_eq!(request.request_id, 1);
                // Never respond: the client must cancel its own pending read,
                // close its handle and retire independently of server timeout.
                assert_eq!(
                    Frame::read_from(&mut pipe).unwrap_err().kind(),
                    io::ErrorKind::BrokenPipe
                );
                assert!(child.0.wait()?.success());
                println!("Server observed client cancellation and endpoint close: PASS");
                continue;
            }
            if mode == "client-worker" {
                let request = Frame::read_from(&mut pipe)?;
                assert_eq!(request.request_id, 1);
                std::thread::sleep(Duration::from_millis(150));
                reply(&request, &engine)?.write_to(&mut pipe)?;
                assert!(child.0.wait()?.success());
                println!("Dedicated transport worker on verified named pipe: PASS");
                continue;
            }
            if mode == "client-query" {
                for id in 1..=100 {
                    pipe.reset_deadline(NORMAL);
                    let request = Frame::read_from(&mut pipe)?;
                    if request.request_id != id {
                        return Err("unexpected query ID".into());
                    }
                    reply(&request, &engine)?.write_to(&mut pipe)?;
                }
                assert!(child.0.wait()?.success());
                println!("Independent core service query session: PASS");
                continue;
            }
            let result = Frame::read_from(&mut pipe);
            match mode {
                "client-stall" => {
                    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
                    println!("Overlapped read cancellation/deadline: PASS");
                    // Drop guard kills stalled synthetic child before reusing endpoint.
                }
                "client-crash" => {
                    assert!(matches!(
                        result.unwrap_err().kind(),
                        io::ErrorKind::UnexpectedEof | io::ErrorKind::BrokenPipe
                    ));
                    assert!(child.0.wait()?.success());
                    println!("Abrupt disconnect with truncated frame: PASS");
                }
                _ => {
                    let frame = result?;
                    assert_eq!(frame.kind, 1);
                    assert_eq!(frame.payload, b"synthetic-ping");
                    Frame {
                        kind: 2,
                        request_id: frame.request_id,
                        payload: frame.payload,
                    }
                    .write_to(&mut pipe)?;
                    assert!(child.0.wait()?.success());
                    println!("Cross-process request/reply with verified test PIDs: PASS");
                }
            }
        }
        println!("Endpoint recreation after cancellation and disconnect: PASS");
        Ok(())
    }
}
#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    transport::run()
}
#[cfg(not(windows))]
fn main() {
    eprintln!("Windows required");
    std::process::exit(1);
}
