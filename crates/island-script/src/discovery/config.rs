use super::{PluginSpec, ReadError};
use island_core::{
    HotkeyConfig, MonitorPolicy,
    activity::{
        ChannelPolicy, DEFAULT_ACTIVITY_CHANNEL, DEFAULT_ALERT_CHANNEL, HOST_ALERT_CHANNEL,
        InterruptionLevel, Residency,
    },
    arbiter::ChannelOverride,
    stage::ReducedMotionPolicy,
};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};
use toml::{Table, Value};

#[derive(Default, Deserialize)]
pub(super) struct Config {
    #[serde(default)]
    pub plugin_dirs: Vec<PathBuf>,
    pub idle_visible: Option<bool>,
    #[serde(default, with = "MonitorSelection")]
    pub monitor_policy: MonitorPolicy,
    #[serde(default, with = "MotionPolicy")]
    pub reduced_motion: ReducedMotionPolicy,
    pub fullscreen_hide: Option<bool>,
    // Validate the pair separately so an invalid shortcut cannot stop plugin discovery.
    hotkey_enabled: Option<Value>,
    hotkey: Option<Value>,
    // Decode each plugin's options separately so a bad override only affects its owner.
    #[serde(default)]
    plugins: BTreeMap<String, Value>,
}

// Keep the config spelling in the TOML layer and island-core free of Serde.
#[derive(Deserialize)]
#[serde(remote = "MonitorPolicy", rename_all = "lowercase")]
enum MonitorSelection {
    Primary,
    Cursor,
    Foreground,
}

#[derive(Deserialize)]
#[serde(remote = "ReducedMotionPolicy", rename_all = "lowercase")]
enum MotionPolicy {
    System,
    Reduced,
    Full,
}

#[derive(Deserialize)]
struct PluginConfig {
    enabled: Option<bool>,
    priority: Option<i64>,
    #[serde(default)]
    settings: Table,
    #[serde(default)]
    channels: BTreeMap<String, UserChannel>,
}

impl Config {
    pub(super) fn hotkey(&self) -> Result<HotkeyConfig, ReadError> {
        let mut config = HotkeyConfig::default();
        if let Some(value) = &self.hotkey_enabled {
            config.enabled = value.as_bool().ok_or_else(|| {
                ReadError::Invalid(format!(
                    "hotkey_enabled expects a boolean, got {}",
                    value.type_str()
                ))
            })?;
        }
        if let Some(value) = &self.hotkey {
            let text = value.as_str().ok_or_else(|| {
                ReadError::Invalid(format!("hotkey expects a string, got {}", value.type_str()))
            })?;
            config.binding = text
                .parse()
                .map_err(|error| ReadError::Invalid(format!("invalid hotkey {text:?}: {error}")))?;
        }
        Ok(config)
    }

    pub(super) fn read(path: &Path) -> Result<Self, ReadError> {
        match super::read_source(path) {
            Ok(source) => Ok(toml::from_str(
                source.strip_prefix('\u{feff}').unwrap_or(&source),
            )?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }

    pub(super) fn apply(&self, plugin: &mut PluginSpec) -> Result<(), ReadError> {
        let Some(value) = self.plugins.get(&plugin.id) else {
            return Ok(());
        };
        let config: PluginConfig = value.clone().try_into()?;
        plugin.policy.enabled = config.enabled.unwrap_or(true);
        plugin.policy.priority = config.priority.map(|p| p.clamp(0, 100) as u8);
        for (name, channel) in config.channels {
            check_channel_name(&name)?;
            plugin.policy.overrides.insert(name.into(), channel.into());
        }
        merge(&mut plugin.settings, config.settings);
        Ok(())
    }
}

fn merge(defaults: &mut Table, overrides: Table) {
    for (key, value) in overrides {
        match (defaults.get_mut(&key), value) {
            (Some(Value::Table(base)), Value::Table(patch)) => merge(base, patch),
            (_, value) => {
                defaults.insert(key, value);
            }
        }
    }
}

fn check_channel_name(name: &str) -> Result<(), ReadError> {
    if name.trim().is_empty() || name == HOST_ALERT_CHANNEL {
        return Err(ReadError::Invalid(format!("invalid Channel name {name:?}")));
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Resident {
    Always,
    OnDemand,
    Off,
}

impl From<Resident> for Residency {
    fn from(value: Resident) -> Self {
        match value {
            Resident::Always => Self::Always,
            Resident::OnDemand => Self::OnDemand,
            Resident::Off => Self::Off,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Level {
    Peek,
    Banner,
    Prominent,
}

impl From<Level> for InterruptionLevel {
    fn from(value: Level) -> Self {
        match value {
            Level::Peek => Self::Peek,
            Level::Banner => Self::Banner,
            Level::Prominent => Self::Prominent,
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum DeclaredChannel {
    Activity {
        resident: Option<Resident>,
    },
    Alert {
        level: Option<Level>,
        enabled: Option<bool>,
    },
}

pub(super) fn channels(table: Table) -> Result<BTreeMap<Arc<str>, ChannelPolicy>, ReadError> {
    if table.is_empty() {
        return Ok(BTreeMap::from([
            (
                DEFAULT_ACTIVITY_CHANNEL.into(),
                ChannelPolicy::DEFAULT_ACTIVITY,
            ),
            (DEFAULT_ALERT_CHANNEL.into(), ChannelPolicy::DEFAULT_ALERT),
        ]));
    }
    let mut channels = BTreeMap::new();
    for (name, value) in table {
        check_channel_name(&name)?;
        let policy = match value.try_into::<DeclaredChannel>()? {
            DeclaredChannel::Activity { resident } => ChannelPolicy::Activity {
                resident: resident.map(Into::into).unwrap_or_default(),
            },
            DeclaredChannel::Alert { level, enabled } => ChannelPolicy::Alert {
                level: level.map(Into::into).unwrap_or_default(),
                enabled: enabled.unwrap_or(true),
            },
        };
        channels.insert(name.into(), policy);
    }
    Ok(channels)
}

#[derive(Deserialize)]
struct UserChannel {
    resident: Option<Resident>,
    level: Option<Level>,
    enabled: Option<bool>,
    break_fullscreen: Option<bool>,
}

impl From<UserChannel> for ChannelOverride {
    fn from(value: UserChannel) -> Self {
        Self {
            resident: value.resident.map(Into::into),
            level: value.level.map(Into::into),
            enabled: value.enabled,
            break_fullscreen: value.break_fullscreen,
        }
    }
}
