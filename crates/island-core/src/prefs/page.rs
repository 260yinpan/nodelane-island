//! Immutable plugin-owned business pages. The host appends its own Channel and diagnostic pages.
use super::{SelectOption, SelectValue, SettingValue};
use crate::{
    activity::{ActivityViews, InterruptionLevel},
    view::{Color, SymbolId},
};
use std::{fmt, sync::Arc, time::Duration};

pub const PREVIEW_TIMEOUT: Duration = Duration::from_millis(300);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreviewRequest {
    Activity {
        channel: String,
    },
    Alert {
        channel: String,
        level: InterruptionLevel,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct PreviewResponse {
    pub views: ActivityViews,
    pub accent: Option<Color>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreviewUnavailable {
    NotRunning,
    NotImplemented,
    TimedOut,
    Failed(String),
}

pub type PreviewOutcome = Result<PreviewResponse, PreviewUnavailable>;

#[derive(Clone, Debug, PartialEq)]
pub struct PrefsPage {
    pub tabs: Vec<Subpage>,
    pub subview: Option<Subview>,
}

/// Changes delivered to the preference window for its current selection.
#[derive(Clone, Debug, PartialEq)]
pub enum PrefsUpdate {
    /// Replaces the displayed page and clears its inline error.
    Page(Arc<PrefsPage>),
    NotImplemented,
    /// Display the error alongside the last valid page, or alongside Layer 1 before the first page.
    Failed(String),
    /// 输入失效后保留页面，窗口必须撤销仍在路上的后续动作。
    InputFailed(String),
    Closed,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Subpage {
    pub id: String,
    pub title: String,
    pub actions: Vec<Action>,
    pub children: Vec<PrefsNode>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Subview {
    pub title: String,
    pub on_close: ActionId,
    pub children: Vec<PrefsNode>,
    pub footer_actions: Vec<Action>,
}

/// Named actions can survive a rebuild. An inline callback belongs to one rendered page.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ActionId {
    Named(String),
    Inline(u64),
    // 凭据属性随页面快照和动作一起投递，重建后不能把旧输入转交给同名普通控件。
    SecretNamed(String),
    SecretInline(u64),
}

/// Missing payload denotes a button/reset. Inputs carry plain values, including collections
/// (ordered entity ids) and range pairs (a table with low and high).
pub type ActionPayload = Option<SettingValue>;

#[derive(Clone, PartialEq)]
pub struct PrefsActionEvent {
    pub id: ActionId,
    pub payload: ActionPayload,
}

impl fmt::Debug for PrefsActionEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // A change from SecretInput carries the credential only as a transient action payload.
        f.debug_struct("PrefsActionEvent")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PrefsTone {
    #[default]
    Neutral,
    Accent,
    Positive,
    Warning,
    Destructive,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ActionStyle {
    Primary,
    #[default]
    Secondary,
    Subtle,
    Destructive,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Action {
    pub label: String,
    pub icon: Option<SymbolId>,
    pub style: ActionStyle,
    pub loading: bool,
    pub disabled: bool,
    pub on_click: ActionId,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Badge {
    pub text: String,
    pub tone: PrefsTone,
    pub icon: Option<SymbolId>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SummaryMetric {
    pub label: String,
    pub value: String,
    pub sub: Option<String>,
    pub tone: PrefsTone,
    pub icon: Option<SymbolId>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Meter {
    pub value: f64,
    pub max: f64,
    pub text: Option<String>,
    pub sub: Option<String>,
    pub tone: PrefsTone,
    pub markers: Vec<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Empty {
    pub icon: SymbolId,
    pub title: String,
    pub description: String,
    pub primary_action: Option<Action>,
    pub quick_picks: Vec<Action>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EntityItem {
    pub id: String,
    pub icon: Option<SymbolId>,
    pub title: String,
    pub subtitle: Option<String>,
    pub badges: Vec<Badge>,
    pub meter: Option<Meter>,
    pub status_tone: PrefsTone,
    pub enabled: Option<bool>,
    pub on_toggle: Option<ActionId>,
    pub on_edit: Option<ActionId>,
    pub on_delete: Option<ActionId>,
    pub quick_actions: Vec<Action>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrefsTemplate {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub icon: Option<SymbolId>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PrefsNode {
    Section {
        title: String,
        description: Option<String>,
        collapsible: bool,
        actions: Vec<Action>,
        children: Vec<Self>,
    },
    Row {
        title: String,
        description: Option<String>,
        icon: Option<SymbolId>,
        badge: Option<Badge>,
        modified: bool,
        on_reset: Option<ActionId>,
        trailing: Option<Box<Self>>,
    },
    Empty(Empty),
    SummaryStrip(Vec<SummaryMetric>),
    Meter(Meter),
    Badge(Badge),
    Callout {
        tone: PrefsTone,
        title: String,
        message: Option<String>,
        action: Option<Action>,
    },
    IslandPreview(Arc<PreviewResponse>),
    Collection {
        items: Vec<EntityItem>,
        empty: Option<Empty>,
        reorderable: bool,
        on_reorder: Option<ActionId>,
    },
    EntityItem(Box<EntityItem>),
    TemplatePicker {
        items: Vec<PrefsTemplate>,
        on_select: ActionId,
    },
    ManagedSetting {
        key: String,
    },
    ManagedSettingsSection {
        keys: Option<Vec<String>>,
        title: Option<String>,
    },
    Action(Action),
    SecretInput {
        label: String,
        has_value: bool,
        masked_hint: Option<String>,
        placeholder: Option<String>,
        on_change: ActionId,
        on_clear: ActionId,
    },
    RangePair {
        low: f64,
        high: f64,
        bounds: NumberBounds,
        on_change: ActionId,
        on_reset: Option<ActionId>,
    },
    Input {
        label: Option<String>,
        field: PrefsInput,
        on_change: ActionId,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct NumberBounds {
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
    pub unit: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PrefsTag {
    String(String),
    Integer(i64),
    Float(f64),
}

#[derive(Clone, Debug, PartialEq)]
pub enum PrefsInput {
    Toggle(bool),
    Slider {
        value: f64,
        bounds: NumberBounds,
    },
    Number {
        value: f64,
        bounds: NumberBounds,
    },
    Select {
        value: SelectValue,
        options: Vec<SelectOption>,
    },
    Text {
        value: String,
        placeholder: Option<String>,
        validation_error: Option<String>,
    },
    Tags(Vec<PrefsTag>),
    Color {
        value: Color,
        presets: Vec<Color>,
    },
}
