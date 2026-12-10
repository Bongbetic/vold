use std::sync::atomic::AtomicBool;
use vold_asr::frontend::features;

#[test]
fn checkpoint_reference_points() {
    let oracle: serde_json::Value =
        serde_json::from_str(include_str!("frontend-reference.json")).unwrap();
    for name in ["silence", "quiet", "edge", "boundary"] {
        let input: Vec<i16> = match name {
            "silence" => vec![0; 870],
            "quiet" => (0..1300).map(|i| ((i % 17 - 8) * 17) as i16).collect(),
            "edge" => {
                let mut x = vec![0; 1200];
                x[0] = 12000;
                x[1199] = -9000;
                x
            }
            _ => (0..1280).map(|i| ((i % 31 - 15) * 235) as i16).collect(),
        };
        let bytes: Vec<u8> = input.iter().flat_map(|v| v.to_le_bytes()).collect();
        let result = features(&bytes, &AtomicBool::new(false)).unwrap();
        let frames = oracle[name]["frames"].as_u64().unwrap() as usize;
        assert_eq!(result.frames, frames);
        for p in oracle[name]["points"].as_array().unwrap() {
            let b = p[0].as_u64().unwrap() as usize;
            let t = p[1].as_u64().unwrap() as usize;
            let expected = p[2].as_f64().unwrap() as f32;
            let actual = result.values[b * frames + t];
            let tolerance = if name == "silence" { 0.21 } else { 0.006 };
            assert!(
                (actual - expected).abs() < tolerance,
                "{name} {b}:{t}: {actual} vs {expected}"
            );
        }
    }
}

#[test]
fn boundaries_and_cancellation_fail_closed() {
    use std::sync::atomic::Ordering;
    let flag = AtomicBool::new(false);
    assert!(features(&[0; 512], &flag).is_err());
    assert!(features(&[0; 515], &flag).is_err());
    flag.store(true, Ordering::SeqCst);
    assert!(features(&[0; 1740], &flag).is_err());
}
