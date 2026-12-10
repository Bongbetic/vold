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
    }));
    let _listener = stream
        .add_local_listener_with_user_data(state.clone())
        .state_changed(|_, shared, _, new| {
            let mut s = shared.borrow_mut();
            match new {
                pw::stream::StreamState::Streaming => s.streaming = true,
                pw::stream::StreamState::Error(_) | pw::stream::StreamState::Unconnected
                    if s.streaming =>
                {
                    s.failed = Some(CaptureFailure::Disconnected)
                }
                pw::stream::StreamState::Error(_) => s.failed = Some(CaptureFailure::Unavailable),
                _ => (),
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
            let Some(bytes) = data.data() else { return };
            let mut s = shared.borrow_mut();
            match decode_chunk(bytes, offset, size) {
                Ok(samples) => {
                    let remaining = s.limit.saturating_sub(s.samples.len());
                    s.samples
                        .extend_from_slice(&samples[..samples.len().min(remaining)]);
                }
                Err(e) => s.failed = Some(e),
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
    stream
        .connect(
            spa::utils::Direction::Input,
            None,
            pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
            &mut params,
        )
        .map_err(|_| CaptureFailure::Unavailable)?;
    let mut warned = false;
    loop {
        let elapsed = started.elapsed();
        let s = state.borrow();
        if let Some(error) = s.failed {
            return Err(error);
        }
        if !s.streaming && elapsed >= Duration::from_millis(500) {
            return Err(CaptureFailure::Unavailable);
        }
        let full = s.samples.len() == s.limit;
        drop(s);
        match control.try_recv() {
            Ok(Control::Cancel) | Err(TryRecvError::Disconnected) => {
                return Err(CaptureFailure::Cancelled)
            }
            Ok(Control::Release) => break,
            Err(TryRecvError::Empty) => (),
        }
        if full || elapsed >= Duration::from_secs(max_seconds as u64) {
            break;
        }
        if !warned && elapsed >= Duration::from_secs(max_seconds.saturating_sub(15).max(1) as u64) {
            let _ = notices.send(Notice::Warning);
            warned = true;
        }
        if mainloop.loop_().iterate(Duration::from_millis(10)) < 0 {
            return Err(CaptureFailure::Disconnected);
        }
    }
    let samples = std::mem::take(&mut state.borrow_mut().samples);
    Ok(samples)
}
