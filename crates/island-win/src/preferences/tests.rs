pub(super) mod store;

use super::{
    Backend, Command, Error, Panel, Preferences, Snapshot, Target, plugins::Tab, shell::Page,
    theme::Colors,
};
use gpui::{
    Context, KeyUpEvent, Keystroke, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput,
    Window, point, px, size,
};
use island_core::{
    activity::{
        ActivityViews, ChannelId, ChannelPolicy, ExpandedViews, InterruptionLevel, Presentation,
    },
    arbiter::PluginPolicy,
    prefs::{
        ChannelMeta, Number, NumericConstraints, PluginHealth, PluginIcon, PreviewResponse,
        SettingSpec, SettingType, SettingValue, SettingsSchema,
        window::{Activity, Plugin},
    },
    view::{Color, TextStyle, View},
};
use std::{
    os::windows::io::BorrowedHandle,
    path::PathBuf,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::GENERIC_ALL,
        System::{ProcessStatus::*, StationsAndDesktops::*, Threading::*},
        UI::{
            Input::Ime::ImmDisableIME,
            WindowsAndMessaging::{FindWindowW, PostMessageW, WM_CLOSE},
        },
    },
    core::{HSTRING, Owned, w},
};

pub(super) type Observer = Box<dyn FnOnce(&mut Panel, &mut Window, &mut Context<Panel>) + Send>;

#[test]
fn render_image_converts_premultiplied_bgra_to_straight_bgra() {
    let edge = super::render_image(1, 1, vec![0, 32, 64, 128]).unwrap();
    assert_eq!(edge.as_bytes(0).unwrap(), [0, 64, 128, 128]);
    assert!(super::render_image(1, 1, vec![0; 3]).is_none());
}

pub(super) struct Desktop {
    original: HDESK,
    _owned: Owned<HDESK>,
}

impl Drop for Desktop {
    fn drop(&mut self) {
        // SAFETY: 窗口与 COM 均已销毁，先脱离桌面再关闭句柄。
        unsafe {
            let _ = SetThreadDesktop(self.original);
        }
    }
}

pub(super) fn private_desktop() -> Result<Desktop, Error> {
    // SAFETY: 仅测试线程使用独立桌面，不切换用户桌面；私有桌面不提供 IME。
    unsafe {
        let id = GetCurrentThreadId();
        let original = GetThreadDesktop(id)?;
        let name = HSTRING::from(format!("Island-preferences-{}-{id}", std::process::id()));
        let owned = Owned::new(CreateDesktopW(
            &name,
            None,
            None,
            Default::default(),
            GENERIC_ALL.0,
            None,
        )?);
        SetThreadDesktop(*owned)?;
        let _ = ImmDisableIME(id);
        Ok(Desktop {
            original,
            _owned: owned,
        })
    }
}

pub(super) struct Fixture(pub Snapshot);

impl Fixture {
    pub fn new() -> Self {
        let mut snapshot = Snapshot::default();
        snapshot.environment.idle_visible = true;
        snapshot.environment.fullscreen_hide = true;
        snapshot.plugins = [
            ("timer", "专注计时", "Timer", 80),
            ("music", "正在播放", "Play", 70),
            ("battery", "电池状态", "Battery", 50),
            ("display", "外接显示器", "\u{e7f4}", 40),
            ("offline", "已停用插件", "Play", 10),
        ]
        .into_iter()
        .map(|(id, name, glyph, priority)| Plugin {
            id: id.into(),
            origin: "fixture".into(),
            name: name.into(),
            version: "1.2.0".into(),
            author: Some("Island".into()),
            description: None,
            source: format!(r"C:\Island Test\plugins\{id}.lua").into(),
            directory_plugin: false,
            icon: PluginIcon::parse(glyph),
            image: None,
            policy: PluginPolicy {
                enabled: id != "offline",
                channels: [
                    ("live".into(), ChannelPolicy::DEFAULT_ACTIVITY),
                    (
                        "reminder".into(),
                        ChannelPolicy::Alert {
                            level: if id == "music" {
                                InterruptionLevel::Prominent
                            } else {
                                InterruptionLevel::Banner
                            },
                            enabled: true,
                        },
                    ),
                ]
                .into(),
                channel_meta: [
                    (
                        "live".into(),
                        ChannelMeta {
                            label: Some("实时状态".into()),
                            description: None,
                        },
                    ),
                    (
                        "reminder".into(),
                        ChannelMeta {
                            label: Some("状态提醒".into()),
                            description: None,
                        },
                    ),
                ]
                .into(),
                ..Default::default()
            },
            schema: Default::default(),
            settings: Default::default(),
            secrets: Default::default(),
            reported_priority: Some(priority),
            activities: vec![Activity {
                id: "current".into(),
                channel: "live".into(),
                presentation: Some(Presentation::Compact),
                detached: false,
            }],
            health: if id == "offline" {
                PluginHealth::Disabled
            } else {
                PluginHealth::Running
            },
            generation: Some(3),
            listens_to_settings: true,
            dynamic_preferences: false,
            preview: id != "offline",
            settings_revision: 0,
            log: String::new(),
        })
        .collect();
        Self(snapshot)
    }

