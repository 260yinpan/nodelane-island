use super::Window;
use island_core::{
    activity::{ChannelId, ChannelPolicy, DEFAULT_ACTIVITY_CHANNEL, DEFAULT_ALERT_CHANNEL},
    prefs::{PrefsUpdate, PreviewOutcome, PreviewRequest, PreviewUnavailable, window::Session},
    stage::Input,
};
use island_script::{PendingPreview, PluginRouter, preview_alert};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Purpose {
    FirstActivity,
    Activity,
    Trial,
}

pub(super) struct Preview {
    channel: ChannelId,
    generation: u64,
    request: PreviewRequest,
    purpose: Purpose,
    pub(super) pending: PendingPreview,
}

fn resolve(
    routes: &PluginRouter,
    id: &ChannelId,
    purpose: Purpose,
) -> Result<(u64, PreviewRequest), PreviewUnavailable> {
    use PreviewUnavailable::*;
    let plugin = &id.plugin;
    let generation = routes
        .generation(plugin)
        .filter(|g| g.is_active())
        .ok_or(NotRunning)?;
    let spec = routes
        .plugin_spec(plugin)
        .filter(|spec| spec.policy.enabled)
        .ok_or(NotRunning)?;
    if !routes
        .prefs_capabilities(plugin)
        .is_some_and(|caps| caps.preview)
    {
        return Err(NotImplemented);
    }
    let channel = id.channel.to_string();
    // 与渠道编辑入口一致：只有缺少同名声明才采用隐含策略。
    let policy = spec
        .policy
        .channels
        .get(&id.channel)
        .copied()
        .or(match id.channel.as_ref() {
            DEFAULT_ACTIVITY_CHANNEL => Some(ChannelPolicy::DEFAULT_ACTIVITY),
            DEFAULT_ALERT_CHANNEL => Some(ChannelPolicy::DEFAULT_ALERT),
            _ => None,
        })
        .ok_or(NotImplemented)?;
    let request = match (purpose, policy) {
        (Purpose::Trial, ChannelPolicy::Alert { level, enabled }) => {
            let changes = spec
                .policy
                .overrides
                .get(&id.channel)
                .copied()
                .unwrap_or_default();
            if !changes.enabled.unwrap_or(enabled) {
                return Err(Failed("此提醒渠道已关闭".into()));
            }
            PreviewRequest::Alert {
                channel,
                level: changes.level.unwrap_or(level),
            }
        }
        (Purpose::Activity | Purpose::FirstActivity, ChannelPolicy::Activity { .. }) => {
            PreviewRequest::Activity { channel }
        }
        _ => return Err(NotImplemented),
    };
    Ok((generation.handle, request))
}

impl Preview {
    fn start(
        routes: &PluginRouter,
        channel: ChannelId,
        purpose: Purpose,
    ) -> Result<Self, PreviewUnavailable> {
        let (generation, request) = resolve(routes, &channel, purpose)?;
        let pending = routes
            .request_preview(&channel.plugin, request.clone())
            .map_err(|_| PreviewUnavailable::Failed("无法请求插件预览".into()))?;
        Ok(Self {
            channel,
            generation,
            request,
            purpose,
            pending,
        })
    }

    fn take(slot: &mut Option<Self>, routes: &PluginRouter) -> Option<(Self, PreviewOutcome)> {
        let reply = slot.as_mut()?.pending.try_take()?;
        // 一次性句柄在取回后仍处于有信号状态，必须立即移出下一次等待集合。
        let job = slot.take().expect("已取到当前请求的结果");
        let reply = match reply {
            // 不将 Lua 抛出的任意文本（可能含凭据草稿）复制到错误横幅。
            Err(PreviewUnavailable::Failed(_)) => Err(PreviewUnavailable::Failed(
                "插件预览失败，请查看运行与诊断".into(),
            )),
            Err(error) => Err(error),
            Ok(response) => {
                resolve(routes, &job.channel, job.purpose).and_then(|(generation, request)| {
                    // 试发期间可能发生重载、停用或等级变更，旧视图不能冒充新策略的结果。
                    if generation != job.generation {
                        Err(PreviewUnavailable::NotRunning)
                    } else if request != job.request {
                        Err(PreviewUnavailable::Failed(
                            "渠道策略已更新，请重新试发".into(),
                        ))
                    } else {
                        Ok(response)
                    }
                })
            }
        };
        Some((job, reply))
    }
}

impl Window {
    pub(super) fn select(&mut self, plugin: Option<Arc<str>>) {
        if self.selected != plugin {
            self.revoke();
            self.selected = plugin;
            // 同一批命令可以先选中插件再指定预览，首次同步不应撤销该请求。
            self.generation = self
                .selected
                .as_deref()
                .and_then(|id| self.runtime.routes.generation(id))
                .filter(|g| g.is_active())
                .map(|g| g.handle);
        }
    }

    fn revoke(&mut self) {
        // PrefsSession 析构先撤销旧页动作，再由原插件线程清理 Lua 草稿。
        self.session = None;
        self.state.session = None;
        self.state.preview = None;
        self.state.trial_error = None;
        self.activity = None;
        self.trial = None;
        self.preview_started = false;
        self.generation = None;
        self.settings_revision = 0;
    }

