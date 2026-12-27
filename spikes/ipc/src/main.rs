//! Disposable cross-process transport probe. Never use this synchronous transport in TSF.
#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use moxu_ipc_spike::Frame;
    use std::{fs::{File, OpenOptions}, os::windows::{fs::OpenOptionsExt, io::FromRawHandle}, process::Command, time::{SystemTime, UNIX_EPOCH}};
    use windows::Win32::{
        Foundation::{ERROR_PIPE_CONNECTED, HLOCAL, LocalFree},
        Security::{Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES},
        Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX},
        System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT},
    };
    use windows_core::{Error, PCWSTR};

    let mut args = std::env::args().skip(1);
    let mode = args.next().ok_or("expected server or client")?;
    let arg = args.next().ok_or("expected test SID or pipe path")?;
    if mode == "client" {
        if !arg.starts_with(r"\\.\pipe\MoXu-spike-") {
            return Err("invalid test endpoint".into());
        }
        // SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION: no impersonation.
        let mut pipe = OpenOptions::new().read(true).write(true).security_qos_flags(0x0011_0000).open(arg)?;
        Frame { kind: 1, request_id: 1, payload: b"synthetic-ping".to_vec() }.write_to(&mut pipe)?;
        let reply = Frame::read_from(&mut pipe)?;
        assert_eq!(reply, Frame { kind: 2, request_id: 1, payload: b"synthetic-ping".to_vec() });
        return Ok(());
    }
    if mode != "server" || !arg.starts_with("S-1-") || !arg[4..].bytes().all(|b| b.is_ascii_digit() || b == b'-') {
        return Err("invalid mode or current-user SID".into());
    }
    // The caller is the CI harness, which obtains the SID from its own Windows token.
    // This is not a production peer-authentication scheme.
    let sddl: Vec<u16> = format!("D:P(A;;GA;;;{arg})").encode_utf16().chain(Some(0)).collect();
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let name = format!(r"\\.\pipe\MoXu-spike-{}-{stamp}", std::process::id());
    let name_w: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();

    for _ in 0..2 {
        let handle = unsafe {
            let mut descriptor = PSECURITY_DESCRIPTOR::default();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(PCWSTR(sddl.as_ptr()), 1, &mut descriptor, None)?;
            let sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor.0,
                bInheritHandle: false.into(),
            };
            let h = CreateNamedPipeW(PCWSTR(name_w.as_ptr()),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1, 8192, 8192, 0, Some(&sa));
            let err = if h.is_invalid() { Some(Error::from_thread()) } else { None };
            let _ = LocalFree(Some(HLOCAL(descriptor.0)));
            if let Some(err) = err { return Err(err.into()); }
            h
        };
        let mut pipe = unsafe { File::from_raw_handle(handle.0) };
        let mut child = Command::new(std::env::current_exe()?).arg("client").arg(&name).spawn()?;
        if let Err(e) = unsafe { ConnectNamedPipe(handle, None) } {
            if e.code() != windows_core::HRESULT::from_win32(ERROR_PIPE_CONNECTED.0) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e.into());
            }
        }
        let frame = Frame::read_from(&mut pipe)?;
        assert_eq!(frame.kind, 1);
        assert_eq!(frame.payload, b"synthetic-ping");
        Frame { kind: 2, request_id: frame.request_id, payload: frame.payload }.write_to(&mut pipe)?;
        assert!(child.wait()?.success());
        drop(pipe);
    }
    println!("Two independent child-process named-pipe round trips passed");
    Ok(())
}
#[cfg(not(windows))]
fn main() {
    eprintln!("Windows required");
    std::process::exit(1);
}
