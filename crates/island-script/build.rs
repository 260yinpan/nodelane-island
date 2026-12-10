use std::{env, error::Error, fs, path::PathBuf, process::Command};

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo::rerun-if-changed=build-luajit.cmd");
    println!("cargo::rerun-if-changed=../../third_party/luajit/.git");
    println!("cargo::rerun-if-env-changed=LUA_INC");
    if env::var("TARGET")? != "x86_64-pc-windows-msvc" {
        return Err("Island requires x86_64-pc-windows-msvc".into());
    }

    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
    let luajit = out.join("luajit");
    // msvcbuild compiles wildcards, so files removed by a new pin must disappear.
    if luajit.exists() {
        fs::remove_dir_all(&luajit)?;
    }
    fs::create_dir(&luajit)?;
    let status = Command::new("cmd.exe")
        .args(["/d", "/c", r".\build-luajit.cmd"])
        .status()?;
    if !status.success() {
        return Err(format!("building lua51.dll failed ({status})").into());
    }

    let src = luajit.join("src");
    println!("cargo::rustc-link-search=native={}", src.display());
    // shortcut: Cargo shares its build and target directories here, revisit for split build-dir.
    let profile = out
        .ancestors()
        .nth(3)
        .expect("OUT_DIR is <profile>/build/<package>/out");
    for dest in [profile.join("lua51.dll"), profile.join("deps/lua51.dll")] {
        fs::copy(src.join("lua51.dll"), dest)?;
    }
    Ok(())
}
