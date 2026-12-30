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
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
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
const LEVEL: u8 = 8;
const CHUNK: u8 = 9;

pub(super) fn monotonic_nanos() -> io::Result<u64> {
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
        match notice {
            Notice::Started(stamp) => {
                output.write_all(&[READY])?;
                output.write_all(&stamp.to_le_bytes())?;
            }
            Notice::Warning => output.write_all(&[WARNING])?,
            Notice::Chunk(mut samples) => {
                let mut bytes = Vec::with_capacity(samples.len() * 2 + 5);
                bytes.push(CHUNK);
                bytes.extend_from_slice(&((samples.len() * 2) as u32).to_le_bytes());
                for sample in &samples {
                    bytes.extend_from_slice(&sample.to_le_bytes());
                }
                samples.fill(0);
                output.write_all(&bytes)?;
                bytes.fill(0);
            }
            Notice::Level(value) => {
                let le = value.to_le_bytes();
                output.write_all(&[LEVEL, le[0], le[1]])?;
            }
        }
        output.flush()?;
    }
    let result = recorder.join().unwrap_or(Err(CaptureFailure::Disconnected));
    match result {
        Ok(mut samples) => {
            // Audio already streamed as CHUNKs; AUDIO declares the total
            // byte count the parent validates against its buffer at EOF.
            // (Parents also accept a legacy AUDIO payload with no chunks.)
            let mut bytes = Vec::with_capacity(9);
            bytes.push(AUDIO);
            bytes.extend_from_slice(&((samples.len() as u64) * 2).to_le_bytes());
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
    child: Option<Child>,
    stream: UnixStream,
    trigger: u64,
    start_deadline: Instant,
    finish_deadline: Instant,
    ready: bool,
    header: Vec<u8>,
    expected_bytes: Option<usize>,
    chunk_remaining: usize,
    bytes: Vec<u8>,
    max_bytes: usize,
    latest_level: u16,
    tapped_bytes: usize,
    eof: bool,
    result: Option<Result<Vec<i16>, SourceError>>,
}

impl Attempt {
    fn abort(&mut self, error: SourceError) {
        if let Some(child) = &mut self.child {
            let _ = child.kill();
        }
        self.bytes.fill(0);
        self.result = Some(Err(error));
    }

    fn accept(&mut self, mut data: &[u8], warning: &mut bool) -> Result<(), SourceError> {
        while !data.is_empty() {
            if self.chunk_remaining > 0 {
                let take = data.len().min(self.chunk_remaining);
                if self.bytes.len() + take > self.max_bytes {
                    return Err(SourceError::InvalidBuffer);
                }
                self.bytes.extend_from_slice(&data[..take]);
                self.chunk_remaining -= take;
                data = &data[take..];
                continue;
            }
            if let Some(expected) = self.expected_bytes {
                if data.len() > expected - self.bytes.len() {
                    return Err(SourceError::InvalidBuffer);
                }
                self.bytes.extend_from_slice(data);
                return Ok(());
            }
            if self.header.is_empty() {
                let code = data[0];
                data = &data[1..];
                match code {
                    READY if !self.ready => self.header.push(code),
                    WARNING if self.ready => *warning = true,
                    LEVEL if self.ready => self.header.push(code),
                    AUDIO if self.ready => self.header.push(code),
                    CHUNK if self.ready => self.header.push(code),
                    UNAVAILABLE => return Err(SourceError::Unavailable),
                    DISCONNECTED => return Err(SourceError::Disconnected),
                    CANCELLED => return Err(SourceError::Cancelled),
                    _ => return Err(SourceError::InvalidBuffer),
                }
                continue;
            }
            let expected_hdr = match self.header[0] {
                LEVEL => 3,
                CHUNK => 5,
                _ => 9,
            };
            let size = data.len().min(expected_hdr - self.header.len());
            self.header.extend_from_slice(&data[..size]);
            data = &data[size..];
            if self.header.len() == expected_hdr {
                match self.header[0] {
                    LEVEL => {
                        let val = u16::from_le_bytes([self.header[1], self.header[2]]);
                        self.latest_level = val.min(10_000);
                    }
                    CHUNK => {
                        let len =
                            u32::from_le_bytes(self.header[1..5].try_into().unwrap()) as usize;
                        if !len.is_multiple_of(2) || self.bytes.len() + len > self.max_bytes {
                            return Err(SourceError::InvalidBuffer);
                        }
                        self.chunk_remaining = len;
                    }
                    READY => {
                        let value = u64::from_le_bytes(self.header[1..].try_into().unwrap());
                        if valid_ready(self.trigger, value) {
                            self.ready = true;
                        } else {
                            return Err(SourceError::Unavailable);
                        }
                    }
                    AUDIO => {
                        let value = u64::from_le_bytes(self.header[1..].try_into().unwrap());
                        let size =
                            usize::try_from(value).map_err(|_| SourceError::InvalidBuffer)?;
                        if size > self.max_bytes || !size.is_multiple_of(2) {
                            return Err(SourceError::InvalidBuffer);
                        }
                        self.expected_bytes = Some(size);
                    }
                    _ => return Err(SourceError::InvalidBuffer),
                }
                self.header.clear();
            }
        }
        Ok(())
    }

    fn update(&mut self, warning: &mut bool) {
        if self.result.is_some() {
            return;
        }
        let mut buffer = [0; 8192];
        for _ in 0..32 {
            if Instant::now() >= self.finish_deadline {
                self.abort(SourceError::Disconnected);
                return;
            }
            if self.eof {
                let Some(child) = self.child.as_mut() else {
                    self.abort(SourceError::Disconnected);
                    return;
                };
                match child.try_wait() {
                    Ok(None) => return,
                    Ok(Some(status)) if status.success() => {
                        if self.expected_bytes != Some(self.bytes.len()) || !self.header.is_empty()
                        {
                            self.abort(SourceError::InvalidBuffer);
                            return;
                        }
                        let samples = self
                            .bytes
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|pair| i16::from_le_bytes(*pair))
                            .collect();
                        self.bytes.fill(0);
                        self.result = Some(Ok(samples));
                        return;
                    }
                    _ => {
                        self.abort(SourceError::Disconnected);
                        return;
                    }
                }
            }
            match self.stream.read(&mut buffer) {
                Ok(0) => {
                    self.eof = true;
                    if !self.ready {
                        self.abort(SourceError::Unavailable);
                        return;
                    }
                }
                Ok(size) => {
                    let result = self.accept(&buffer[..size], warning);
                    buffer.fill(0);
                    if let Err(error) = result {
                        self.abort(error);
                        return;
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return self.abort(SourceError::Disconnected),
            }
        }
        if !self.ready && Instant::now() >= self.start_deadline {
            self.abort(SourceError::Unavailable);
        }
    }
}

fn valid_ready(trigger: u64, stamp: u64) -> bool {
    stamp
        .checked_sub(trigger)
        .is_some_and(|elapsed| Duration::from_nanos(elapsed) < START_TIMEOUT)
}

/// Own and reap a child independently of future source polls.
fn retire(mut child: Child) -> Option<Arc<AtomicBool>> {
    if matches!(child.try_wait(), Ok(Some(_))) {
        return None;
    }
    let _ = child.kill();
    let reaped = Arc::new(AtomicBool::new(false));
    let done = Arc::clone(&reaped);
    thread::spawn(move || {
        if child.wait().is_ok() {
            done.store(true, Ordering::Release);
        }
    });
    Some(reaped)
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
    retired: Option<Arc<AtomicBool>>,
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

    pub fn set_limit(&mut self, seconds: u32) {
        if self.attempt.is_none() {
            self.max_seconds = seconds;
        }
    }
    pub fn has_started(&mut self) -> bool {
        self.update();
        self.attempt
            .as_ref()
            .is_some_and(|attempt| attempt.ready && attempt.result.is_none())
    }

    pub fn try_notice(&mut self) -> Option<Notice> {
        self.update();
        std::mem::take(&mut self.warning).then_some(Notice::Warning)
    }

    fn update(&mut self) {
        if self
            .retired
            .as_ref()
            .is_some_and(|done| done.load(Ordering::Acquire))
        {
            self.retired = None;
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
        self.retired = attempt.child.take().and_then(retire);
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
            child: Some(child),
            stream: parent,
            trigger,
            start_deadline: trigger_time + START_TIMEOUT,
            finish_deadline: trigger_time
                + Duration::from_secs(self.max_seconds as u64)
                + FINISH_TIMEOUT,
            ready: false,
            header: Vec::with_capacity(9),
            expected_bytes: None,
            chunk_remaining: 0,
            bytes: Vec::new(),
            max_bytes,
            latest_level: 0,
            tapped_bytes: 0,
            eof: false,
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
                attempt.finish_deadline =
                    attempt.finish_deadline.min(Instant::now() + FINISH_TIMEOUT);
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

    /// T4 tap: copy newly arrived AUDIO samples since the last tap.
    /// `bytes` keeps the full utterance for `finish()`; the tap is a
    /// read-only copy and never consumes from it.
    fn poll_frames(&mut self, out: &mut Vec<i16>) -> usize {
        self.update();
        let Some(attempt) = self.attempt.as_mut() else {
            return 0;
        };
        if attempt.result.is_some() || attempt.tapped_bytes > attempt.bytes.len() {
            return 0;
        }
        let new = &attempt.bytes[attempt.tapped_bytes..];
        let copied = new.len() / 2;
        out.extend(
            new.as_chunks::<2>()
                .0
                .iter()
                .map(|pair| i16::from_le_bytes(*pair)),
        );
        attempt.tapped_bytes += copied * 2;
        copied
    }

    fn poll_level(&mut self) -> Option<f64> {
        self.update();
        let attempt = self.attempt.as_ref()?;
        if attempt.ready && attempt.result.is_none() {
            Some((attempt.latest_level as f64) / 10_000.0)
        } else {
            None
        }
    }
}

impl Drop for PipeWireSource {
    fn drop(&mut self) {
        if let Some(child) = self
            .attempt
            .as_mut()
            .and_then(|attempt| attempt.child.take())
        {
            retire(child);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readiness_is_strictly_before_the_trigger_deadline() {
        let trigger = 1_000_000_000;
        assert!(valid_ready(trigger, trigger + 499_000_000));
        assert!(!valid_ready(trigger, trigger + 500_000_000));
        assert!(!valid_ready(trigger, trigger - 1));
    }

    #[test]
    fn level_frames_parse_only_after_ready_and_clamp_scalar_rms() {
        let (parent, _peer) = UnixStream::pair().unwrap();
        let trigger = 1_000_000_000u64;
        let mut attempt = Attempt {
            child: None,
            stream: parent,
            trigger,
            start_deadline: Instant::now() + START_TIMEOUT,
            finish_deadline: Instant::now() + FINISH_TIMEOUT,
            ready: false,
            header: Vec::with_capacity(9),
            expected_bytes: None,
            chunk_remaining: 0,
            bytes: Vec::new(),
            max_bytes: 64,
            latest_level: 0,
            tapped_bytes: 0,
            eof: false,
            result: None,
        };
        let mut warning = false;
        assert_eq!(
            attempt.accept(&[LEVEL, 0x10, 0x00], &mut warning),
            Err(SourceError::InvalidBuffer)
        );
        let mut wire = Vec::new();
        wire.push(READY);
        wire.extend_from_slice(&(trigger + 1_000).to_le_bytes());
        wire.push(LEVEL);
        wire.extend_from_slice(&4200u16.to_le_bytes());
        wire.push(WARNING);
        wire.push(LEVEL);
        wire.extend_from_slice(&15_000u16.to_le_bytes());
        wire.push(AUDIO);
        wire.extend_from_slice(&4u64.to_le_bytes());
        wire.extend_from_slice(&[1, 0, 2, 0]);
        assert!(attempt.accept(&wire, &mut warning).is_ok());
        assert!(attempt.ready);
        assert!(warning);
        assert_eq!(attempt.latest_level, 10_000);
        assert_eq!(attempt.expected_bytes, Some(4));
        assert_eq!(attempt.bytes, vec![1, 0, 2, 0]);
    }
}