    // 仅复现 Header 的显示数据；告警与停用使用测试状态，不读取本机插件或配置。
    pub fn installed() -> Self {
        let mut fixture = Self::new();
        let plugins = Arc::make_mut(&mut fixture.0.plugins);
        for (p, (id, name, symbol, description)) in plugins.iter_mut().zip([
            (
                "battery",
                "电池",
                "Battery",
                "电量按需指示与充电、低电量、电量告急分级提醒",
            ),
            (
                "devices",
                "设备连接",
                "Headphones",
                "蓝牙与音频外设连接、断开提示",
            ),
            ("media", "正在播放", "Music", "系统媒体会话曲目状态与播控"),
            (
                "privacy",
                "隐私指示",
                "Mic",
                "麦克风与摄像头实时占用隐私指示",
            ),
            (
                "timer",
                "计时器",
                "Timer",
                "常驻倒计时、预设切换、快捷加时与到期提醒",
            ),
        ]) {
            p.id = id.into();
            p.name = name.into();
            p.version = "0.1.0".into();
            p.icon = PluginIcon::parse(symbol);
            p.description = Some(description.into());
            p.source = format!(r"C:\Island Test\plugins\{id}.lua").into();
            p.health = match id {
                "devices" => PluginHealth::Warning {
                    recent_errors: 1,
                    watchdog_hits: 0,
                    abandoned_generations: 0,
                },
                "privacy" => PluginHealth::Disabled,
                _ => PluginHealth::Running,
            };
            p.policy.enabled = p.health.running();
            p.preview = p.health.running();
        }
        let battery = &mut plugins[0];
        battery.policy.channels = [
            ("level".into(), ChannelPolicy::DEFAULT_ACTIVITY),
            ("charging".into(), ChannelPolicy::DEFAULT_ALERT),
            ("low".into(), ChannelPolicy::DEFAULT_ALERT),
            ("critical".into(), ChannelPolicy::DEFAULT_ALERT),
        ]
        .into();
        battery.schema = SettingsSchema::new(
            [
                ("low", "低电量预警阈值", 20, 5, 60),
                ("critical", "电量告急阈值", 10, 3, 40),
            ]
            .into_iter()
            .map(|(key, label, value, min, max)| {
                (
                    key.into(),
                    SettingSpec {
                        label: label.into(),
                        description: None,
                        group: None,
                        default: SettingValue::Integer(value),
                        kind: SettingType::Slider(NumericConstraints {
                            min: Number::Integer(min),
                            max: Number::Integer(max),
                            step: Some(Number::Integer(1)),
                            unit: Some("%".into()),
                            gte: (key == "low").then(|| "critical".into()),
                            lte: (key == "critical").then(|| "low".into()),
                        }),
                    },
                )
            })
            .collect(),
        )
        .unwrap();
        Arc::get_mut(&mut fixture.0.store).unwrap().managed =
            plugins.iter().map(|p| p.id.to_string()).collect();
        fixture
    }
}

impl Backend for Fixture {
    fn snapshot(&mut self) -> Snapshot {
        self.0.clone()
    }

