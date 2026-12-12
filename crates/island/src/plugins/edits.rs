//! 紧凑菜单与偏好窗口共用的配置入口。所有调用都在后台线程。
use super::{Runtime, tray};
use crate::config_writer::ConfigEdit;
use anyhow::{Context, Result, bail, ensure};
use island_core::{
    HotkeyConfig, MonitorPolicy, ReducedMotionPolicy,
    activity::{
        ChannelId, ChannelPolicy, DEFAULT_ACTIVITY_CHANNEL, DEFAULT_ALERT_CHANNEL,
        InterruptionLevel, Residency,
    },
    prefs::{
        SettingKind, SettingValue,
        window::{ChannelEdit, DirectoryEdit},
    },
};
use island_script::{Credentials, PluginSpec, setting_from_toml, setting_to_toml};
use island_win::{HotkeyStatus, InputSender};
use std::{path::PathBuf, sync::Arc};
use toml::Value;

fn edit(path: &[&str], default: impl Into<Value>, value: impl Into<Value>) -> ConfigEdit {
    ConfigEdit::new(path, Some(&default.into()), Some(&value.into()))
}

fn channel_edits(spec: &PluginSpec, id: &str, change: ChannelEdit) -> Result<Vec<ConfigEdit>> {
    use ChannelEdit::*;
    let field = |key| ["plugins", spec.id.as_str(), "channels", id, key];
    // 未声明的 Channel 由 Arbiter 回退到隐含渠道，右键菜单也能修改它。
    let base = spec
        .policy
        .channels
        .get(id)
        .copied()
        .or(match id {
            DEFAULT_ACTIVITY_CHANNEL => Some(ChannelPolicy::DEFAULT_ACTIVITY),
            DEFAULT_ALERT_CHANNEL => Some(ChannelPolicy::DEFAULT_ALERT),
            _ => None,
        })
        .context("该渠道已不存在")?;
    let resident = |value| match value {
        Residency::Always => "always",
        Residency::OnDemand => "on_demand",
        Residency::Off => "off",
    };
    let level = |value| match value {
        InterruptionLevel::Peek => "peek",
        InterruptionLevel::Banner => "banner",
        InterruptionLevel::Prominent => "prominent",
    };
    Ok(vec![match (base, change) {
        (ChannelPolicy::Activity { resident: default }, Resident(next)) => {
            edit(&field("resident"), resident(default), resident(next))
        }
        (ChannelPolicy::Alert { enabled, .. }, Enabled(next)) => {
            edit(&field("enabled"), enabled, next)
        }
        (ChannelPolicy::Alert { level: default, .. }, Level(next)) => {
            edit(&field("level"), level(default), level(next))
        }
        (ChannelPolicy::Alert { level, .. }, BreakFullscreen(next)) => {
            let effective = spec
                .policy
                .overrides
                .get(id)
                .and_then(|o| o.level)
                .unwrap_or(level);
            ensure!(
                !next || effective == InterruptionLevel::Prominent,
                "仅强提醒支持全屏穿透"
            );
            edit(&field("break_fullscreen"), false, next)
        }
        // 只复原宿主管理的字段，保留用户在本渠道手写的其他键及注释。
        (_, Reset) => {
            return Ok(["resident", "enabled", "level", "break_fullscreen"]
                .map(|name| ConfigEdit::new(&field(name), None, None))
                .into());
        }
        _ => bail!("渠道类型已变更"),
    }])
}

impl Runtime {
    fn spec(&self, id: &str) -> Result<Arc<PluginSpec>> {
        self.routes.plugin_spec(id).context("插件已移除")
    }

    pub(super) fn writable(&self) -> Result<()> {
        ensure!(
            self.routes.diagnostics().config_error.is_none(),
            "请先修复 config.toml"
        );
        Ok(())
    }

    fn submit(&self, edits: Vec<ConfigEdit>) -> Result<()> {
        self.writable()?;
        self.writers.config.submit(edits)?;
        // 重扫叠加未落盘的策略，仍由 Supervisor 独占启停、Safe Mode 与 Stage 配置顺序。
        self.supervisor.refresh_preferences();
        Ok(())
    }

