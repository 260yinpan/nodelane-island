#![windows_subsystem = "windows"]
#![forbid(unsafe_code)]

mod autostart;
pub mod config_writer;
mod demo;
mod logging;
mod placement;
mod plugins;
pub mod runtime_state;
mod single_instance;
mod smoke;
mod tray;

use anyhow::{Result, bail};
use island_win::{DesktopProbe, Options};
use smoke::{Probe, Smoke};
use std::{env, path::PathBuf, time::Duration};

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let mut options = Options::default();
    let mut smoke = Smoke::default();
    let mut test = false;
    let mut demo = false;
    let mut spike = false;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--stats") => options.stats = true,
            Some("--demo") => demo = true,
            Some("--self-test") => test = true,
            Some("--self-test-plugins") => {
                let root = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("missing plugin fixture directory"))?;
                return plugins::self_test(std::path::Path::new(&root));
            }
            Some("--dump-frames") => {
                smoke.directory =
                    Some(PathBuf::from(args.next().ok_or_else(|| {
                        anyhow::anyhow!("expected a PNG output directory")
                    })?));
                test = true;
            }
            Some("--idle-seconds") => {
                let seconds = args
                    .next()
                    .and_then(|arg| arg.to_str()?.parse::<u32>().ok())
                    .filter(|&s| s > 0)
                    .ok_or_else(|| anyhow::anyhow!("expected a positive number of seconds"))?;
                smoke.idle = Duration::from_secs(seconds.into());
                test = true;
            }
            Some("--cluster-spike") => return Ok(island_win::cluster_spike()?),
            Some("--hit-test-spike") => spike = true,
            Some("--spike-backdrop") => {
                let owner = args
                    .next()
                    .and_then(|s| s.to_str()?.parse().ok())
                    .ok_or_else(|| anyhow::anyhow!("missing spike owner thread"))?;
                return Ok(island_win::spike_backdrop(owner)?);
            }
            _ => bail!(
                "usage: island [--stats] [--demo | --self-test] [--dump-frames DIR] [--idle-seconds N] | --hit-test-spike | --cluster-spike"
            ),
        }
    }
    if spike {
        island_win::hit_test_spike()?;
    } else if !test && !demo {
        plugins::run(options.stats)?;
    } else {
        if test {
            let vm =
                std::thread::spawn(|| island_script::verify_runtime().map_err(|e| e.to_string()))
                    .join()
                    .map_err(|_| anyhow::anyhow!("LuaJIT smoke thread panicked"))?
                    .map_err(anyhow::Error::msg)?;
            println!("lua51.dll: {vm}");
        }
        let mut probe = test.then(|| Probe::new(smoke));
        options.probe = probe.as_mut().map(|p| p as &mut dyn DesktopProbe);
        island_win::run(options, |out| demo::connect(out, test))?;
        if let Some(p) = probe {
            p.export()?;
        }
    }
    Ok(())
}
