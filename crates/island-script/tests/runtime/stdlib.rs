use super::support::{Fixture, next};
use island_core::{activity::HostCommand, view::ViewKind};
use island_script::UnloadResult;
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    path::Path,
    process::Command,
    thread,
    time::Duration,
};

#[test]
fn official_modules_run_in_the_plugin_vm() {
    let f = Fixture::new();
    // cargo test creates test harnesses for cdylibs. Build the distribution targets
    // explicitly, sharing the cache with the existing standalone ABI tests.
    let exe = std::env::current_exe().unwrap();
    let target = exe.ancestors().nth(3).unwrap();
    let triple = "x86_64-pc-windows-msvc";
    let target = if target.ends_with(triple) {
        target.parent().unwrap()
    } else {
        target
    };
    let build = Command::new(env!("CARGO"))
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")))
        .args([
            "build",
            "--locked",
            "--lib",
            "--target",
            triple,
            "--target-dir",
        ])
        .arg(target)
        .args([
            "-p",
            "island-http",
            "-p",
            "island-process",
            "-p",
            "island-utf8",
        ])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let lib = f.dir.join("lib/island");
    fs::create_dir_all(&lib).unwrap();
    for name in ["http", "process", "utf8"] {
        fs::copy(
            target
                .join(triple)
                .join("debug")
                .join(format!("island_{name}.dll")),
            lib.join(format!("{name}.dll")),
        )
        .unwrap();
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let peer = thread::spawn(move || {
        let (mut peer, _) = listener.accept().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut request = BufReader::new(&peer);
        let mut line = String::new();
        loop {
            line.clear();
            if request.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                break;
            }
        }
        peer.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\na\0b")
            .unwrap();
    });
    f.plugin(
        "libraries",
        &format!(
            r#"
        local u = require "island.utf8"
        local http = require "island.http"
        local p = require "island.process"
        assert(u.len("灵动岛") == 3)
        local r = assert(http.get("http://{address}/"))
        assert(r.status == 200 and r.body == "a\0b")
        local process = assert(p.run {{"cmd.exe", "/d", "/c", "exit 13"}})
        assert(process.code == 13 and not process.ok)
        island.activity {{view=function() return {{minimal=island.ui.text("done")}} end}}
    "#
        ),
    );
    let mut host = f.start();
    let output = next(&host);
    assert!(
        matches!(&output, HostCommand::Upsert(a) if matches!(
            &a.views.minimal.as_ref().unwrap().kind, ViewKind::Text(t) if &*t.content == "done"
        )),
        "{output:?}"
    );
    peer.join().unwrap();
    assert_eq!(host.unload("libraries"), UnloadResult::Exited);
}
