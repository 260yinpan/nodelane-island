//! 偏好窗口和宿主之间的值边界。页面不持有文件、VM、凭据库或窗口句柄。
use super::{
    ChannelMeta, PluginHealth, PluginIcon, PrefsActionEvent, PrefsPage, PreviewResponse,
    PreviewUnavailable, SettingValue, SettingValues, SettingsSchema,
};
use crate::{
    HotkeyConfig, MonitorPolicy, ReducedMotionPolicy,
    activity::{ActivityId, ChannelId, DetachedGroup, InterruptionLevel, Presentation, Residency},
    arbiter::PluginPolicy,
    view::DecodedImage,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::Arc,
};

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

#[derive(Clone)]
pub struct Activity {
    pub id: Arc<str>,
    pub channel: Arc<str>,
    pub presentation: Option<Presentation>,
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
    pub channel_meta: BTreeMap<Arc<str>, ChannelMeta>,
    pub schema: SettingsSchema,
    pub settings: SettingValues,
    /// 只投递已保存凭据的 Settings 键名，绝不回传密文或明文。
    pub secrets: BTreeSet<String>,
    pub reported_priority: Option<u8>,
    pub activities: Vec<Activity>,
    pub health: PluginHealth,
    pub generation: Option<u64>,
    pub listens_to_settings: bool,
    pub preview: bool,
    pub log: String,
}

#[derive(Clone, Default)]
pub struct Snapshot {
    pub plugins: Vec<Plugin>,
    pub rejected: Vec<PluginHealth>,
    pub placements: Vec<DetachedGroup>,
    pub hidden: bool,
    pub config_error: Option<String>,
    pub error: Option<String>,
    pub environment: Environment,
    pub session: Option<Session>,
    /// Activity 预览或试发失败都绑定到发起请求的 Channel。
    pub preview: Option<(ChannelId, Result<Arc<PreviewResponse>, PreviewUnavailable>)>,
    pub undo: Option<(u64, String)>,
}

#[derive(Clone)]
pub struct Session {
    pub plugin: Arc<str>,
    pub id: u64,
    pub page: Option<Arc<PrefsPage>>,
    pub error: Option<String>,
}

#[derive(Clone, Default)]
pub struct Environment {
    pub monitor_policy: MonitorPolicy,
    pub idle_visible: bool,
    pub reduced_motion: ReducedMotionPolicy,
    pub fullscreen_hide: bool,
    pub autostart: bool,
    pub hotkey: HotkeyConfig,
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
    AddDirectoryPath(PathBuf),
    PluginDirs(Vec<PathBuf>),
    Open(Open),
}
