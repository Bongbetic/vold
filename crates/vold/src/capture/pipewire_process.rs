//! One process per native attempt. The parent owns the deadline and child lifetime.
use super::{record_since, CaptureFailure, Control, Notice};
use crate::capture::{CaptureSource, SourceError};
use std::{
    io::{self, Read, Write},
    os::{
        fd::OwnedFd,
        unix::{net::UnixStream, process::CommandExt},
    },
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const START_TIMEOUT: Duration = Duration::from_millis(500);
const FINISH_TIMEOUT: Duration = Duration::from_millis(500);
const READY: u8 = 1;
const WARNING: u8 = 2;
const AUDIO: u8 = 3;
const UNAVAILABLE: u8 = 4;
const DISCONNECTED: u8 = 5;
const CANCELLED: u8 = 6;
const INVALID: u8 = 7;

fn monotonic_nanos() -> io::Result<u64> {
    let mut value = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: value is writable and CLOCK_MONOTONIC is shared across the local processes.
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut value) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(value.tv_sec as u64 * 1_000_000_000 + value.tv_nsec as u64)
}

#[doc(hidden)]
pub fn capture_helper_main() -> io::Result<()> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid capture helper arguments",
        )
    };
    let mut args = std::env::args().skip(1);
    let seconds = args
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .ok_or_else(invalid)?;
    let trigger = args
        .next()
        .and_then(|s| s.parse::<u64>().ok())
        .ok_or_else(invalid)?;
    let elapsed = Duration::from_nanos(monotonic_nanos()?.saturating_sub(trigger));
    if elapsed >= START_TIMEOUT {
        return io::stdout().write_all(&[UNAVAILABLE]);
    }
    let started = Instant::now().checked_sub(elapsed).ok_or_else(invalid)?;
    let (controls, control_rx) = mpsc::channel();
    thread::spawn(move || {
        let mut command = [0];
        let control = match io::stdin().read_exact(&mut command) {
            Ok(()) if command[0] == 1 => Control::Release,
            _ => Control::Cancel,
        };
        let _ = controls.send(control);
    });
    let (notices, notice_rx) = mpsc::channel();
    let recorder = thread::spawn(move || record_since(seconds, control_rx, notices, started));
    let mut output = io::stdout().lock();
    for notice in notice_rx {
        output.write_all(&[match notice {
            Notice::Started => READY,
            Notice::Warning => WARNING,
        }])?;
        output.flush()?;
    }
    let result = recorder.join().unwrap_or(Err(CaptureFailure::Disconnected));
    match result {
        Ok(mut samples) => {
            let mut bytes = Vec::with_capacity(samples.len() * 2 + 1);
            bytes.push(AUDIO);
            for sample in &samples {
                bytes.extend_from_slice(&sample.to_le_bytes());
            }
            samples.fill(0);
            let result = output.write_all(&bytes).and_then(|()| output.flush());
            bytes.fill(0);
            result
        }
        Err(error) => output
            .write_all(&[match error {
                CaptureFailure::Unavailable => UNAVAILABLE,
                CaptureFailure::Disconnected => DISCONNECTED,
                CaptureFailure::Cancelled => CANCELLED,
                CaptureFailure::InvalidBuffer => INVALID,
            }])
            .and_then(|()| output.flush()),
    }
}

struct Attempt {
    child: Child,
    stream: UnixStream,
    start_deadline: Instant,
    finish_deadline: Option<Instant>,
    ready: bool,
    audio: bool,
    bytes: Vec<u8>,
    max_bytes: usize,
    result: Option<Result<Vec<i16>, SourceError>>,
}

impl Attempt {
    fn abort(&mut self, error: SourceError) {
        let _ = self.child.kill();
        self.bytes.fill(0);
        self.result = Some(Err(error));
    }

    fn update(&mut self, warning: &mut bool) {
        if self.result.is_some() {
            return;
        }
        let mut buffer = [0; 8192];
        // Bound work per poll even if a helper is continuously writable.
        for _ in 0..8 {
            match self.stream.read(&mut buffer) {
                Ok(0) => {
                    if self.audio && self.bytes.len().is_multiple_of(2) {
                        let samples = self
                            .bytes
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|pair| i16::from_le_bytes(*pair))
                            .collect();
                        self.bytes.fill(0);
                        self.result = Some(Ok(samples));
                    } else {
                        self.abort(SourceError::Disconnected);
                    }
                    return;
                }
                Ok(size) => {
                    let mut data = &buffer[..size];
                    while !self.audio {
                        let Some((&code, rest)) = data.split_first() else {
                            break;
                        };
                        data = rest;
                        match code {
                            READY => self.ready = true,
                            WARNING if self.ready => *warning = true,
                            AUDIO if self.ready => self.audio = true,
                            UNAVAILABLE => return self.abort(SourceError::Unavailable),
                            DISCONNECTED => return self.abort(SourceError::Disconnected),
                            CANCELLED => return self.abort(SourceError::Cancelled),
                            _ => return self.abort(SourceError::InvalidBuffer),
                        }
                    }
                    if self.audio {
                        if data.len() > self.max_bytes - self.bytes.len() {
                            self.abort(SourceError::InvalidBuffer);
                            buffer.fill(0);
                            return;
                        }
                        self.bytes.extend_from_slice(data);
                    }
                    buffer.fill(0);
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return self.abort(SourceError::Disconnected),
            }
        }
        let now = Instant::now();
        if !self.ready && now >= self.start_deadline {
            self.abort(SourceError::Unavailable);
        } else if self.finish_deadline.is_some_and(|deadline| now >= deadline) {
            self.abort(SourceError::Disconnected);
        }
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        self.bytes.fill(0);
        if let Some(Ok(samples)) = self.result.as_mut() {
            samples.fill(0);
        }
    }
}

