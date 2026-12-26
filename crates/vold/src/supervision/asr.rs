use super::{Cancel, Deadline, RequestAuthority, CANCEL_GRACE};
use crate::capture::PcmLease;
use std::{
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            ffi::OsStrExt,
            fs::{FileTypeExt, MetadataExt},
            net::UnixStream,
        },
    },
    path::Path,
    process::Child,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use vold_contract::{AsrRequest, AsrResponse};

// Connect without letting a full Unix listener backlog outlive startup deadline.
pub(super) fn connect_socket(path: &Path, deadline: Instant) -> io::Result<UnixStream> {
    let bytes = path.as_os_str().as_bytes();
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    if bytes.contains(&0) || bytes.len() >= address.sun_path.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid worker socket",
        ));
    }
    address.sun_family = libc::AF_UNIX as libc::sa_family_t;
    for (dst, src) in address.sun_path.iter_mut().zip(bytes) {
        *dst = *src as libc::c_char;
    }
    let length =
        (std::mem::offset_of!(libc::sockaddr_un, sun_path) + bytes.len() + 1) as libc::socklen_t;
    loop {
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "worker startup deadline",
            ));
        }
        let fd = unsafe {
            libc::socket(
                libc::AF_UNIX,
                libc::SOCK_STREAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
                0,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let socket = unsafe { UnixStream::from_raw_fd(fd) };
        let rc =
            unsafe { libc::connect(fd, (&address as *const libc::sockaddr_un).cast(), length) };
        if rc == 0 {
            socket.set_nonblocking(false)?;
            return Ok(socket);
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error() {
            Some(libc::EAGAIN) | Some(libc::EINTR) => {
                std::thread::sleep(
                    Duration::from_millis(5)
                        .min(deadline.saturating_duration_since(Instant::now())),
                );
            }
            Some(libc::EINPROGRESS) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                let millis = remaining
                    .as_millis()
                    .saturating_add(1)
                    .min(i32::MAX as u128) as i32;
                let mut pollfd = libc::pollfd {
                    fd,
                    events: libc::POLLOUT,
                    revents: 0,
                };
                let ready = unsafe { libc::poll(&mut pollfd, 1, millis) };
                if ready == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "worker startup deadline",
                    ));
                }
                if ready < 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    return Err(err);
                }
                let mut status: libc::c_int = 0;
                let mut size = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
                if unsafe {
                    libc::getsockopt(
                        fd,
                        libc::SOL_SOCKET,
                        libc::SO_ERROR,
                        (&mut status as *mut libc::c_int).cast(),
                        &mut size,
                    )
                } != 0
                {
                    return Err(io::Error::last_os_error());
                }
                if status != 0 {
                    return Err(io::Error::from_raw_os_error(status));
                }
                socket.set_nonblocking(false)?;
                return Ok(socket);
            }
            _ => return Err(error),
        }
    }
}

