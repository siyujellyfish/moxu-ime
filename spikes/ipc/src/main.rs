//! Disposable Rust named-pipe probe; all payloads are synthetic.
#[cfg(windows)]
mod transport {
    use moxu_core::{
        input::{Engine, InputMode},
        lexicon::{Lexicon, Mode},
        nmt::{Context as NmtContext, Response as NmtResponse, Sensitivity},
        translation::Direction,
    };
    use moxu_ipc_spike::{
        client::Client,
        dictionary::{self, Scope, Ticket},
        nmt_route::{HostTicket, Route},
        nmt_service::Installation,
        nmt_supervisor::State,
        paging,
        query::{accept, reply, Query},
        selection,
        worker::{Stamp as WorkerStamp, Worker},
        Frame,
    };
    use moxu_resources::{nmt::RuntimePin, parse_digest};
    use moxu_ui_spike::{Backend, Model, Orientation, Popup, RenderPolicy, Stamp};
    use std::{
        cell::Cell,
        fs::OpenOptions,
        io::{self, Read, Write},
        os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
        path::Path,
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
                GetNamedPipeServerProcessId, PeekNamedPipe, PIPE_READMODE_BYTE,
                PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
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
        // Only on this local overlapped handle, outside outstanding pipe
        // I/O. A request is already fully read: any additional bytes are
        // forbidden pipelining. Latch every probe failure; never reauthorize
        // a connection because a later probe happens to succeed.
        fn nmt_snapshot(&self, revoked: &Cell<bool>) -> NmtContext {
            if !revoked.get() {
                let mut available = 0;
                let result = unsafe {
                    PeekNamedPipe(self.handle.0, None, 0, None, Some(&mut available), None)
                };
                if result.is_err() || available != 0 {
                    revoked.set(true);
                }
            }
            let mut host = nmt_host();
            if revoked.get() {
                host.focused = false;
            }
            host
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

    // Disposable native integration only. The synthetic host snapshot is
    // deliberately not an authority for a real desktop field.
    fn nmt_host() -> NmtContext {
        NmtContext {
            session: 1,
            revision: 2,
            generation: 7,
            enabled: true,
            focused: true,
            sensitivity: Sensitivity::Normal,
        }
    }

    fn nmt_inputs(direction: Direction) -> impl Iterator<Item = &'static str> {
        include_str!("../../nmt-benchmark/corpus.tsv")
            .lines()
            .take(2)
            .map(move |line| {
                let (zh, en) = line.split_once('\t').expect("fixed fixture");
                match direction {
                    Direction::ZhEn => zh,
                    Direction::EnZh => en,
                }
            })
    }

    fn nmt_client(client: Client, direction: Direction) -> AnyResult<()> {
        let mut client = client;
        let mut worker = Worker::spawn_cancellable(1, move |request, deadline, cancel| {
            client.exchange(request, deadline, cancel)
        })?;
        let stamp = WorkerStamp {
            connection: 1,
            revision: 2,
            generation: 7,
        };
        for (index, source) in nmt_inputs(direction).enumerate() {
            let id = 42 + index as u64;
            let now = Instant::now();
            let deadline = now + NORMAL;
            let (ticket, frame) =
                HostTicket::begin(id, nmt_host(), direction, source, now, deadline)
                    .map_err(|_| "NMT fixture request denied")?;
            worker.submit(stamp, frame, deadline)?;
            let reply = loop {
                if let Some(frame) = worker.poll(stamp)? {
                    break frame;
                }
                if Instant::now() >= deadline {
                    return Err("NMT fixture reply expired".into());
                }
                std::thread::sleep(Duration::from_millis(2));
            };
            let mut current = nmt_host();
            if index == 1 {
                current.focused = false;
                assert!(ticket.accept(&reply, current, Instant::now()).is_err());
            } else {
                let accepted = ticket
                    .accept(&reply, current, Instant::now())
                    .map_err(|_| "NMT fixture publication denied")?;
                assert_eq!(accepted.identity().id, id);
                assert_eq!(accepted.identity().generation, current.generation);
                assert!(!accepted.text().is_empty());
            }
        }
        // Fixture-only acknowledgment establishes that the third request
        // reached Route::submit. It is NOT a translation response or a
        // production control frame; discard the publication ticket.
        let now = Instant::now();
        let deadline = now + NORMAL;
        let (_, frame) = HostTicket::begin(
            44,
            nmt_host(),
            direction,
            "synthetic disconnect",
            now,
            deadline,
        )
        .map_err(|_| "NMT disconnect request denied")?;
        worker.submit(stamp, frame, deadline)?;
        loop {
            if let Some(ack) = worker.poll(stamp)? {
                assert_eq!(ack.request_id, 44);
                assert_eq!(ack.kind, 2);
                assert_eq!(ack.payload, b"fixture-pending");
                break;
            }
            if Instant::now() >= deadline {
                return Err("NMT disconnect fixture expired".into());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        worker.invalidate();
        let until = Instant::now() + NORMAL;
        while !worker.reap() {
            if Instant::now() >= until {
                return Err("NMT fixture client not reaped".into());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(())
    }

    fn native_pipe_fixture() -> AnyResult<()> {
        if std::env::var("CI").as_deref() != Ok("true")
            || std::env::var("RUNNER_OS").as_deref() != Ok("Windows")
            || std::env::var("RUNNER_ARCH").as_deref() != Ok("X64")
        {
            return Err("disposable Windows x64 native fixture required".into());
        }
        let direction_name = std::env::var("MOXU_NATIVE_DIRECTION")?;
        let (direction, mode) = match direction_name.as_str() {
            "zh-Hant-en" => (Direction::ZhEn, "client-worker-nmt-zh"),
            "en-zh-Hant" => (Direction::EnZh, "client-worker-nmt-en"),
            _ => return Err("invalid native fixture direction".into()),
        };
        let exe = std::env::var("MOXU_NATIVE_EXE")?;
        let runtime = Path::new(&exe).parent().ok_or("missing runtime parent")?;
        let installation = Installation {
            runtime: runtime.to_owned(),
            models: std::env::var("MOXU_NATIVE_MODELS")?.into(),
            executable: RuntimePin {
                bytes: std::env::var("MOXU_NATIVE_EXE_BYTES")?.parse()?,
                hash: parse_digest(&std::env::var("MOXU_NATIVE_EXE_SHA256")?)?,
            },
            library: RuntimePin {
                bytes: std::env::var("MOXU_NATIVE_DLL_BYTES")?.parse()?,
                hash: parse_digest(&std::env::var("MOXU_NATIVE_DLL_SHA256")?)?,
            },
            appcontainer_sid: std::env::var("MOXU_NATIVE_APPCONTAINER_SID")?,
        };
        let reference = std::fs::read_to_string(std::env::var("MOXU_NATIVE_REFERENCE")?)?;
        let expected: Vec<_> = reference
            .lines()
            .filter(|line| line.starts_with("OUTPUT\t"))
            .take(2)
            .enumerate()
            .map(|(index, line)| {
                let fields: Vec<_> = line.split('\t').collect();
                assert_eq!(fields.len(), 4);
                assert_eq!(fields[1].parse::<usize>().unwrap(), index);
                fields[3]
            })
            .collect();
        assert_eq!(expected.len(), 2);

        let sid = current_sid()?;
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let name = format!(r"\\.\pipe\MoXu-spike-{}-{stamp}", std::process::id());
        let mut pipe = Pipe::create(&name, &sid)?;
        let mut child = ChildGuard(
            Command::new(std::env::current_exe()?)
                .arg(mode)
                .arg(&name)
                .arg(std::process::id().to_string())
                .env_clear()
                .env(
                    "SystemRoot",
                    std::env::var_os("SystemRoot").ok_or("missing SystemRoot")?,
                )
                .spawn()?,
        );
        pipe.connect()?;
        pipe.verify_client(child.0.id())?;
        let mut route =
            Route::new(nmt_host().session, installation).map_err(|_| "invalid NMT route")?;
        let revoked = Cell::new(false);
        let mut samples = 0_u64;
        let mut max_ws = 0_u64;
        let mut max_private = 0_u64;
        let mut max_sample_us = 0_u128;
        let mut peak_components = (0_u64, 0_u64, 0_u64);
        // One absolute broker deadline includes receiving the frame, resource
        // verification, launch, inference and response write.
        for (index, target) in expected.iter().enumerate() {
            pipe.reset_deadline(NORMAL);
            let request = Frame::read_from(&mut pipe)?;
            assert_eq!(request.request_id, 42 + index as u64);
            let deadline = pipe.deadline;
            route
                .submit(&request, || pipe.nmt_snapshot(&revoked), deadline)
                .map_err(|_| "NMT native pipe submit failed")?;
            let reply = loop {
                let sample = route
                    .sample_triplet(&child.0)?
                    .ok_or("missing native triplet sample")?;
                samples += 1;
                if sample.total_ws() > max_ws {
                    max_ws = sample.total_ws();
                    peak_components = (
                        sample.service_worker.parent_ws,
                        sample.host_ws,
                        sample.service_worker.worker_ws,
                    );
                }
                max_private = max_private.max(sample.total_private());
                max_sample_us = max_sample_us.max(sample.sample_us);
                if let Some(frame) = route
                    .poll(|| pipe.nmt_snapshot(&revoked))
                    .map_err(|_| "NMT pipe poll failed")?
                {
                    break frame;
                }
                if Instant::now() >= deadline {
                    return Err("NMT native pipe expired".into());
                }
                std::thread::sleep(Duration::from_millis(2));
            };
            let response =
                NmtResponse::decode(&reply.payload).map_err(|_| "invalid NMT pipe reply")?;
            assert!(
                response.text() == *target,
                "NMT native pipe parity mismatch"
            );
            assert_eq!(response.identity().id, request.request_id);
            assert_eq!(response.identity().direction, direction);
            if !pipe.nmt_snapshot(&revoked).focused {
                route.disconnect()?;
                return Err("NMT peer revoked before response write".into());
            }
            reply.write_to(&mut pipe)?;
        }
        assert!(samples >= 2);
        assert!(peak_components.0 > 0 && peak_components.1 > 0 && peak_components.2 > 0);
        assert_eq!(
            max_ws,
            peak_components.0 + peak_components.1 + peak_components.2
        );
        println!(
            "NATIVE_PIPE_MEMORY {direction_name} samples={samples} triplet_ws_bytes={max_ws} triplet_private_bytes={max_private} service_at_ws_peak={} host_at_ws_peak={} worker_at_ws_peak={} max_sample_us={max_sample_us} scope=fixture",
            peak_components.0, peak_components.1, peak_components.2
        );
        // Third transaction: acknowledge dispatch only, then wait for the
        // actual pipe closure without polling/consuming any model result.
        pipe.reset_deadline(NORMAL);
        let request = Frame::read_from(&mut pipe)?;
        assert_eq!(request.request_id, 44);
        route
            .submit(&request, || pipe.nmt_snapshot(&revoked), pipe.deadline)
            .map_err(|_| "NMT pending-disconnect submit failed")?;
        assert_eq!(route.state(), State::Active);
        Frame {
            kind: 2,
            request_id: 44,
            payload: b"fixture-pending".to_vec(),
        }
        .write_to(&mut pipe)?;
        while pipe.nmt_snapshot(&revoked).focused {
            if Instant::now() >= pipe.deadline {
                return Err("NMT pending disconnect not observed".into());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        // The client may close after inference completes internally; the
        // required property is no result ever accepted or published.
        assert!(route.poll(|| pipe.nmt_snapshot(&revoked)).is_err());
        assert_eq!(route.state(), State::Retiring);
        route.disconnect()?;
        let until = Instant::now() + Duration::from_secs(5);
        while !route.try_reap()? {
            if Instant::now() >= until {
                return Err("NMT native pipe worker not reaped".into());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(route.state(), State::Empty);
        assert!(child.0.wait()?.success());
        println!(
            "NATIVE_PIPE_PASS {direction_name} requests=2 parity=true revoked=true disconnected=true pending_discarded=true reaped=true"
        );
        Ok(())
    }

    // Each process builds its own identical synthetic resources. No
    // manifest, text, direction or permissions are learned from the peer.
    fn dictionary_fixture() -> io::Result<(moxu_resources::translation::DictionaryService, Scope)> {
        use moxu_resources::{
            compile, sha256,
            translation::{DictionaryService, VerifiedDictionary},
            VerifiedResource,
        };
        let verified = |text: &str, name: &str| {
            let (manifest, data) = compile(text.as_bytes(), "1", name, "MIT")?;
            let encoded = manifest.encode();
            VerifiedResource::verify(sha256(encoded.as_bytes())?, encoded.as_bytes(), data)
        };
        let forward = verified("translation\t詞\tword\t100", "zh-en")?;
        let mut rows = String::new();
        for i in 0..17 {
            rows.push_str(&format!(
                "translation\tword\t{}{i:02}\t{}\n",
                "詞".repeat(84),
                100 - i
            ));
        }
        let reverse = verified(&rows, "en-zh")?;
        let dictionary = VerifiedDictionary::from_verified(&forward, &reverse)?;
        let scope = Scope {
            host: nmt_host(),
            direction: Direction::EnZh,
            pins: dictionary.pins(),
        };
        Ok((DictionaryService::new(dictionary), scope))
    }

    #[test]
    fn dictionary_rejects_foreign_frames_and_revoked_choices() -> AnyResult<()> {
        let (service, scope) = dictionary_fixture()?;
        let deadline = Instant::now() + NORMAL;
        let begin = || Ticket::begin(scope, 1, "word", deadline);
        let (_, request) = begin()?;
        let route = || dictionary::Route::new(&service, scope);
        let reply = route().dispatch(&request, || scope, deadline)?;
        let mut stale = scope;
        stale.host.revision += 1;
        assert!(begin()?.0.accept(&reply, stale).is_err());
        let mut denied = scope;
        denied.host.sensitivity = Sensitivity::Unknown;
        assert!(Ticket::begin(denied, 1, "word", deadline).is_err());
        let mut calls = [scope, denied].into_iter();
        let mut revoked = route();
        assert!(revoked
            .dispatch(&request, || calls.next().unwrap(), deadline)
            .is_err());
        assert!(revoked.dispatch(&request, || scope, deadline).is_err());

        // Change one field of an otherwise valid D1 request: direction,
        // id, session, revision, generation, resource pin, then offset.
        for byte in [2, 3, 11, 19, 27, 35, 99] {
            let (_, mut frame) = begin()?;
            frame.payload[byte] ^= 1;
            assert!(route().dispatch(&frame, || scope, deadline).is_err());
        }
        let choice = selection::Choice {
            revision: scope.host.revision,
            generation: scope.host.generation,
            page_id: 1,
            offset: 0,
            index: 0,
        };
        for bad in [
            selection::Choice {
                page_id: 2,
                ..choice
            },
            selection::Choice {
                index: 15,
                ..choice
            },
        ] {
            assert!(begin()?
                .0
                .accept(&reply, scope)?
                .select(scope, bad)
                .is_err());
        }
        let mut truncated = reply;
        truncated.payload.pop();
        assert!(begin()?.0.accept(&truncated, scope).is_err());
        Ok(())
    }

    fn dictionary_client(mut client: Client) -> AnyResult<()> {
        let (_, scope) = dictionary_fixture()?;
        let mut worker =
            Worker::spawn_cancellable(scope.host.session, move |frame, deadline, cancel| {
                client.exchange(frame, deadline, cancel)
            })?;
        let deadline = Instant::now() + NORMAL;
        let mut exchange = |scope: Scope, (ticket, frame): (Ticket, Frame)| {
            let stamp = WorkerStamp {
                connection: scope.host.session,
                revision: scope.host.revision,
                generation: scope.host.generation,
            };
            worker.submit(stamp, frame, deadline)?;
            loop {
                if let Some(reply) = worker.poll(stamp)? {
                    return ticket.accept(&reply, scope);
                }
                std::thread::yield_now();
            }
        };
        let page = exchange(scope, Ticket::begin(scope, 1, " WORD ", deadline)?)?;
        assert_eq!(page.rows().len(), 15);
        assert_eq!(page.next_offset(), Some(15));
        let last = exchange(scope, page.advance(scope, 2)?)?;
        assert_eq!(last.rows().len(), 2);
        assert!(last.next_offset().is_none());
        let choice = selection::Choice {
            revision: scope.host.revision,
            generation: scope.host.generation,
            page_id: 2,
            offset: 15,
            index: 16,
        };
        assert!(last.select(scope, choice)?.ends_with("16"));
        for (id, key) in [(3, "詞"), (4, "不存在")] {
            let scope = Scope {
                host: NmtContext {
                    revision: id,
                    ..scope.host
                },
                direction: Direction::ZhEn,
                ..scope
            };
            let page = exchange(scope, Ticket::begin(scope, id, key, deadline)?)?;
            if id == 3 {
                assert_eq!(page.rows()[0].surface, "word");
            } else {
                assert!(page.rows().is_empty() && page.next_offset().is_none());
            }
        }
        worker.invalidate();
        while !worker.reap() {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        Ok(())
    }

    fn worker_client(mode: &str, endpoint: &str, server_pid: u32) -> AnyResult<()> {
        let mut client = Client::open(endpoint, server_pid)?;
        match mode {
            "client-worker-dictionary" => return dictionary_client(client),
            "client-worker-nmt-zh" => return nmt_client(client, Direction::ZhEn),
            "client-worker-nmt-en" => return nmt_client(client, Direction::EnZh),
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
        if mode == "server-nmt-native" {
            if args.next().is_some() {
                return Err("unexpected native fixture argument".into());
            }
            return native_pipe_fixture();
        }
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
            // Both sides use the same original fixture; not the large paging corpus.
            let lex = Lexicon::from_tsv(include_str!("../../../resources/fixtures/lexicon.tsv"))?;
            let mut session = selection::Session::new(7)?;
            pipe.reset_deadline(NORMAL);
            let page = Frame::read_from(&mut pipe)?;
            let q = paging::Request::decode(&page)?;
            assert_eq!(page.request_id, 5);
            assert_eq!(q.key, "ming");
            std::thread::sleep(Duration::from_millis(150));
            session.page(&page, &lex)?.write_to(&mut pipe)?;
            pipe.reset_deadline(NORMAL);
            let request = Frame::read_from(&mut pipe)?;
            let choice = selection::Choice::decode(&request)?;
            assert_eq!(request.request_id, 6);
            assert_eq!(choice.page_id, 5);
            assert_eq!(choice.index, 1);
            let reservation = session.control(&request)?;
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
            let recorded = session.control(&request)?;
            assert_eq!(
                selection::Receipt::accept(&recorded, 7, 6)?,
                selection::Receipt::Recorded
            );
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
            "client-worker-dictionary",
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
            if mode == "client-worker-dictionary" {
                let (service, scope) = dictionary_fixture()?;
                let revoked = Cell::new(false);
                for (revision, direction, pages) in [
                    (2, Direction::EnZh, 2),
                    (3, Direction::ZhEn, 1),
                    (4, Direction::ZhEn, 1),
                ] {
                    let live = Scope {
                        host: NmtContext {
                            revision,
                            ..scope.host
                        },
                        direction,
                        ..scope
                    };
                    let mut route = dictionary::Route::new(&service, live);
                    for _ in 0..pages {
                        let request = Frame::read_from(&mut pipe)?;
                        let response = route.dispatch(
                            &request,
                            || Scope {
                                host: NmtContext {
                                    revision,
                                    ..pipe.nmt_snapshot(&revoked)
                                },
                                ..live
                            },
                            pipe.deadline,
                        )?;
                        response.write_to(&mut pipe)?;
                    }
                }
                assert!(child.0.wait()?.success());
                println!("Pinned dictionary pipe: two directions, bounded pages, exact choice and terminal miss: PASS");
                continue;
            }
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
