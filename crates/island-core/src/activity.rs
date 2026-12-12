//! Activities, Alerts, Channel policies and Placements exchanged between plugin threads and
//! the UI thread.
//!
//! Display rules follow ADR-0008 and ADR-0010: plugins publish intent, users override per Channel,
//! and the Arbiter decides what is shown.

use crate::view::{Color, View};
use std::{sync::Arc, time::Duration};

/// Default stay of a `banner` Alert. Hovering the Expanded Blob pauses it.
pub const BANNER_DURATION: Duration = Duration::from_millis(3000);
/// Fixed stay of a `peek` Alert.
pub const PEEK_DURATION: Duration = Duration::from_millis(1500);
/// Longest wait of a `prominent` Alert for a user action.
pub const PROMINENT_MAX_DURATION: Duration = Duration::from_secs(30);
/// Default time a `banner` may wait in the queue before it expires.
pub const DEFAULT_ALERT_TTL: Duration = Duration::from_secs(10);
/// Remaining stay granted when the pointer leaves a paused `banner`.
pub const HOVER_RESUME_FLOOR: Duration = Duration::from_millis(450);
/// Time after the pointer leaves the Dock before a temporary `on_demand` Activity leaves the Dock.
pub const ON_DEMAND_LEAVE_DELAY: Duration = Duration::from_millis(3000);

/// Name of the implicit Activity Channel of plugins that declare none (`resident = "always"`).
pub const DEFAULT_ACTIVITY_CHANNEL: &str = "default";
/// Name of the implicit Alert Channel of plugins that declare none (`level = "banner"`).
pub const DEFAULT_ALERT_CHANNEL: &str = "alert";
/// Reserved Alert Channel used by the host itself (plugin error, watchdog, Safe Mode).
pub const HOST_ALERT_CHANNEL: &str = "host";

/// Plugin id plus a plugin-local id. Used for both Activities and Alerts.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ActivityId {
    pub plugin: Arc<str>,
    pub id: Arc<str>,
}

impl ActivityId {
    pub fn new(plugin: &str, id: &str) -> Self {
        Self {
            plugin: plugin.into(),
            id: id.into(),
        }
    }
}

/// Alerts share the identity shape of Activities but live in a separate namespace.
pub type AlertId = ActivityId;

/// The effective Presentation of a visible Activity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Presentation {
    Compact,
    Minimal,
    Expanded,
}

impl Presentation {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Minimal => "minimal",
            Self::Expanded => "expanded",
        }
    }
}

/// Plugin id plus Channel name. Channel names are unique within a plugin across kinds.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ChannelId {
    pub plugin: Arc<str>,
    pub channel: Arc<str>,
}

impl ChannelId {
    pub fn new(plugin: &str, channel: &str) -> Self {
        Self {
            plugin: plugin.into(),
            channel: channel.into(),
        }
    }
}

/// Persisted center of a Detached Blob in normalized work-area coordinates `[0, 1]²`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub fx: f32,
    pub fy: f32,
}

impl Placement {
    pub fn clamped(fx: f32, fy: f32) -> Self {
        Self {
            fx: fx.clamp(0.0, 1.0),
            fy: fy.clamp(0.0, 1.0),
        }
    }
}

/// One Detached Blob's saved Placement, including members which have not republished yet.
#[derive(Clone, Debug, PartialEq)]
pub struct DetachedGroup {
    pub members: Vec<ActivityId>,
    pub placement: Placement,
}

/// How persistently an Activity Channel may occupy the Dock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Residency {
    /// Takes part in Dock arbitration and may be dragged out as a Detached Blob.
    #[default]
    Always,
    /// Shown temporarily when the user rotates the wheel or clicks the Idle capsule; may be
    /// dragged out while visible.
    OnDemand,
    /// Never shown and cannot be dragged out.
    Off,
}

/// Interruption level of an Alert Channel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum InterruptionLevel {
    /// Occupies the first Segment of the Dock for 1.5 s.
    Peek,
    /// Attached Expanded Blob in the size tier the plugin chooses.
    #[default]
    Banner,
    /// Attached Expanded-XL Blob that waits for a user action (up to 30 s).
    Prominent,
}

/// Channel defaults declared in the plugin Header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelPolicy {
    Activity {
        resident: Residency,
    },
    Alert {
        level: InterruptionLevel,
        enabled: bool,
    },
}

impl ChannelPolicy {
    pub const DEFAULT_ACTIVITY: Self = Self::Activity {
        resident: Residency::Always,
    };
    pub const DEFAULT_ALERT: Self = Self::Alert {
        level: InterruptionLevel::Banner,
        enabled: true,
    };

    pub(crate) const IMPLICIT_ACTIVITY: (&str, Self) =
        (DEFAULT_ACTIVITY_CHANNEL, Self::DEFAULT_ACTIVITY);
    pub(crate) const IMPLICIT_ALERT: (&str, Self) = (DEFAULT_ALERT_CHANNEL, Self::DEFAULT_ALERT);
    pub(crate) const IMPLICIT: [(&str, Self); 2] = [Self::IMPLICIT_ACTIVITY, Self::IMPLICIT_ALERT];

