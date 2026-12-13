use super::{Fixture, click, close, frame, press, probe};
use crate::preferences::{
    Backend, Command, Preferences, Snapshot, Target,
    plugins::{Library, Tab},
    shell::Page,
    theme::Colors,
};
use gpui::{px, size};
use island_core::{
    activity::{ActivityViews, ExpandedSize, ExpandedViews, Presentation},
    prefs::{
        PreviewResponse,
        store::{Action, Catalog, Item, Screenshot, Source, Status},
    },
    view::{Color, DecodedImage, TextStyle, View},
};
use std::{
    os::windows::io::BorrowedHandle,
    path::PathBuf,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

// 只用测试 Header 和内存中的商店数据，不打开本机配置、插件或网络。
pub(in crate::preferences) fn catalog(detail: Option<&str>) -> Arc<Catalog> {
    let sources: Vec<_> = [("主站", "main"), ("实验室", "labs")]
        .into_iter()
        .map(|(name, host)| Source {
            url: format!("https://{host}.example.org/v3/index.json"),
            name: name.into(),
            enabled: true,
        })
        .collect();
    let items: Vec<_> = [
        (
            "battery",
            "电池",
            "Battery",
            "按需显示电量，提供充电、低电量和电量告急提醒。",
            Status::Update,
        ),
        (
            "focus",
            "专注时钟",
            "Clock",
            "分配专注和休息时间，倒计时结束时轻声提醒。",
            Status::Install,
        ),
        (
            "timer",
            "计时器",
            "Timer",
            "常驻倒计时，支持预设切换、快捷加时与到期提醒。",
            Status::Update,
        ),
        (
            "media",
            "正在播放",
            "Music",
            "在 Island 控制正在播放的媒体。",
            Status::Installed,
        ),
        (
            "tasks",
            "今日待办",
            "Check",
            "下一项任务与完成进度。",
            Status::Conflict,
        ),
        (
            "network",
            "网络状态",
            "Wifi",
            "网络切换与断开提醒。",
            Status::Install,
        ),
        (
            "calendar",
            "日程",
            "Calendar",
            "显示下一个日程与会议提醒。",
            Status::Incompatible,
        ),
        (
            "notes",
            "随手记",
            "Info",
            "快速记下当前的想法。",
            Status::Install,
        ),
        (
            "sound",
            "声音",
            "Volume",
            "输出设备与音量变化提示。",
            Status::Install,
        ),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (id, name, symbol, description, status))| {
        let multi = matches!(id, "tasks" | "timer");
        Item {
            id: id.into(),
            name: name.into(),
            icon: Some(symbol.into()),
            description: Some(description.into()),
            author: Some(if i % 2 == 0 { "Island" } else { "River Studio" }.into()),
            version: "1.2.0".into(),
            installed: match status {
                Status::Installed => Some("1.2.0".into()),
                Status::Update => Some("0.1.0".into()),
                _ => None,
            },
            status,
            license: Some("MIT".into()),
            repository: Some(format!("https://example.org/plugins/{id}")),
            source: sources[0].name.clone(),
            sources: sources[..if multi { 2 } else { 1 }].to_vec(),
            downloads: Some(12480 / (i as u64 + 1)),
            tags: match id {
                "timer" => vec!["island", "计时", "效率", "工具", "提醒", "专注"],
                "battery" => vec!["电量", "系统"],
                "media" => vec!["音乐", "媒体"],
                "focus" => vec!["效率", "时间管理"],
                _ => vec![],
            }
            .into_iter()
            .map(String::from)
            .collect(),
            error: match status {
                Status::Incompatible => Some("需要更高的内核 API 版本".into()),
                _ => None,
            },
            ticket: format!("ticket-{id}"),
            ..Item::default()
        }
    })
    .collect();
    Arc::new(Catalog {
        sources,
        updates: items
            .iter()
            .filter(|i| i.status == Status::Update)
            .cloned()
            .collect(),
        managed: ["battery", "timer", "devices", "privacy", "media"]
            .map(String::from)
            .into(),
        detail: items
            .iter()
            .find(|i| Some(i.id.as_str()) == detail)
            .cloned(),
        items,
        ..Default::default()
    })
}

