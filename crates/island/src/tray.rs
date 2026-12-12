use crate::autostart;
use anyhow::{Context, Result};
use island_core::stage::Input;
use island_win::{
    InputSender, NotificationEvent, NotificationIcon, NotificationMenuItem, open_path,
    open_text_file,
};
use std::{
    fs::{self, File},
    io,
    num::NonZeroU16,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

const fn id(value: u16) -> NonZeroU16 {
    NonZeroU16::new(value).expect("native menu command IDs start at one")
}
const PREFERENCES: NonZeroU16 = id(1);
const RELOAD: NonZeroU16 = id(2);
const PAUSE: NonZeroU16 = id(3);
const AUTOSTART: NonZeroU16 = id(4);
const PLUGINS: NonZeroU16 = id(5);
const CONFIG: NonZeroU16 = id(6);
const QUIT: NonZeroU16 = id(7);

#[derive(Clone, Copy)]
pub(crate) enum Mode {
    Installed,
    Demo,
}

fn menu(paused: bool, installed_autostart: Option<bool>) -> Vec<NotificationMenuItem> {
    use NotificationMenuItem::Separator;
    let item = |id, label: &str, checked| NotificationMenuItem::Command {
        id,
        label: label.into(),
        checked,
        default: id == PREFERENCES,
    };
    let mut rows = vec![
        item(PREFERENCES, "打开插件与偏好", false),
        Separator,
        item(RELOAD, "重载全部插件", false),
        item(
            PAUSE,
            if paused {
                "恢复显示"
            } else {
                "暂停显示"
            },
            false,
        ),
    ];
    if let Some(enabled) = installed_autostart {
        rows.extend([
            item(AUTOSTART, "开机自动启动", enabled),
            Separator,
            item(PLUGINS, "打开插件目录", false),
            item(CONFIG, "编辑 config.toml", false),
        ]);
    }
    rows.extend([Separator, item(QUIT, "退出 Island", false)]);
    rows
}

fn app_dir() -> Result<PathBuf> {
    Ok(PathBuf::from(std::env::var_os("APPDATA").context("APPDATA missing")?).join("Island"))
}

fn open_plugins() -> Result<()> {
    let path = app_dir()?.join("plugins");
    fs::create_dir_all(&path)?;
    Ok(open_path(&path)?)
}

fn edit_config() -> Result<()> {
    let path = ensure_config(&app_dir()?)?;
    Ok(open_text_file(&path)?)
}

fn ensure_config(dir: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let path = dir.join("config.toml");
    match File::create_new(&path) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists && path.is_file() => {}
        Err(error) => return Err(error),
    }
    Ok(path)
}

pub(crate) struct Tray {
    ui: InputSender,
    paused: Mutex<bool>,
}

impl Tray {
    pub(crate) fn new(ui: InputSender) -> Self {
        Self {
            ui,
            paused: Mutex::new(false),
        }
    }

    pub(crate) fn paused(&self) -> bool {
        *self.paused.lock().expect("resident controls")
    }

    pub(crate) fn set_paused(&self, value: bool) -> Result<()> {
        self.update_paused(|_| value)
    }

    fn update_paused(&self, change: impl FnOnce(bool) -> bool) -> Result<()> {
        // The tray and Stage menu share the successful send order. Neither callback
        // takes this lock on the Island UI thread.
        let mut paused = self.paused.lock().expect("resident controls");
        let next = change(*paused);
        if next != *paused {
            self.ui.send(Input::Hidden(next))?;
            *paused = next;
        }
        Ok(())
    }

    pub(crate) fn hide_idle(&self) -> Result<()> {
        Ok(self.ui.send(Input::IdleVisible(false))?)
    }

    pub(crate) fn banner(&self, id: &str, message: &str) -> Result<()> {
        Ok(self
            .ui
            .send(Input::Command(island_script::host_banner(id, message)))?)
    }

    pub(crate) fn report(&self, error: anyhow::Error) {
        tracing::warn!(%error, "resident command failed");
        let _ = self.banner("tray-error", &format!("{error:#}"));
    }

    fn dispatch(
        &self,
        event: NotificationEvent,
        reload_all: &impl Fn() -> Result<()>,
    ) -> Result<()> {
        match event {
            NotificationEvent::Activate | NotificationEvent::Menu(PREFERENCES) => {
                crate::plugins::open_preferences(self, None)
            }
            NotificationEvent::Menu(RELOAD) => reload_all(),
            NotificationEvent::Menu(PAUSE) => self.update_paused(|paused| !paused),
            NotificationEvent::Menu(AUTOSTART) => {
                let enabled = autostart::enabled().context("读取开机自动启动状态失败")?;
                autostart::set_enabled(!enabled).context("更改开机自动启动失败")
            }
            NotificationEvent::Menu(PLUGINS) => open_plugins().context("打开插件目录失败"),
            NotificationEvent::Menu(CONFIG) => edit_config().context("打开 config.toml 失败"),
            NotificationEvent::Menu(QUIT) => Ok(self.ui.quit()?),
            NotificationEvent::Menu(_) => Ok(()),
        }
    }
}