    fn command(&mut self, command: Command) -> Result<(), String> {
        match command {
            Command::VisibleChannels(ids) => {
                self.0.previews = ids
                    .into_iter()
                    .map(|id| {
                        let text = match id.plugin.as_ref() {
                            "timer" => "专注计时",
                            "music" => "正在播放",
                            _ => "当前状态",
                        };
                        let response = PreviewResponse {
                            views: ActivityViews {
                                compact_leading: Some(View::text(text, TextStyle::Title)),
                                compact_trailing: Some(View::text("18:26", TextStyle::Metric)),
                                minimal: Some(View::ring(0.7, None)),
                                expanded: ExpandedViews {
                                    center: Some(View::text(text, TextStyle::Title)),
                                    bottom: Some(View::text("18:26", TextStyle::Metric)),
                                    ..Default::default()
                                },
                            },
                            accent: Some(Color::rgb(0x5adaba)),
                        };
                        (id, Ok(Arc::new(response)))
                    })
                    .collect();
            }
            Command::Select(id) => {
                for p in Arc::make_mut(&mut self.0.plugins) {
                    if Some(&p.id) == id.as_ref() {
                        p.settings = p.schema.defaults();
                        p.log = "已载入偏好设置\r\n已启动".into();
                    } else {
                        p.settings.clear();
                        p.log.clear();
                    }
                }
                self.0.detail = id;
            }
            _ => panic!("浏览卡牌不得发布试发或写配置"),
        }
        Ok(())
    }

    fn handles(&self) -> Vec<BorrowedHandle<'_>> {
        Vec::new()
    }
}

pub(super) fn probe<T: Send + 'static>(
    prefs: &Preferences,
    f: impl FnOnce(&mut Panel, &mut Window, &mut Context<Panel>) -> T + Send + 'static,
) -> T {
    let (tx, rx) = mpsc::channel();
    let mut state = prefs.state.lock().unwrap();
    state.observer = Some(Box::new(move |panel, window, cx| {
        let _ = tx.send(f(panel, window, cx));
    }));
    state.signals.as_ref().unwrap().notify();
    drop(state);
    rx.recv_timeout(Duration::from_secs(10))
        .expect("GPUI 未响应")
}

pub(super) fn close(prefs: &Preferences) {
    // 走标题栏关闭路径，覆盖关窗提交和下一次打开时的窗口边界记忆。
    let worker = prefs.state.lock().unwrap().worker.take().unwrap();
    probe(prefs, |_, _, _| {
        // SAFETY: 当前测试线程绑定独占桌面，此桌面只有一个同名 GPUI 窗口。
        unsafe {
            let hwnd = FindWindowW(None, w!("Island 插件与偏好")).unwrap();
            PostMessageW(Some(hwnd), WM_CLOSE, Default::default(), Default::default()).unwrap();
        }
    });
    worker.join().unwrap();
    assert!(prefs.state.lock().unwrap().bounds.is_some());
}

// 等真实排版和焦点事件；不靠固定的显卡初始化或转场耗时猜测输入时机。
pub(super) fn frame(prefs: &Preferences) {
    let (tx, rx) = mpsc::channel();
    probe(prefs, move |_, w, _| {
        w.on_next_frame(move |w, _| {
            w.on_next_frame(move |_, _| tx.send(()).unwrap());
        })
    });
    rx.recv_timeout(Duration::from_secs(5)).unwrap();
}

pub(super) fn press(prefs: &Preferences, key: &'static str) {
    probe(prefs, move |_, w, cx| {
        w.defer(cx, move |w, cx| {
            let keystroke = Keystroke::parse(key).unwrap();
            w.dispatch_keystroke(keystroke.clone(), cx);
            w.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
        })
    });
    frame(prefs);
}

pub(super) fn click(prefs: &Preferences, x: f32, y: f32) {
    probe(prefs, move |_, w, cx| {
        w.defer(cx, move |w, cx| {
            let position = point(px(x), px(y));
            w.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    position,
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
            w.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    position,
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
        })
    });
    frame(prefs);
}

fn usage() -> (u32, usize) {
    // SAFETY: 只查询当前进程，输出缓冲区长度与类型一致。
    unsafe {
        let process = GetCurrentProcess();
        let mut handles = 0;
        GetProcessHandleCount(process, &mut handles).unwrap();
        let mut mem = PROCESS_MEMORY_COUNTERS_EX::default();
        GetProcessMemoryInfo(process, (&raw mut mem).cast(), size_of_val(&mem) as u32).unwrap();
        (handles, mem.PrivateUsage / 1024)
    }
}

