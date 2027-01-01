//! Explicit host NMT route on the bounded MOXU transport. The outer frame
//! ID is distinct from the private worker ID/generation. No client settings,
//! file paths, SID, permission flags, learning receipt or document write.
//! A real authenticated connection and live host policy are prerequisites.
use crate::{
    nmt_job::sample_peer,
    nmt_process::{MemorySample, ProcessError},
    nmt_service::{Installation, NmtService},
    nmt_supervisor::State,
    Frame,
};
use moxu_core::{
    nmt::{Context, Error, Identity, Lease, Outcome, Request, Response},
    translation::Direction,
};
use std::{io, process::Child, time::Instant};

/// Non-cloneable publication ticket. Consume once, only with fresh host
/// state. The host supplies the original local deadline, never a wire clock.
pub struct HostTicket {
    identity: Identity,
    context: Context,
    deadline: Instant,
}

impl HostTicket {
    pub fn begin(
        id: u64,
        host: Context,
        direction: Direction,
        text: &str,
        now: Instant,
        deadline: Instant,
    ) -> Result<(Self, Frame), Error> {
        let mut lease = Lease::new(direction, host)?;
        let request = lease.begin(host, direction, id, text, now, deadline)?;
        let ticket = Self {
            identity: request.identity(),
            context: host,
            deadline,
        };
        let frame = Frame {
            kind: 1,
            request_id: id,
            payload: request.encode(),
        };
        Ok((ticket, frame))
    }

    fn decode(
        frame: &Frame,
        host: Context,
        now: Instant,
        deadline: Instant,
    ) -> Result<(Self, Request), Error> {
        if frame.kind != 1 {
            return Err(Error::Invalid);
        }
        let request = Request::decode(&frame.payload)?;
        let id = request.identity();
        let mut lease = Lease::new(id.direction, host)?;
        let checked = lease.begin(
            host,
            id.direction,
            frame.request_id,
            request.text(),
            now,
            deadline,
        )?;
        if checked.identity() != id {
            return Err(Error::Stale);
        }
        Ok((
            Self {
                identity: id,
                context: host,
                deadline,
            },
            request,
        ))
    }

    fn check(&self, current: Context, now: Instant) -> Result<(), Error> {
        if current != self.context {
            return Err(Error::Stale);
        }
        if now >= self.deadline {
            return Err(Error::Expired);
        }
        Ok(())
    }

    pub fn accept(self, frame: &Frame, current: Context, now: Instant) -> Result<Response, Error> {
        self.check(current, now)?;
        if frame.kind != 2 || frame.request_id != self.identity.id {
            return Err(Error::Stale);
        }
        let response = Response::decode(&frame.payload)?;
        if response.identity() != self.identity || response.outcome() != Outcome::Translated {
            return Err(Error::Stale);
        }
        Ok(response)
    }

    // Worker identity has already been authenticated by Supervisor/Lease.
    // Do not expose its generation or let the peer choose the worker ID.
    fn reply(
        self,
        worker_id: u64,
        response: Response,
        current: Context,
        now: Instant,
    ) -> Result<Frame, Error> {
        self.check(current, now)?;
        let worker = response.identity();
        if worker.id != worker_id
            || worker.session != self.identity.session
            || worker.revision != self.identity.revision
            || worker.direction != self.identity.direction
            || response.outcome() != Outcome::Translated
        {
            return Err(Error::Stale);
        }
        let response = Response::new(self.identity, Outcome::Translated, response.text())?;
        Ok(Frame {
            kind: 2,
            request_id: self.identity.id,
            payload: response.encode(),
        })
    }
}

/// Three consecutive samples from live, owned process handles. Diagnostic
/// only: shared pages can be counted more than once, and intervals are not
/// atomic. Never add independent lifetime peaks as a measured total.
#[derive(Clone, Copy, Debug)]
pub struct TripletMemory {
    pub service_worker: MemorySample,
    pub host_ws: u64,
    pub host_private: u64,
    pub sample_us: u128,
}

impl TripletMemory {
    pub fn total_ws(self) -> u64 {
        self.service_worker.parent_ws + self.service_worker.worker_ws + self.host_ws
    }

    pub fn total_private(self) -> u64 {
        self.service_worker.parent_private + self.service_worker.worker_private + self.host_private
    }
}

