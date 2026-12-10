use std::process::Command;

#[test]
#[ignore = "requires an interactive Windows 11 desktop with hardware D3D11"]
fn production_loop_stops_presenting_after_collapse() {
    let result = Command::new(env!("CARGO_BIN_EXE_island"))
        .arg("--self-test")
        .output()
        .expect("launch Island desktop smoke test");
    let stdout = String::from_utf8_lossy(&result.stdout);
    assert!(
        result.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        stdout.contains("Expanded-M:") && stdout.contains(" delta=0 "),
        "{stdout}"
    );
}
