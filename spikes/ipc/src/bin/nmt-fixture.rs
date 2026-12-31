//! Synthetic child only: no model, filesystem output, networking or logging.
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
                let response = Response::new(request.identity(), Outcome::Translated, message)
                    .unwrap();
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