    pub fn is_prominent(self) -> bool {
        match self {
            Self::Alert { level, .. } => level == InterruptionLevel::Prominent,
            Self::Activity { .. } => false,
        }
    }
}

/// Discrete Expanded height tier a plugin may request. Width is fixed by the host; the
/// Expanded-XL tier is reserved for `prominent` Alerts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ExpandedSize {
    /// No `bottom` Slot.
    S,
    #[default]
    M,
    L,
}

/// Host-resolved Expanded tier, including [`ExpandedTier::Xl`] for `prominent` Alerts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExpandedTier {
    S,
    M,
    L,
    Xl,
}

impl From<ExpandedSize> for ExpandedTier {
    fn from(size: ExpandedSize) -> Self {
        match size {
            ExpandedSize::S => Self::S,
            ExpandedSize::M => Self::M,
            ExpandedSize::L => Self::L,
        }
    }
}

impl ExpandedTier {
    /// `(width, height, radius)` in DIP from visual spec §1.1, with narrow-monitor fallback.
    pub fn dimensions(self, monitor_width_dip: f32) -> (f32, f32, f32) {
        let (max_width, height, radius) = match self {
            Self::S => (380.0_f32, 84.0, 36.0),
            Self::M => (380.0, 144.0, 38.0),
            Self::L => (380.0, 204.0, 38.0),
            Self::Xl => (480.0, 260.0, 40.0),
        };
        let width = max_width.min((monitor_width_dip - 32.0).max(0.0));
        (width, height, radius)
    }
}

/// The four Expanded Slots and the height tier.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExpandedViews {
    pub size: ExpandedSize,
    pub leading: Option<View>,
    pub trailing: Option<View>,
    pub center: Option<View>,
    /// Ignored for [`ExpandedSize::S`].
    pub bottom: Option<View>,
}

/// One View per Slot of every Presentation. Missing Slots stay empty.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ActivityViews {
    pub compact_leading: Option<View>,
    pub compact_trailing: Option<View>,
    pub minimal: Option<View>,
    pub expanded: ExpandedViews,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ActivitySnapshot {
    pub id: ActivityId,
    /// Channel name within the plugin (defaults to `"default"`).
    pub channel: Arc<str>,
    /// From 0 to 100. Higher values retain the full Compact presentation first.
    pub priority: u8,
    /// Optional plugin accent color (`#RRGGBB`), guarded against black by the host.
    pub accent: Option<Color>,
    pub views: ActivityViews,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AlertSnapshot {
    pub id: AlertId,
    /// Echoed when this publication ends so a later use of the same id stays live.
    pub revision: u64,
    /// Channel name within the plugin (defaults to `"alert"`). The Channel decides the level.
    pub channel: Arc<str>,
    /// `None` uses the default of the effective level (`peek` is always fixed at 1.5 s).
    pub duration: Option<Duration>,
    /// Longest queueing time behind a user expansion or earlier `banner`.
    pub ttl: Duration,
    /// Optional plugin accent color (`#RRGGBB`), used for `prominent` stroke and guarded against black.
    pub accent: Option<Color>,
    /// `peek` uses the Compact Slots, `banner` and `prominent` the Expanded Slots (with §2.8 fallbacks).
    pub views: ActivityViews,
}

impl AlertSnapshot {
    /// Unspecified Alert timing uses its effective Channel level and the original 10 s queue TTL.
    pub fn new(id: AlertId, views: ActivityViews) -> Self {
        Self {
            id,
            revision: 0,
            channel: DEFAULT_ALERT_CHANNEL.into(),
            duration: None,
            ttl: DEFAULT_ALERT_TTL,
            accent: None,
            views,
        }
    }
}

/// Why an Alert ended. Reported back to the plugin through `on_end` (`dismiss()` and unload do
/// not trigger `on_end`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AlertEndReason {
    /// Stay duration elapsed (including the 30 s upper bound of `prominent`).
    Timeout,
    /// Clicked outside, clicked the anchor, or pressed a button inside the Alert.
    User,
    /// A `peek` Alert was replaced in place by a new `peek` on the same Channel with a different `id`.
    Preempted,
    /// Dropped because the Channel is disabled, display is paused, fullscreen suppresses the Alert,
    /// or an Expanded Blob already exists when a `peek` arrives.
    Suppressed,
    /// Waited in the queue longer than its `ttl`.
    Expired,
}

/// Plugin thread to UI thread, merged per Activity or Alert.
#[derive(Clone, Debug, PartialEq)]
pub enum HostCommand {
    Upsert(Box<ActivitySnapshot>),
    End(ActivityId),
    Alert(Box<AlertSnapshot>),
    Dismiss(AlertId),
}
