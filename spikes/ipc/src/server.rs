//! Local named-pipe server transport shared by disposable service fixtures.
//! Retains the existing same-user DACL, remote rejection, PID verification,
//! absolute deadlines and cancellation/drain behavior. Not a production
//! broker or an independent host privacy authority.
use std::{
    io::{self, Read, Write},
    process::Child,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{
        CloseHandle, LocalFree, ERROR_BROKEN_PIPE, ERROR_INSUFFICIENT_BUFFER, ERROR_IO_PENDING,
        ERROR_NO_DATA, ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED, HANDLE, HLOCAL,
        WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        },
        GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
        TOKEN_USER,
    },
    Storage::FileSystem::{
        ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX,
    },
    System::{
        Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, PIPE_READMODE_BYTE,
            PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
        },
        Threading::{CreateEventW, GetCurrentProcess, OpenProcessToken, WaitForSingleObject},
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
    },
};
use windows_core::{Error, HRESULT, PCWSTR, PWSTR};

pub type AnyResult<T> = Result<T, Box<dyn std::error::Error>>;
pub const NORMAL: Duration = Duration::from_secs(3);

struct Owned(HANDLE);
impl Drop for Owned {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}
pub struct ChildGuard(pub Child);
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

pub fn current_sid() -> AnyResult<String> {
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

pub struct Pipe {
    handle: Owned,
    deadline: Instant,
}
impl Pipe {
    pub fn create(name: &str, sid: &str) -> AnyResult<Self> {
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
    pub fn connect(&self) -> io::Result<()> {
        self.op(true, |ov| unsafe {
            ConnectNamedPipe(self.handle.0, Some(ov))
        })?;
        Ok(())
    }
    pub fn verify_client(&self, expected: u32) -> AnyResult<()> {
        let mut actual = 0;
        unsafe {
            GetNamedPipeClientProcessId(self.handle.0, &mut actual)?;
        }
        if actual != expected {
            return Err("unexpected test client PID".into());
        }
        Ok(())
    }
    pub fn cap_deadline(&mut self, deadline: Instant) {
        self.deadline = self.deadline.min(deadline);
    }

    pub fn reset_deadline(&mut self, duration: Duration) {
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