fn screenshots() -> Vec<Screenshot> {
    let preview = PreviewResponse {
        views: ActivityViews {
            compact_leading: Some(View::symbol("Timer")),
            compact_trailing: Some(View::text("18:26", TextStyle::Metric)),
            expanded: ExpandedViews {
                size: ExpandedSize::M,
                leading: Some(View::symbol("Timer")),
                trailing: Some(View::symbol("Pause")),
                center: Some(View::text("18:26", TextStyle::Metric)),
                bottom: Some(View::progress(0.7, None)),
            },
            ..Default::default()
        },
        accent: Some(Color::rgb(0x5adaba)),
    };
    let mut renderer = crate::render::PreviewRenderer::new().unwrap();
    [
        (Presentation::Expanded, "展开查看剩余时间与计时进度"),
        (Presentation::Compact, "Dock 中的倒计时"),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (mode, alt))| {
        let frame = renderer.pixels(&preview, mode, None, 2., 280.).unwrap();
        Screenshot {
            alt: alt.into(),
            image: Some(Arc::new(DecodedImage {
                natural: (frame.width, frame.height),
                width: frame.width,
                height: frame.height,
                source_hash: i as u64,
                bgra: frame.bgra.into(),
            })),
            failed: false,
        }
    })
    .chain([Screenshot {
        alt: "到期提醒".into(),
        failed: true,
        ..Default::default()
    }])
    .collect()
}

struct StoreFixture(Fixture);

impl Backend for StoreFixture {
    fn snapshot(&mut self) -> Snapshot {
        self.0.snapshot()
    }

    fn handles(&self) -> Vec<BorrowedHandle<'_>> {
        Vec::new()
    }

    fn command(&mut self, command: Command) -> Result<(), String> {
        match command {
            Command::Store(action @ (Action::Detail(_) | Action::Import(_))) => {
                let id = match &action {
                    Action::Detail(id) => id.as_str(),
                    _ => "timer",
                };
                let mut store = catalog(Some(id));
                let item = Arc::get_mut(&mut store).unwrap().detail.as_mut().unwrap();
                if id == "timer" {
                    if let Action::Import(path) = action {
                        item.source = path.file_name().unwrap().to_string_lossy().into_owned();
                        item.sources.clear();
                        item.downloads = None;
                    }
                    item.screenshots = screenshots();
                    item.readme = Some("为日常任务设置倒计时。选择常用时长后即可开始，在 Dock 中随时查看剩余时间。\n\n• 单击展开，暂停或继续计时。\n• 到期后显示提醒，支持快捷加时。".into());
                } else if id == "focus" {
                    item.readme = Some(concat!(
                        "# 开始专注\n",
                        "选择一段不受打扰的时间，在 Dock 中随时查看进度。\n",
                        "• 开始计时后，单击展开可暂停或继续。临时有事离开时可以暂停，回来后继续完成剩下的专注时间。\n",
                        "• 专注结束后，休息提醒会自动出现。\n",
                        "│ 关闭声音后仍会显示提醒。\n",
                        "│ 休息时间可以单独调整。\n",
                        "## 自定义时长\n",
                        "### 常用预设\n",
                        "    focus_minutes = 25\n",
                        "    break_minutes = 5\n",
                        "重新开始计时后使用新的预设。"
                    ).into());
                }
                self.0.0.store = store;
            }
            Command::Store(Action::Choose { id, url }) => {
                let mut store = catalog(Some(&id));
                let item = Arc::get_mut(&mut store).unwrap().detail.as_mut().unwrap();
                let source = item.sources.iter().find(|s| s.url == url).unwrap();
                item.source.clone_from(&source.name);
                item.downloads = Some(842);
                item.status = Status::Install;
                item.ticket = format!("{url}/{id}");
                item.selected_url = Some(url);
                self.0.0.store = store;
            }
            Command::Store(action @ (Action::Refresh | Action::Filter(_))) => {
                let mut store = catalog(None);
                let data = Arc::get_mut(&mut store).unwrap();
                data.offline
                    .insert(data.sources[0].url.clone(), "连接超时".into());
                data.offline
                    .insert(data.sources[1].url.clone(), "无法连接插件源".into());
                if let Action::Filter(filter) = action {
                    data.filter = filter;
                    for item in &mut data.items {
                        item.sources.truncate(1);
                    }
                } else {
                    data.offline.remove(&data.sources[0].url);
                    data.check_errors
                        .push("检查「主站」的 notes 失败：请求失败：HTTP 502".into());
                    data.items[1].error = Some("下载失败，请检查网络连接".into());
                }
                self.0.0.store = store;
            }
            Command::Store(Action::SaveSource { .. }) => {
                let mut store = catalog(None);
                Arc::get_mut(&mut store).unwrap().error =
                    Some("连接测试失败，请检查索引地址".into());
                self.0.0.store = store;
            }
            Command::Store(Action::CloseDetail) => self.0.0.store = catalog(None),
            Command::Store(Action::Discover(_) | Action::Visible(_) | Action::Screenshot(_)) => {}
            other => self.0.command(other)?,
        }
        Ok(())
    }
}

