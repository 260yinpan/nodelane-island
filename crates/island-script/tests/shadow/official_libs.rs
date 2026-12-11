use std::{ffi::OsStr, path::PathBuf, process::Command, sync::OnceLock};

/// Build the distribution DLLs even when Cargo only built cdylib test harnesses.
pub fn artifacts() -> impl Iterator<Item = (&'static str, PathBuf)> {
    const TRIPLE: &str = "x86_64-pc-windows-msvc";
    static BUILD: OnceLock<PathBuf> = OnceLock::new();
    let dir = BUILD.get_or_init(|| {
        let exe = std::env::current_exe().unwrap();
        let profile = exe.ancestors().nth(2).unwrap();
        let name = profile.file_name().unwrap();
        let target = profile.parent().unwrap();
        let target = if target.ends_with(TRIPLE) {
            target.parent().unwrap()
        } else {
            target
        };
        let output = Command::new(env!("CARGO"))
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .args([
                "build",
                "--locked",
                "--lib",
                "--target",
                TRIPLE,
                "--target-dir",
            ])
            .arg(target)
            .arg("--profile")
            .arg(if name == "debug" {
                OsStr::new("dev")
            } else {
                name
            })
            .args([
                "-p",
                "island-utf8",
                "-p",
                "island-http",
                "-p",
                "island-process",
                "-p",
                "island-media",
                "-p",
                "island-power",
                "-p",
                "island-devices",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        target.join(TRIPLE).join(name)
    });
    ["utf8", "http", "process", "media", "power", "devices"]
        .into_iter()
        .map(|name| (name, dir.join(format!("island_{name}.dll"))))
}