    pub(super) fn channel(&self, channel: &ChannelId, change: ChannelEdit) -> Result<()> {
        let spec = self.spec(&channel.plugin)?;
        self.submit(channel_edits(&spec, &channel.channel, change)?)
    }

    pub(super) fn enable(&self, id: &str, enabled: bool) -> Result<()> {
        self.spec(id)?;
        self.submit(vec![edit(&["plugins", id, "enabled"], true, enabled)])
    }

    pub(super) fn priorities(&self, changes: Vec<(Arc<str>, Option<u8>)>) -> Result<()> {
        let catalog = self.routes.diagnostics();
        let mut edits = Vec::with_capacity(changes.len());
        for (id, priority) in changes {
            let plugin = catalog
                .plugins
                .iter()
                .find(|p| p.spec.id == id.as_ref())
                .context("插件已移除，请重新排列")?;
            ensure!(
                plugin
                    .spec
                    .policy
                    .channels
                    .values()
                    .any(|c| matches!(c, ChannelPolicy::Activity { .. })),
                "纯 Alert 插件没有 Dock 顺位"
            );
            ensure!(priority.is_none_or(|p| p <= 100), "Priority 超出 0–100");
            // 从未自报时的 50 只是参考值，不能据此删除用户明确设置的 50。
            edits.push(ConfigEdit::new(
                &["plugins", &id, "priority"],
                plugin.reported_priority.map(Value::from).as_ref(),
                priority.map(Value::from).as_ref(),
            ));
        }
        self.submit(edits)
    }

    pub(super) fn setting(&self, id: &str, key: &str, value: Option<SettingValue>) -> Result<()> {
        self.writable()?;
        let spec = self.spec(id)?;
        let setting = spec.schema.get(key).context("设置项已移除")?;
        // secret_ref 在 TOML 中只能是引用；结构化数据只能由插件事务提交。
        ensure!(
            value.is_none()
                || !matches!(
                    setting.kind,
                    SettingKind::SecretRef { .. } | SettingKind::Custom
                ),
            "请使用此设置项的专用编辑器"
        );
        let value = value.as_ref().map(setting_to_toml).transpose()?;
        self.writers.config.set_setting(
            id,
            key,
            &setting_to_toml(&setting.default)?,
            value.as_ref(),
        )?;
        Ok(())
    }

    pub(super) fn secret(
        &self,
        id: &str,
        key: &str,
        expected_slot: &str,
        value: Option<String>,
    ) -> Result<()> {
        self.writable()?;
        let spec = self.spec(id)?;
        let setting = spec.schema.get(key).context("凭据设置项已移除")?;
        // 命令入队后，外部编辑或尚未落盘的覆盖都可能让同一个键改指另一个槽。
        // 不能只查 WatchSet 上次发布的 spec，清除与替换必须在访问凭据库前做相同核对。
        let overrides = self
            .writers
            .config
            .settings_overrides(id)
            .map_err(|_| anyhow::anyhow!("无法读取当前凭据引用"))?;
        let settings = spec
            .validate_settings(&overrides)
            .map_err(|_| anyhow::anyhow!("请先修复插件设置中的无效值"))?;
        let reference = settings
            .get(key)
            .map(setting_from_toml)
            .context("缺少凭据引用")?;
        let slot = setting.secret_slot(key, &reference).context("凭据槽无效")?;
        ensure!(slot == expected_slot, "凭据引用已变更，请重新确认后操作");
        let credentials = Credentials::for_plugin(id)?;
        match value {
            Some(secret) => credentials.set(slot, secret.as_bytes()),
            None => credentials.delete(slot).map(drop),
        }
        .map_err(|_| anyhow::anyhow!("无法更新本机凭据，请核对凭据引用和输入长度"))?;
        self.routes.notify_diagnostics();
        Ok(())
    }

    pub(super) fn idle_visible(&self, visible: bool) -> Result<()> {
        self.submit(vec![edit(&["idle_visible"], true, visible)])
    }

    pub(super) fn fullscreen_hide(&self, hide: bool) -> Result<()> {
        self.submit(vec![edit(&["fullscreen_hide"], true, hide)])
    }