struct Pending {
    ticket: HostTicket,
    worker_id: u64,
}

/// One route/owner for an authenticated connection. The owning service
/// process must not create parallel routes or recreate a poisoned owner.
/// No OS pipe or TSF callback integration is implied by this facade.
pub struct Route {
    session: u64,
    last_id: u64,
    pending: Option<Pending>,
    service: NmtService,
    disconnected: bool,
}

impl Route {
    pub fn new(session: u64, installation: Installation) -> Result<Self, Error> {
        if session == 0 {
            return Err(Error::Denied);
        }
        Ok(Self {
            session,
            last_id: 0,
            pending: None,
            service: NmtService::new(installation),
            disconnected: false,
        })
    }

    pub fn state(&self) -> State {
        self.service.state()
    }

    fn check_session(&mut self, host: Context) -> Result<(), ProcessError> {
        if self.disconnected {
            return Err(Error::Retired.into());
        }
        if host.session != self.session {
            self.disconnect()?;
            return Err(Error::Stale.into());
        }
        Ok(())
    }

    /// Dispatch on the owning service thread only. The broker supplies the
    /// deadline and trusted policy reader independently of the frame.
    pub fn submit(
        &mut self,
        frame: &Frame,
        mut snapshot: impl FnMut() -> Context,
        deadline: Instant,
    ) -> Result<(), ProcessError> {
        let host = snapshot();
        self.check_session(host)?;
        let now = Instant::now();
        if let Some(pending) = &self.pending {
            if let Err(error) = pending.ticket.check(host, now) {
                self.cancel()?;
                return Err(error.into());
            }
            return Err(Error::Busy.into());
        }
        let (ticket, request) = match HostTicket::decode(frame, host, now, deadline) {
            Ok(value) => value,
            Err(error) => {
                self.cancel()?;
                return Err(error.into());
            }
        };
        if frame.request_id <= self.last_id {
            self.cancel()?;
            return Err(Error::Stale.into());
        }
        // Burn accepted host IDs even when verification/launch fails.
        self.last_id = frame.request_id;
        let worker_id = self.service.request_bound(
            host,
            snapshot,
            request.identity().direction,
            request.text(),
            deadline,
        )?;
        self.pending = Some(Pending { ticket, worker_id });
        Ok(())
    }

    pub fn poll(
        &mut self,
        mut snapshot: impl FnMut() -> Context,
    ) -> Result<Option<Frame>, ProcessError> {
        let host = snapshot();
        self.check_session(host)?;
        if let Some(pending) = &self.pending {
            if let Err(error) = pending.ticket.check(host, Instant::now()) {
                self.cancel()?;
                return Err(error.into());
            }
        }
        let response = match self.service.poll(|| host) {
            Ok(response) => response,
            Err(error) => {
                self.cancel()?;
                return Err(error);
            }
        };
        let Some(response) = response else {
            return Ok(None);
        };
        let Some(pending) = self.pending.take() else {
            self.cancel()?;
            return Err(Error::Stale.into());
        };
        match pending
            .ticket
            .reply(pending.worker_id, response, snapshot(), Instant::now())
        {
            Ok(frame) => Ok(Some(frame)),
            Err(error) => {
                self.cancel()?;
                Err(error.into())
            }
        }
    }

    pub fn cancel(&mut self) -> io::Result<()> {
        self.pending = None;
        self.service.cancel()
    }

    /// Terminal connection revocation. Retain the owner until explicit reap;
    /// never create a replacement route after uncertain cleanup.
    pub fn disconnect(&mut self) -> io::Result<()> {
        self.disconnected = true;
        self.cancel()
    }

    /// Explicit fixture telemetry; caller must own and verify the peer
    /// process. No user-supplied PID or memory query in the wire protocol.
    #[doc(hidden)]
    pub fn sample_triplet(&self, peer: &Child) -> io::Result<Option<TripletMemory>> {
        let start = Instant::now();
        let Some(service_worker) = self.service.memory_sample()? else {
            return Ok(None);
        };
        let (host_ws, host_private) = sample_peer(peer)?;
        Ok(Some(TripletMemory {
            service_worker,
            host_ws,
            host_private,
            sample_us: start.elapsed().as_micros(),
        }))
    }

