//! Synthetic child only: no model, filesystem output or logging.
//! Explicit network probe uses only a parent-owned IPv4/IPv6 loopback listener.
use moxu_core::nmt::{Outcome, Request, Response};
use moxu_ipc_spike::nmt_process::{read_packet, write_packet};
use std::{io, thread, time::Duration};

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_default();
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    while let Ok(body) = read_packet(&mut input) {
        let Ok(request) = Request::decode(&body) else {
            return;
        };
        match mode.as_str() {
            "stall" => {
                thread::sleep(Duration::from_secs(30));
                return;
            }
            "exit" => std::process::exit(7),
            "descendant" => {
                let exe = std::env::current_exe().unwrap();
                let launched = std::process::Command::new(exe)
                    .arg("exit")
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn();
                let message = match launched {
                    Ok(mut child) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        "unexpected descendant"
                    }
                    Err(_) => "descendant blocked",
                };
                let response =
                    Response::new(request.identity(), Outcome::Translated, message).unwrap();
                if write_packet(&mut output, &response.encode()).is_err() {
                    return;
                }
            }
            "environment-probe" => {
                // The supplied expected path is synthetic test metadata,
                // never echoed or logged. Windows must redirect LOCALAPPDATA.
                let local = std::env::var_os("LOCALAPPDATA");
                let expected = std::path::Path::new(request.text());
                let isolated = local
                    .as_ref()
                    .is_some_and(|path| std::path::Path::new(path) == expected)
                    && std::env::var_os("MOXU_PROBE_SENTINEL").is_none();
                let message = if isolated {
                    "environment isolated"
                } else {
                    "environment mismatch"
                };
                let response =
                    Response::new(request.identity(), Outcome::Translated, message).unwrap();
                if write_packet(&mut output, &response.encode()).is_err() {
                    return;
                }
            }
            "loopback-probe" | "loopback6-probe" => {
                let Ok(port) = request.text().parse::<u16>() else {
                    return;
                };
                let address = if mode == "loopback6-probe" {
                    std::net::SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, port))
                } else {
                    std::net::SocketAddr::from(([127, 0, 0, 1], port))
                };
                let result =
                    std::net::TcpStream::connect_timeout(&address, Duration::from_millis(500));
                let message = match result {
                    Ok(_) => "connected".to_owned(),
                    Err(error) if error.raw_os_error() == Some(10013) => "access denied".to_owned(),
                    Err(error) if error.kind() == io::ErrorKind::TimedOut => "timeout".to_owned(),
                    Err(error) => format!("socket error {}", error.raw_os_error().unwrap_or(0)),
                };
                let response =
                    Response::new(request.identity(), Outcome::Translated, &message).unwrap();
                if write_packet(&mut output, &response.encode()).is_err() {
                    return;
                }
            }
            "truncated" => {
                use std::io::Write;
                let _ = output.write_all(&44_u32.to_le_bytes());
                let _ = output.write_all(b"MXN1");
                let _ = output.flush();
                return;
            }
            "echo" | "wrong-id" => {
                let mut identity = request.identity();
                if mode == "wrong-id" {
                    identity.id = identity.id.wrapping_add(1);
                }
                let Ok(response) = Response::new(identity, Outcome::Translated, request.text())
                else {
                    return;
                };
                if write_packet(&mut output, &response.encode()).is_err() {
                    return;
                }
            }
            _ => return,
        }
    }
}
