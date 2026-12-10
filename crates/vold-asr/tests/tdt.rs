use std::sync::atomic::{AtomicBool, Ordering};
use vold_asr::tdt::{
    decode, DecoderError, Graph, PredictorState, BLANK, ENCODER_WIDTH, PREDICTOR_WIDTH,
};

struct Script {
    choices: Vec<(usize, usize)>,
    frames: Vec<usize>,
    targets: Vec<i32>,
    calls: usize,
    states: Vec<f32>,
}
impl Graph for Script {
    fn predict(
        &mut self,
        target: i32,
        state: &PredictorState,
        _: &AtomicBool,
    ) -> Result<([f32; PREDICTOR_WIDTH], PredictorState), DecoderError> {
        self.targets.push(target);
        self.states.push(state.hidden[0]);
        let mut next = state.clone();
        next.hidden[0] += 1.0;
        Ok(([0.0; PREDICTOR_WIDTH], next))
    }
    fn join(
        &mut self,
        frame: &[f32; ENCODER_WIDTH],
        _: &[f32; PREDICTOR_WIDTH],
        _: &AtomicBool,
    ) -> Result<Vec<f32>, DecoderError> {
        self.frames.push(frame[0] as usize);
        let (token, duration) = self.choices[self.calls];
        self.calls += 1;
        let mut out = vec![-1.0; 1030];
        out[token] = 1.0;
        out[1025 + duration] = 1.0;
        Ok(out)
    }
}
fn graph(choices: &[(usize, usize)]) -> Script {
    Script {
        choices: choices.to_vec(),
        frames: vec![],
        targets: vec![],
        calls: 0,
        states: vec![],
    }
}
fn frames(n: usize) -> Vec<[f32; ENCODER_WIDTH]> {
    (0..n)
        .map(|i| {
            let mut x = [0.0; ENCODER_WIDTH];
            x[0] = i as f32;
            x
        })
        .collect()
}
#[test]
fn durations_advance_frames_blank_does_not_change_target() {
    let mut g = graph(&[(3, 0), (BLANK as usize, 0), (4, 2), (BLANK as usize, 1)]);
    let result = decode(&mut g, &frames(4), &AtomicBool::new(false)).unwrap();
    assert_eq!(result, vec![3, 4]);
    assert_eq!(g.frames, vec![0, 0, 1, 3]);
    assert_eq!(g.targets, vec![BLANK, 3, 3, 4]);
    assert_eq!(g.states, vec![0., 1., 1., 2.]);
}
#[test]
fn ten_zero_duration_labels_force_progress_without_extra_skip() {
    let mut choices = vec![(1, 0); 9];
    choices.extend([(2, 2), (BLANK as usize, 1)]);
    let mut g = graph(&choices);
    let result = decode(&mut g, &frames(3), &AtomicBool::new(false)).unwrap();
    assert_eq!(result.len(), 10);
    assert_eq!(g.frames, [vec![0; 10], vec![2]].concat());
}
#[test]
fn cancellation_and_invalid_logits_fail_closed() {
    let cancelled = AtomicBool::new(true);
    let mut g = graph(&[]);
    assert!(matches!(
        decode(&mut g, &frames(1), &cancelled),
        Err(DecoderError::Cancelled)
    ));
    cancelled.store(false, Ordering::SeqCst);
    struct Invalid;
    impl Graph for Invalid {
        fn predict(
            &mut self,
            _: i32,
            s: &PredictorState,
            _: &AtomicBool,
        ) -> Result<([f32; PREDICTOR_WIDTH], PredictorState), DecoderError> {
            Ok(([0.; PREDICTOR_WIDTH], s.clone()))
        }
        fn join(
            &mut self,
            _: &[f32; ENCODER_WIDTH],
            _: &[f32; PREDICTOR_WIDTH],
            _: &AtomicBool,
        ) -> Result<Vec<f32>, DecoderError> {
            Ok(vec![f32::NAN; 1030])
        }
    }
    assert!(matches!(
        decode(&mut Invalid, &frames(1), &cancelled),
        Err(DecoderError::InvalidGraphOutput)
    ));
}

#[test]
fn ten_zero_duration_labels_advance_one_frame() {
    let mut choices = vec![(1, 0); 10];
    choices.push((BLANK as usize, 1));
    let mut graph = graph(&choices);
    assert_eq!(
        decode(&mut graph, &frames(2), &AtomicBool::new(false)).unwrap(),
        vec![1; 10]
    );
    assert_eq!(graph.frames, [vec![0; 10], vec![1]].concat());
}
#[test]
fn cancellation_during_prediction_prevents_join() {
    struct Cancels;
    impl Graph for Cancels {
        fn predict(
            &mut self,
            _: i32,
            s: &PredictorState,
            c: &AtomicBool,
        ) -> Result<([f32; PREDICTOR_WIDTH], PredictorState), DecoderError> {
            c.store(true, Ordering::SeqCst);
            Ok(([0.; PREDICTOR_WIDTH], s.clone()))
        }
        fn join(
            &mut self,
            _: &[f32; ENCODER_WIDTH],
            _: &[f32; PREDICTOR_WIDTH],
            _: &AtomicBool,
        ) -> Result<Vec<f32>, DecoderError> {
            panic!("join after cancellation")
        }
    }
    assert_eq!(
        decode(&mut Cancels, &frames(1), &AtomicBool::new(false)),
        Err(DecoderError::Cancelled)
    );
}
