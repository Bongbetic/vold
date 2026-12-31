//! T9.4 real-audio live-transcript end-to-end (hermetic, env-gated).
//!
//! Synthesized speech (flite -> ffmpeg 16 kHz mono s16le) runs through the
//! real Silero segmenter (T4 tap), then each closed segment's PCM is
//! transcribed by the real `vold-asr` worker through the daemon-side
//! partial queue (T5) while recording is still "in progress", and the
//! final whole-utterance path (T5 D5) delivers afterwards.
//!
//! Env gates (test skips cleanly when absent, like the Silero tests):
//! - `VOLD_TEST_ORT_LIBRARY`   path to libonnxruntime
//! - `VOLD_TEST_SILERO_MODEL`  path to silero_vad onnx
//! - `VOLD_TEST_ASR_BINARY`    built `vold-asr` worker binary
//! - real models under `$HOME/.local/share/vold/models`
//! - `flite` and `ffmpeg` on PATH

#![cfg(feature = "native-capture")]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use vold::capture::segmenter::{Segment, Segmenter, SegmenterConfig};
use vold::capture::silero::SileroVad;
use vold::capture::{CaptureSource, SourceError, SpeechDetector};
use vold::cleanup::Profile;
use vold::pipeline::{DaemonPipeline, StageCancellation, StageOutcome, StartOutcome};
use vold::supervision::Deadline;

const UTT1: &str = "The quick brown fox jumps over the lazy dog.";
const UTT2: &str = "Pack my box with five dozen liquor jugs.";

fn synth_speech(text: &str, root: &Path, tag: &str) -> Option<Vec<i16>> {
    let wav = root.join(format!("{tag}.wav"));
    let raw = root.join(format!("{tag}.raw"));
    if !Command::new("flite")
        .args(["-t", text, "-o"])
        .arg(&wav)
        .status()
        .ok()?
        .success()
    {
        return None;
    }
    if !Command::new("ffmpeg")
        .args(["-loglevel", "error", "-y", "-i"])
        .arg(&wav)
        .args(["-ar", "16000", "-ac", "1", "-f", "s16le"])
        .arg(&raw)
        .status()
        .ok()?
        .success()
    {
        return None;
    }
    let bytes = std::fs::read(&raw).ok()?;
    let samples: Vec<i16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|x| i16::from_le_bytes(*x))
        .collect();
    Some(samples)
}

fn silence(sec: f64) -> Vec<i16> {
    vec![0; (sec * 16000.0) as usize]
}

fn segmenter_config() -> SegmenterConfig {
    SegmenterConfig {
        threshold: 0.5,
        silence_hangover_ms: 350,
        min_segment_ms: 300,
        max_segment_sec: 5,
    }
}

fn drain_segments(seg: &mut Segmenter<SileroVad>, pcm: &[i16], chunk: usize) -> Vec<Segment> {
    let mut out = Vec::new();
    for part in pcm.chunks(chunk) {
        seg.push_samples(part).unwrap();
        while let Some(s) = seg.poll_closed_segment() {
            out.push(s);
        }
    }
    seg.finish();
    while let Some(s) = seg.poll_closed_segment() {
        out.push(s);
    }
    out
}

struct FakeSource {
    pcm: Vec<i16>,
}
impl CaptureSource for FakeSource {
    fn start(&mut self) -> Result<(), SourceError> {
        Ok(())
    }
    fn finish(&mut self) -> Result<Vec<i16>, SourceError> {
        Ok(self.pcm.clone())
    }
    fn cancel(&mut self) -> Result<(), SourceError> {
        Ok(())
    }
}

struct IdentityVad;
impl SpeechDetector for IdentityVad {
    fn speech(&mut self, samples: &[i16]) -> Result<Vec<i16>, String> {
        Ok(samples.to_vec())
    }
}