    pub(super) fn settings_applied(&mut self, revision: u64) {
        if revision == self.settings_revision {
            return;
        }
        self.settings_revision = revision;
        // 等插件线程处理完 Settings 才重新请求同一个 Activity，绝不自动重发 Alert。
        if let Some(job) = &self.activity {
            self.request(job.channel.clone(), job.purpose);
        } else if let Some((id, _)) = &self.state.preview {
            self.request(id.clone(), Purpose::Activity);
        }
    }

    pub(super) fn sync_selection(&mut self) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        let generation = self
            .runtime
            .routes
            .generation(&id)
            .filter(|g| g.is_active())
            .map(|g| g.handle);
        if self.generation != generation {
            self.revoke();
            self.generation = generation;
        }
        let Some(caps) = self.runtime.routes.prefs_capabilities(&id) else {
            return;
        };
        if caps.preferences && self.state.session.is_none() {
            self.sequence += 1;
            let mut session = Session {
                plugin: id.clone(),
                id: self.sequence,
                page: None,
                error: None,
            };
            match self.runtime.routes.open_preferences(&id) {
                Ok(Some(active)) => self.session = Some(active),
                Ok(None) | Err(_) => session.error = Some("无法加载插件偏好页".into()),
            }
            self.state.session = Some(session);
        }
        if let (Some(active), Some(session)) = (&self.session, &mut self.state.session) {
            while let Some(update) = active.try_take() {
                match update {
                    PrefsUpdate::Page(page) => {
                        session.page = Some(page);
                        session.error = None;
                    }
                    PrefsUpdate::NotImplemented => {
                        session.page = None;
                        session.error = Some("插件未提供动态偏好页".into());
                    }
                    PrefsUpdate::Failed(_) => {
                        // 失效回调与重建失败都保留上一有效页，避免回显 Lua 可能携带的输入。
                        session.error = Some("偏好页操作未完成，请重新确认后重试".into());
                    }
                    PrefsUpdate::Closed => {
                        self.revoke();
                        return;
                    }
                }
            }
        }
        if caps.preview && !self.preview_started {
            self.preview_started = true;
            if let Some(channel) = self.next_activity(&id, None) {
                self.request(channel, Purpose::FirstActivity);
            }
        }
    }

    fn next_activity(&self, plugin: &str, after: Option<&str>) -> Option<ChannelId> {
        let spec = self.runtime.routes.plugin_spec(plugin)?;
        let (id, _) = spec.policy.channels.iter().find(|(name, policy)| {
            after.is_none_or(|last| name.as_ref() > last)
                && matches!(policy, ChannelPolicy::Activity { .. })
        })?;
        Some(ChannelId::new(plugin, id))
    }

    pub(super) fn request(&mut self, id: ChannelId, purpose: Purpose) {
        let next = Preview::start(&self.runtime.routes, id.clone(), purpose);
        if purpose == Purpose::Trial {
            // 顶部试发独立于窗内预览，失败不能抢走 Activity 的视图和热刷新目标。
            self.state.trial_error = None;
            self.trial = match next {
                Ok(preview) => Some(preview),
                Err(error) => {
                    self.state.trial_error = Some((id, error));
                    None
                }
            };
            return;
        }
        self.preview_started = true;
        // 等待同一渠道的 Settings 热预览时，保留上一份真实视图，避免闪成空白。
        if self
            .state
            .preview
            .as_ref()
            .is_some_and(|(current, reply)| reply.is_err() || current != &id)
        {
            self.state.preview = None;
        }
        self.activity = match next {
            Ok(preview) => Some(preview),
            Err(error) => {
                self.state.preview = Some((id, Err(error)));
                None
            }
        };
    }

    pub(super) fn drain_previews(&mut self) {
        if let Some((job, reply)) = Preview::take(&mut self.activity, &self.runtime.routes) {
            if job.purpose == Purpose::FirstActivity
                && matches!(reply, Err(PreviewUnavailable::NotImplemented))
                && let Some(next) =
                    self.next_activity(&job.channel.plugin, Some(&job.channel.channel))
            {
                self.request(next, Purpose::FirstActivity);
            } else {
                self.state.preview = Some((job.channel, reply.map(Arc::new)));
            }
        }
        // 诊断快照可能先于旧请求到达，迟到的失败也不能写回新代。
        if let Some((job, reply)) = Preview::take(&mut self.trial, &self.runtime.routes)
            && self.state.plugins.iter().any(|p| {
                p.id == job.channel.plugin && p.generation == Some(job.generation) && p.preview
            })
        {
            let channel = job.channel;
            let sent = reply.and_then(|response| {
                let command = preview_alert(&channel.plugin, &channel.channel, response);
                self.controls
                    .ui
                    .send(Input::Command(command))
                    .map_err(|_| PreviewUnavailable::Failed("Island 已停止接收试发".into()))
            });
            if let Err(error) = sent {
                self.state.trial_error = Some((channel, error));
            }
        }
    }
}
