//! `Island 插件与偏好` 的 DIP 布局和输入状态。窗口线程只需转发事件、绘制指令并取走命令。
mod channels;
mod controls;
mod environment;
mod fields;
mod input;
mod overview;
mod plugins;
mod shell;

use super::{ChannelEdit, Command, Open, Plugin, Preview, Snapshot, Target};
use crate::{
    Hotkey, HotkeyConfig, MonitorPolicy, ReducedMotionPolicy, SpringPreset,
    activity::{ChannelId, ChannelPolicy, InterruptionLevel, Presentation, Residency},
    prefs::{
        ActionStyle, PluginHealth, PluginIcon, PrefsPage, PrefsTone, PreviewResponse,
        PreviewUnavailable, PriorityItem, reorder_priorities,
    },
    spring::{Limits, Spring},
    view::{Color, DecodedImage, HighContrastPalette, Rect, Size, symbol_glyph},
};
use controls::{Colors, intersects, width};
use plugins::running;
use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
};

#[derive(Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    pub accent: Color,
    pub contrast: Option<HighContrastPalette>,
    pub system_reduced: bool,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            dark: false,
            accent: Color::ACCENT_DEFAULT,
            contrast: None,
            system_reduced: false,
        }
    }
}

impl Theme {
    pub fn background(self) -> Color {
        Colors::new(self).bg
    }