#[test]
#[ignore = "在私有桌面导出已安装插件与详情的深浅色实景"]
fn gpui_installed_plugins() {
    let output = std::env::var_os("ISLAND_PREFS_SHOTS").map(PathBuf::from);
    if let Some(dir) = &output {
        std::fs::create_dir_all(dir).unwrap();
    }
    let prefs = Preferences::new(|| Box::new(Fixture::installed()));
    prefs.open(Target::Home).unwrap();
    for (name, width, dark, id, tab) in [
        ("installed-dark", 880., true, None, Tab::First),
        ("installed-light", 880., false, None, Tab::First),
        ("installed-524", 784., false, None, Tab::First),
        ("installed-narrow", 760., false, None, Tab::First),
        ("battery-dark", 880., true, Some("battery"), Tab::First),
        ("battery-light", 880., false, Some("battery"), Tab::First),
        ("warning", 880., true, Some("devices"), Tab::Diagnostics),
        ("no-settings", 880., true, Some("media"), Tab::First),
    ] {
        probe(&prefs, move |p, w, cx| {
            w.resize(size(px(width), px(620.)));
            p.colors = Colors::new(dark, Color::rgb(if dark { 0x60cdff } else { 0x0067c0 }));
            p.colors.apply(dark, cx);
            if id.is_some() {
                p.select_plugin(id.map(Arc::from), tab, cx);
            } else {
                p.navigate(Page::Plugins, w, cx);
            }
        });
        thread::sleep(Duration::from_millis(850));
        let image = probe(&prefs, move |p, w, _| {
            assert_eq!(p.plugins.selected.as_deref(), id);
            assert_eq!(p.snapshot.detail.as_deref(), id);
            assert_eq!(p.snapshot.previews.is_empty(), id != Some("media"));
            if id == Some("battery") {
                assert_eq!(p.scroll.max_offset().y, px(0.), "两个阈值都应在首屏内");
            }
            w.render_to_image().unwrap()
        });
        if let Some(path) = &output {
            image.save(path.join(format!("{name}.png"))).unwrap();
        }
    }
    close(&prefs);
}

