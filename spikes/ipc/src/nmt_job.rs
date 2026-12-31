//! Audited Win32 launch boundary for NMT only. Windows 11 x64 target.
//! Job association and explicit inherited handles are set at process creation.
//! This is process-lifetime containment, not a restricted token or network sandbox.
use moxu_resources::nmt::VerifiedNmt;
use std::{
    ffi::OsStr,
    fs::File,
    io,
    mem::{size_of, size_of_val},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
};
use windows::Win32::{
    Foundation::{SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, WAIT_OBJECT_0, WAIT_TIMEOUT},
    Security::SECURITY_ATTRIBUTES,
    Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_WRITE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        OPEN_EXISTING,
    },
    System::{
        JobObjects::{
            CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
            TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        },
        Pipes::CreatePipe,
        Threading::{
            CreateProcessW, DeleteProcThreadAttributeList, InitializeProcThreadAttributeList,
            UpdateProcThreadAttribute, WaitForSingleObject, CREATE_NO_WINDOW,
            CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, LPPROC_THREAD_ATTRIBUTE_LIST,
            PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST,
            STARTF_USESTDHANDLES, STARTUPINFOEXW,
        },
    },
};
use windows_core::{PCWSTR, PWSTR};

fn win(error: windows_core::Error) -> io::Error {
    io::Error::other(error)
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "invalid NMT launch configuration",
    )
}

fn handle(owned: &OwnedHandle) -> HANDLE {
    HANDLE(owned.as_raw_handle())
}

// Only called for newly owned, successful Win32 result handles.
unsafe fn own(raw: HANDLE) -> OwnedHandle {
    unsafe { OwnedHandle::from_raw_handle(raw.0) }
}

fn wide(value: &OsStr) -> io::Result<Vec<u16>> {
    let result: Vec<_> = value.encode_wide().collect();
    if result.contains(&0) {
        return Err(invalid());
    }
    Ok(result)
}

fn terminated(value: &OsStr) -> io::Result<Vec<u16>> {
    let mut result = wide(value)?;
    result.push(0);
    Ok(result)
}

// Always quote; preserve backslashes preceding a quote or the closing quote.
fn quote(value: &OsStr, out: &mut Vec<u16>) -> io::Result<()> {
    out.push(34);
    let mut slashes = 0;
    for ch in wide(value)? {
        if ch == 92 {
            slashes += 1;
            continue;
        }
        let count = if ch == 34 { slashes * 2 + 1 } else { slashes };
        out.extend(std::iter::repeat_n(92, count));
        slashes = 0;
        out.push(ch);
    }
    out.extend(std::iter::repeat_n(92, slashes * 2));
    out.push(34);
    Ok(())
}

fn pipe(security: &SECURITY_ATTRIBUTES) -> io::Result<(OwnedHandle, OwnedHandle)> {
    let mut read = HANDLE::default();
    let mut write = HANDLE::default();
    // SAFETY: initialized output slots and valid security attributes.
    unsafe { CreatePipe(&mut read, &mut write, Some(security), 4096) }.map_err(win)?;
    Ok(unsafe { (own(read), own(write)) })
}

struct Attributes {
    ptr: LPPROC_THREAD_ATTRIBUTE_LIST,
    // Word-aligned allocation remains alive until DeleteProcThreadAttributeList.
    _storage: Vec<usize>,
}

impl Attributes {
    fn new() -> io::Result<Self> {
        let mut bytes = 0;
        // First call intentionally requests the required buffer size.
        let _ = unsafe { InitializeProcThreadAttributeList(None, 2, None, &mut bytes) };
        if bytes == 0 || bytes > 65536 {
            return Err(invalid());
        }
        let mut storage = vec![0_usize; bytes.div_ceil(size_of::<usize>())];
        let ptr = LPPROC_THREAD_ATTRIBUTE_LIST(storage.as_mut_ptr().cast());
        unsafe { InitializeProcThreadAttributeList(Some(ptr), 2, None, &mut bytes) }
            .map_err(win)?;
        Ok(Self {
            ptr,
            _storage: storage,
        })
    }

    // The caller keeps the handle arrays alive through CreateProcessW.
    fn set(&self, attribute: u32, handles: &[HANDLE]) -> io::Result<()> {
        unsafe {
            UpdateProcThreadAttribute(
                self.ptr,
                0,
                attribute as usize,
                Some(handles.as_ptr().cast()),
                size_of_val(handles),
                None,
                None,
            )
        }
        .map_err(win)
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.ptr) };
    }
}

pub(super) struct JobChild {
    // Dropping the only non-inheritable job handle kills any remaining member.
    job: OwnedHandle,
    process: OwnedHandle,
    verified: Option<VerifiedNmt>,
}

