//! Windows child-process transport for the bounded MXN1 core protocol.
//! Use on a service supervisor thread, never in a TSF key/edit callback.
//! Child launch uses an atomic Job Object and explicit inherited handles.
//! This is not an OS sandbox: binary/asset authentication and network denial
//! are still required. Do not expose a raw path/argument interface to clients.
use crate::nmt_job::JobChild;
use moxu_core::{
    nmt::{self, Context, Lease, Request, Response, MAX_OUTPUT_BYTES},
    translation::Direction,
};
use moxu_resources::nmt::VerifiedNmt;
use std::{
    io::{self, Read, Write},
    path::Path,
    sync::mpsc::{self, Receiver, SyncSender, TryRecvError},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const MAX_PACKET: usize = 44 + MAX_OUTPUT_BYTES;
const IDLE_TIMEOUT: Duration = Duration::from_secs(15);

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

/// Approximate consecutive parent/worker memory sample. Working sets may
/// count shared pages twice. Lifetime worker peaks are OS counters and must
/// not be added to unrelated parent peaks as an observed aggregate.
#[derive(Clone, Copy, Debug, Default)]
pub struct MemorySample {
    pub parent_ws: u64,
    pub parent_private: u64,
    pub worker_ws: u64,
    pub worker_private: u64,
    pub worker_peak_ws: u64,
    pub worker_peak_commit: u64,
}

/// Owns one child and its lease, with a dedicated pipe thread. No payloads are
/// included in Debug or routine errors. A replacement is allowed only after
/// try_reap confirms both process exit and transport-thread completion.
pub struct Process {
    lease: Lease,
    child: JobChild,
    tx: Option<SyncSender<Vec<u8>>>,
    rx: Receiver<io::Result<Vec<u8>>>,
    io_thread: Option<JoinHandle<()>>,
    outstanding: bool,
    last_activity: Instant,
    reaped: bool,
    reap_failed: bool,
}

impl Process {
    /// Service-thread operation, not a key callback. Executable and arguments
    /// come only from trusted local configuration, not an NMT request.
    pub fn spawn_verified(verified: VerifiedNmt, context: Context) -> Result<Self, ProcessError> {
        Self::launch_verified(verified, context, None)
    }

    /// Explicit native sandbox research route. The broker must provision the
    /// profile and scoped asset ACLs; no fallback to an ordinary process.
    #[doc(hidden)]
    pub fn spawn_verified_appcontainer(
        verified: VerifiedNmt,
        context: Context,
        sid: &str,
    ) -> Result<Self, ProcessError> {
        Self::launch_verified(verified, context, Some(sid))
    }

    fn launch_verified(
        verified: VerifiedNmt,
        context: Context,
        sid: Option<&str>,
    ) -> Result<Self, ProcessError> {
        let direction = verified.direction();
        let executable = verified.executable().to_owned();
        let config = verified.config().to_str().ok_or_else(invalid)?.to_owned();
        let name = match direction {
            Direction::ZhEn => "zh-Hant-en",
            Direction::EnZh => "en-zh-Hant",
        };
        let args = [config.as_str(), "--mxn1-worker", name];
        Self::launch(&executable, &args, direction, context, Some(verified), sid)
    }

    /// Synthetic integration fixture only; not a production launch route.
    #[doc(hidden)]
    pub fn spawn_fixture(
        executable: &Path,
        args: &[&str],
        direction: Direction,
        context: Context,
    ) -> Result<Self, ProcessError> {
        if executable.file_name().and_then(|name| name.to_str()) != Some("nmt-fixture.exe") {
            return Err(invalid().into());
        }
        Self::launch(executable, args, direction, context, None, None)
    }

    /// Explicit synthetic AppContainer probe, never an ordinary model launch.
    #[doc(hidden)]
    pub fn spawn_fixture_appcontainer(
        executable: &Path,
        args: &[&str],
        direction: Direction,
        context: Context,
        sid: &str,
    ) -> Result<Self, ProcessError> {
        if executable.file_name().and_then(|name| name.to_str()) != Some("nmt-fixture.exe") {
            return Err(invalid().into());
        }
        Self::launch(executable, args, direction, context, None, Some(sid))
    }

    fn launch(
        executable: &Path,
        args: &[&str],
        direction: Direction,
        context: Context,
        verified: Option<VerifiedNmt>,
        probe_sid: Option<&str>,
    ) -> Result<Self, ProcessError> {
        let lease = Lease::new(direction, context)?;
        if !executable.is_absolute() || !executable.is_file() {
            return Err(invalid().into());
        }
        let (child, mut input, mut output) =
            JobChild::spawn(executable, args, probe_sid, verified)?;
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
            last_activity: Instant::now(),
            reaped: false,
            reap_failed: false,
        })
    }

    /// Diagnostic only; no trimming, hard memory cap, or policy bypass.
    pub fn memory_sample(&self) -> io::Result<MemorySample> {
        self.child.memory_sample()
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
        if !self.child.exited()? {
            if let Err(error) = self.child.kill() {
                if !self.child.exited()? {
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
        if !self.outstanding && now.saturating_duration_since(self.last_activity) >= IDLE_TIMEOUT {
            self.retire()?;
            return Err(nmt::Error::Expired.into());
        }
        match self.child.exited() {
            Ok(false) => Ok(()),
            Ok(true) => {
                let error = self.child_failure(closed());
                self.retire()?;
                Err(error.into())
            }
            Err(error) => {
                self.retire()?;
                Err(error.into())
            }
        }
    }

    // Capture the already-observed exit status before requesting termination.
    // No wait on a service tick, no child stderr or payload in this diagnostic.
    fn child_failure(&self, error: io::Error) -> io::Error {
        let status = self.child.exit_code().ok().flatten();
        let detail = match status {
            Some(code) => format!("NMT child exit=0x{code:08X}"),
            None => "NMT child exit unknown before retirement".to_owned(),
        };
        io::Error::new(error.kind(), format!("{error}; {detail}"))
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
        self.last_activity = now;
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
                self.last_activity = now;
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
                let error = self.child_failure(error);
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
    /// is bounded by the one-process Job Object and handle allowlist.
    pub fn try_reap(&mut self) -> io::Result<bool> {
        if self.reap_failed {
            return Err(io::Error::other("NMT cleanup previously failed"));
        }
        if self.reaped {
            return Ok(true);
        }
        if !self.lease.is_retired() {
            return Ok(false);
        }
        self.retire()?;
        if !self.child.exited()?
            || self
                .io_thread
                .as_ref()
                .is_some_and(|thread| !thread.is_finished())
        {
            return Ok(false);
        }
        if let Some(thread) = self.io_thread.take() {
            // Joining consumes the handle even on panic. Latch failure
            // before returning; a later call must not unlock the bundle.
            latch_join(&mut self.reap_failed, thread.join().is_ok())?;
        }
        self.child.release_verified();
        self.reaped = true;
        Ok(true)
    }
}

fn latch_join(failed: &mut bool, joined: bool) -> io::Result<()> {
    *failed |= !joined;
    if *failed {
        Err(io::Error::other("NMT pipe thread failed"))
    } else {
        Ok(())
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // Explicit retire/try_reap required for replacement. Verified child
        // Drop may wait up to five seconds to preserve file locks.
        let _ = self.retire();
    }
}

#[cfg(test)]
mod cleanup_tests {
    use super::*;

    #[test]
    fn consumed_panicked_join_never_becomes_success() {
        let mut failed = false;
        let thread = thread::spawn(|| panic!("synthetic cleanup fault"));
        assert!(latch_join(&mut failed, thread.join().is_ok()).is_err());
        assert!(failed);
        assert!(latch_join(&mut failed, true).is_err());
        let mut clean = false;
        assert!(latch_join(&mut clean, true).is_ok());
        assert!(!clean);
    }
}
