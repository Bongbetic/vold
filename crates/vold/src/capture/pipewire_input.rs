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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    Warning,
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
    fn on_frames(&mut self, now: Instant, frames: &[[u8; 2]]) {
        if self.failed.is_some() {
            return;
        }
        if !self.streaming
            && now.saturating_duration_since(self.started) >= Duration::from_millis(500)
        {
            self.failed = Some(CaptureFailure::Unavailable);
            return;
        }
        if !frames.is_empty() {
            self.streaming = true;
        }
        let remaining = self.limit.saturating_sub(self.samples.len());
        self.samples.extend(
            frames
                .iter()
                .take(remaining)
                .map(|frame| i16::from_le_bytes(*frame)),
        );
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
    if max_seconds == 0 {
        return Err(CaptureFailure::Unavailable);
    }
    let limit = (max_seconds as usize)
        .checked_mul(16000)
        .ok_or(CaptureFailure::Unavailable)?;
    let started = Instant::now();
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
        .process(|stream, shared| {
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
            s.on_frames(Instant::now(), frames);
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

/// Thread-owned native source for the capture controller.
type CaptureWorker = (
    Sender<Control>,
    std::thread::JoinHandle<Result<Vec<i16>, CaptureFailure>>,
);
pub struct PipeWireSource {
    max_seconds: u32,
    worker: Option<CaptureWorker>,
    notices_tx: Sender<Notice>,
    notices_rx: Receiver<Notice>,
}
impl PipeWireSource {
    pub fn new(max_seconds: u32) -> Self {
        let (notices_tx, notices_rx) = std::sync::mpsc::channel();
        Self {
            max_seconds,
            worker: None,
            notices_tx,
            notices_rx,
        }
    }
    pub fn try_notice(&self) -> Option<Notice> {
        self.notices_rx.try_recv().ok()
    }
    fn stop(&mut self, command: Control) -> Result<Vec<i16>, super::SourceError> {
        let (tx, worker) = self.worker.take().ok_or(super::SourceError::Unavailable)?;
        let _ = tx.send(command);
        worker
            .join()
            .map_err(|_| super::SourceError::Disconnected)?
            .map_err(|e| match e {
                CaptureFailure::Unavailable => super::SourceError::Unavailable,
                CaptureFailure::Disconnected => super::SourceError::Disconnected,
                CaptureFailure::Cancelled => super::SourceError::Cancelled,
                CaptureFailure::InvalidBuffer => super::SourceError::InvalidBuffer,
            })
    }
}
impl super::CaptureSource for PipeWireSource {
    fn start(&mut self) -> Result<(), super::SourceError> {
        if self.worker.is_some() || self.max_seconds == 0 {
            return Err(super::SourceError::Unavailable);
        }
        while self.notices_rx.try_recv().is_ok() {}
        let (tx, rx) = std::sync::mpsc::channel();
        let notices = self.notices_tx.clone();
        let seconds = self.max_seconds;
        let worker = std::thread::Builder::new()
            .name("vold-pipewire".into())
            .spawn(move || record(seconds, rx, notices))
            .map_err(|_| super::SourceError::Unavailable)?;
        self.worker = Some((tx, worker));
        Ok(())
    }
    fn is_finished(&self) -> bool {
        self.worker
            .as_ref()
            .is_some_and(|(_, worker)| worker.is_finished())
    }
    fn finish(&mut self) -> Result<Vec<i16>, super::SourceError> {
        self.stop(Control::Release)
    }
    fn cancel(&mut self) -> Result<(), super::SourceError> {
        match self.stop(Control::Cancel) {
            Err(super::SourceError::Cancelled) => Ok(()),
            Ok(mut samples) => {
                samples.fill(0);
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
}
impl Drop for PipeWireSource {
    fn drop(&mut self) {
        if self.worker.is_some() {
            if let Ok(mut samples) = self.stop(Control::Cancel) {
                samples.fill(0);
            }
        }
    }
}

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
}
