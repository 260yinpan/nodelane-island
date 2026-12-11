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
                    let exe = std::env::current_exe()?;
                    prepare_development_libs(
                        exe.parent().context("missing executable directory")?,
                    )?;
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
    if !profile.join("deps").is_dir() {
        return Ok(());
    }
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
    for name in ["utf8", "http", "process", "media", "power", "devices"] {
        let installed = lib.join(format!("{name}.dll"));
        let managed = lib.join(format!(".cargo-{name}"));
        let was_managed = managed.is_file();
        if installed.is_file() && !was_managed {
            continue;
        }
        let file = format!("island_{name}.dll");
        let Some(source) = std::iter::once(profile)
            .chain(sibling.as_deref())
            .flat_map(|dir| [dir.join(&file), dir.join("deps").join(&file)])
            .find(|p| p.is_file())
        else {
            continue;
        };
        if installed.is_file() && fs::read(&installed)? == fs::read(&source)? {
            continue;
        }
        fs::create_dir_all(&lib)?;
        let temp = installed.with_extension(format!("{}.tmp", std::process::id()));
        fs::copy(source, &temp)
            .and_then(|_| {
                if !was_managed {
                    fs::File::create_new(&managed)?;
                }
                let publish = fs::rename(&temp, installed);
                if publish.is_err() && !was_managed {
                    fs::remove_file(managed)?;
                }
                publish
            })
            .inspect_err(|_| {
                let _ = fs::remove_file(&temp);
            })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cargo_libraries_follow_the_executable_profile_and_keep_unmanaged_files() -> io::Result<()> {
        let root =
            std::env::temp_dir().join(format!("Island development libs {}", std::process::id()));
        for name in ["debug", "release"] {
            let implicit = root.join(name);
            let explicit = root.join("x86_64-pc-windows-msvc").join(name);
            fs::create_dir_all(implicit.join("deps"))?;
            fs::create_dir_all(explicit.join("deps"))?;
            for module in ["process", "media", "power", "devices"] {
                fs::write(implicit.join(format!("deps/island_{module}.dll")), module)?;
            }
            fs::write(explicit.join("island_utf8.dll"), name)?;
            fs::write(explicit.join("deps/island_http.dll"), b"http")?;
            for profile in [&implicit, &explicit] {
                let lib = profile.join("lib/island");
                fs::create_dir_all(&lib)?;
                fs::write(lib.join("http.dll"), b"installed")?;
                prepare_development_libs(profile)?;
                for module in ["process", "media", "power", "devices"] {
                    let installed = fs::read_to_string(lib.join(format!("{module}.dll")))?;
                    assert_eq!(installed, module);
                    assert!(lib.join(format!(".cargo-{module}")).is_file());
                }
                assert_eq!(fs::read_to_string(lib.join("utf8.dll"))?, name);
                assert!(lib.join(".cargo-utf8").is_file());
                assert_eq!(fs::read(lib.join("http.dll"))?, b"installed");
                assert!(!lib.join(".cargo-http").exists());
            }
            fs::write(implicit.join("deps/island_process.dll"), b"rebuilt")?;
            prepare_development_libs(&explicit)?;
            assert_eq!(
                fs::read(explicit.join("lib/island/process.dll"))?,
                b"rebuilt"
            );
        }
        fs::remove_dir_all(root)
    }

    #[test]
    fn an_installed_host_ignores_cargo_named_files_without_a_deps_directory() -> io::Result<()> {
        let root = std::env::temp_dir().join(format!("Island distribution {}", std::process::id()));
        let profile = root.join("release");
        fs::create_dir_all(&profile)?;
        for name in ["utf8", "http", "process", "media", "power", "devices"] {
            fs::write(profile.join(format!("island_{name}.dll")), b"unrelated")?;
        }
        prepare_development_libs(&profile)?;
        assert!(!profile.join("lib").exists());
        fs::remove_dir_all(root)
    }

    #[test]
    fn a_failed_deployment_preserves_ownership_and_can_be_retried() -> io::Result<()> {
        use std::os::windows::fs::OpenOptionsExt;
        let profile =
            std::env::temp_dir().join(format!("Island failed deployment {}", std::process::id()));
        fs::create_dir_all(profile.join("deps"))?;
        prepare_development_libs(&profile)?;
        assert!(!profile.join("lib").exists());
        let lib = profile.join("lib/island");
        let installed = lib.join("utf8.dll");
        let managed = lib.join(".cargo-utf8");
        let source = profile.join("island_utf8.dll");
        fs::write(&source, b"cargo")?;
        let lock = fs::File::options().read(true).share_mode(0).open(&source)?;
        assert!(prepare_development_libs(&profile).is_err());
        assert_eq!(lib.read_dir()?.count(), 0);
        drop(lock);

        fs::create_dir_all(&managed)?;
        assert!(prepare_development_libs(&profile).is_err());
        assert!(!installed.try_exists()?);
        assert_eq!(lib.read_dir()?.count(), 1);
        fs::remove_dir(&managed)?;
        prepare_development_libs(&profile)?;
        assert!(managed.is_file());
        assert_eq!(fs::read(&installed)?, b"cargo");

        fs::remove_file(&installed)?;
        fs::create_dir(&installed)?;
        assert!(prepare_development_libs(&profile).is_err());
        assert!(managed.is_file());
        fs::remove_file(&managed)?;
        assert!(prepare_development_libs(&profile).is_err());
        assert_eq!(lib.read_dir()?.count(), 1);
        fs::remove_dir(&installed)?;
        fs::write(&installed, b"shipped")?;
        prepare_development_libs(&profile)?;
        assert_eq!(fs::read(installed)?, b"shipped");
        fs::remove_dir_all(profile)
    }
}