pub struct PipeWireSource {
    max_seconds: u32,
    helper: Option<PathBuf>,
    attempt: Option<Attempt>,
    retired: Option<Attempt>,
    warning: bool,
}

impl PipeWireSource {
    pub fn new(max_seconds: u32) -> Self {
        let helper = std::env::current_exe()
            .ok()
            .map(|path| path.with_file_name("vold-capture-helper"));
        Self {
            max_seconds,
            helper,
            attempt: None,
            retired: None,
            warning: false,
        }
    }

    pub fn with_helper(max_seconds: u32, helper: impl Into<PathBuf>) -> Self {
        Self {
            max_seconds,
            helper: Some(helper.into()),
            attempt: None,
            retired: None,
            warning: false,
        }
    }

    pub fn try_notice(&mut self) -> Option<Notice> {
        self.update();
        std::mem::take(&mut self.warning).then_some(Notice::Warning)
    }

    fn update(&mut self) {
        if let Some(retired) = &mut self.retired {
            if matches!(retired.child.try_wait(), Ok(Some(_))) {
                self.retired = None;
            }
        }
        if let Some(attempt) = &mut self.attempt {
            attempt.update(&mut self.warning);
        }
    }

    fn take_result(&mut self) -> Result<Vec<i16>, SourceError> {
        let mut attempt = self.attempt.take().ok_or(SourceError::Unavailable)?;
        let result = attempt
            .result
            .take()
            .unwrap_or(Err(SourceError::Unavailable));
        let _ = attempt.child.kill();
        self.retired = Some(attempt);
        // Allow normal rapid retrigger while retaining ownership of a slow exit.
        self.update();
        result
    }
}

impl CaptureSource for PipeWireSource {
    fn start(&mut self) -> Result<(), SourceError> {
        let trigger_time = Instant::now();
        let trigger = monotonic_nanos().map_err(|_| SourceError::Unavailable)?;
        self.update();
        if self.attempt.is_some() || self.retired.is_some() || self.max_seconds == 0 {
            return Err(SourceError::Unavailable);
        }
        let helper = self
            .helper
            .as_ref()
            .filter(|path| path.is_absolute())
            .ok_or(SourceError::Unavailable)?;
        let max_bytes = (self.max_seconds as usize)
            .checked_mul(32000)
            .ok_or(SourceError::Unavailable)?;
        let (parent, child) = UnixStream::pair().map_err(|_| SourceError::Unavailable)?;
        parent
            .set_nonblocking(true)
            .map_err(|_| SourceError::Unavailable)?;
        let child_in: OwnedFd = child
            .try_clone()
            .map_err(|_| SourceError::Unavailable)?
            .into();
        let child_out: OwnedFd = child.into();
        let parent_pid = std::process::id();
        let mut command = Command::new(helper);
        command
            .args([self.max_seconds.to_string(), trigger.to_string()])
            .stdin(Stdio::from(child_in))
            .stdout(Stdio::from(child_out))
            .stderr(Stdio::null());
        // SAFETY: this runs after fork and only calls async-signal-safe syscalls.
        unsafe {
            command.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(io::Error::last_os_error());
                }
                if libc::getppid() as u32 != parent_pid {
                    libc::_exit(1);
                }
                Ok(())
            });
        }
        let child = command.spawn().map_err(|_| SourceError::Unavailable)?;
        self.warning = false;
        self.attempt = Some(Attempt {
            child,
            stream: parent,
            start_deadline: trigger_time + START_TIMEOUT,
            finish_deadline: None,
            ready: false,
            audio: false,
            bytes: Vec::new(),
            max_bytes,
            result: None,
        });
        Ok(())
    }

    fn is_finished(&mut self) -> bool {
        self.update();
        self.attempt
            .as_ref()
            .is_some_and(|attempt| attempt.result.is_some())
    }

    fn finish(&mut self) -> Result<Vec<i16>, SourceError> {
        self.update();
        let attempt = self.attempt.as_mut().ok_or(SourceError::Unavailable)?;
        if attempt.result.is_none() {
            if !attempt.ready {
                attempt.abort(SourceError::Unavailable);
            } else if attempt.stream.write_all(&[1]).is_err() {
                attempt.abort(SourceError::Disconnected);
            } else {
                attempt.finish_deadline = Some(Instant::now() + FINISH_TIMEOUT);
            }
        }
        while !self.is_finished() {
            thread::sleep(Duration::from_millis(2));
        }
        self.take_result()
    }

    fn cancel(&mut self) -> Result<(), SourceError> {
        let attempt = self.attempt.as_mut().ok_or(SourceError::Unavailable)?;
        if let Some(Ok(samples)) = attempt.result.as_mut() {
            samples.fill(0);
        }
        attempt.abort(SourceError::Cancelled);
        let _ = self.take_result();
        Ok(())
    }
}

impl Drop for PipeWireSource {
    fn drop(&mut self) {
        // Reap after dropping the source without blocking on a native call.
        for mut attempt in [self.attempt.take(), self.retired.take()]
            .into_iter()
            .flatten()
        {
            let _ = attempt.child.kill();
            if !matches!(attempt.child.try_wait(), Ok(Some(_))) {
                thread::spawn(move || {
                    let _ = attempt.child.wait();
                });
            }
        }
    }
}
