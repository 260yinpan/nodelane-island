use super::*;
use crate::{Pixels, notification_icon::capsule, probe::write_png};
use island_core::{
    activity::{
        ActivityId, ActivityViews, ChannelId, ChannelPolicy, DetachedGroup, Placement, Presentation,
    },
    arbiter::PluginPolicy,
    prefs::{
        ActionId, ChannelMeta, PluginHealth, PluginIcon, PrefsInput, PrefsNode, PrefsPage,
        PreviewResponse, SettingSpec, SettingType, SettingValue, SettingsSchema, Subpage,
        window::{
            Activity, Plugin, Session,
            ui::{Draw, Edit, Font, Theme},
        },
    },
    view::{HighContrastPalette, TextStyle, View},
};
use std::{path::PathBuf, sync::mpsc, time::Duration};
use windows::{
    Win32::{
        Graphics::{Dwm::DwmFlush, Dxgi::*, Gdi::*},
        System::{ProcessStatus::*, StationsAndDesktops::*},
        UI::{
            Controls::{EM_GETPASSWORDCHAR, EM_SETSEL},
            Input::Ime::ImmDisableIME,
        },
    },
    core::{HSTRING, Interface, w},
};

fn fixture() -> Snapshot {
    let mut snapshot = Snapshot::default();
    snapshot.environment.idle_visible = true;
    snapshot.environment.fullscreen_hide = true;
    snapshot.environment.default_dir = r"C:\Island Test\plugins".into();
    snapshot.environment.luals_synced = true;
    let mut plugins = Vec::new();
    for (id, name, glyph, priority) in [
        ("timer", "专注计时", "Timer", 80),
        ("music", "正在播放", "Play", 70),
        ("battery", "电池状态", "Battery", 50),
        ("display", "外接显示器", "\u{e7f4}", 40),
    ] {
        let detached = id == "battery";
        plugins.push(Plugin {
            id: id.into(),
            name: name.into(),
            version: "1.2.0".into(),
            author: Some("Island".into()),
            description: None,
            source: format!(r"C:\Island Test\plugins\{id}.lua").into(),
            directory_plugin: false,
            icon: PluginIcon::parse(glyph),
            image: None,
            policy: PluginPolicy {
                channels: [
                    ("status".into(), ChannelPolicy::DEFAULT_ACTIVITY),
                    ("reminder".into(), ChannelPolicy::DEFAULT_ALERT),
                ]
                .into(),
                channel_meta: [
                    (
                        "status".into(),
                        ChannelMeta {
                            label: Some(name.into()),
                            description: Some("显示当前状态".into()),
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
                channel: "status".into(),
                presentation: Some(Presentation::Compact),
                detached,
            }],
            health: PluginHealth::Running,
            generation: Some(3),
            listens_to_settings: true,
            dynamic_preferences: false,
            preview: true,
            log: "[info] 已载入偏好设置\r\n[info] 已启动".into(),
        });
    }
    snapshot.plugins = plugins.into();
    snapshot.placements.push(DetachedGroup {
        members: vec![ActivityId::new("battery", "current")],
        placement: Placement::clamped(0.75, 0.35),
    });
    let response = PreviewResponse {
        views: ActivityViews {
            compact_leading: Some(View::text("专注", TextStyle::Title)),
            compact_trailing: Some(View::text("18:26", TextStyle::Metric)),
            ..Default::default()
        },
        accent: None,
    };
    snapshot.preview = Some((
        ChannelId::new("timer", "status"),
        Ok(Arc::new(response.clone())),
    ));
    snapshot.session = Some(Session {
        plugin: "timer".into(),
        id: 27,
        error: None,
        page: Some(Arc::new(PrefsPage {
            tabs: vec![Subpage {
                id: "timer".into(),
                title: "专注计划".into(),
                actions: vec![],
                children: vec![
                    PrefsNode::IslandPreview(Box::new(response)),
                    PrefsNode::Input {
                        label: Some("计划名称".into()),
                        field: PrefsInput::Text {
                            value: "深度工作".into(),
                            placeholder: None,
                            validation_error: None,
                        },
                        on_change: ActionId::Named("change".into()),
                    },
                    PrefsNode::SecretInput {
                        label: "同步密钥".into(),
                        has_value: false,
                        masked_hint: None,
                        placeholder: Some("输入密钥".into()),
                        on_change: ActionId::Named("save".into()),
                        on_clear: ActionId::Named("clear".into()),
                    },
                ],
            }],
            subview: None,
        })),
    });
    snapshot
}

#[test]
fn native_edit_keeps_ime_composition_and_masks_credentials() -> Result<(), Error> {
    let _com = init_desktop()?;
    let host = Chrome::create(None, None)?;
    let hwnd = host.window.0;
    let mut editors = edit::Editors::default();
    let mut field = Edit {
        id: 1,
        kind: EditKind::Text,
        rect: Rect::new(32., 60., 200., 20.),
        clip: Rect::new(0., 0., 880., 620.),
        focused: false,
        value: "中文".into(),
        placeholder: String::new(),
        enabled: true,
    };
    let sync = |edit: &Edit, editors: &mut edit::Editors| -> Result<HWND, Error> {
        editors.sync(hwnd, &[Draw::Edit(edit.clone())], 1.25)?;
        // SAFETY: 只查询当前线程隐藏的测试窗口下的 EDIT。
        Ok(unsafe { FindWindowExW(Some(hwnd), None, w!("EDIT"), None)? })
    };
    let child = sync(&field, &mut editors)?;
    // SAFETY: 所有消息同步发给本线程的 EDIT，不触碰前台、输入设备或剪贴板。
    unsafe {
        SendMessageW(child, EM_SETSEL, Some(WPARAM(2)), Some(LPARAM(2)));
        SendMessageW(child, WM_CHAR, Some(WPARAM('字' as usize)), None);
        assert!(
            matches!(editors.notify(child, EN_CHANGE), Some(Input::Change(1, s)) if s == "中文字")
        );
        SendMessageW(child, WM_IME_STARTCOMPOSITION, None, None);
        assert!(edit::composing(child));
        field.value = "外部更新".into();
        field.clip.y = 70.;
        assert_eq!(sync(&field, &mut editors)?, child);
        assert_eq!(GetWindowTextLengthW(child), 3);
        SendMessageW(child, WM_IME_ENDCOMPOSITION, None, None);
        assert!(!edit::composing(child));
        sync(&field, &mut editors)?;
        assert_eq!(GetWindowTextLengthW(child), 4);
        field.kind = EditKind::Secret;
        field.value.clear();
        let password = sync(&field, &mut editors)?;
        assert_ne!(SendMessageW(password, EM_GETPASSWORDCHAR, None, None).0, 0);
        field.kind = EditKind::Log;
        field.value = "一\r\n二".into();
        let log = sync(&field, &mut editors)?;
        let flags = ES_MULTILINE | ES_READONLY;
        assert_eq!(GetWindowLongPtrW(log, GWL_STYLE) as i32 & flags, flags);
        editors.sync(hwnd, &[], 1.)?;
        assert!(!IsWindow(Some(log)).as_bool());
    }
    Ok(())
}

#[test]
fn caption_buttons_resize_border_and_scroll_thumb_have_distinct_hits() -> Result<(), Error> {
    let _desktop = private_desktop()?;
    let _com = init_desktop()?;
    let host = Chrome::create(None, None)?;
    host.activate();
    let hwnd = host.window.0;
    let scale = chrome::scale(hwnd);
    let px = |dip: f32| (scale * dip).round() as i32;
    // SAFETY: 在隔离桌面给当前进程的真实窗口发送屏幕坐标，不移动真实指针。
    unsafe {
        DwmFlush()?;
        let mut r = RECT::default();
        GetClientRect(hwnd, &mut r)?;
        let hit = |x: i32, y: i32| {
            let mut p = POINT { x, y };
            assert!(ClientToScreen(hwnd, &mut p).as_bool());
            let pos = LPARAM(((p.y << 16) | (p.x & 0xffff)) as isize);
            SendMessageW(hwnd, WM_NCHITTEST, None, Some(pos)).0 as u32
        };
        assert_eq!(hit(px(100.), px(20.)), HTCAPTION);
        assert_eq!(hit(r.right - 1, px(100.)), HTRIGHT);
        assert_eq!(hit(r.right - px(16.), px(100.)), HTCLIENT);
        let buttons = [115., 69., 23.].map(|x| hit(r.right - px(x), px(16.)));
        eprintln!("caption scale={scale} client={r:?} min/max/close={buttons:?}");
        assert_eq!(buttons, [HTMINBUTTON, HTMAXBUTTON, HTCLOSE]);
        let normal = host.normal_rect();
        let _ = ShowWindow(hwnd, SW_MAXIMIZE);
        assert!(IsZoomed(hwnd).as_bool());
        assert_eq!(host.normal_rect(), normal);
    }
    Ok(())
}

#[test]
fn wheel_pages_use_the_hit_viewport_and_preserve_fractional_turns() {
    let mut snapshot = fixture();
    let mut plugins = snapshot.plugins.to_vec();
    plugins[0].policy.channels = (0..12)
        .map(|i| (format!("c{i:02}").into(), ChannelPolicy::DEFAULT_ACTIVITY))
        .collect();
    for i in 4..20 {
        plugins.push(Plugin {
            id: format!("p{i}").into(),
            name: format!("插件 {i}"),
            ..plugins[1].clone()
        });
    }
    snapshot.plugins = plugins.into();
    let mut ui = Ui::default();
    ui.input(
        &snapshot,
        Input::Open(Target::Channel(ChannelId::new("timer", "c00"))),
    );
    let locate = |ui: &mut Ui, label: &str| {
        let draws = ui.frame(&snapshot, Size::new(880., 480.), Theme::default(), 0.);
        let mut clip = Rect::default();
        for draw in draws {
            match draw {
                Draw::PushClip(r) => clip = *r,
                Draw::Text { text, rect, .. } if text == label => return (*rect, clip.height),
                _ => {}
            }
        }
        panic!("{label} 应在视口内");
    };
    // 注入滚轮消息的有符号高字和系统返回值，不改用户的滚动设置。
    for label in ["插件 4", "c01"] {
        let (before, height) = locate(&mut ui, label);
        let (x, y) = before.center();
        let wheel =
            |delta: i16, lines| wheel_input(x, y, WPARAM((delta as u16 as usize) << 16), lines);
        ui.input(&snapshot, wheel(-120, u32::MAX));
        ui.input(&snapshot, wheel(60, u32::MAX));
        assert_eq!(locate(&mut ui, label).0.y, before.y - height / 2.);
        ui.input(&snapshot, wheel(120, u32::MAX));
        assert_eq!(locate(&mut ui, label).0, before);
        ui.input(&snapshot, wheel(-60, 3));
        ui.input(&snapshot, wheel(120, 0));
        assert_eq!(
            locate(&mut ui, label).0.y,
            before.y - 1.5 * Font::Body.height()
        );
    }
}

#[test]
fn scrolling_and_close_commit_native_edits_once_even_after_focus_moves() -> Result<(), Error> {
    let _desktop = private_desktop()?;
    let _com = init_desktop()?;
    let host = Chrome::create(None, None)?;
    host.activate();
    let hwnd = host.window.0;
    let scale = chrome::scale(hwnd);
    // SAFETY: 固定双栏宽度；测试机的桌面工作区不一定能容纳 880 DIP。
    unsafe {
        SetWindowPos(
            hwnd,
            None,
            0,
            0,
            (880. * scale) as i32,
            (620. * scale) as i32,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        )?;
    }
    let mut page = Page::new(hwnd)?;
    page.snapshot = fixture();
    page.snapshot.session = None;
    page.snapshot.environment.reduced_motion = ReducedMotionPolicy::Reduced;
    let plugin = &mut Arc::make_mut(&mut page.snapshot.plugins)[0];
    plugin.policy.channels.clear();
    plugin.schema = SettingsSchema::new(
        (0..16)
            .map(|i| {
                let kind = if i == 0 {
                    SettingType::Text {
                        placeholder: None,
                        max_length: None,
                        pattern: None,
                    }
                } else {
                    SettingType::Toggle
                };
                (
                    format!("item{i}"),
                    SettingSpec {
                        label: format!("设置 {i}"),
                        group: None,
                        description: None,
                        default: if i == 0 {
                            SettingValue::String(String::new())
                        } else {
                            SettingValue::Bool(false)
                        },
                        kind,
                    },
                )
            })
            .collect(),
    )
    .unwrap();
    plugin.settings = plugin.schema.defaults();
    page.draw(&host, true)?;
    page.input(Input::Down(24., 164.));
    page.input(Input::Up(24., 164.));
    page.draw(&host, true)?;
    page.ui.take_commands();
    let type_text = |page: &mut Page, value: &str| -> Result<HWND, Error> {
        // SAFETY: 仅操纵自己隔离桌面的第一个设置，消息通过正式父窗过程转发。
        unsafe {
            let field = FindWindowExW(Some(hwnd), None, w!("EDIT"), None)?;
            let _ = SetFocus(Some(field));
            assert_eq!(GetFocus(), field);
            SetWindowTextW(field, &HSTRING::from(value))?;
            PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0))?;
            assert!(page.messages(hwnd));
            Ok(field)
        }
    };
    let child = type_text(&mut page, "滚动")?;
    let scroll = |lines| Input::Wheel {
        x: 600.,
        y: 350.,
        lines,
    };
    page.input(scroll(-100.));
    page.draw(&host, true)?;
    // SAFETY: 确认原生输入槽已经被回收，没有再等一次真实鼠标失焦。
    assert!(!unsafe { IsWindow(Some(child)).as_bool() });
    assert!(matches!(page.ui.take_commands().as_slice(),
        [Command::Setting { key, value: Some(SettingValue::String(text)), .. }]
            if key == "item0" && text == "滚动"));
    page.input(scroll(100.));
    page.draw(&host, true)?;
    type_text(&mut page, "关窗")?;
    // 模拟原生焦点已丢失、窗口还保留最后一笔逻辑输入的关闭顺序。
    page.editors.sync(hwnd, &[], page.scale)?;
    let (tx, rx) = mpsc::channel();
    let service = Service::start(
        Arc::new(move || Box::new(Connection(tx.clone()))),
        Arc::new(Signals {
            ui: Event::auto_reset(None)?,
            service: Event::auto_reset(None)?,
        }),
    )?;
    page.dispatch(hwnd, &service, true);
    drop(service);
    assert_eq!(
        rx.into_iter().collect::<Vec<_>>(),
        ["committed", "released"]
    );
    Ok(())
}