pub(crate) fn start(
    tray: Arc<Tray>,
    mode: Mode,
    reload_all: impl Fn() -> Result<()> + Send + 'static,
) -> Result<NotificationIcon> {
    let menu_state = tray.clone();
    Ok(NotificationIcon::spawn(
        match mode {
            Mode::Installed => "Island",
            Mode::Demo => "Island 演示",
        },
        move || {
            let enabled = match mode {
                Mode::Demo => None,
                Mode::Installed => Some(autostart::enabled().unwrap_or_else(|error| {
                    menu_state.report(error.context("读取开机自动启动状态失败"));
                    false
                })),
            };
            menu(menu_state.paused(), enabled)
        },
        move |event| {
            if let Err(error) = tray.dispatch(event, &reload_all) {
                tray.report(error);
            }
        },
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_keeps_separators_default_and_live_state() {
        let demo: Vec<_> = menu(true, None)
            .into_iter()
            .filter_map(|item| match item {
                NotificationMenuItem::Command { id, .. } => Some(id),
                NotificationMenuItem::Separator => None,
            })
            .collect();
        assert_eq!(demo, [PREFERENCES, RELOAD, PAUSE, QUIT]);
        for (paused, autostart) in [(false, true), (true, false)] {
            let items = menu(paused, Some(autostart));
            let rows: Vec<_> = items
                .iter()
                .map(|item| match item {
                    NotificationMenuItem::Separator => None,
                    NotificationMenuItem::Command {
                        id,
                        label,
                        checked,
                        default,
                    } => Some((*id, label.as_str(), *checked, *default)),
                })
                .collect();
            assert_eq!(
                rows,
                [
                    Some((PREFERENCES, "打开插件与偏好", false, true)),
                    None,
                    Some((RELOAD, "重载全部插件", false, false)),
                    Some((
                        PAUSE,
                        if paused {
                            "恢复显示"
                        } else {
                            "暂停显示"
                        },
                        false,
                        false
                    )),
                    Some((AUTOSTART, "开机自动启动", autostart, false)),
                    None,
                    Some((PLUGINS, "打开插件目录", false, false)),
                    Some((CONFIG, "编辑 config.toml", false, false)),
                    None,
                    Some((QUIT, "退出 Island", false, false)),
                ]
            );
        }
    }

    #[test]
    fn activation_and_default_command_restore_hidden_before_delivering_the_host_banner()
    -> Result<()> {
        use island_core::{
            activity::{AlertEndReason, AlertId, ChannelId},
            stage::{MenuAction, StageEvent},
        };
        use island_win::{DesktopProbe, Error, Options, Sample};

        struct BeforeFirstFrame;
        impl DesktopProbe for BeforeFirstFrame {
            fn observe(&mut self, _: Sample<'_>) -> Result<bool, Error> {
                Err(Error::Check(
                    "expected Alert outcomes before the first frame",
                ))
            }
            fn deadline(&self) -> Option<std::time::Duration> {
                None
            }
        }

        let mut ended = Vec::new();
        let sink = &mut ended;
        island_win::run(
            Options {
                probe: Some(&mut BeforeFirstFrame),
                ..Default::default()
            },
            |ui| {
                let tray = Tray::new(ui.clone());
                let reload = || panic!("unexpected reload");
                for entry in [
                    NotificationEvent::Activate,
                    NotificationEvent::Menu(PREFERENCES),
                ] {
                    tray.dispatch(NotificationEvent::Menu(PAUSE), &reload)
                        .unwrap();
                    assert!(tray.paused());
                    tray.banner("hidden-probe", "hidden").unwrap();
                    tray.dispatch(entry, &reload).unwrap();
                    assert!(!tray.paused());
                    ui.send(Input::OutsideDown)?;
                }
                let menu = |action| crate::plugins::dispatch_menu(action, &tray, None);
                menu(MenuAction::HideIsland).unwrap();
                assert!(tray.paused());
                tray.dispatch(NotificationEvent::Menu(PAUSE), &reload)
                    .unwrap();
                assert!(!tray.paused());
                tray.dispatch(NotificationEvent::Menu(PAUSE), &reload)
                    .unwrap();
                menu(MenuAction::Preferences(Some(ChannelId::new(
                    "music", "playing",
                ))))
                .unwrap();
                assert!(!tray.paused());
                ui.send(Input::OutsideDown)?;
                Ok(move |event| {
                    if let StageEvent::AlertEnded(id, _, reason) = event {
                        sink.push((id, reason));
                        ui.quit().unwrap();
                    }
                })
            },
        )?;
        let hidden = (
            AlertId::new("host", "hidden-probe"),
            AlertEndReason::Suppressed,
        );
        let shown = (
            AlertId::new("host", "open-preferences"),
            AlertEndReason::User,
        );
        let targeted = (
            AlertId::new("host", "open-preferences/music/playing"),
            AlertEndReason::User,
        );
        assert_eq!(
            ended,
            [hidden.clone(), shown.clone(), hidden, shown, targeted]
        );
        Ok(())
    }

    #[test]
    fn creating_config_preserves_existing_content() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!("Island tray config {}", std::process::id()));
        let path = ensure_config(&dir)?;
        assert!(fs::read(&path)?.is_empty());
        let original = "# 用户注释\r\nidle_visible = false\r\n";
        fs::write(&path, original)?;
        assert_eq!(fs::read_to_string(ensure_config(&dir)?)?, original);
        fs::remove_file(path)?;
        fs::remove_dir(dir)
    }
}
