//! Local PipeWire stream adapter. The caller owns lifecycle and the returned audio.
use pipewire as pw;
use pw::{properties::properties, spa};
use spa::pod::Pod;
use std::{
    cell::RefCell,
    rc::Rc,
    sync::mpsc::{Receiver, Sender, TryRecvError},
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Release,
    Cancel,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    Started(u64),
    Warning,
    Level(u16),
    /// Newly recorded samples, streamed live so the parent tap can
    /// segment during recording instead of only at utterance end.
    Chunk(Vec<i16>),
}

/// Compute normalized scalar RMS (`0..=10000` => `0.0000..=1.0000`) with gentle speech gain.
/// Never logs or retains sample values (`R4`).
pub fn normalized_rms_u16(frames: &[[u8; 2]]) -> u16 {
    if frames.is_empty() {
        return 0;
    }
    let mut sum_sq = 0.0f64;
    for pair in frames {
        let s = i16::from_le_bytes(*pair) as f64 / (i16::MAX as f64);
        sum_sq += s * s;
    }
    let rms = (sum_sq / (frames.len() as f64)).sqrt();
    let scaled = (rms * 3.5).clamp(0.0, 1.0);
    (scaled * 10_000.0).round() as u16
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureFailure {
    Unavailable,
    Disconnected,
    Cancelled,
    InvalidBuffer,
}

pub fn decode_chunk(data: &[u8], offset: usize, size: usize) -> Result<Vec<i16>, CaptureFailure> {
    let end = offset
        .checked_add(size)
        .ok_or(CaptureFailure::InvalidBuffer)?;
    if end > data.len() || !size.is_multiple_of(2) {
        return Err(CaptureFailure::InvalidBuffer);
    }
    Ok(data[offset..end]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|x| i16::from_le_bytes(*x))
        .collect())
}

