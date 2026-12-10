use vold_asr::placement::{PlacementGuard, SessionKind};
fn replay(edit: impl Fn(&mut Vec<Vec<String>>), skip_cuda: bool) -> PlacementGuard {
    let mut rows: Vec<Vec<String>> = include_str!("native-encoder-placement.tsv")
        .lines()
        .map(|l| l.split('\t').map(str::to_owned).collect())
        .collect();
    edit(&mut rows);
    let mut guard = PlacementGuard::new(SessionKind::Encoder);
    guard.record("Node placements");
    for (provider, count) in [
        ("CPUExecutionProvider", 706),
        ("CUDAExecutionProvider", 2177),
    ] {
        if skip_cuda && provider == "CUDAExecutionProvider" {
            continue;
        }
        guard.record(&format!(
            "Node(s) placed on [{provider}]. Number of nodes: {count}"
        ));
        for row in rows.iter().filter(|r| r[0] == provider) {
            guard.record(&format!("{} ({})", row[1], row[2]));
        }
    }
    guard
}
#[test]
fn exact_placement_passes() {
    assert!(replay(|_| {}, false).finish().is_ok());
}
#[test]
fn one_for_one_cpu_substitution_and_float_gather_fail() {
    assert!(replay(
        |r| {
            let i = r
                .iter()
                .position(|x| x[0] == "CPUExecutionProvider" && x[1] == "Gather")
                .unwrap();
            r[i][2] = "/learned_float_gather".into();
        },
        false
    )
    .finish()
    .is_err());
}
#[test]
fn incomplete_duplicate_unknown_and_excess_fail() {
    assert!(replay(|_| {}, true).finish().is_err());
    assert!(replay(
        |r| {
            let copy = r[0].clone();
            r[1] = copy;
        },
        false
    )
    .finish()
    .is_err());
    assert!(replay(
        |r| {
            r.pop();
        },
        false
    )
    .finish()
    .is_err());
    let mut guard = replay(|_| {}, false);
    guard.record("Node placements");
    assert!(guard.finish().is_err());
    let mut guard = PlacementGuard::new(SessionKind::Encoder);
    guard.record("Node placements");
    guard.record("Node(s) placed on [UnknownEP]. Number of nodes: 706");
    assert!(guard.finish().is_err());
    let mut guard = PlacementGuard::new(SessionKind::Encoder);
    guard.record("x".repeat(4097).as_str());
    assert!(guard.finish().is_err());
}
#[test]
fn strict_all_cuda_summaries_are_exact() {
    for (kind, count) in [(SessionKind::Decoder, 20), (SessionKind::Joiner, 15)] {
        let mut g = PlacementGuard::new(kind);
        g.record("Node placements");
        g.record(&format!(
            "All nodes placed on [CUDAExecutionProvider]. Number of nodes: {count}"
        ));
        assert!(g.finish().is_ok());
        let mut g = PlacementGuard::new(kind);
        g.record("Node placements");
        g.record(&format!(
            "All nodes placed on [CUDAExecutionProvider]. Number of nodes: {}",
            count - 1
        ));
        assert!(g.finish().is_err());
    }
}