impl JobChild {
    pub(super) fn spawn(executable: &Path, args: &[&str]) -> io::Result<(Self, File, File)> {
        if !executable.is_absolute() || !executable.is_file() {
            return Err(invalid());
        }
        let app = terminated(executable.as_os_str())?;
        let cwd = terminated(executable.parent().ok_or_else(invalid)?.as_os_str())?;
        let mut command = Vec::new();
        quote(executable.as_os_str(), &mut command)?;
        for arg in args {
            command.push(32);
            quote(OsStr::new(arg), &mut command)?;
        }
        command.push(0);
        if command.len() > 32767 {
            return Err(invalid());
        }

        // Explicit environment; no inherited credentials, PATH or user data.
        // The native benchmark uses the same two-thread configuration.
        let mut environment = Vec::new();
        for value in ["MKL_NUM_THREADS=2", "OMP_NUM_THREADS=2"] {
            environment.extend(terminated(OsStr::new(value))?);
        }
        environment.extend("SystemRoot=".encode_utf16());
        environment.extend(terminated(
            &std::env::var_os("SystemRoot").ok_or_else(invalid)?,
        )?);
        environment.push(0);

        let job = unsafe { own(CreateJobObjectW(None, PCWSTR::null()).map_err(win)?) };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
        limits.BasicLimitInformation.ActiveProcessLimit = 1;
        // No WS trimming or artificial commit limit: product RAM remains a
        // separately measured gate. No breakaway flag.
        unsafe {
            SetInformationJobObject(
                handle(&job),
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of_val(&limits) as u32,
            )
        }
        .map_err(win)?;

        let security = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            bInheritHandle: true.into(),
            ..Default::default()
        };
        let (child_input, parent_input) = pipe(&security)?;
        let (parent_output, child_output) = pipe(&security)?;
        for parent in [&parent_input, &parent_output] {
            unsafe {
                SetHandleInformation(handle(parent), HANDLE_FLAG_INHERIT.0, Default::default())
            }
            .map_err(win)?;
        }
        let null = terminated(OsStr::new("NUL"))?;
        let child_error = unsafe {
            own(CreateFileW(
                PCWSTR(null.as_ptr()),
                FILE_GENERIC_WRITE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                Some(&security),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
            .map_err(win)?)
        };
        let inherited = [
            handle(&child_input),
            handle(&child_output),
            handle(&child_error),
        ];
        let jobs = [handle(&job)];
        // Arrays must outlive the attribute list and CreateProcessW call.
        let attributes = Attributes::new()?;
        attributes.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &inherited)?;
        attributes.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs)?;
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = inherited[0];
        startup.StartupInfo.hStdOutput = inherited[1];
        startup.StartupInfo.hStdError = inherited[2];
        startup.lpAttributeList = attributes.ptr;
        let mut info = PROCESS_INFORMATION::default();
        // SAFETY: explicit absolute application, writable UTF-16 command,
        // terminated environment/cwd, live attributes and owned stdio handles.
        // Fail closed: no fallback to an unconstrained child.
        unsafe {
            CreateProcessW(
                PCWSTR(app.as_ptr()),
                Some(PWSTR(command.as_mut_ptr())),
                None,
                None,
                true,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW,
                Some(environment.as_ptr().cast()),
                PCWSTR(cwd.as_ptr()),
                &startup.StartupInfo,
                &mut info,
            )
        }
        .map_err(win)?;
        let process = unsafe { own(info.hProcess) };
        drop(unsafe { own(info.hThread) });
        drop(attributes);
        drop(child_input);
        drop(child_output);
        drop(child_error);
        Ok((
            Self {
                job,
                process,
                verified: None,
            },
            File::from(parent_input),
            File::from(parent_output),
        ))
    }

    pub(super) fn retain_verified(&mut self, verified: VerifiedNmt) {
        self.verified = Some(verified);
    }

    pub(super) fn release_verified(&mut self) {
        self.verified = None;
    }

    pub(super) fn exited(&self) -> io::Result<bool> {
        match unsafe { WaitForSingleObject(handle(&self.process), 0) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(win(windows_core::Error::from_thread())),
        }
    }

    pub(super) fn kill(&self) -> io::Result<()> {
        unsafe { TerminateJobObject(handle(&self.job), 1) }.map_err(win)
    }
}

impl Drop for JobChild {
    fn drop(&mut self) {
        if let Some(verified) = self.verified.take() {
            // Last-resort service-thread shutdown. Do not unlock verified
            // files until actual process exit. Never call from TSF callbacks.
            if !self.exited().unwrap_or(false) {
                let _ = self.kill();
                let status = unsafe { WaitForSingleObject(handle(&self.process), 5000) };
                if status != WAIT_OBJECT_0 {
                    // Fail closed: keep locks until parent exit rather than
                    // permit replacement under a child whose exit is unknown.
                    std::mem::forget(verified);
                }
            }
        }
    }
}