struct State {
    samples: Vec<i16>,
    limit: usize,
    streaming: bool,
    failed: Option<CaptureFailure>,
    started: Instant,
    max_seconds: u32,
    warned: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum ClockEvent {
    Continue,
    Warning,
    Submit,
    Failure(CaptureFailure),
}
impl State {
    fn on_clock(&mut self, now: Instant) -> ClockEvent {
        if let Some(error) = self.failed {
            return ClockEvent::Failure(error);
        }
        let elapsed = now.saturating_duration_since(self.started);
        if !self.streaming && elapsed >= Duration::from_millis(500) {
            return ClockEvent::Failure(CaptureFailure::Unavailable);
        }
        if self.samples.len() == self.limit
            || elapsed >= Duration::from_secs(self.max_seconds as u64)
        {
            return ClockEvent::Submit;
        }
        if !self.warned
            && elapsed >= Duration::from_secs(self.max_seconds.saturating_sub(15).max(1) as u64)
        {
            self.warned = true;
            return ClockEvent::Warning;
        }
        ClockEvent::Continue
    }
    fn on_frames(&mut self, now: Instant, frames: &[[u8; 2]]) -> usize {
        if self.failed.is_some() {
            return 0;
        }
        if !self.streaming
            && now.saturating_duration_since(self.started) >= Duration::from_millis(500)
        {
            self.failed = Some(CaptureFailure::Unavailable);
            return 0;
        }
        if !frames.is_empty() {
            self.streaming = true;
        }
        let remaining = self.limit.saturating_sub(self.samples.len());
        let appended = remaining.min(frames.len());
        self.samples.extend(
            frames
                .iter()
                .take(remaining)
                .map(|frame| i16::from_le_bytes(*frame)),
        );
        appended
    }
    fn on_loss(&mut self) {
        self.failed = Some(if self.streaming {
            CaptureFailure::Disconnected
        } else {
            CaptureFailure::Unavailable
        });
    }
}
impl Drop for State {
    fn drop(&mut self) {
        self.samples.fill(0);
    }
}

/// Runs a single stream on the calling thread. It never starts by itself.
/// The caller sends release or cancel and may call this again after failure.
pub fn record(
    max_seconds: u32,
    control: Receiver<Control>,
    notices: Sender<Notice>,
) -> Result<Vec<i16>, CaptureFailure> {
    record_since(max_seconds, control, notices, Instant::now())
}

fn record_since(
    max_seconds: u32,
    control: Receiver<Control>,
    notices: Sender<Notice>,
    started: Instant,
) -> Result<Vec<i16>, CaptureFailure> {
    if max_seconds == 0 || started.elapsed() >= Duration::from_millis(500) {
        return Err(CaptureFailure::Unavailable);
    }
    let limit = (max_seconds as usize)
        .checked_mul(16000)
        .ok_or(CaptureFailure::Unavailable)?;
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None).map_err(|_| CaptureFailure::Unavailable)?;
    let context =
        pw::context::ContextRc::new(&mainloop, None).map_err(|_| CaptureFailure::Unavailable)?;
    let core = context
        .connect_rc(None)
        .map_err(|_| CaptureFailure::Unavailable)?;
    let props = properties! { *pw::keys::MEDIA_TYPE => "Audio", *pw::keys::MEDIA_CATEGORY => "Capture", *pw::keys::MEDIA_ROLE => "Communication" };
    let stream = pw::stream::StreamBox::new(&core, "vold-capture", props)
        .map_err(|_| CaptureFailure::Unavailable)?;
    let state = Rc::new(RefCell::new(State {
        samples: Vec::with_capacity(limit),
        limit,
        streaming: false,
        failed: None,
        started,
        max_seconds,
        warned: false,
    }));
    let readiness = notices.clone();
    let mut last_level_sent: Option<Instant> = None;
    let _listener = stream
        .add_local_listener_with_user_data(state.clone())
        .state_changed(|_, shared, _, new| {
            let mut s = shared.borrow_mut();
            match new {
                pw::stream::StreamState::Streaming => (),
                pw::stream::StreamState::Paused if s.streaming => s.on_loss(),
                pw::stream::StreamState::Error(_) | pw::stream::StreamState::Unconnected => {
                    s.on_loss()
                }
                _ => (),
            }
        })
        .param_changed(|_, shared, id, param| {
            if id != spa::param::ParamType::Format.as_raw() {
                return;
            }
            let Some(param) = param else {
                let mut state = shared.borrow_mut();
                if state.streaming {
                    state.on_loss();
                }
                return;
            };
            let mut format = spa::param::audio::AudioInfoRaw::new();
            if format.parse(param).is_err()
                || format.format() != spa::param::audio::AudioFormat::S16LE
                || format.rate() != 16000
                || format.channels() != 1
            {
                shared.borrow_mut().failed = Some(CaptureFailure::InvalidBuffer);
            }
        })
        .process(move |stream, shared| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let datas = buffer.datas_mut();
            let Some(data) = datas.first_mut() else {
                return;
            };
            let offset = data.chunk().offset() as usize;
            let size = data.chunk().size() as usize;
            let stride = data.chunk().stride();
            if stride != 0 && stride != 2 {
                shared.borrow_mut().failed = Some(CaptureFailure::InvalidBuffer);
                return;
            }
            let Some(bytes) = data.data() else {
                shared.borrow_mut().failed = Some(CaptureFailure::InvalidBuffer);
                return;
            };
            let mut s = shared.borrow_mut();
            let Some(end) = offset.checked_add(size) else {
                s.failed = Some(CaptureFailure::InvalidBuffer);
                return;
            };
            if end > bytes.len() || !size.is_multiple_of(2) {
                s.failed = Some(CaptureFailure::InvalidBuffer);
                return;
            }
            let (frames, _) = bytes[offset..end].as_chunks::<2>();
            let was_streaming = s.streaming;
            let now = Instant::now();
            let appended = s.on_frames(now, frames);
            if !was_streaming && s.streaming {
                if let Ok(stamp) = process::monotonic_nanos() {
                    let _ = readiness.send(Notice::Started(stamp));
                }
            }
            if appended > 0 {
                let chunk = s.samples[s.samples.len() - appended..].to_vec();
                let _ = readiness.send(Notice::Chunk(chunk));
            }
            if s.streaming && !frames.is_empty() {
                let due = last_level_sent.is_none_or(|prev| {
                    now.saturating_duration_since(prev) >= Duration::from_millis(33)
                });
                if due {
                    last_level_sent = Some(now);
                    let _ = readiness.send(Notice::Level(normalized_rms_u16(frames)));
                }
            }
        })
        .register()
        .map_err(|_| CaptureFailure::Unavailable)?;
    let mut info = spa::param::audio::AudioInfoRaw::new();
    info.set_format(spa::param::audio::AudioFormat::S16LE);
    info.set_rate(16000);
    info.set_channels(1);
    let obj = spa::pod::Object {
        type_: spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
        id: spa::param::ParamType::EnumFormat.as_raw(),
        properties: info.into(),
    };
    let values = spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(obj),
    )
    .map_err(|_| CaptureFailure::Unavailable)?
    .0
    .into_inner();
    let mut params = [Pod::from_bytes(&values).ok_or(CaptureFailure::Unavailable)?];
    if started.elapsed() >= Duration::from_millis(500) {
        return Err(CaptureFailure::Unavailable);
    }
    stream
        .connect(
            spa::utils::Direction::Input,
            None,
            pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
            &mut params,
        )
        .map_err(|_| CaptureFailure::Unavailable)?;
    loop {
        match state.borrow_mut().on_clock(Instant::now()) {
            ClockEvent::Failure(error) => return Err(error),
            ClockEvent::Submit => break,
            ClockEvent::Warning => {
                let _ = notices.send(Notice::Warning);
            }
            ClockEvent::Continue => (),
        }
        match control.try_recv() {
            Ok(Control::Cancel) | Err(TryRecvError::Disconnected) => {
                return Err(CaptureFailure::Cancelled)
            }
            Ok(Control::Release) => {
                if !state.borrow().streaming {
                    return Err(CaptureFailure::Unavailable);
                }
                break;
            }
            Err(TryRecvError::Empty) => (),
        }
        if mainloop.loop_().iterate(Duration::from_millis(10)) < 0 {
            return Err(CaptureFailure::Disconnected);
        }
    }
    let samples = std::mem::take(&mut state.borrow_mut().samples);
    Ok(samples)
}

