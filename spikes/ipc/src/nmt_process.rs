//! Windows child-process transport for the bounded MXN1 core protocol.
//! Use on a service supervisor thread, never in a TSF key/edit callback.
//! This controls a direct trusted child only; it is not an OS sandbox.
//! Production launch must additionally authenticate binary/assets, restrict
//! inherited handles, assign a kill-on-close job before execution and deny
//! network access. Do not expose a raw path/argument interface to clients.
use moxu_core::{
    nmt::{self, Context, Lease, Request, Response, MAX_OUTPUT_BYTES},
    translation::Direction,
};
use std::{
    io::{self, Read, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender, TryRecvError},
    thread::{self, JoinHandle},
    time::Instant,
};

const MAX_PACKET: usize = 44 + MAX_OUTPUT_BYTES;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid NMT packet")
}

fn closed() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "NMT child unavailable")
}

/// Length prefix bounds allocation before reading the body. The core decoder
/// separately validates the exact MXN1 header, UTF-8 and direction/identity.
pub fn read_packet(mut reader: impl Read) -> io::Result<Vec<u8>> {
    let mut header = [0; 4];
    reader.read_exact(&mut header)?;
    let length = u32::from_le_bytes(header) as usize;
    if !(44..=MAX_PACKET).contains(&length) {
        return Err(invalid());
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    Ok(body)
}

pub fn write_packet(mut writer: impl Write, body: &[u8]) -> io::Result<()> {
    if !(44..=MAX_PACKET).contains(&body.len()) {
        return Err(invalid());
    }
    writer.write_all(&(body.len() as u32).to_le_bytes())?;
    writer.write_all(body)?;
    writer.flush()
}

#[derive(Debug)]
pub enum ProcessError {
    Protocol(nmt::Error),
    Transport(io::Error),
}

impl From<nmt::Error> for ProcessError {
    fn from(error: nmt::Error) -> Self {
        Self::Protocol(error)
    }
}

impl From<io::Error> for ProcessError {
    fn from(error: io::Error) -> Self {
        Self::Transport(error)
    }
}

/// Owns one child and its lease, with a dedicated pipe thread. No payloads are
/// included in Debug or routine errors. A replacement is allowed only after
/// try_reap confirms both process exit and transport-thread completion.
pub struct Process {
    lease: Lease,
    child: Child,
    tx: Option<SyncSender<Vec<u8>>>,
    rx: Receiver<io::Result<Vec<u8>>>,
    io_thread: Option<JoinHandle<()>>,
    outstanding: bool,
    reaped: bool,
}

impl Process {
    /// Service-thread operation, not a key callback. Executable and arguments
    /// come only from trusted local configuration, not an NMT request.
    pub fn spawn(
        executable: &Path,
        args: &[&str],
        direction: Direction,
        context: Context,
    ) -> Result<Self, ProcessError> {
        let lease = Lease::new(direction, context)?;
        if !executable.is_absolute() || !executable.is_file() {
            return Err(invalid().into());
        }
        let mut command = Command::new(executable);
        command
            .args(args)
            .env_clear()
            .current_dir(executable.parent().ok_or_else(invalid)?)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some(root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", root);
        }
        let mut child = command.spawn()?;
        let (Some(mut input), Some(mut output)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(closed().into());
        };
        let (tx, jobs) = mpsc::sync_channel::<Vec<u8>>(1);
        let (replies, rx) = mpsc::sync_channel(1);
        let io_thread = thread::Builder::new()
            .name("moxu-nmt-pipe".into())
            .spawn(move || {
                while let Ok(body) = jobs.recv() {
                    let result =
                        write_packet(&mut input, &body).and_then(|()| read_packet(&mut output));
                    let failed = result.is_err();
                    if replies.try_send(result).is_err() || failed {
                        break;
                    }
                }
            });
        let io_thread = match io_thread {
            Ok(thread) => thread,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error.into());
            }
        };
        Ok(Self {
            lease,
            child,
            tx: Some(tx),
            rx,
            io_thread: Some(io_thread),
            outstanding: false,
            reaped: false,
        })
    }

    pub fn is_retired(&self) -> bool {
        self.lease.is_retired()
    }

    /// Irreversibly retire authority before attempting OS termination. If
    /// kill fails, the caller must retain this object and retry cleanup.
    pub fn retire(&mut self) -> io::Result<()> {
        self.lease.retire();
        self.outstanding = false;
        self.tx = None;
        if self.child.try_wait()?.is_none() {
            if let Err(error) = self.child.kill() {
                if self.child.try_wait()?.is_none() {
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    fn check(&mut self, context: Context, now: Instant) -> Result<(), ProcessError> {
        if let Err(error) = self.lease.check(context, now) {
            self.retire()?;
            return Err(error.into());
        }
        match self.child.try_wait() {
            Ok(None) => Ok(()),
            Ok(Some(_)) => {
                self.retire()?;
                Err(closed().into())
            }
            Err(error) => {
                self.retire()?;
                Err(error.into())
            }
        }
    }

    /// At most one bounded packet in flight. Pipe I/O runs only on the
    /// dedicated thread; no wait for child input or inference on submit.
    pub fn submit(
        &mut self,
        context: Context,
        direction: Direction,
        id: u64,
        text: &str,
        now: Instant,
        deadline: Instant,
    ) -> Result<(), ProcessError> {
        self.check(context, now)?;
        let request: Request = match self
            .lease
            .begin(context, direction, id, text, now, deadline)
        {
            Ok(request) => request,
            Err(error) => {
                if self.lease.is_retired() {
                    self.retire()?;
                }
                return Err(error.into());
            }
        };
        if self
            .tx
            .as_ref()
            .is_none_or(|tx| tx.try_send(request.encode()).is_err())
        {
            self.retire()?;
            return Err(closed().into());
        }
        self.outstanding = true;
        Ok(())
    }

    /// Poll only from the service loop with fresh trusted host context and
    /// monotonic time. Do not publish any response without rechecking host
    /// context again at the publication boundary.
    pub fn poll(
        &mut self,
        context: Context,
        now: Instant,
    ) -> Result<Option<Response>, ProcessError> {
        self.check(context, now)?;
        if !self.outstanding {
            return Ok(None);
        }
        match self.rx.try_recv() {
            Ok(Ok(bytes)) => {
                self.outstanding = false;
                match self.lease.finish(context, now, &bytes) {
                    Ok(response) => {
                        if self.lease.is_retired() {
                            self.retire()?;
                        }
                        Ok(Some(response))
                    }
                    Err(error) => {
                        self.retire()?;
                        Err(error.into())
                    }
                }
            }
            Ok(Err(error)) => {
                self.retire()?;
                Err(error.into())
            }
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => {
                self.retire()?;
                Err(closed().into())
            }
        }
    }

    /// Nonblocking cleanup observation. On true, child is reaped and its pipe
    /// thread joined. No direction switch/restart before true. Kill/reap
    /// applies to the direct child; inherited descendant handles need a Job.
    pub fn try_reap(&mut self) -> io::Result<bool> {
        if self.reaped {
            return Ok(true);
        }
        if !self.lease.is_retired() {
            return Ok(false);
        }
        self.retire()?;
        if self.child.try_wait()?.is_none()
            || self
                .io_thread
                .as_ref()
                .is_some_and(|thread| !thread.is_finished())
        {
            return Ok(false);
        }
        if let Some(thread) = self.io_thread.take() {
            thread
                .join()
                .map_err(|_| io::Error::other("NMT pipe thread failed"))?;
        }
        self.reaped = true;
        Ok(true)
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // Fallback only; explicit retire/try_reap on service thread required.
        // Never drop a live process on a TSF callback. A failed OS kill is
        // not proof of cleanup; production Job Object is still required.
        if self.retire().is_ok() {
            let _ = self.child.wait();
        }
    }
}