#[test]
#[ignore = "在私有桌面导出商店、已安装和全局渠道的真实 GPUI 帧"]
fn gpui_store_pages() {
    let output = std::env::var_os("ISLAND_PREFS_SHOTS").map(PathBuf::from);
    if let Some(path) = &output {
        std::fs::create_dir_all(path).unwrap();
    }
    let prefs = Preferences::new(|| {
        let mut f = Fixture::installed();
        f.0.store = catalog(None);
        Box::new(StoreFixture(f))
    });
    prefs.open(Target::Home).unwrap();
    for (name, width, height, dark, view, detail) in [
        (
            "installed-wide",
            1440.,
            740.,
            false,
            Library::Installed,
            None,
        ),
        ("store-dark", 880., 620., true, Library::Discover, None),
        ("store-narrow", 760., 620., false, Library::Discover, None),
        ("store-compact", 680., 620., false, Library::Discover, None),
        ("store-wide", 1440., 840., false, Library::Discover, None),
        ("updates", 880., 620., false, Library::Updates, None),
        ("store-errors", 880., 620., false, Library::Discover, None),
        ("store-filtered", 880., 620., true, Library::Discover, None),
        (
            "detail",
            1140.,
            940.,
            false,
            Library::Discover,
            Some("timer"),
        ),
        (
            "detail-dark",
            880.,
            620.,
            true,
            Library::Discover,
            Some("timer"),
        ),
        (
            "conflict",
            880.,
            620.,
            false,
            Library::Discover,
            Some("tasks"),
        ),
        (
            "conflict-selected",
            880.,
            620.,
            false,
            Library::Discover,
            Some("tasks"),
        ),
        (
            "readme",
            760.,
            720.,
            false,
            Library::Discover,
            Some("focus"),
        ),
        (
            "detail-failed",
            680.,
            760.,
            true,
            Library::Discover,
            Some("timer"),
        ),
        (
            "uninstall",
            880.,
            720.,
            false,
            Library::Updates,
            Some("timer"),
        ),
        (
            "import",
            880.,
            840.,
            false,
            Library::Installed,
            Some("timer"),
        ),
        ("sources", 880., 620., false, Library::Installed, None),
        ("source-remove", 880., 620., false, Library::Installed, None),
        ("source-edit", 880., 660., true, Library::Installed, None),
        (
            "installed-update",
            880.,
            620.,
            false,
            Library::Installed,
            None,
        ),
        ("channels-wide", 1440., 840., true, Library::Installed, None),
    ] {
        let previous = probe(&prefs, move |p, w, cx| {
            w.resize(size(px(width), px(height)));
            p.colors = Colors::new(dark, Color::rgb(if dark { 0x60cdff } else { 0x0067c0 }));
            p.colors.apply(dark, cx);
            if name == "channels-wide" {
                p.navigate(Page::Channels, w, cx);
            } else {
                p.navigate(Page::Plugins, w, cx);
                p.switch_library(view, cx);
                match name {
                    "import" => p.import_package("timer-1.2.0.island".into(), cx),
                    "installed-update" => p.select_plugin(Some("battery".into()), Tab::First, cx),
                    "store-errors" | "sources" => p.send(Command::Store(Action::Refresh), cx),
                    "store-filtered" => {
                        let url = p.snapshot.store.sources[0].url.clone();
                        p.send(Command::Store(Action::Filter(Some(url))), cx);
                    }
                    _ => {
                        if let Some(id) = detail {
                            p.open_store(id.into(), cx);
                        }
                    }
                }
            }
            p.snapshot.store.clone()
        });
        // 表单和行内确认从真实入口进入；只注入测试按键，不操作系统桌面。
        let keys = |keys: &[&'static str]| {
            for key in keys {
                press(&prefs, key);
            }
        };
        if name.starts_with("source") {
            frame(&prefs);
            click(&prefs, 820., 40.);
            match name {
                "source-edit" => keys(&[
                    "tab", "tab", "tab", "enter", "tab", "end", "/", "tab", "enter",
                ]),
                "source-remove" => keys(&["tab", "tab", "tab", "tab", "enter"]),
                _ => {}
            }
        }
        if matches!(name, "detail-failed" | "uninstall" | "conflict-selected") {
            let deadline = Instant::now() + Duration::from_secs(5);
            // 连续两张图可能是同一插件。旧详情 ID 也会匹配，须等本轮新快照再发 Tab。
            loop {
                let store = probe(&prefs, |p, _, _| p.snapshot.store.clone());
                if !Arc::ptr_eq(&store, &previous)
                    && store.detail.as_ref().map(|i| i.id.as_str()) == detail
                {
                    break;
                }
                assert!(Instant::now() < deadline, "商店详情未送达");
                frame(&prefs);
            }
            frame(&prefs);
            keys(&["tab", "tab", "tab"]);
            if name != "detail-failed" {
                press(&prefs, "enter");
            } else {
                keys(&["tab", "tab", "end"]);
            }
        }
        thread::sleep(Duration::from_millis(850));
        let (image, frames) = probe(&prefs, move |p, w, _| {
            assert_eq!(
                p.snapshot.store.detail.as_ref().map(|i| i.id.as_str()),
                detail
            );
            assert_eq!(
                p.plugins.is_list(),
                detail.is_none() && !name.starts_with("source") && name != "installed-update"
            );
            if name == "conflict-selected" {
                let item = p.snapshot.store.detail.as_ref().unwrap();
                assert_eq!(item.source, "实验室");
                assert_eq!(item.selected_url.as_ref(), Some(&item.sources[1].url));
                assert_eq!(item.status, Status::Install);
            }
            if name == "installed-update" {
                assert_eq!(p.snapshot.detail.as_deref(), Some("battery"));
                assert_eq!(p.scroll.max_offset().y, px(0.), "更新条不应挤出第二个阈值");
            } else {
                assert!(p.snapshot.detail.is_none() && p.plugins.selected.is_none());
            }
            assert_eq!(p.snapshot.previews.is_empty(), name != "channels-wide");
            (w.render_to_image().unwrap(), p.renders)
        });
        thread::sleep(Duration::from_millis(150));
        assert_eq!(
            frames,
            probe(&prefs, |p, _, _| p.renders),
            "{name} 静止后仍在绘制"
        );
        eprintln!("{name}: {:?}, renders={frames}, idle=0", image.dimensions());
        if let Some(path) = &output {
            image.save(path.join(format!("{name}.png"))).unwrap();
        }
    }
    close(&prefs);
}