fn env_skip() -> Option<(String, String, PathBuf, PathBuf)> {
    let ort = std::env::var("VOLD_TEST_ORT_LIBRARY").ok()?;
    let silero = std::env::var("VOLD_TEST_SILERO_MODEL").ok()?;
    let asr = PathBuf::from(std::env::var("VOLD_TEST_ASR_BINARY").ok()?);
    if !asr.exists() || !Path::new(&ort).exists() || !Path::new(&silero).exists() {
        return None;
    }
    let home = PathBuf::from(std::env::var("HOME").ok()?);
    if !home
        .join(".local/share/vold/models/encoder.fp16.onnx")
        .exists()
    {
        return None;
    }
    Some((ort, silero, asr, home))
}

#[test]
fn live_transcript_real_audio_segments_transcribe_in_order_and_final_delivers() {
    let Some((ort, silero_model, asr_binary, home)) = env_skip() else {
        eprintln!("live_transcript e2e skipped: env gates absent");
        return;
    };
    let root = std::env::temp_dir().join(format!("vold-live-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::set_permissions(&root, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();

    let Some(u1) = synth_speech(UTT1, &root, "utt1") else {
        eprintln!("live_transcript e2e skipped: flite/ffmpeg unavailable");
        return;
    };
    let u2 = synth_speech(UTT2, &root, "utt2").expect("flite synth utt2");
    assert!(u1.len() >= 2400 && u2.len() >= 2400);

    // One utterance: speech, long pause, speech, trailing pause.
    let mut pcm: Vec<i16> = Vec::new();
    pcm.extend(silence(0.3));
    pcm.extend(&u1);
    pcm.extend(silence(1.5));
    pcm.extend(&u2);
    pcm.extend(silence(1.5));
    pcm.truncate(pcm.len() / 512 * 512);

    // T4 tap with the real Silero model.
    let vad = SileroVad::open(&ort, &silero_model).unwrap();
    let mut segmenter = Segmenter::new(vad, segmenter_config());
    // 341 samples = one PipeWire poll (1024-frame quantum at 48 kHz).
    let segments = drain_segments(&mut segmenter, &pcm, 341);
    assert!(
        segments.len() >= 2,
        "expected >=2 closed segments, got {}: {segments:?}",
        segments.len()
    );
    for (i, s) in segments.iter().enumerate() {
        assert_eq!(s.id, i as u32, "segment ids must be monotonic from 0");
        assert!(s.start_sample < s.end_sample);
        assert!(s.end_sample <= pcm.len() as u64);
        if i > 0 {
            assert!(s.start_sample >= segments[i - 1].end_sample);
        }
    }

    // T5 queue against the real worker, during (simulated) recording.
    let runtime = root.join("runtime");
    std::fs::create_dir_all(&runtime).unwrap();
    std::fs::set_permissions(
        &runtime,
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    let mut pipeline = DaemonPipeline::open(
        &home,
        &runtime,
        &asr_binary,
        FakeSource { pcm: pcm.clone() },
        IdentityVad,
        Profile::Default,
        Vec::new(),
        Deadline(Instant::now() + Duration::from_secs(30)),
    )
    .unwrap()
    .with_live_transcript_enabled(true);

    // start() spawns cold warmup (the T7.1 "press" moment); measure
    // press->ready on the real worker, polling like the daemon loop does.
    let warm_t0 = Instant::now();
    assert!(matches!(
        pipeline
            .start(1, Deadline(Instant::now() + Duration::from_secs(10)))
            .unwrap(),
        StartOutcome::Recording
    ));
    let warm_deadline = Instant::now() + Duration::from_secs(30);
    while pipeline.worker_health(Instant::now()).0 != "ready" {
        pipeline.poll().unwrap();
        assert!(
            Instant::now() < warm_deadline,
            "asr never became ready, health={:?}",
            pipeline.worker_health(Instant::now())
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    eprintln!(
        "T7.1 cold start->ready (real worker): {:?}",
        warm_t0.elapsed()
    );

    let mut partial_texts: Vec<(u32, String)> = Vec::new();
    for seg in &segments {
        let slice = &pcm[seg.start_sample as usize..seg.end_sample as usize];
        let bytes: Vec<u8> = slice.iter().flat_map(|s| s.to_le_bytes()).collect();
        pipeline.submit_live_segment_pcm(1, seg.id, bytes);
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut got = None;
        while Instant::now() < deadline {
            pipeline.poll().unwrap();
            if let Some((uid, sid, text)) = pipeline.poll_live_partial() {
                assert_eq!(uid, 1);
                got = Some((sid, text));
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let (sid, text) = got.expect("segment partial result before utterance end");
        assert_eq!(sid, seg.id);
        assert!(
            !text.trim().is_empty(),
            "segment {} transcribed empty",
            seg.id
        );
        eprintln!("segment {} partial: {text:?}", seg.id);
        partial_texts.push((sid, text));
    }
    let joined = partial_texts
        .iter()
        .map(|(_, t)| t.to_lowercase())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        joined.contains("quick") && (joined.contains("box") || joined.contains("pack")),
        "partials missing expected content words: {joined:?}"
    );

    // D5/final: whole-utterance path still delivers after partials.
    let finished = pipeline
        .finish_dictation(1, &StageCancellation::default())
        .unwrap();
    assert!(
        matches!(
            finished,
            StageOutcome::Delivered {
                utterance_id: 1,
                ..
            }
        ),
        "final delivery outcome mismatch"
    );
    let (_, final_text) = pipeline.take_completion().unwrap();
    eprintln!("final text: {final_text:?}");
    assert!(
        final_text.to_lowercase().contains("quick"),
        "final text missing expected word: {final_text:?}"
    );
    pipeline.shutdown().unwrap();
    drop(pipeline);

    // 30s / 120s segmenter behaviour (real Silero, no ASR): monotonic ids,
    // bounded force-close lengths, offsets inside the utterance.
    for (label, total_samples) in [("30s", 30 * 16000usize), ("120s", 120 * 16000usize)] {
        let mut long: Vec<i16> = Vec::with_capacity(total_samples);
        while long.len() < total_samples {
            long.extend(&u1);
            long.extend(silence(1.0));
        }
        long.truncate(total_samples / 512 * 512);
        let vad = SileroVad::open(&ort, &silero_model).unwrap();
        let mut seg2 = Segmenter::new(vad, segmenter_config());
        let segs = drain_segments(&mut seg2, &long, 341);
        assert!(!segs.is_empty(), "{label}: no segments");
        let cfg = segmenter_config();
        let max_len = cfg.max_segment_sec * 16000 + cfg.silence_hangover_ms * 16 + 512;
        for (i, s) in segs.iter().enumerate() {
            assert_eq!(s.id, i as u32, "{label}: ids monotonic");
            assert!(
                s.end_sample - s.start_sample <= max_len,
                "{label}: segment too long"
            );
            assert!(
                s.end_sample <= long.len() as u64,
                "{label}: segment past end"
            );
        }
        eprintln!(
            "{label}: {} segments, first={:?} last={:?}",
            segs.len(),
            segs[0],
            segs[segs.len() - 1]
        );
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn live_transcript_disabled_by_default_submit_is_stale() {
    let Some((_ort, _silero, asr_binary, home)) = env_skip() else {
        eprintln!("live_transcript disabled check skipped: env gates absent");
        return;
    };
    let root = std::env::temp_dir().join(format!("vold-live-off-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::set_permissions(&root, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let runtime = root.join("runtime");
    std::fs::create_dir_all(&runtime).unwrap();
    std::fs::set_permissions(
        &runtime,
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    let mut pipeline = DaemonPipeline::open(
        &home,
        &runtime,
        &asr_binary,
        FakeSource { pcm: vec![0; 2400] },
        IdentityVad,
        Profile::Default,
        Vec::new(),
        Deadline(Instant::now() + Duration::from_secs(30)),
    )
    .unwrap();
    // Default: live transcript disabled (D2) — submissions are stale drops.
    let outcome = pipeline.submit_live_segment_pcm(1, 0, vec![0; 512]);
    assert_eq!(format!("{outcome:?}"), "Stale");
    assert!(pipeline.poll_live_partial().is_none());
    pipeline.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(&root);
}
