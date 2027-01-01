//! Audited Win32 launch boundary for NMT only. Windows 11 x64 target.
//! Job association and explicit inherited handles are set at process creation.
//! This is process-lifetime containment, not a restricted token or network sandbox.
use crate::nmt_process::MemorySample;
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
    process::Child,
};
use windows::Win32::{
    Foundation::{
        LocalFree, SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, HLOCAL, WAIT_OBJECT_0,
        WAIT_TIMEOUT,
    },
    Security::{
        Authorization::ConvertStringSidToSidW, EqualSid, GetTokenInformation, TokenAppContainerSid,
        TokenCapabilities, TokenIsAppContainer, PSID, SECURITY_ATTRIBUTES, SECURITY_CAPABILITIES,
        TOKEN_APPCONTAINER_INFORMATION, TOKEN_QUERY,
    },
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
            CreateProcessW, DeleteProcThreadAttributeList, GetCurrentProcess, GetExitCodeProcess,
            InitializeProcThreadAttributeList, OpenProcessToken, ResumeThread,
            UpdateProcThreadAttribute, WaitForSingleObject, CREATE_NO_WINDOW, CREATE_SUSPENDED,
            CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, LPPROC_THREAD_ATTRIBUTE_LIST,
            PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST,
            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, STARTF_USESTDHANDLES, STARTUPINFOEXW,
        },
    },
};
use windows_core::{PCWSTR, PWSTR};

fn win(error: windows_core::Error) -> io::Error {
    io::Error::other(error)
}

// Win32 PROCESS_MEMORY_COUNTERS_EX (SIZE_T fields are usize on x64).
#[repr(C)]
#[derive(Default)]
struct ProcessCounters {
    cb: u32,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_usage: usize,
}

#[link(name = "kernel32")]
extern "system" {
    fn K32GetProcessMemoryInfo(process: HANDLE, counters: *mut ProcessCounters, size: u32) -> i32;
}