// 交换链和 WM_PRINTCLIENT 都看不到已销毁子窗的残留，直接读父窗的 GDI 重定向表面。
fn check_edit_surface(hwnd: HWND, name: &str) -> Result<Option<HWND>, Error> {
    let mut r = RECT::default();
    let mut clip = RECT::default();
    // SAFETY: 只访问隔离桌面上本线程的窗口。归还两个 DC 并刷新 GDI 后再读 DIB。
    let (child, _bitmap, ptr) = unsafe {
        let child = FindWindowExW(Some(hwnd), None, w!("EDIT"), None).ok();
        if let Some(edit) = child {
            assert!(FindWindowExW(Some(hwnd), Some(edit), w!("EDIT"), None).is_err());
            // 无边框 EDIT 的窗口区域包含日志滚动条，但不包含被视口裁掉的部分。
            let mut origin = [POINT::default()];
            MapWindowPoints(Some(edit), Some(hwnd), &mut origin);
            assert_eq!(GetWindowRgnBox(edit, &mut clip), SIMPLEREGION);
            let _ = OffsetRect(&mut clip, origin[0].x, origin[0].y);
        }
        GetClientRect(hwnd, &mut r)?;
        let (bitmap, ptr) = capsule::dib(r.right, r.bottom)?;
        let src = GetDC(Some(hwnd));
        assert!(!src.is_invalid());
        let dst = CreateCompatibleDC(Some(src));
        assert!(!dst.is_invalid());
        let old = SelectObject(dst, (*bitmap).into());
        let copied = BitBlt(dst, 0, 0, r.right, r.bottom, Some(src), 0, 0, SRCCOPY);
        SelectObject(dst, old);
        let _ = DeleteDC(dst);
        ReleaseDC(Some(hwnd), src);
        copied?;
        GdiFlush().ok()?;
        (child, bitmap, ptr)
    };
    let width = r.right as usize;
    // SAFETY: _bitmap 在整个读回期间持有这块顶向下、每像素一个 u32 的 DIB。
    let pixels = unsafe { std::slice::from_raw_parts(ptr, width * r.bottom as usize) };
    let mut painted = 0;
    let mut stale = 0;
    for (i, &pixel) in pixels.iter().enumerate() {
        if pixel != 0 {
            let (x, y) = ((i % width) as i32, (i / width) as i32);
            if (clip.left..clip.right).contains(&x) && (clip.top..clip.bottom).contains(&y) {
                painted += 1;
            } else {
                stale += 1;
            }
        }
    }
    eprintln!("gdi={name} edit={child:?} clip={clip:?} painted={painted} stale={stale}");
    assert_eq!(stale, 0, "{name}: EDIT 区域外的 BGRA 应全为零");
    assert_eq!(painted > 0, child.is_some(), "{name}: 当前 EDIT 必须可见");
    if let Some(path) = std::env::var_os("ISLAND_PREFS_SHOTS").map(PathBuf::from) {
        std::fs::create_dir_all(&path)?;
        // GDI 的白底和文字也可能是零 alpha，导出时按原始 RGB 查看。
        let image = Pixels {
            left: 0,
            top: 0,
            width: r.right as u32,
            height: r.bottom as u32,
            bgra: pixels
                .iter()
                .flat_map(|p| (p | 0xff000000).to_le_bytes())
                .collect(),
        };
        write_png(&path.join(format!("gdi-{name}.png")), image)?;
    }
    Ok(child)
}

