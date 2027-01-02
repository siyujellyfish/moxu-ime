//! Windows-only verified local pipe client. Owns its overlapped handle;
//! callers cannot supply a synchronous file or reuse a failed connection.
use crate::{worker::Cancellation, Frame};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};
use windows::Win32::{
    Foundation::{
        CloseHandle, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_PIPE_NOT_CONNECTED,
        HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    Storage::FileSystem::{ReadFile, WriteFile, FILE_FLAG_OVERLAPPED},
    System::{
        Pipes::{GetNamedPipeServerProcessId, PeekNamedPipe},
        Threading::{CreateEventW, WaitForSingleObject},
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
    },
};
use windows_core::{Error, HRESULT, PCWSTR};

struct Owned(HANDLE);
impl Drop for Owned {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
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

// Own no raw handle: the worker retains the File throughout every operation.
// Only this worker thread touches the handle. Each operation owns its event
// and OVERLAPPED until completion, including after cancellation.
struct ClientIo<'a> {
    file: &'a File,
    deadline: Instant,
    cancel: &'a Cancellation,
    pending_read: Option<&'a AtomicBool>,
}
impl ClientIo<'_> {
    fn check(&self) -> io::Result<u32> {
        if self.cancel.is_cancelled() {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "client invalidated",
            ));
        }
        wait_ms(self.deadline)
    }

    fn op(
        &self,
        read: bool,
        start: impl FnOnce(*mut OVERLAPPED) -> windows_core::Result<()>,
    ) -> io::Result<usize> {
        self.check()?;
        let handle = HANDLE(self.file.as_raw_handle());
        let event =
            Owned(unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.map_err(win_io)?);
        let mut ov = OVERLAPPED {
            hEvent: event.0,
            ..Default::default()
        };
        match start(&mut ov) {
            Ok(()) => {}
            Err(error) if error.code() == HRESULT::from_win32(ERROR_IO_PENDING.0) => {
                if read {
                    if let Some(flag) = self.pending_read {
                        flag.store(true, Ordering::Release);
                    }
                }
                let result = loop {
                    let ms = match self.check() {
                        Ok(ms) => ms.min(10),
                        Err(error) => break Err(error),
                    };
                    let status = unsafe { WaitForSingleObject(event.0, ms) };
                    if status == WAIT_OBJECT_0 {
                        break self.check().map(|_| ());
                    }
                    if status != WAIT_TIMEOUT {
                        break Err(win_io(Error::from_thread()));
                    }
                };
                if let Err(error) = result {
                    unsafe {
                        // CancelIoEx can race completion. Always drain before
                        // returning and releasing the event/stack/buffer.
                        let _ = CancelIoEx(handle, Some(&ov));
                        let mut ignored = 0;
                        let _ = GetOverlappedResult(handle, &ov, &mut ignored, true);
                    }
                    return Err(error);
                }
            }
            Err(error) => return Err(win_io(error)),
        }
        let mut transferred = 0;
        unsafe { GetOverlappedResult(handle, &ov, &mut transferred, false) }.map_err(win_io)?;
        self.check()?;
        Ok(transferred as usize)
    }
}
impl Read for ClientIo<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        self.op(true, |ov| unsafe {
            ReadFile(HANDLE(self.file.as_raw_handle()), Some(buf), None, Some(ov))
        })
    }
}
impl Write for ClientIo<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        self.op(false, |ov| unsafe {
            WriteFile(HANDLE(self.file.as_raw_handle()), Some(buf), None, Some(ov))
        })
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Own one connection; call exchange only from the dedicated worker.
pub struct Client {
    file: Option<File>,
}

impl Client {
    /// The caller supplies a fixture-local endpoint and expected peer PID.
    /// This is not a production authentication or service discovery handshake.
    pub fn open(endpoint: &str, expected_pid: u32) -> io::Result<Self> {
        if expected_pid == 0 || !endpoint.starts_with(r"\\.\pipe\MoXu-spike-") {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid local endpoint",
            ));
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .security_qos_flags(0x0011_0000)
            .custom_flags(FILE_FLAG_OVERLAPPED.0)
            .open(endpoint)?;
        let mut actual = 0;
        unsafe { GetNamedPipeServerProcessId(HANDLE(file.as_raw_handle()), &mut actual) }
            .map_err(win_io)?;
        if actual != expected_pid {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "unexpected server PID",
            ));
        }
        Ok(Self { file: Some(file) })
    }

    /// Non-consuming idle check on the dedicated transport worker only.
    /// A reply outside an outstanding exchange is a protocol violation.
    /// The observed disconnect is sticky; this is not continuous peer proof.
    pub fn check_idle(&mut self) -> io::Result<()> {
        let file = self
            .file
            .as_ref()
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "client closed"))?;
        let mut available = 0;
        let result = unsafe {
            PeekNamedPipe(
                HANDLE(file.as_raw_handle()),
                None,
                0,
                None,
                Some(&mut available),
                None,
            )
        }
        .map_err(win_io)
        .and_then(|()| {
            if available == 0 {
                Ok(())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unsolicited pipe data",
                ))
            }
        });
        if result.is_err() {
            self.file = None;
        }
        result
    }

    pub fn exchange(
        &mut self,
        request: Frame,
        deadline: Instant,
        cancel: &Cancellation,
    ) -> io::Result<Frame> {
        self.exchange_observed(request, deadline, cancel, None)
    }

    /// Fixture-only observation of a real pending read, not an I/O callback.
    #[doc(hidden)]
    pub fn exchange_observed(
        &mut self,
        request: Frame,
        deadline: Instant,
        cancel: &Cancellation,
        pending_read: Option<&AtomicBool>,
    ) -> io::Result<Frame> {
        let file = self
            .file
            .as_ref()
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "client closed"))?;
        let mut io = ClientIo {
            file,
            deadline,
            cancel,
            pending_read,
        };
        let result = request
            .write_to(&mut io)
            .and_then(|_| Frame::read_from(&mut io));
        if result.is_err() {
            // A partial frame or failed operation poisons the byte stream.
            // ClientIo drains pending kernel work before returning.
            self.file = None;
        }
        result
    }
}