fn counters(process: HANDLE) -> io::Result<ProcessCounters> {
    let mut data = ProcessCounters {
        cb: size_of::<ProcessCounters>() as u32,
        ..Default::default()
    };
    // SAFETY: live process handle and exact writable ABI layout/size.
    let ok =
        unsafe { K32GetProcessMemoryInfo(process, &mut data, size_of::<ProcessCounters>() as u32) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(data)
}

// The fixture owns this Child handle throughout sampling. No PID lookup,
// new process access, or ability to select an unrelated process by ID.
pub(super) fn sample_peer(peer: &Child) -> io::Result<(u64, u64)> {
    let process = HANDLE(peer.as_raw_handle());
    if unsafe { WaitForSingleObject(process, 0) } != WAIT_TIMEOUT {
        return Err(invalid());
    }
    let data = counters(process)?;
    Ok((data.working_set_size as u64, data.private_usage as u64))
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

// Research fixture only. Installer-owned profile provisioning and production
// ACL/identity policy are separate requirements.
struct ProbeSid(PSID);

impl ProbeSid {
    fn parse(value: &str) -> io::Result<Self> {
        if !value.starts_with("S-1-15-2-") || value.len() > 184 {
            return Err(invalid());
        }
        let text = terminated(OsStr::new(value))?;
        let mut sid = PSID::default();
        unsafe { ConvertStringSidToSidW(PCWSTR(text.as_ptr()), &mut sid) }.map_err(win)?;
        Ok(Self(sid))
    }

    fn capabilities(&self) -> SECURITY_CAPABILITIES {
        SECURITY_CAPABILITIES {
            AppContainerSid: self.0,
            ..Default::default()
        }
    }

    fn verify_token(&self, process: HANDLE) -> io::Result<()> {
        let mut token = HANDLE::default();
        unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) }.map_err(win)?;
        let token = unsafe { own(token) };
        let mut flag = 0_u32;
        let mut length = 0;
        unsafe {
            GetTokenInformation(
                handle(&token),
                TokenIsAppContainer,
                Some((&mut flag as *mut u32).cast()),
                size_of::<u32>() as u32,
                &mut length,
            )
        }
        .map_err(win)?;
        if flag != 1 || length != size_of::<u32>() as u32 {
            return Err(invalid());
        }
        let mut bytes = 0;
        let _ = unsafe {
            GetTokenInformation(handle(&token), TokenAppContainerSid, None, 0, &mut bytes)
        };
        if bytes < size_of::<TOKEN_APPCONTAINER_INFORMATION>() as u32 || bytes > 4096 {
            return Err(invalid());
        }
        let mut storage = vec![0_usize; (bytes as usize).div_ceil(size_of::<usize>())];
        unsafe {
            GetTokenInformation(
                handle(&token),
                TokenAppContainerSid,
                Some(storage.as_mut_ptr().cast()),
                bytes,
                &mut length,
            )
        }
        .map_err(win)?;
        if length < size_of::<TOKEN_APPCONTAINER_INFORMATION>() as u32 || length > bytes {
            return Err(invalid());
        }
        // SAFETY: aligned initialized token information; the SID points into
        // storage, which remains live for EqualSid.
        let info = unsafe { &*storage.as_ptr().cast::<TOKEN_APPCONTAINER_INFORMATION>() };
        unsafe { EqualSid(self.0, info.TokenAppContainer) }.map_err(win)?;

        // TOKEN_GROUPS starts with a DWORD GroupCount, followed by aligned
        // SID_AND_ATTRIBUTES entries. Inspect only the count, not pointers.
        let mut bytes = 0;
        let _ =
            unsafe { GetTokenInformation(handle(&token), TokenCapabilities, None, 0, &mut bytes) };
        if bytes < size_of::<u32>() as u32 || bytes > 65536 {
            return Err(invalid());
        }
        let mut groups = vec![0_usize; (bytes as usize).div_ceil(size_of::<usize>())];
        unsafe {
            GetTokenInformation(
                handle(&token),
                TokenCapabilities,
                Some(groups.as_mut_ptr().cast()),
                bytes,
                &mut length,
            )
        }
        .map_err(win)?;
        if length < size_of::<u32>() as u32 || length > bytes {
            return Err(invalid());
        }
        // SAFETY: word-aligned initialized storage; at least a DWORD returned.
        let count = unsafe { *groups.as_ptr().cast::<u32>() };
        if count != 0 {
            return Err(invalid());
        }
        Ok(())
    }
}

impl Drop for ProbeSid {
    fn drop(&mut self) {
        let _ = unsafe { LocalFree(Some(HLOCAL(self.0 .0))) };
    }
}

struct Attributes {
    ptr: LPPROC_THREAD_ATTRIBUTE_LIST,
    // Word-aligned allocation remains alive until DeleteProcThreadAttributeList.
    _storage: Vec<usize>,
}