#[test]
#[ignore = "独立测量 GPUI 帧统计、显存读回和进程资源"]
fn gpui_pages_and_lifetime() {
    let output = std::env::var_os("ISLAND_PREFS_SHOTS").map(PathBuf::from);
    if let Some(dir) = &output {
        std::fs::create_dir_all(dir).unwrap();
    }
    eprintln!("baseline handles/KiB={:?}", usage());
    let prefs = Preferences::new(|| Box::new(Fixture::new()));
    let mut warm = None;
    for round in 0..6 {
        let started = Instant::now();
        prefs.open(Target::Home).unwrap();
        probe(&prefs, |_, _, _| ());
        eprintln!(
            "open {round} {:?} handles/KiB={:?}",
            started.elapsed(),
            usage()
        );
        for (name, page, width, dark) in [
            ("overview", Page::Overview, 880., false),
            ("channels", Page::Channels, 880., false),
            ("channels-narrow", Page::Channels, 760., false),
            ("channels-dark", Page::Channels, 680., true),
            ("plugins", Page::Plugins, 880., true),
            ("diagnostics", Page::Plugins, 880., true),
            ("environment", Page::Environment, 880., false),
        ] {
            if round > 0 && name != "channels" {
                continue;
            }
            probe(&prefs, move |this, w, cx| {
                if w.viewport_size().width != px(width) {
                    w.resize(size(px(width), px(620.)));
                }
                this.colors = Colors::new(dark, Color::rgb(if dark { 0x60cdff } else { 0x0067c0 }));
                this.colors.apply(dark, cx);
                this.page = page;
                if page == Page::Plugins {
                    this.select_plugin(
                        Some("timer".into()),
                        if name == "diagnostics" {
                            Tab::Diagnostics
                        } else {
                            Tab::Channels
                        },
                        cx,
                    );
                }
                this.reset_scroll();
                cx.notify();
            });
            // 测试侧等待转场与首轮着色器编译；正式窗口不设轮询或定时刷新。
            thread::sleep(Duration::from_millis(850));
            let (render, drawn, previews, image) = probe(&prefs, |this, w, _| {
                let stats = w.frame_duration_snapshot();
                let drawn = stats.draw_duration_histogram.len();
                for f in &stats.by_refresh_interval {
                    eprintln!(
                        "refresh={:?} on_time={} late={} missed={} unmeasured={}",
                        f.refresh_interval,
                        f.frames_on_time,
                        f.frames_late,
                        f.missed_refreshes,
                        f.frames_unmeasured
                    );
                }
                (
                    this.renders,
                    drawn,
                    this.snapshot.previews.keys().cloned().collect::<Vec<_>>(),
                    w.render_to_image().unwrap(),
                )
            });
            if let Some(path) = &output
                && round == 0
            {
                image.save(path.join(format!("{name}.png"))).unwrap();
            }
            if name == "channels" && round == 0 {
                // 平台请求帧和 GPUI 实际提交是两个指标，单看绘制次数会漏掉空闲唤醒。
                let mut journal = probe(&prefs, |_, _, cx| cx.foreground_journal().collector());
                let cpu = crate::probe::process_cpu().unwrap();
                let start = Instant::now();
                thread::sleep(Duration::from_secs(3));
                let elapsed = start.elapsed();
                let cost = crate::probe::process_cpu().unwrap() - cpu;
                let batch = journal.collect_unseen();
                let requests = batch
                    .entries
                    .iter()
                    .filter(|e| {
                        matches!(e, gpui::journal::ForegroundJournalEntry::PlatformSignal(_))
                    })
                    .count();
                eprintln!(
                    "idle={elapsed:?} platform_frames={requests} lost={} cpu={cost:?} core={:.3}%",
                    batch.lost,
                    100. * cost.div_duration_f64(elapsed)
                );
            } else {
                thread::sleep(Duration::from_millis(200));
            }
            let idle = probe(&prefs, |this, w, _| {
                (
                    this.renders,
                    w.frame_duration_snapshot().draw_duration_histogram.len(),
                )
            });
            eprintln!(
                "page={name} {:?} renders={render} draws={drawn} idle={idle:?} cards={previews:?}",
                image.dimensions()
            );
            assert_eq!(idle, (render, drawn));
            assert!(image.pixels().any(|p| p != image.get_pixel(0, 0)));
            if page == Page::Channels {
                assert!(previews.contains(&ChannelId::new("timer", "live")));
                assert!(previews.len() < 8 && previews.iter().all(|id| &*id.plugin != "offline"));
            }
        }
        if round == 1 {
            probe(&prefs, |_, w, _| w.minimize_window());
            thread::sleep(Duration::from_millis(250));
            assert!(probe(&prefs, |p, w, _| !w.is_visible()
                && p.snapshot.previews.is_empty()));
            prefs.open(Target::Home).unwrap();
            thread::sleep(Duration::from_millis(500));
            assert!(probe(&prefs, |p, w, _| w.is_visible()
                && !p.snapshot.previews.is_empty()));
        }
        let mut journal =
            (round == 5).then(|| probe(&prefs, |_, _, cx| cx.foreground_journal().collector()));
        close(&prefs);
        thread::sleep(Duration::from_secs(1));
        let (handles, kib) = usage();
        eprintln!("closed {round} handles/KiB=({handles}, {kib})");
        if let Some(journal) = &mut journal {
            // 排除 WM_CLOSE 与最后一次垂直同步，测关窗后同一进程的空闲成本。
            journal.collect_unseen();
            let cpu = crate::probe::process_cpu().unwrap();
            let start = Instant::now();
            thread::sleep(Duration::from_secs(3));
            let elapsed = start.elapsed();
            let cost = crate::probe::process_cpu().unwrap() - cpu;
            let batch = journal.collect_unseen();
            eprintln!(
                "closed_idle={elapsed:?} gpui_events={} lost={} cpu={cost:?} core={:.3}%",
                batch.entries.len(),
                batch.lost,
                100. * cost.div_duration_f64(elapsed)
            );
            assert!(batch.entries.is_empty() && batch.lost == 0);
        }
        if round >= 2 {
            let (base, memory) = *warm.get_or_insert((handles, kib));
            assert!(handles <= base + 16, "关窗后句柄持续累积");
            assert!(kib <= memory + 8192, "预热后关窗私有内存持续累积");
        }
    }
    prefs.shutdown().unwrap();
}
