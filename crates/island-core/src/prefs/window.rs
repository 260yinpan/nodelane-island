//! 偏好窗口和宿主之间的值边界。页面不持有文件、VM、凭据库或窗口句柄。
pub mod ui;

use super::{
    PluginHealth, PluginIcon, PrefsActionEvent, PrefsPage, PreviewResponse, PreviewUnavailable,
    SettingValue, SettingValues, SettingsSchema,
};
use crate::{
    Hotkey, HotkeyConfig, MonitorPolicy, ReducedMotionPolicy,
    activity::{ActivityId, ChannelId, DetachedGroup, InterruptionLevel, Presentation, Residency},
    arbiter::PluginPolicy,
    view::DecodedImage,
};
use std::{collections::BTreeSet, path::PathBuf, sync::Arc};

#[derive(Clone, Default, PartialEq, Eq)]
pub enum Target {
    /// 已有窗口只前置，首次打开落在总览。
    #[default]
    Home,
    Channel(ChannelId),
    Diagnostic(Arc<str>),
}

#[derive(Clone)]
pub enum Preview {
    Capsule,
    Island {
        response: Arc<PreviewResponse>,
        presentation: Presentation,
    },
}

#[derive(Clone, Debug)]
pub struct Activity {
    pub id: Arc<str>,
    /// Arbiter 回退后的实际 Channel。
    pub channel: Arc<str>,
    pub presentation: Option<Presentation>,
    /// 关闭渠道保留 Placement，但不再是活跃的 Detached Blob 成员。
    pub detached: bool,
}

#[derive(Clone)]
pub struct Plugin {
    pub id: Arc<str>,
    pub name: String,
    pub version: String,
    pub author: Option<String>,
    pub description: Option<String>,
    pub source: PathBuf,
    pub directory_plugin: bool,
    pub icon: Option<PluginIcon>,
    pub image: Option<Arc<DecodedImage>>,
    pub policy: PluginPolicy,
    pub schema: SettingsSchema,
    pub settings: SettingValues,
    /// 只投递已保存凭据的 Settings 键名，绝不回传密文或明文。
    pub secrets: BTreeSet<String>,
    pub reported_priority: Option<u8>,
    pub activities: Vec<Activity>,
    pub health: PluginHealth,
    pub generation: Option<u64>,
    pub listens_to_settings: bool,
    /// 选中插件到收到首个会话快照之间，也能区分已注册动态页和纯静态插件。
    pub dynamic_preferences: bool,
    pub preview: bool,
    pub log: String,
}

#[derive(Clone, Default)]
pub struct Snapshot {
    /// 仅诊断更新时重建，页面和预览回包共享同一份插件列表。
    pub plugins: Arc<[Plugin]>,
    pub rejected: Vec<PluginHealth>,
    pub placements: Vec<DetachedGroup>,
    pub hidden: bool,
    pub config_error: Option<String>,
    /// 每次失败分配独立 Arc，后续快照只克隆引用；相同文案的重试失败也是新事件。
    pub error: Option<Arc<str>>,
    pub environment: Environment,
    pub session: Option<Session>,
    /// 试发失败不能覆盖 Activity 预览及其热刷新目标。
    pub preview: Option<(ChannelId, Result<Arc<PreviewResponse>, PreviewUnavailable>)>,
    pub trial_error: Option<(ChannelId, PreviewUnavailable)>,
    pub undo: Option<(u64, String)>,
}

#[derive(Clone)]
pub struct Session {
    pub plugin: Arc<str>,
    pub id: u64,
    pub page: Option<Arc<PrefsPage>>,
    /// 与 Snapshot::error 一样按事件保留身份，不能按脱敏后的通用提示去重。
    pub error: Option<Arc<str>>,
}

#[derive(Clone, Default)]
pub struct Environment {
    pub monitor_policy: MonitorPolicy,
    pub idle_visible: bool,
    pub reduced_motion: ReducedMotionPolicy,
    pub fullscreen_hide: bool,
    pub autostart: bool,
    pub hotkey: HotkeyConfig,
    /// Windows 实际注册的聚焦快捷键；改绑冲突时可能仍是旧键。
    pub active_hotkey: Option<Hotkey>,
    pub hotkey_error: Option<String>,
    pub default_dir: PathBuf,
    pub plugin_dirs: Vec<PathBuf>,
    pub luals_synced: bool,
    pub version: String,
    pub luajit: String,
}

#[derive(Clone, Copy)]
pub enum ChannelEdit {
    Resident(Residency),
    Level(InterruptionLevel),
    Enabled(bool),
    BreakFullscreen(bool),
    Reset,
}

#[derive(Clone)]
pub enum DirectoryEdit {
    Add(PathBuf),
    MoveUp(PathBuf),
    MoveDown(PathBuf),
    Remove(PathBuf),
}

#[derive(Clone)]
pub enum Open {
    Config,
    Logs,
    State,
    Source(PathBuf),
    Directory(PathBuf),
}

// 动作可能含一次性凭据；命令及承载它的输入事件都不能派生 Debug。
#[derive(Clone)]
pub enum Command {
    Resume,
    Rescan,
    ReloadAll,
    Reload(Arc<str>),
    Retry(Arc<str>),
    Enable(Arc<str>, bool),
    Priorities(Vec<(Arc<str>, Option<u8>)>),
    Return(Vec<ActivityId>),
    Prune(Vec<ActivityId>),
    Channel(ChannelId, ChannelEdit),
    Preview(ChannelId),
    TestAlert(ChannelId),
    Select(Option<Arc<str>>),
    // UI 仍在显示旧页时，迟到的动作不能改写新会话。
    Action {
        session: u64,
        event: PrefsActionEvent,
    },
    Setting {
        plugin: Arc<str>,
        key: String,
        value: Option<SettingValue>,
    },
    Secret {
        plugin: Arc<str>,
        key: String,
        /// 绑定时解析的槽名；后台必须与最新引用核对，禁止把旧操作转投另一槽。
        expected_slot: String,
        value: Option<String>,
    },
    Undo(u64),
    Monitor(MonitorPolicy),
    IdleVisible(bool),
    Motion(ReducedMotionPolicy),
    FullscreenHide(bool),
    Autostart(bool),
    Hotkey(HotkeyConfig),
    Accessibility,
    AddDirectory,
    PluginDirs(DirectoryEdit),
    Open(Open),
}