    pub fn elevated(self) -> Color {
        Colors::new(self).elevated
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Font {
    Title,
    Section,
    Body,
    Strong,
    Caption,
    Badge,
    Mono,
    Icon,
}

impl Font {
    pub const fn size(self) -> f32 {
        match self {
            Self::Title => 20.,
            Self::Section => 14.,
            Self::Body | Self::Strong => 13.5,
            Self::Caption | Self::Mono => 12.,
            Self::Badge => 11.,
            Self::Icon => 16.,
        }
    }

    pub const fn height(self) -> f32 {
        match self {
            Self::Title => 28.,
            Self::Caption => 16.,
            Self::Badge => 14.,
            Self::Mono => 18.,
            _ => 20.,
        }
    }

    pub const fn weight(self) -> u16 {
        match self {
            Self::Title | Self::Section | Self::Strong => 600,
            Self::Badge => 500,
            _ => 400,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EditKind {
    Text,
    Number,
    Secret,
    Log,
    Search,
    Tags,
}

// 原生 EDIT 的受控值可含临时凭据，连同输入和绘制指令一起禁止派生 Debug。
#[derive(Clone)]
pub struct Edit {
    pub rect: Rect,
    pub clip: Rect,
    pub id: u64,
    pub kind: EditKind,
    pub focused: bool,
    pub placeholder: String,
    pub value: String,
    pub enabled: bool,
}

impl Edit {
    /// 绘制提示文字时不创建原生子窗，命中与 Tab 聚焦仍由同一个字段处理。
    pub fn shows_placeholder(&self) -> bool {
        !self.focused && self.value.is_empty() && !self.placeholder.is_empty()
    }
}

#[derive(Clone)]
pub enum Draw {
    Rect {
        rect: Rect,
        radius: f32,
        fill: Color,
        /// 宽度为零表示一个物理像素的发丝线。
        stroke: Option<(Color, f32)>,
    },
    Text {
        rect: Rect,
        text: String,
        font: Font,
        color: Color,
        center: bool,
    },
    Image {
        rect: Rect,
        image: Arc<DecodedImage>,
    },
    Preview {
        rect: Rect,
        kind: Preview,
    },
    Edit(Edit),
    PushClip(Rect),
    PopClip,
}

pub enum Input {
    Open(Target),
    Move(f32, f32),
    Down(f32, f32),
    Up(f32, f32),
    Leave,
    Cancel,
    /// 正数向上，保留高分辨率滚轮的小数行。
    Wheel {
        x: f32,
        y: f32,
        lines: f32,
    },
    /// 与按行滚动同向，按指针所在视口的高度换算，允许小数页。
    WheelPages {
        x: f32,
        y: f32,
        pages: f32,
    },
    /// 与 Hotkey 一致，使用虚拟键和 MOD_* 位。
    Key {
        vk: u32,
        modifiers: u32,
    },
    Focus(u64),
    /// 关窗时在销毁原生 EDIT 前提交当前草稿，不依赖晚到的失焦通知。
    Blur,
    Change(u64, String),
    Commit(u64),
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
enum Page {
    #[default]
    Overview,
    Channels,
    Plugins,
    Environment,
}

#[derive(Clone, Default, PartialEq, Eq, Hash)]
enum Tab {
    #[default]
    First,
    Business(String),
    Channels,
    Diagnostics,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Filter {
    #[default]
    All,
    Activity,
    Alert,
    Fullscreen,
}

#[derive(Clone)]
enum Act {
    Send(Command),
    Field(fields::Action),
    Page(Page),
    Filter(Filter),
    Legend,
    Rejected,
    ShowRejected,
    Select(Option<Arc<str>>),
    Inspect(Arc<str>),
    Tab(Tab),
    Search,
    ClearSearch,
    Log,
    Record,
    Adopt(u64),
    Priority { plugin: Arc<str>, horizontal: bool },
    Scroll(usize),
}

enum Event {
    Click,
    Drag {
        start: (f32, f32),
        at: (f32, f32),
        rect: Rect,
        done: bool,
    },
    Key {
        vk: u32,
        modifiers: u32,
    },
    Change(String),
    Commit(String),
    Cancel,
}

#[derive(Clone)]
struct Hit {
    id: u64,
    rect: Rect,
    clip: Rect,
    pane: Option<usize>,
    act: Act,
    drag: bool,
    edit: Option<EditKind>,
    group: Option<u64>,
}

struct Draft {
    original: String,
    value: String,
    seen: bool,
}

#[derive(Default)]
struct Scroll {
    clip: Rect,
    offset: f32,
    layout_offset: f32,
    max: f32,
}

const BODY: usize = 0;
const LIST: usize = 1;

/// 每个偏好窗口各持一份。会话结束即释放草稿，绝不把敏感文本移入快照。
#[derive(Default)]
pub struct Ui {
    draw: Vec<Draw>,
    hits: Vec<Hit>,
    commands: Vec<Command>,
    page: Page,
    tab: Tab,
    selected: Option<Arc<str>>,
    highlight: Option<ChannelId>,
    filter: Filter,
    legend_closed: bool,
    rejected_open: bool,
    search: String,
    compact: bool,
    locked: bool,
    recording: bool,
    hotkey_error: Option<String>,
    fields: fields::State,
    field_scope: Option<u64>,
    drafts: HashMap<u64, Draft>,
    blur_session: Option<u64>,
    confirm_page: Option<std::sync::Weak<PrefsPage>>,
    focus: Option<u64>,
    keyboard: bool,
    pointer: Option<(f32, f32)>,
    pressed: Option<(Hit, (f32, f32))>,
    drag_scroll: f32,
    priority_move: Option<(usize, usize)>,
    priority_error: bool,
    scroll: [Scroll; 2],
    reveal: Option<u64>,
    tooltip: Option<(Rect, String)>,
    reduced: bool,
    animating: bool,
    was_animating: bool,
    motions: HashMap<u64, (Spring, bool)>,
    loading_phase: f32,
    loading: Option<Rect>,
    transition: Spring,
    route: Option<u64>,
    slide: f32,
    subview: bool,
    undo: Option<(u64, String)>,
    undo_motion: Spring,
    previous: Vec<Draw>,
    body_range: std::ops::Range<usize>,
}

struct Layout<'a> {
    ui: &'a mut Ui,
    snapshot: &'a Snapshot,
    x: f32,
    y: f32,
    w: f32,
    clip: Rect,
    pane: Option<usize>,
    c: Colors,
    system_reduced: bool,
    dt: f32,
}

// 控件身份取自插件、页签、字段等语义路径，插入新行或滚动均不能改变 EDIT 的身份。
fn id(key: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    key.hash(&mut h);
    h.finish()
}

impl Ui {
    pub fn animating(&self) -> bool {
        self.animating || self.loading.is_some()
    }

    /// 除旋转指示器外无需重绘的帧。最后一次弹簧落位仍需完整提交。
    pub fn loading_region(&self) -> Option<Rect> {
        if self.animating || self.was_animating || self.reduced {
            None
        } else {
            self.loading
        }
    }

    pub fn recording(&self) -> bool {
        self.recording
    }

    pub fn take_commands(&mut self) -> Vec<Command> {
        self.blur_session = None;
        std::mem::take(&mut self.commands)
    }
}