    pub(super) fn monitor(&self, policy: MonitorPolicy) -> Result<()> {
        let value = match policy {
            MonitorPolicy::Primary => "primary",
            MonitorPolicy::Cursor => "cursor",
            MonitorPolicy::Foreground => "foreground",
        };
        self.submit(vec![edit(&["monitor_policy"], "primary", value)])
    }

    pub(super) fn motion(&self, policy: ReducedMotionPolicy) -> Result<()> {
        let value = match policy {
            ReducedMotionPolicy::System => "system",
            ReducedMotionPolicy::Reduced => "reduced",
            ReducedMotionPolicy::Full => "full",
        };
        self.submit(vec![edit(&["reduced_motion"], "system", value)])
    }

    pub(super) fn hotkey(&self, ui: &InputSender, next: HotkeyConfig) -> Result<()> {
        self.writable()?;
        let previous = match ui.hotkey_status() {
            HotkeyStatus::Registered(active) => Some(active),
            HotkeyStatus::Conflict { active, .. } => active,
            HotkeyStatus::Disabled => None,
        };
        if matches!(ui.apply_hotkey(next)?, HotkeyStatus::Conflict { .. }) {
            // 注册状态订阅已把冲突交给录制器原地提示，不提交也不重复弹出全局错误。
            return Ok(());
        }
        // 先握手再写入。注册成功到提交之间若配置被锁定，回退到之前实际持有的键。
        self.submit(vec![
            edit(&["hotkey_enabled"], true, next.enabled),
            edit(
                &["hotkey"],
                HotkeyConfig::default().binding.to_string(),
                next.binding.to_string(),
            ),
        ])
        .inspect_err(|_| {
            let _ = ui.apply_hotkey(HotkeyConfig {
                enabled: previous.is_some(),
                binding: previous.unwrap_or_default(),
            });
        })
    }

    pub(super) fn directory(&self, change: DirectoryEdit) -> Result<()> {
        // 同一快照可连续发出多条命令，每次都在手写配置叠加待写编辑后重新定位。
        let original = self.writers.config.overrides()?.remove("plugin_dirs");
        let mut dirs: Vec<PathBuf> = original
            .clone()
            .map(Value::try_into)
            .transpose()?
            .unwrap_or_default();
        let index = |path: &PathBuf| -> Result<usize> {
            let i = dirs
                .iter()
                .position(|dir| dir == path)
                .context("插件目录已移除")?;
            ensure!(
                !dirs[i + 1..].contains(path),
                "插件目录重复，请先在 config.toml 中修正"
            );
            Ok(i)
        };
        match change {
            DirectoryEdit::Add(path) => {
                let root = tray::app_dir()?;
                let new = root.join(&path);
                ensure!(new.is_dir(), "请选择有效的插件目录");
                let new = new.canonicalize()?;
                ensure!(
                    !std::iter::once(root.join("plugins"))
                        .chain(dirs.iter().map(|d| root.join(d)))
                        .any(|dir| dir.canonicalize().is_ok_and(|existing| existing == new)),
                    "已包含此插件目录"
                );
                dirs.push(path);
            }
            DirectoryEdit::MoveUp(path) => {
                let i = index(&path)?;
                ensure!(i > 0, "插件目录已在首位");
                dirs.swap(i, i - 1);
            }
            DirectoryEdit::MoveDown(path) => {
                let i = index(&path)?;
                ensure!(i + 1 < dirs.len(), "插件目录已在末位");
                dirs.swap(i, i + 1);
            }
            DirectoryEdit::Remove(path) => {
                dirs.remove(index(&path)?);
            }
        }

        let paths = dirs
            .iter()
            .map(|dir| {
                let path = dir.to_str().context("插件目录路径无法写入 UTF-8")?;
                ensure!(!path.is_empty() && !path.contains('\0'), "插件目录路径无效");
                Ok(Value::from(path))
            })
            .collect::<Result<Vec<_>>>()?;
        // 路径解析可能耗时，留在偏好后台线程；让写入器在受理时再核对原值。
        let change = edit(&["plugin_dirs"], Value::Array(vec![]), Value::Array(paths));
        self.writable()?;
        self.writers.config.submit_if_current(change, original)?;
        self.supervisor.refresh_preferences();
        Ok(())
    }
}