impl Attributes {
    fn new(count: u32) -> io::Result<Self> {
        let mut bytes = 0;
        // First call intentionally requests the required buffer size.
        let _ = unsafe { InitializeProcThreadAttributeList(None, count, None, &mut bytes) };
        if bytes == 0 || bytes > 65536 {
            return Err(invalid());
        }
        let mut storage = vec![0_usize; bytes.div_ceil(size_of::<usize>())];
        let ptr = LPPROC_THREAD_ATTRIBUTE_LIST(storage.as_mut_ptr().cast());
        unsafe { InitializeProcThreadAttributeList(Some(ptr), count, None, &mut bytes) }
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

impl Attributes {
    fn set_capabilities(&self, caps: &SECURITY_CAPABILITIES) -> io::Result<()> {
        unsafe {
            UpdateProcThreadAttribute(
                self.ptr,
                0,
                PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
                Some((caps as *const SECURITY_CAPABILITIES).cast()),
                size_of_val(caps),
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
    pub(super) fn spawn(
        executable: &Path,
        args: &[&str],
        probe_sid: Option<&str>,
        verified: Option<VerifiedNmt>,
    ) -> io::Result<(Self, File, File)> {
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

        // Explicit environment; never inherit arbitrary parent variables.
        // AppContainer creation needs the broker's LOCALAPPDATA for Windows
        // profile resolution; Windows redirects it into the container profile.
        // Keep keys sorted, do not pass credentials, PATH or user content.
        let mut environment = Vec::new();
        if probe_sid.is_some() {
            let local = std::env::var_os("LOCALAPPDATA").ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "AppContainer LOCALAPPDATA missing")
            })?;
            if !Path::new(&local).is_absolute() {
                return Err(invalid());
            }
            environment.extend("LOCALAPPDATA=".encode_utf16());
            environment.extend(terminated(&local)?);
        }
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
        let sid = probe_sid.map(ProbeSid::parse).transpose()?;
        let capabilities = sid.as_ref().map(ProbeSid::capabilities);
        let attributes = Attributes::new(if capabilities.is_some() { 3 } else { 2 })?;
        if let Some(caps) = &capabilities {
            attributes.set_capabilities(caps)?;
        }
        attributes.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &inherited)?;
        attributes.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs)?;
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = inherited[0];
        startup.StartupInfo.hStdOutput = inherited[1];
        startup.StartupInfo.hStdError = inherited[2];
        startup.lpAttributeList = attributes.ptr;
        let mut flags =
            EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW;
        if sid.is_some() {
            flags |= CREATE_SUSPENDED;
        }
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
                flags,
                Some(environment.as_ptr().cast()),
                PCWSTR(cwd.as_ptr()),
                &startup.StartupInfo,
                &mut info,
            )
        }
        .map_err(|error| io::Error::other(format!("CreateProcessW: {error}")))?;
        // Transfer the verified bundle as soon as a process exists, before
        // any token/resume failure can unwind the launch. JobChild::drop
        // preserves the locks until exit (or until parent exit if unknown).
        let child = Self {
            job,
            process: unsafe { own(info.hProcess) },
            verified,
        };
        let initial_thread = unsafe { own(info.hThread) };
        if let Some(sid) = &sid {
            if let Err(error) = sid.verify_token(handle(&child.process)) {
                let _ = child.kill();
                return Err(io::Error::other(format!("AppContainer token: {error}")));
            }
            // Resume only after the suspended child's exact token checks.
            // A previous suspend count other than one is not an accepted launch.
            if unsafe { ResumeThread(handle(&initial_thread)) } != 1 {
                let _ = child.kill();
                return Err(invalid());
            }
        }
        drop(initial_thread);
        drop(attributes);
        drop(child_input);
        drop(child_output);
        drop(child_error);
        Ok((child, File::from(parent_input), File::from(parent_output)))
    }

    pub(super) fn release_verified(&mut self) {
        self.verified = None;
    }

    pub(super) fn memory_sample(&self) -> io::Result<MemorySample> {
        if self.exited()? {
            return Err(invalid());
        }
        // Read the parent and child consecutively; this is an approximate
        // paired sample, not an atomic snapshot or a unique-page count.
        let parent = counters(unsafe { GetCurrentProcess() })?;
        let worker = counters(handle(&self.process))?;
        Ok(MemorySample {
            parent_ws: parent.working_set_size as u64,
            parent_private: parent.private_usage as u64,
            worker_ws: worker.working_set_size as u64,
            worker_private: worker.private_usage as u64,
            worker_peak_ws: worker.peak_working_set_size as u64,
            worker_peak_commit: worker.peak_pagefile_usage as u64,
        })
    }

    pub(super) fn exited(&self) -> io::Result<bool> {
        match unsafe { WaitForSingleObject(handle(&self.process), 0) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(win(windows_core::Error::from_thread())),
        }
    }

    // Only report a natural exit if the process is already signaled.
    // Never misidentify a supervisor-requested kill as the original crash.
    pub(super) fn exit_code(&self) -> io::Result<Option<u32>> {
        if !self.exited()? {
            return Ok(None);
        }
        let mut code = 0;
        unsafe { GetExitCodeProcess(handle(&self.process), &mut code) }.map_err(win)?;
        Ok(Some(code))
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