#[test]
fn retired_edit_pixels_leave_the_parent_surface() -> Result<(), Error> {
    let _desktop = private_desktop()?;
    let _com = init_desktop()?;
    let mut host = Chrome::create(None, None)?;
    host.theme = Theme::default();
    edit::colors(host.theme);
    host.activate();
    let hwnd = host.window.0;
    let mut page = Page::new(hwnd)?;
    page.snapshot = fixture();
    Arc::make_mut(&mut page.snapshot.plugins)[0].log = "[info] 日志\r\n".repeat(32);
    page.snapshot.environment.reduced_motion = ReducedMotionPolicy::Reduced;
    let scale = page.scale;
    eprintln!("scale={scale} mica={}", host.mica);
    let resize = |width: f32, height: f32| {
        // SAFETY: 仅调整本线程创建的测试窗口。
        unsafe {
            SetWindowPos(
                hwnd,
                None,
                0,
                0,
                (width * scale) as i32,
                (height * scale) as i32,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
        }
    };
    let show = |page: &mut Page, name, kind| -> Result<_, Error> {
        page.draw(&host, true)?;
        // 排空实际失效区域，不主动使整窗失效，以免掩盖局部漏擦。
        page.messages(hwnd);
        let edit = check_edit_surface(hwnd, name)?;
        assert_eq!(edit.map(|child| page.editors.kind(child).unwrap()), kind);
        Ok(edit)
    };
    resize(986., 620.)?;
    show(&mut page, "home", None)?;
    // SAFETY: 用正式消息泵从首个导航项进入插件页，不发送系统级按键。
    unsafe {
        for key in [VK_TAB, VK_DOWN, VK_DOWN, VK_RETURN] {
            PostMessageW(Some(hwnd), WM_KEYDOWN, WPARAM(key.0 as usize), LPARAM(0))?;
        }
    }
    assert!(page.messages(hwnd));
    show(&mut page, "field", Some(EditKind::Text))?;
    page.input(Input::Open(Target::Diagnostic("timer".into())));
    let log = Some(EditKind::Log);
    let edit = show(&mut page, "log", log)?;
    page.input(Input::Wheel {
        x: 600.,
        y: 350.,
        lines: -100.,
    });
    assert_eq!(show(&mut page, "scrolled", log)?, edit);
    resize(680., 560.)?;
    assert_eq!(show(&mut page, "compact", log)?, edit);
    // SAFETY: 在隔离桌面最大化同一测试窗口。
    unsafe {
        let _ = ShowWindow(hwnd, SW_MAXIMIZE);
    }
    assert_eq!(show(&mut page, "maximized", log)?, edit);
    for (name, y) in [("channels", 120.), ("environment", 208.), ("overview", 76.)] {
        page.input(Input::Down(24., y));
        page.input(Input::Up(24., y));
        show(&mut page, name, None)?;
    }
    Ok(())
}

// DComp 读回不包含 EDIT。请原生子窗将自己的客户区画入同尺寸 DIB，再取裁剪内的像素。
fn capture_edits(hwnd: HWND, pixels: &mut Pixels) -> Result<(), Error> {
    let width = pixels.width as i32;
    let height = pixels.height as i32;
    let (bitmap, ptr) = capsule::dib(width, height)?;
    // SAFETY: 顶向下的 DIB 与整窗像素大小一致，GDI 绘制期间没有 Rust 切片别名。
    unsafe {
        std::ptr::copy_nonoverlapping(pixels.bgra.as_ptr(), ptr.cast(), pixels.bgra.len());
        let dc = CreateCompatibleDC(None);
        assert!(!dc.is_invalid());
        let old = SelectObject(dc, (*bitmap).into());
        let mut last = None;
        let mut text = false;
        while let Ok(child) = FindWindowExW(Some(hwnd), last, w!("EDIT"), None) {
            last = Some(child);
            let mut pos = [POINT::default()];
            MapWindowPoints(Some(child), Some(hwnd), &mut pos);
            let region = CreateRectRgn(0, 0, 0, 0);
            GetWindowRgn(child, region);
            OffsetRgn(region, pos[0].x, pos[0].y);
            SelectClipRgn(dc, Some(region));
            let _ = DeleteObject(region.into());
            let _ = SetViewportOrgEx(dc, pos[0].x, pos[0].y, None);
            SendMessageW(
                child,
                WM_PRINTCLIENT,
                Some(WPARAM(dc.0 as _)),
                Some(LPARAM((PRF_CLIENT | PRF_ERASEBKGND) as _)),
            );
            if GetWindowTextLengthW(child) > 0 {
                let mut clip = RECT::default();
                GetClipBox(dc, &mut clip);
                // 隐藏的祖先会导致单行 EDIT 读取得到正确字符串，但画面只有纯色底。
                let bg = GetPixel(dc, clip.right - 1, clip.top);
                assert!(
                    (clip.top..clip.bottom)
                        .any(|y| { (clip.left..clip.right).any(|x| GetPixel(dc, x, y) != bg) })
                );
                text = true;
            }
            let _ = SetViewportOrgEx(dc, 0, 0, None);
        }
        SelectObject(dc, old);
        let _ = DeleteDC(dc);
        assert!(text, "插件页应显示原生 EDIT 中的文字");
        GdiFlush().ok()?;
        std::ptr::copy_nonoverlapping(ptr.cast(), pixels.bgra.as_mut_ptr(), pixels.bgra.len());
    }
    for px in pixels.bgra.chunks_exact_mut(4) {
        px[3] = 255;
    }
    Ok(())
}

#[test]
fn pages_follow_theme_dpi_and_stop_presenting_after_settling() -> Result<(), Error> {
    // 单行 EDIT 仅在祖先 HWND 可见时响应 WM_PRINTCLIENT；只在隔离桌面显示。
    let _desktop = private_desktop()?;
    let _com = init_desktop()?;
    let host = Chrome::create(None, None)?;
    host.activate();
    let hwnd = host.window.0;
    let mut renderer = Renderer::preferences(hwnd, 1., true)?;
    let mut editors = edit::Editors::default();
    let mut ui = Ui::default();
    let snapshot = fixture();
    let light = Theme {
        system_reduced: true,
        ..Default::default()
    };
    let dark = Theme {
        dark: true,
        ..light
    };
    let contrast = Theme {
        contrast: Some(HighContrastPalette {
            window: Color::ISLAND_BG,
            window_text: Color::TEXT_PRIMARY,
            gray_text: Color::rgb(0xa6a6a6),
            highlight: Color::rgb(0xffff00),
            highlight_text: Color::ISLAND_BG,
            button_text: Color::TEXT_PRIMARY,
        }),
        ..dark
    };
    let contrast_light = Theme {
        contrast: Some(HighContrastPalette {
            window: Color::TEXT_PRIMARY,
            window_text: Color::ISLAND_BG,
            gray_text: Color::rgb(0x595959),
            highlight: Color::rgb(0x37006e),
            highlight_text: Color::TEXT_PRIMARY,
            button_text: Color::ISLAND_BG,
        }),
        ..light
    };
    let output = std::env::var_os("ISLAND_PREFS_SHOTS").map(PathBuf::from);
    if let Some(path) = &output {
        std::fs::create_dir_all(path)?;
    }
    for (name, page, size, scale, theme) in [
        ("overview-light-100", 0, (880, 620), 1., light),
        ("overview-dark-150", 0, (880, 620), 1.5, dark),
        (
            "overview-contrast-light-200",
            0,
            (880, 620),
            2.,
            contrast_light,
        ),
        ("channels-light-125", 1, (880, 620), 1.25, light),
        ("plugins-dark-100", 2, (880, 620), 1., dark),
        ("plugins-light-150", 2, (1120, 724), 1.5, light),
        ("diagnostics-contrast-125", 4, (960, 760), 1.25, contrast),
        ("environment-dark-250", 3, (680, 480), 2.5, dark),
        ("environment-light-100", 3, (880, 620), 1., light),
        ("channels-contrast-100", 1, (880, 620), 1., contrast),
    ] {
        if page == 4 {
            ui.input(&snapshot, Input::Open(Target::Diagnostic("timer".into())));
        } else {
            let y = 76. + page as f32 * 44.;
            ui.input(&snapshot, Input::Down(24., y));
            ui.input(&snapshot, Input::Up(24., y));
            ui.input(&snapshot, Input::Leave);
        }
        let dip = Size::new(size.0 as f32, size.1 as f32);
        let px = ((dip.width * scale) as u32, (dip.height * scale) as u32);
        // SAFETY: 真实子窗的可见范围与 GPU 读回的客户区对齐。
        unsafe {
            SetWindowPos(
                hwnd,
                None,
                0,
                0,
                px.0 as i32,
                px.1 as i32,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )?;
        }
        renderer.set_scale(scale);
        edit::colors(theme);
        let start = Instant::now();
        loop {
            let draws = ui.frame(&snapshot, dip, theme, 1. / 60.);
            editors.sync(hwnd, draws, scale)?;
            let mut moving = false;
            renderer.draw_preferences(px, None, |p, previews| {
                moving = p.preferences(
                    draws,
                    previews,
                    scale,
                    theme.background(),
                    true,
                    theme.contrast,
                )?;
                Ok(())
            })?;
            if !moving && !ui.animating() {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "{name}: animation did not settle"
            );
        }
        let mut pixels = renderer.capture(px)?;
        assert_eq!((pixels.width, pixels.height), px);
        let background = theme.background();
        assert_eq!(
            pixels.bgra[..4],
            [background.b, background.g, background.r, 255]
        );
        let accent = theme.contrast.map_or(theme.accent, |p| p.highlight);
        let x = if dip.width < 760. { 6. } else { 14. };
        let y = 76. + if page == 4 { 2. } else { page as f32 } * 44.;
        let offset = ((x * scale) as usize + (y * scale) as usize * px.0 as usize) * 4;
        assert_eq!(
            pixels.bgra[offset..offset + 4],
            [accent.b, accent.g, accent.r, 255],
            "{name}"
        );
        if page == 2 || page == 4 {
            capture_edits(hwnd, &mut pixels)?;
        }
        if let Some(path) = &output {
            write_png(&path.join(format!("{name}.png")), pixels)?;
        }
        eprintln!(
            "shot={name} pixels={px:?} presents={} settled=true",
            renderer.presents
        );
    }
    Ok(())
}

pub(super) struct Desktop {
    original: HDESK,
    _owned: Owned<HDESK>,
}

impl Drop for Desktop {
    fn drop(&mut self) {
        // SAFETY: 该测试线程的窗口与 COM 均已销毁，先脱离桌面再关闭句柄。
        unsafe {
            let _ = SetThreadDesktop(self.original);
        }
    }
}

pub(super) fn private_desktop() -> Result<Desktop, Error> {
    // SAFETY: 只在新开的测试线程上使用；不切换用户输入桌面。私有桌面没有文本服务，
    // 因此仅这里停用 IME，原生 EDIT 和组字测试另用未激活的隐藏窗口。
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

#[derive(Debug)]
pub(super) struct Sample {
    hwnd: usize,
    presents: u64,
    moving: bool,
    minimized: bool,
    shown: Instant,
    begin: Instant,
    at: Instant,
}

impl Sample {
    pub fn new(hwnd: HWND, page: &Page, moving: bool, shown: Instant) -> Self {
        Self {
            hwnd: hwnd.0 as _,
            presents: page.renderer.as_ref().unwrap().presents,
            moving,
            // SAFETY: 在窗口所属线程完成本帧之后查询。
            minimized: unsafe { IsIconic(hwnd).as_bool() },
            shown,
            begin: page.previous,
            at: Instant::now(),
        }
    }
}

#[derive(Debug)]
struct Usage {
    handles: u32,
    gdi: u32,
    user: u32,
    private: usize,
    video: u64,
}

fn usage(adapter: &IDXGIAdapter3) -> Result<Usage, Error> {
    // SAFETY: 查询当前进程和 DXGI 节点 0；所有输出缓冲区的长度与类型一致。
    unsafe {
        DwmFlush()?;
        GdiFlush().ok()?;
        let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        adapter.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info)?;
        let p = GetCurrentProcess();
        let mut handles = 0;
        GetProcessHandleCount(p, &mut handles)?;
        let mut mem = PROCESS_MEMORY_COUNTERS_EX::default();
        GetProcessMemoryInfo(p, (&raw mut mem).cast(), size_of_val(&mem) as u32)?;
        Ok(Usage {
            handles,
            gdi: GetGuiResources(p, GR_GDIOBJECTS),
            user: GetGuiResources(p, GR_USEROBJECTS),
            private: mem.PrivateUsage,
            video: info.CurrentUsage,
        })
    }
}

struct Connection(mpsc::Sender<&'static str>);

impl Backend for Connection {
    fn snapshot(&mut self) -> Snapshot {
        fixture()
    }

    fn command(&mut self, command: Command) -> Result<(), String> {
        match command {
            Command::Select(Some(plugin)) if &*plugin == "timer" => {
                self.0.send("selected").unwrap()
            }
            Command::Setting {
                key,
                value: Some(SettingValue::String(text)),
                ..
            } if key == "item0" && text == "关窗" => self.0.send("committed").unwrap(),
            _ => {}
        }
        Ok(())
    }

    fn handles(&self) -> Vec<BorrowedHandle<'_>> {
        vec![]
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let _ = self.0.send("released");
    }
}

#[test]
#[ignore = "单独运行，测量进程级句柄、显存和空闲 Present"]
fn repeated_open_focus_and_close_release_resources() -> Result<(), Error> {
    // SAFETY: 仅读取系统首选适配器的进程级显存统计。
    let adapter: IDXGIAdapter3 = unsafe {
        CreateDXGIFactory1::<IDXGIFactory1>()?
            .EnumAdapters1(0)?
            .cast()?
    };
    let (events, changes) = mpsc::channel();
    let (frames, rendered) = mpsc::channel();
    let prefs = Preferences::new(move || Box::new(Connection(events.clone())));
    prefs.state.lock().unwrap().observer = Some(frames);
    let timeout = Duration::from_secs(5);
    let next = || {
        rendered
            .recv_timeout(timeout)
            .expect("window did not render")
    };
    let mut warm = None;
    eprintln!("cold={:?}", usage(&adapter)?);
    for cycle in 0..12 {
        let start = Instant::now();
        prefs.open(Target::Home)?;
        let first = next();
        let hwnd = HWND(first.hwnd as _);
        let hz = crate::native::Display::primary()?.hz;
        let request = Instant::now();
        prefs.open(Target::Channel(ChannelId::new("timer", "status")))?;
        prefs.open(Target::Home)?;
        assert_eq!(changes.recv_timeout(timeout).unwrap(), "selected");
        let mut last = next();
        while last.begin < request {
            last = next();
        }
        let mut missed = 0;
        let mut worst = (Duration::ZERO, Duration::ZERO, 0);
        while last.moving {
            let begin = last.begin;
            let draw = last.at - begin;
            let frame = last.presents;
            last = next();
            // 与 Island 帧统计覆盖层同口径，只计动画续帧，首开和空闲唤醒不算丢帧。
            let dt = last.begin - begin;
            worst = worst.max((dt, draw, frame));
            missed += (dt.as_secs_f32() * hz as f32).round().max(1.) as u64 - 1;
        }
        assert_eq!(last.hwnd, first.hwnd);
        if cycle == 1 {
            // 失效重绘可能晚于最后一次弹簧提交；以消息泵最后一次提交为静止基线。
            while let Ok(sample) = rendered.recv_timeout(Duration::from_millis(100)) {
                last = sample;
                assert!(start.elapsed() < timeout);
            }
            let before = usage(&adapter)?;
            assert!(matches!(
                rendered.recv_timeout(Duration::from_secs(1)),
                Err(mpsc::RecvTimeoutError::Timeout)
            ));
            prefs.refresh();
            let refreshed = next();
            assert_eq!(refreshed.presents, last.presents + 1);
            eprintln!("open={before:?} idle_ms=1000 idle_presents=0 explicit_refresh=1");
            // SAFETY: 只对隔离桌面的真实偏好 HWND 投递最小化，再经正式入口还原。
            unsafe {
                PostMessageW(
                    Some(hwnd),
                    WM_SYSCOMMAND,
                    WPARAM(SC_MINIMIZE as usize),
                    LPARAM(0),
                )?
            };
            while !next().minimized {}
            prefs.open(Target::Home)?;
            while next().minimized {}
        }
        let worker = prefs.state.lock().unwrap().worker.take().unwrap();
        // SAFETY: 目标是本次开窗返回的 HWND；等待其所有资源析构完毕再统计。
        unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0))? };
        assert_eq!(changes.recv_timeout(timeout).unwrap(), "released");
        worker.join().unwrap();
        assert!(prefs.state.lock().unwrap().signals.is_none());
        assert!(prefs.state.lock().unwrap().hwnd.is_none());
        while rendered.try_recv().is_ok() {}
        let after = usage(&adapter)?;
        eprintln!(
            "cycle={cycle} shown={:?} first={:?} presents={} hz={hz} missed_periods={missed} worst_interval={:?} draw_to_present={:?} frame={} closed={after:?}",
            first.shown - start,
            first.at - start,
            last.presents,
            worst.0,
            worst.1,
            worst.2
        );
        if cycle == 2 {
            warm = Some(after);
        } else if cycle == 11 {
            let base = warm.as_ref().unwrap();
            assert!(after.user <= base.user && after.gdi <= base.gdi);
            assert!(after.handles <= base.handles + 2);
            assert!(after.video <= base.video);
            assert!(after.private <= base.private + 4 * 1024 * 1024);
        }
    }
    prefs.shutdown()?;
    assert!(prefs.open(Target::Home).is_err());
    Ok(())
}