    pub fn try_reap(&mut self) -> io::Result<bool> {
        self.service.try_reap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use moxu_core::nmt::{Sensitivity, MAX_REQUEST_TIME};
    use moxu_resources::nmt::RuntimePin;
    use std::path::PathBuf;

    fn host() -> Context {
        Context {
            session: 1,
            revision: 2,
            generation: 3,
            enabled: true,
            focused: true,
            sensitivity: Sensitivity::Normal,
        }
    }

    fn request(now: Instant) -> (HostTicket, Frame) {
        HostTicket::begin(
            42,
            host(),
            Direction::ZhEn,
            "synthetic",
            now,
            now + MAX_REQUEST_TIME,
        )
        .unwrap()
    }

    #[test]
    fn separates_host_and_worker_identity_and_consumes_publication() {
        let now = Instant::now();
        let (client, frame) = request(now);
        let (server, _) = HostTicket::decode(&frame, host(), now, now + MAX_REQUEST_TIME).unwrap();
        let worker = Identity {
            id: 1,
            generation: 99,
            ..server.identity
        };
        let response = Response::new(worker, Outcome::Translated, "result").unwrap();
        let reply = server.reply(1, response, host(), now).unwrap();
        assert_eq!(reply.request_id, 42);
        let accepted = client.accept(&reply, host(), now).unwrap();
        assert_eq!(accepted.identity().generation, host().generation);
        assert_eq!(accepted.text(), "result");
    }

    #[test]
    fn rejects_spoofed_context_and_outer_id() {
        let now = Instant::now();
        let (_, mut frame) = request(now);
        let changed = Context {
            revision: 99,
            ..host()
        };
        assert!(matches!(
            HostTicket::decode(&frame, changed, now, now + MAX_REQUEST_TIME),
            Err(Error::Stale)
        ));
        frame.request_id += 1;
        assert!(matches!(
            HostTicket::decode(&frame, host(), now, now + MAX_REQUEST_TIME),
            Err(Error::Stale)
        ));
        frame.request_id -= 1;
        let denied = Context {
            sensitivity: Sensitivity::Unknown,
            ..host()
        };
        assert!(matches!(
            HostTicket::decode(&frame, denied, now, now + MAX_REQUEST_TIME),
            Err(Error::Denied)
        ));
    }

    #[test]
    fn rejects_late_wrong_and_revoked_publication() {
        let now = Instant::now();
        for case in 0..3 {
            let (client, frame) = request(now);
            let (server, _) =
                HostTicket::decode(&frame, host(), now, now + MAX_REQUEST_TIME).unwrap();
            let worker = Identity {
                id: 1,
                generation: 99,
                ..server.identity
            };
            let response = Response::new(worker, Outcome::Translated, "result").unwrap();
            let mut reply = server.reply(1, response, host(), now).unwrap();
            let mut current = host();
            let mut publication = now;
            match case {
                0 => reply.request_id += 1,
                1 => current.focused = false,
                _ => publication += MAX_REQUEST_TIME,
            }
            assert!(client.accept(&reply, current, publication).is_err());
        }
        let (server, _) = request(now);
        let worker = Identity {
            id: 2,
            ..server.identity
        };
        let response = Response::new(worker, Outcome::Translated, "result").unwrap();
        assert!(matches!(
            server.reply(1, response, host(), now),
            Err(Error::Stale)
        ));
    }

    #[test]
    fn route_burns_failed_request_id_and_disconnect_is_terminal() {
        let pin = RuntimePin {
            bytes: 1,
            hash: [0; 32],
        };
        let mut route = Route::new(
            1,
            Installation {
                runtime: PathBuf::from("invalid-runtime"),
                models: PathBuf::from("invalid-models"),
                executable: pin,
                library: pin,
                appcontainer_sid: String::new(),
            },
        )
        .unwrap();
        let now = Instant::now();
        let (_, frame) = request(now);
        let deadline = now + MAX_REQUEST_TIME;
        assert!(matches!(
            route.submit(&frame, host, deadline),
            Err(ProcessError::Transport(_))
        ));
        assert!(matches!(
            route.submit(&frame, host, deadline),
            Err(ProcessError::Protocol(Error::Stale))
        ));
        route.disconnect().unwrap();
        assert!(route.try_reap().unwrap());
        assert!(matches!(
            route.submit(&frame, host, deadline),
            Err(ProcessError::Protocol(Error::Retired))
        ));
    }
}
