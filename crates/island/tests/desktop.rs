use std::process::Command;

fn count(line: &str, field: &str) -> u64 {
    line.split_whitespace()
        .filter_map(|s| s.split_once('='))
        .find(|&(k, _)| k == field)
        .unwrap_or_else(|| panic!("missing {field} in {line}"))
        .1
        .parse()
        .unwrap()
}

#[test]
fn production_stage_draws_demo_views_restores_detached_activity_and_reaches_zero_frames() {
    let result = Command::new(env!("CARGO_BIN_EXE_island"))
        .arg("--self-test")
        .output()
        .expect("launch Island desktop self-test");
    let stdout = String::from_utf8_lossy(&result.stdout);
    assert!(
        result.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let mut lines = stdout.lines();
    let mut previous = 0;
    for name in [
        "Compact",
        "Compact-Hover",
        "Migration",
        "Expanded-M",
        "Reduced-Motion",
        "Blur",
        "Numeric",
        "Timer-Absorbed",
        "Drag-Bridge",
        "Detached",
        "Detached-Expanded",
        "Expanded-L",
        "Peek",
        "Expanded-S",
        "Hidden",
        "Prominent-XL",
        "Restored",
        "Fused",
        "Three-Detached",
    ] {
        let line = lines
            .find(|line| {
                line.split_once(':')
                    .is_some_and(|(prefix, _)| prefix == name)
            })
            .unwrap_or_else(|| panic!("missing {name} in\n{stdout}"));
        if name == "Hidden" {
            assert!(line.contains("no visible Blob"));
            continue;
        }
        let frame = count(line, "frame");
        assert!(frame > previous, "{line}");
        previous = frame;
        let blobs = count(line, "blobs");
        let clusters = count(line, "clusters");
        assert!(count(line, "presents") > 0 && clusters >= 1 && blobs >= clusters);
        if matches!(name, "Detached" | "Detached-Expanded" | "Restored") {
            assert!(clusters >= 2 && blobs >= 3, "{line}");
        }
        if matches!(name, "Expanded-M" | "Migration" | "Reduced-Motion") {
            assert!(blobs >= 3, "{line}");
        }
        match name {
            "Timer-Absorbed" => assert_eq!((clusters, blobs), (1, 1), "{line}"),
            "Drag-Bridge" => assert!(blobs > clusters, "{line}"),
            "Fused" => assert_eq!((clusters, blobs), (1, 2), "{line}"),
            "Three-Detached" => assert_eq!((clusters, blobs), (4, 4), "{line}"),
            _ => {}
        }
    }
    let idle = lines
        .find(|s| s.starts_with("idle_ms="))
        .expect("self-test must report the idle observation");
    assert!(count(idle, "idle_ms") >= 1000, "{idle}");
    assert_eq!(
        count(idle, "frames_before"),
        count(idle, "frames_after"),
        "{idle}"
    );
    assert_eq!(count(idle, "delta"), 0, "{idle}");
    assert_eq!(count(idle, "present_delta"), 0, "{idle}");
}