#[path = "pipewire_process.rs"]
mod process;
pub use process::{capture_helper_main, PipeWireSource};

#[cfg(test)]
mod tests {
    use super::*;
    fn state(started: Instant) -> State {
        State {
            samples: Vec::new(),
            limit: 16000,
            streaming: false,
            failed: None,
            started,
            max_seconds: 20,
            warned: false,
        }
    }
    #[test]
    fn production_transition_rejects_late_first_frame_and_source_loss() {
        let start = Instant::now();
        let mut late = state(start);
        late.on_frames(start + Duration::from_millis(500), &[[1, 0]]);
        assert_eq!(late.failed, Some(CaptureFailure::Unavailable));
        assert!(late.samples.is_empty());
        let mut active = state(start);
        active.on_frames(start + Duration::from_millis(499), &[[1, 0]]);
        assert!(active.streaming);
        assert_eq!(
            active.on_clock(start + Duration::from_secs(5)),
            ClockEvent::Warning
        );
        assert_eq!(
            active.on_clock(start + Duration::from_secs(6)),
            ClockEvent::Continue
        );
        assert_eq!(
            active.on_clock(start + Duration::from_secs(20)),
            ClockEvent::Submit
        );
        active.on_loss();
        assert_eq!(active.failed, Some(CaptureFailure::Disconnected));
        active.on_frames(start + Duration::from_millis(501), &[[2, 0]]);
        assert_eq!(active.samples, [1]);
        let mut retry = state(start + Duration::from_secs(1));
        retry.on_frames(start + Duration::from_millis(1499), &[[3, 0]]);
        assert_eq!(retry.samples, [3]);
    }

    #[test]
    fn normalized_rms_bounds_and_scales_speech_levels() {
        assert_eq!(normalized_rms_u16(&[]), 0);
        assert_eq!(normalized_rms_u16(&[[0, 0]; 16]), 0);
        let full = i16::MAX.to_le_bytes();
        assert_eq!(normalized_rms_u16(&[full; 16]), 10_000);
        let quiet = 1000i16.to_le_bytes();
        let mid = normalized_rms_u16(&[quiet; 16]);
        assert!(mid > 500 && mid < 2000, "unexpected mid level: {mid}");
    }
}
