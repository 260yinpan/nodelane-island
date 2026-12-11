use crate::{logging::Log, placement::Store};
use anyhow::{Context, Result};
use island_core::stage::{Input, StageEvent};
use island_script::{PluginEvent, PluginRouter, Supervisor};
use island_win::{InputSender, Options};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};

pub(crate) fn run(stats: bool) -> Result<()> {
    let routes = PluginRouter::default();
    let plugins = routes.clone();
    let (connect, input) = mpsc::sync_channel::<(InputSender, mpsc::Receiver<()>)>(1);
    let startup =
        thread::Builder::new()
            .name("Island startup".into())
            .spawn(move || -> Result<_> {
                let local = std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA missing")?;
                let log = Log::start(&PathBuf::from(local).join("Island/logs"))?;
                let start = || -> Result<_> {
                    if cfg!(debug_assertions) {
                        let exe = std::env::current_exe()?;
                        prepare_development_libs(
                            exe.parent().context("missing executable directory")?,
                        )?;
                    }
                    let (out, loaded) = input.recv()?;
                    loaded.recv()?;
                    let report = out.clone();
                    Ok(
                        Supervisor::installed(plugins, move |input| out.send(input).is_ok())
                            .inspect_err(|error| {
                                let message = format!("插件运行时启动失败：{error}");
                                let _ = report.send(Input::Command(island_script::host_banner(
                                    "runtime-start",
                                    &message,
                                )));
                            })?,
                    )
                };
                Ok((log, start()))
            })?;
    let presentation_routes = routes.clone();
    let result = island_win::run(
        Options {
            stats,
            presentations: Some(&mut |id, value| {
                presentation_routes.send(&id.plugin, PluginEvent::Presentation(id.id, value));
            }),
            ..Default::default()
        },
        move |out| {
            let (store, loaded) = Store::start(out.clone())?;
            connect
                .send((out, loaded))
                .map_err(|_| island_win::Error::Check("plugin startup stopped"))?;
            Ok(move |event| match event {
                StageEvent::Placements(groups) => store.update(groups),
                other => {
                    routes.route(other);
                }
            })
        },
    );
    let (log, runtime) = startup
        .join()
        .map_err(|_| anyhow::anyhow!("plugin startup panicked"))??;
    let shutdown = runtime.and_then(|runtime| Ok(runtime.shutdown()?));
    log.finish()?;
    result?;
    shutdown
}

fn prepare_development_libs(profile: &Path) -> io::Result<()> {
    let lib = profile.join("lib/island");
    // cargo test also builds the official libraries with --target, in the
    // corresponding target/<triple>/<profile> output directory.
    let triple = "x86_64-pc-windows-msvc";
    let sibling = profile
        .parent()
        .zip(profile.file_name())
        .and_then(|(target, name)| {
            if target.ends_with(triple) {
                target.parent().map(|root| root.join(name))
            } else {
                Some(target.join(triple).join(name))
            }
        });
    for name in ["utf8", "http", "process"] {
        let installed = lib.join(format!("{name}.dll"));
        let managed = lib.join(format!(".cargo-{name}"));
        if installed.is_file() && !managed.is_file() {
            continue;
        }
        let file = format!("island_{name}.dll");
        if let Some(source) = std::iter::once(profile)
            .chain(sibling.as_deref())
            .flat_map(|dir| [dir.join(&file), dir.join("deps").join(&file)])
            .find(|p| p.is_file())
        {
            if installed.is_file() && fs::read(&installed)? == fs::read(&source)? {
                continue;
            }
            fs::create_dir_all(&lib)?;
            let temp = installed.with_extension(format!("{}.tmp", std::process::id()));
            fs::write(managed, [])?;
            let update = fs::copy(source, &temp).and_then(|_| fs::rename(&temp, installed));
            if update.is_err() {
                let _ = fs::remove_file(&temp);
            }
            update?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_host_finds_both_cargo_layouts_and_keeps_installed_libraries() -> io::Result<()> {
        let root =
            std::env::temp_dir().join(format!("Island development libs {}", std::process::id()));
        let profile = root.join("debug");
        let explicit = root.join("x86_64-pc-windows-msvc/debug");
        fs::create_dir_all(&explicit)?;
        fs::create_dir_all(profile.join("deps"))?;
        fs::create_dir_all(profile.join("lib/island"))?;
        fs::write(profile.join("island_process.dll"), b"process")?;
        fs::write(explicit.join("island_utf8.dll"), b"utf8")?;
        fs::write(profile.join("deps/island_http.dll"), b"http")?;
        fs::write(profile.join("lib/island/http.dll"), b"installed")?;
        prepare_development_libs(&profile)?;
        let lib = profile.join("lib/island");
        assert_eq!(fs::read(lib.join("process.dll"))?, b"process");
        assert_eq!(fs::read(lib.join("utf8.dll"))?, b"utf8");
        assert_eq!(fs::read(lib.join("http.dll"))?, b"installed");
        fs::write(profile.join("island_process.dll"), b"rebuilt")?;
        prepare_development_libs(&profile)?;
        assert_eq!(fs::read(lib.join("process.dll"))?, b"rebuilt");
        assert_eq!(fs::read(lib.join("http.dll"))?, b"installed");
        fs::remove_dir_all(root)
    }
}