fn grace_end(deadline: Instant, noticed: Instant, timed_out: bool) -> Instant {
    if timed_out {
        // Reserve the final 50 ms of the 500 ms allowance for kill, reap,
        // PCM destruction and terminal reporting. A later ACK may lose to kill.
        deadline + CANCEL_GRACE - Duration::from_millis(50)
    } else {
        noticed + CANCEL_GRACE
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum AsrOutcome {
    Text { utterance_id: u64, text: String },
    Cancelled,
    Timeout,
    CudaUnavailable,
    Failed(&'static str),
    Crashed,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AsrControl {
    Ready,
    CudaUnavailable,
    Failed,
    Timeout,
    Crashed,
}

/// Owns the worker process and socket for one session. The caller must establish
/// the child/socket identity and trusted exec contract before construction.
pub struct AsrSession {
    child: Option<std::sync::Arc<std::sync::Mutex<Child>>>,
    stream: UnixStream,
    socket_identity: Option<(u64, u64)>,
}
pub(super) struct StartupFailure {
    pub error: io::Error,
    pub reaped: bool,
    pub observed: Option<(u64, u64)>,
    pub unsafe_observation: bool,
}
impl AsrSession {
    /// Bind the socket to the exact managed child, and reap on failed startup.
    pub fn connect(child: Child, path: &Path, deadline: Deadline) -> io::Result<Self> {
        Self::connect_attempt(child, path, deadline, None).map_err(|failure| failure.error)
    }
    pub(super) fn connect_attempt(
        child: Child,
        path: &Path,
        deadline: Deadline,
        cancel: Option<&AtomicBool>,
    ) -> Result<Self, StartupFailure> {
        Self::connect_shared(
            std::sync::Arc::new(std::sync::Mutex::new(child)),
            path,
            deadline,
            cancel,
        )
    }
    pub(super) fn connect_shared(
        child: std::sync::Arc<std::sync::Mutex<Child>>,
        path: &Path,
        deadline: Deadline,
        cancel: Option<&AtomicBool>,
    ) -> Result<Self, StartupFailure> {
        let mut observed = None;
        let result = (|| -> io::Result<(UnixStream, (u64, u64))> {
            if !path.is_absolute() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "relative worker socket",
                ));
            }
            loop {
                if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
                    return Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "worker startup cancelled",
                    ));
                }
                if child
                    .lock()
                    .map_err(|_| io::Error::other("child lock poisoned"))?
                    .try_wait()?
                    .is_some()
                {
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionAborted,
                        "worker exited",
                    ));
                }
                if Instant::now() >= deadline.0 {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "worker startup deadline",
                    ));
                }
                match std::fs::symlink_metadata(path) {
                    Ok(before) => {
                        if !before.file_type().is_socket()
                            || before.uid() != unsafe { libc::geteuid() }
                            || before.mode() & 0o7777 != 0o600
                        {
                            return Err(io::Error::new(
                                io::ErrorKind::PermissionDenied,
                                "unsafe worker socket",
                            ));
                        }
                        observed = Some((before.dev(), before.ino()));
                        let connect_deadline = if cancel.is_some() {
                            deadline.0.min(Instant::now() + Duration::from_millis(25))
                        } else {
                            deadline.0
                        };
                        let socket = match connect_socket(path, connect_deadline) {
                            Err(e)
                                if cancel.is_some()
                                    && e.kind() == io::ErrorKind::TimedOut
                                    && Instant::now() < deadline.0 =>
                            {
                                continue
                            }
                            result => result?,
                        };
                        let after = std::fs::symlink_metadata(path)?;
                        if !after.file_type().is_socket()
                            || after.uid() != before.uid()
                            || after.mode() & 0o7777 != 0o600
                            || (after.dev(), after.ino()) != (before.dev(), before.ino())
                        {
                            return Err(io::Error::new(
                                io::ErrorKind::PermissionDenied,
                                "worker socket changed",
                            ));
                        }
                        let mut peer = libc::ucred {
                            pid: 0,
                            uid: 0,
                            gid: 0,
                        };
                        let mut size = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
                        let rc = unsafe {
                            libc::getsockopt(
                                socket.as_raw_fd(),
                                libc::SOL_SOCKET,
                                libc::SO_PEERCRED,
                                (&mut peer as *mut libc::ucred).cast(),
                                &mut size,
                            )
                        };
                        if rc != 0
                            || size as usize != std::mem::size_of::<libc::ucred>()
                            || peer.uid != unsafe { libc::geteuid() }
                            || peer.pid
                                != child
                                    .lock()
                                    .map_err(|_| io::Error::other("child lock poisoned"))?
                                    .id() as libc::pid_t
                        {
                            return Err(io::Error::new(
                                io::ErrorKind::PermissionDenied,
                                "worker peer mismatch",
                            ));
                        }
                        if child
                            .lock()
                            .map_err(|_| io::Error::other("child lock poisoned"))?
                            .try_wait()?
                            .is_some()
                        {
                            return Err(io::Error::new(
                                io::ErrorKind::ConnectionAborted,
                                "worker exited",
                            ));
                        }
                        return Ok((socket, (after.dev(), after.ino())));
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                    Err(error) => return Err(error),
                }
            }
        })();
        match result {
            Ok((stream, identity)) => Ok(Self {
                child: Some(child),
                stream,
                socket_identity: Some(identity),
            }),
            Err(error) => {
                let unsafe_observation = error.kind() == io::ErrorKind::PermissionDenied;
                let reaped = super::ManagedAsr::force_reap_child(
                    &child,
                    Instant::now() + Duration::from_millis(500),
                )
                .is_ok();
                Err(StartupFailure {
                    error,
                    reaped,
                    observed,
                    unsafe_observation,
                })
            }
        }
    }
    pub fn new(child: Child, stream: UnixStream) -> Self {
        Self {
            child: Some(std::sync::Arc::new(std::sync::Mutex::new(child))),
            stream,
            socket_identity: None,
        }
    }
    pub(crate) fn socket_identity(&self) -> Option<(u64, u64)> {
        self.socket_identity
    }
    pub(crate) fn exited(&mut self) -> io::Result<bool> {
        match self.child.as_mut() {
            Some(child) => Ok(child
                .lock()
                .map_err(|_| io::Error::other("child lock poisoned"))?
                .try_wait()?
                .is_some()),
            None => Ok(true),
        }
    }
    pub fn terminate(&mut self) -> io::Result<()> {
        if let Some(child) = self.child.as_ref() {
            super::ManagedAsr::force_reap_child(child, Instant::now() + Duration::from_secs(2))?;
        }
        self.child = None;
        Ok(())
    }
    fn send(&mut self, request: &AsrRequest, deadline: Instant) -> io::Result<()> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "request deadline"));
        }
        self.stream.set_write_timeout(Some(remaining))?;
        serde_json::to_writer(&mut self.stream, request).map_err(io::Error::other)?;
        self.stream.write_all(b"\n")
    }
    pub fn warmup(&mut self, deadline: Deadline, utterance_id: u64) -> io::Result<AsrControl> {
        self.control(AsrRequest::Warmup {}, deadline, Some(utterance_id), None)
    }
    pub fn warmup_cancellable(
        &mut self,
        deadline: Deadline,
        utterance_id: u64,
        cancel: &AtomicBool,
    ) -> io::Result<AsrControl> {
        self.control(
            AsrRequest::Warmup {},
            deadline,
            Some(utterance_id),
            Some(cancel),
        )
    }
    pub fn unload(&mut self, deadline: Deadline) -> io::Result<AsrControl> {
        self.control(AsrRequest::Unload {}, deadline, None, None)
    }
    fn control(
        &mut self,
        request: AsrRequest,
        deadline: Deadline,
        warmup_id: Option<u64>,
        cancel: Option<&AtomicBool>,
    ) -> io::Result<AsrControl> {
        if self.send(&request, deadline.0).is_err() {
            let timeout = Instant::now() >= deadline.0;
            self.terminate()?;
            return Ok(if timeout {
                AsrControl::Timeout
            } else {
                AsrControl::Crashed
            });
        }
        let expected = if warmup_id.is_some() {
            "warmup"
        } else {
            "unload"
        };
        let mut bytes = Vec::new();
        loop {
            let now = Instant::now();
            let cancelled = cancel.is_some_and(|c| c.load(Ordering::Acquire));
            if now >= deadline.0 || cancelled {
                if let Some(id) = warmup_id {
                    let end = if cancelled {
                        grace_end(deadline.0, now, false).min(
                            deadline
                                .0
                                .checked_sub(Duration::from_millis(50))
                                .unwrap_or(now),
                        )
                    } else {
                        grace_end(deadline.0, now, true)
                    };
                    if now < end {
                        let _ = self.send(&AsrRequest::Cancel { utterance_id: id }, end);
                        while Instant::now() < end {
                            let remaining = end
                                .saturating_duration_since(Instant::now())
                                .min(Duration::from_millis(25))
                                .max(Duration::from_micros(1));
                            self.stream.set_read_timeout(Some(remaining))?;
                            let mut byte = [0u8; 1];
                            match self.stream.read(&mut byte) {
                                Ok(0) => break,
                                Ok(_) if byte[0] == b'\n' => {
                                    let cancelled = matches!(serde_json::from_slice::<AsrResponse>(&bytes),Ok(AsrResponse::Cancelled { utterance_id }) if utterance_id==id);
                                    bytes.clear();
                                    if cancelled {
                                        break;
                                    }
                                }
                                Ok(_) => {
                                    bytes.push(byte[0]);
                                    if bytes.len() > 8192 {
                                        break;
                                    }
                                }
                                Err(e)
                                    if matches!(
                                        e.kind(),
                                        io::ErrorKind::WouldBlock
                                            | io::ErrorKind::TimedOut
                                            | io::ErrorKind::Interrupted
                                    ) => {}
                                Err(_) => break,
                            }
                        }
                    }
                }
                self.terminate()?;
                return Ok(AsrControl::Timeout);
            }
            if self
                .child
                .as_mut()
                .ok_or_else(|| io::Error::other("worker unavailable"))?
                .lock()
                .map_err(|_| io::Error::other("child lock poisoned"))?
                .try_wait()?
                .is_some()
            {
                self.terminate()?;
                return Ok(AsrControl::Crashed);
            }
            self.stream.set_read_timeout(Some(
                deadline
                    .0
                    .saturating_duration_since(now)
                    .min(Duration::from_millis(25))
                    .max(Duration::from_micros(1)),
            ))?;
            let mut byte = [0u8; 1];
            match self.stream.read(&mut byte) {
                Ok(0) => {
                    self.terminate()?;
                    return Ok(AsrControl::Crashed);
                }
                Ok(_) if byte[0] == b'\n' => {
                    let parsed: serde_json::Value = match serde_json::from_slice(&bytes) {
                        Ok(value) => value,
                        Err(_) => {
                            self.terminate()?;
                            return Ok(AsrControl::Crashed);
                        }
                    };
                    let Some(object) = parsed.as_object() else {
                        self.terminate()?;
                        return Ok(AsrControl::Crashed);
                    };
                    if object.get("op").and_then(|v| v.as_str()) != Some(expected) {
                        self.terminate()?;
                        return Ok(AsrControl::Crashed);
                    }
                    if Instant::now() >= deadline.0 {
                        bytes.clear();
                        continue;
                    }
                    if self
                        .child
                        .as_mut()
                        .ok_or_else(|| io::Error::other("worker unavailable"))?
                        .lock()
                        .map_err(|_| io::Error::other("child lock poisoned"))?
                        .try_wait()?
                        .is_some()
                    {
                        self.terminate()?;
                        return Ok(AsrControl::Crashed);
                    }
                    return Ok(match object.get("status").and_then(|v| v.as_str()) {
                        Some("ready") if expected == "warmup" && object.len() == 2 => {
                            AsrControl::Ready
                        }
                        Some("ok") if expected == "unload" && object.len() == 2 => {
                            AsrControl::Ready
                        }
                        Some("error")
                            if expected == "warmup"
                                && object.len() == 4
                                && object.get("message").is_some_and(|v| v.is_string()) =>
                        {
                            match object.get("code").and_then(|v| v.as_str()) {
                                Some("CUDA_OOM" | "CUDA_INIT_FAILED") => {
                                    AsrControl::CudaUnavailable
                                }
                                Some(_) => AsrControl::Failed,
                                None => {
                                    self.terminate()?;
                                    AsrControl::Crashed
                                }
                            }
                        }
                        _ => {
                            self.terminate()?;
                            AsrControl::Crashed
                        }
                    });
                }
                Ok(_) => {
                    bytes.push(byte[0]);
                    if bytes.len() > 8192 {
                        self.terminate()?;
                        return Ok(AsrControl::Crashed);
                    }
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::Interrupted
                    ) => {}
                Err(_) => {
                    self.terminate()?;
                    return Ok(AsrControl::Crashed);
                }
            }
        }
    }
    /// Consume and scrub the daemon-owned lease on every outcome.
    pub fn transcribe(
        &mut self,
        mut lease: PcmLease,
        deadline: Deadline,
        cancel: &AtomicBool,
    ) -> io::Result<AsrOutcome> {
        if !lease.is_owned() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "PCM lease is not owned",
            ));
        }
        let result = self.transcribe_inner(&lease, deadline, cancel);
        if result.is_err() {
            self.terminate()?;
        }
        let cleanup = lease.cleanup();
        cleanup?;
        result
    }
    fn transcribe_inner(
        &mut self,
        lease: &PcmLease,
        deadline: Deadline,
        cancel: &AtomicBool,
    ) -> io::Result<AsrOutcome> {
        let id = lease.utterance_id();
        if cancel.load(Ordering::Acquire) {
            return Ok(AsrOutcome::Cancelled);
        }
        let Some(path) = lease.worker_path().to_str() else {
            return Ok(AsrOutcome::Failed("pcm_path"));
        };
        if self
            .send(
                &AsrRequest::Transcribe {
                    utterance_id: id,
                    pcm_path: path.into(),
                },
                deadline.0,
            )
            .is_err()
        {
            let timed_out = Instant::now() >= deadline.0;
            self.terminate()?;
            return Ok(if timed_out {
                AsrOutcome::Timeout
            } else {
                AsrOutcome::Crashed
            });
        }
        let mut authority = RequestAuthority::new(id, deadline);
        let mut bytes = Vec::new();
        let mut draining: Option<(bool, Instant)> = None;
        loop {
            let now = Instant::now();
            if draining.is_none() && (cancel.load(Ordering::Acquire) || now >= deadline.0) {
                let timed_out = now >= deadline.0;
                authority.cancel(Cancel { utterance_id: id });
                let end = grace_end(deadline.0, now, timed_out);
                if now >= end {
                    self.terminate()?;
                    return Ok(AsrOutcome::Timeout);
                }
                if self
                    .send(&AsrRequest::Cancel { utterance_id: id }, end)
                    .is_err()
                {
                    self.terminate()?;
                    return Ok(if timed_out {
                        AsrOutcome::Timeout
                    } else {
                        AsrOutcome::Cancelled
                    });
                }
                draining = Some((timed_out, end));
            }
            if let Some((timed_out, end)) = draining {
                if now >= end {
                    self.terminate()?;
                    return Ok(if timed_out {
                        AsrOutcome::Timeout
                    } else {
                        AsrOutcome::Cancelled
                    });
                }
            }
            if self
                .child
                .as_mut()
                .ok_or_else(|| io::Error::other("worker unavailable"))?
                .lock()
                .map_err(|_| io::Error::other("child lock poisoned"))?
                .try_wait()?
                .is_some()
            {
                self.terminate()?;
                return Ok(draining.map_or(AsrOutcome::Crashed, |(timeout, _)| {
                    if timeout {
                        AsrOutcome::Timeout
                    } else {
                        AsrOutcome::Cancelled
                    }
                }));
            }
            let until = draining.map_or(deadline.0, |(_, end)| end);
            let wait = until
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(25))
                .max(Duration::from_micros(1));
            self.stream.set_read_timeout(Some(wait))?;
            let mut byte = [0u8; 1];
            match self.stream.read(&mut byte) {
                Ok(0) => {
                    self.terminate()?;
                    return Ok(draining.map_or(AsrOutcome::Crashed, |(timeout, _)| {
                        if timeout {
                            AsrOutcome::Timeout
                        } else {
                            AsrOutcome::Cancelled
                        }
                    }));
                }
                Ok(_) if byte[0] == b'\n' => {
                    let response: AsrResponse = match serde_json::from_slice(&bytes) {
                        Ok(r) => r,
                        Err(_) => {
                            self.terminate()?;
                            return Ok(AsrOutcome::Crashed);
                        }
                    };
                    bytes.clear();
                    let response_id = match &response {
                        AsrResponse::Ok { utterance_id, .. }
                        | AsrResponse::Error { utterance_id, .. }
                        | AsrResponse::Cancelled { utterance_id } => *utterance_id,
                    };
                    if response_id != id {
                        continue;
                    }
                    if let Some((timed_out, _)) = draining {
                        // Any correlated terminal response proves this worker has
                        // finished A; a deadline timeout still recycles it.
                        if timed_out {
                            self.terminate()?;
                        }
                        return Ok(if timed_out {
                            AsrOutcome::Timeout
                        } else {
                            AsrOutcome::Cancelled
                        });
                    }
                    let received = Instant::now();
                    if received >= deadline.0 {
                        let end = grace_end(deadline.0, received, true);
                        if received < end {
                            let _ = self.send(&AsrRequest::Cancel { utterance_id: id }, end);
                        }
                        self.terminate()?;
                        return Ok(AsrOutcome::Timeout);
                    }
                    if cancel.load(Ordering::Acquire) {
                        return Ok(AsrOutcome::Cancelled);
                    }
                    if !authority.accept(id, received) {
                        continue;
                    }
                    if self
                        .child
                        .as_mut()
                        .ok_or_else(|| io::Error::other("worker unavailable"))?
                        .lock()
                        .map_err(|_| io::Error::other("child lock poisoned"))?
                        .try_wait()?
                        .is_some()
                    {
                        self.terminate()?;
                        return Ok(AsrOutcome::Crashed);
                    }
                    if cancel.load(Ordering::Acquire) {
                        return Ok(AsrOutcome::Cancelled);
                    }
                    return Ok(match response {
                        AsrResponse::Ok {
                            utterance_id, text, ..
                        } => AsrOutcome::Text { utterance_id, text },
                        AsrResponse::Cancelled { .. } => AsrOutcome::Cancelled,
                        AsrResponse::Error { code, .. }
                            if code == "CUDA_OOM" || code == "CUDA_INIT_FAILED" =>
                        {
                            AsrOutcome::CudaUnavailable
                        }
                        AsrResponse::Error { code, .. } => {
                            AsrOutcome::Failed(match code.as_str() {
                                "BUSY" => "asr_busy",
                                "PCM_READ_FAILED" => "pcm_read",
                                "INVALID_AUDIO" => "invalid_audio",
                                "INVALID_GRAPH_OUTPUT" => "invalid_graph_output",
                                "GRAPH_FAILED" => "graph_failed",
                                _ => "transcription",
                            })
                        }
                    });
                }
                Ok(_) => {
                    bytes.push(byte[0]);
                    if bytes.len() > 1024 * 1024 {
                        self.terminate()?;
                        return Ok(AsrOutcome::Crashed);
                    }
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::Interrupted
                    ) => {}
                Err(_) => {
                    self.terminate()?;
                    return Ok(AsrOutcome::Crashed);
                }
            }
        }
    }
}
impl Drop for AsrSession {
    fn drop(&mut self) {
        let _ = self.terminate();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exited_startup_is_classified_as_crash_and_reaped() {
        let child = std::process::Command::new("true").spawn().unwrap();
        let failure = match AsrSession::connect_attempt(
            child,
            Path::new("/nonexistent-vold-test/socket"),
            Deadline(Instant::now() + Duration::from_secs(2)),
            None,
        ) {
            Ok(_) => panic!("exited startup succeeded"),
            Err(failure) => failure,
        };
        assert!(failure.reaped);
        assert_eq!(failure.error.kind(), io::ErrorKind::ConnectionAborted);
    }
    #[test]
    fn cancelled_startup_reaps_child_without_waiting_for_deadline() {
        let child = std::process::Command::new("sleep")
            .arg("10")
            .spawn()
            .unwrap();
        let cancel = AtomicBool::new(true);
        let started = Instant::now();
        let failure = match AsrSession::connect_attempt(
            child,
            Path::new("/nonexistent-vold-test/socket"),
            Deadline(started + Duration::from_secs(5)),
            Some(&cancel),
        ) {
            Ok(_) => panic!("cancelled startup succeeded"),
            Err(failure) => failure,
        };
        assert_eq!(failure.error.kind(), io::ErrorKind::Interrupted);
        assert!(failure.reaped);
        assert!(started.elapsed() < Duration::from_millis(500));
    }
    #[test]
    fn cancelled_hung_warmup_respects_short_deadline_and_reaps() {
        use std::sync::{atomic::Ordering, Arc};
        let root =
            std::env::temp_dir().join(format!("vold-asr-short-deadline-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let socket = root.join("worker.sock");
        let script = "import os,socket,sys,time; s=socket.socket(socket.AF_UNIX); s.bind(sys.argv[1]); os.chmod(sys.argv[1],0o600); s.listen(1); c,_=s.accept(); c.recv(4096); time.sleep(10)";
        let child = std::process::Command::new("python3")
            .arg("-c")
            .arg(script)
            .arg(&socket)
            .spawn()
            .unwrap();
        let pid = child.id() as libc::pid_t;
        let mut session = AsrSession::connect(
            child,
            &socket,
            Deadline(Instant::now() + Duration::from_secs(2)),
        )
        .unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let signal = cancel.clone();
        let notifier = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(10));
            signal.store(true, Ordering::Release);
        });
        let start = Instant::now();
        let result =
            session.warmup_cancellable(Deadline(start + Duration::from_millis(120)), 7, &cancel);
        let elapsed = start.elapsed();
        notifier.join().unwrap();
        assert!(result.is_ok());
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1, "worker must be reaped");
        std::fs::remove_dir_all(root).unwrap();
        assert!(
            elapsed < Duration::from_millis(180),
            "shutdown took {elapsed:?}"
        );
    }

    #[test]
    fn timeout_grace_is_anchored_to_original_deadline() {
        let deadline = Instant::now();
        let recognized = deadline + Duration::from_millis(180);
        assert_eq!(
            grace_end(deadline, recognized, true),
            deadline + Duration::from_millis(450)
        );
        assert_eq!(
            grace_end(deadline, recognized, false),
            recognized + CANCEL_GRACE
        );
    }
}
