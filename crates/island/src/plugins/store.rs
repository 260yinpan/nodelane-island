//! 商店串行处理变更；网络、签名、解包及图片解码均在窗口服务之外进行。
mod assets;
mod release;
mod source;
#[cfg(test)]
mod tests;

use crate::config_writer::ConfigWriter;
use anyhow::{Context, Result, ensure};
use island::feed::{self, Feed};
use island_core::{
    prefs::store::{Action, Catalog, Item, Source, Status},
    view::DecodedImage,
};
use island_script::{
    PluginRouter, Supervisor,
    managed::{self, Mode, Record},
};
use release::{Candidate, select};
use source::Origin;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
};

pub(super) fn bootstrap(config: &ConfigWriter) -> Result<()> {
    let exe = std::env::current_exe()?;
    release::startup(
        &managed::root()?,
        exe.parent().context("程序目录不可用")?,
        config,
    )
}

// 随包初装和用户新装都只清除同 ID 的停用覆盖，保留设置和渠道；更新不调用。
fn enable_new(config: &ConfigWriter, id: &str) -> Result<()> {
    config
        .submit(vec![crate::config_writer::ConfigEdit::new(
            &["plugins", id, "enabled"],
            None,
            None,
        )])
        .context("插件已安装，启用设置写入失败")
}

enum Request {
    Action(Action),
    Sync,
    Stop,
}

#[derive(Default)]
struct Published {
    catalog: Arc<Catalog>,
    queued: usize,
}

#[derive(Default)]
struct Shared {
    published: Mutex<Published>,
    syncing: AtomicBool,
    stopping: AtomicBool,
}

pub(super) struct Service {
    shared: Arc<Shared>,
    tx: mpsc::SyncSender<Request>,
    thread: Option<JoinHandle<()>>,
}

impl Service {
    pub fn start(
        routes: &PluginRouter,
        config: &Arc<ConfigWriter>,
        supervisor: &Supervisor,
        bootstrap: Result<()>,
    ) -> Result<Self> {
        let mut state = State::new(routes, config, supervisor.refresher())?;
        let shared = state.shared.clone();
        let (tx, rx) = mpsc::sync_channel(64);
        let thread = thread::Builder::new()
            .name("Island plugin store".into())
            .spawn(move || {
                let _ = fs::create_dir_all(&state.cache);
                let result = state.sync().and_then(|_| {
                    state.publish(true, None);
                    state.check(false);
                    bootstrap
                });
                state.finish(result);
                while let Ok(request) = rx.recv() {
                    if state.shared.stopping.load(Ordering::Acquire) {
                        break;
                    }
                    match request {
                        Request::Stop => break,
                        Request::Sync => {
                            state.shared.syncing.store(false, Ordering::Release);
                            match state.sync() {
                                Ok(false) => continue,
                                Ok(true) => state.publish(false, None),
                                Err(e) if state.error.as_deref() != Some(&format!("{e:#}")) => {
                                    state.finish(Err(e))
                                }
                                Err(_) => {}
                            }
                        }
                        Request::Action(action) => {
                            let install = match &action {
                                Action::Install(t) => Some(t.clone()),
                                _ => None,
                            };
                            if !action.quiet() {
                                state
                                    .shared
                                    .published
                                    .lock()
                                    .expect("store snapshot")
                                    .queued -= 1;
                                state.error = None;
                                if let Some(ticket) = &install {
                                    state.install_errors.remove(ticket);
                                }
                                state.publish(true, install.as_deref());
                            }
                            let result = state.handle(action);
                            if let Some(ticket) = install {
                                let result = result.map_err(|e| format!("{e:#}"));
                                if let Err(error) = &result {
                                    state.install_errors.insert(ticket.clone(), error.clone());
                                }
                                state.last_install = Some((ticket, result));
                                state.publish(false, None);
                            } else {
                                state.finish(result);
                            }
                        }
                    }
                }
            })?;
        Ok(Self {
            shared,
            tx,
            thread: Some(thread),
        })
    }

    pub fn snapshot(&self) -> Arc<Catalog> {
        self.shared
            .published
            .lock()
            .expect("store snapshot")
            .catalog
            .clone()
    }

    pub fn send(&self, action: Action) -> Result<()> {
        let mut published = self.shared.published.lock().expect("store snapshot");
        let busy = !action.quiet();
        self.tx
            .try_send(Request::Action(action))
            .map_err(|_| anyhow::anyhow!("商店正忙，请稍后重试"))?;
        if busy {
            // 偏好服务确认的是转交序号。直到对应命令被消费，较早的快照都必须仍标为忙碌。
            published.queued += 1;
            Arc::make_mut(&mut published.catalog).busy = true;
        }
        Ok(())
    }

    pub fn sync(&self) {
        if !self.shared.syncing.swap(true, Ordering::AcqRel)
            && self.tx.try_send(Request::Sync).is_err()
        {
            self.shared.syncing.store(false, Ordering::Release);
        }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.shared.stopping.store(true, Ordering::Release);
        let _ = self.tx.try_send(Request::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Detail {
    selected: Candidate,
    local: Option<Vec<u8>>,
    item: Item,
}

struct State {
    routes: PluginRouter,
    refresh: Box<dyn Fn() + Send>,
    config: Arc<ConfigWriter>,
    shared: Arc<Shared>,
    root: PathBuf,
    cache: PathBuf,
    sources: Vec<Source>,
    origins: BTreeMap<String, Origin>,
    records: BTreeMap<String, Record>,
    query: Option<String>,
    filter: Option<String>,
    detail: Option<Detail>,
    icons: BTreeMap<String, Option<Arc<DecodedImage>>>,
    error: Option<String>,
    install_errors: BTreeMap<String, String>,
    last_install: Option<(String, Result<(), String>)>,
}

impl State {
    fn new(
        routes: &PluginRouter,
        config: &Arc<ConfigWriter>,
        refresh: impl Fn() + Send + 'static,
    ) -> Result<Self> {
        let root = managed::root()?;
        Ok(Self {
            refresh: Box::new(refresh),
            routes: routes.clone(),
            config: config.clone(),
            shared: Arc::default(),
            cache: root.with_file_name("store-cache"),
            root,
            sources: vec![],
            origins: BTreeMap::new(),
            records: BTreeMap::new(),
            query: None,
            filter: None,
            detail: None,
            icons: BTreeMap::new(),
            error: None,
            install_errors: BTreeMap::new(),
            last_install: None,
        })
    }

    fn records(&mut self) -> Result<bool> {
        let records = managed::scan(&self.root)?
            .into_iter()
            .map(|r| (r.id.clone(), r))
            .collect();
        if self.records == records {
            return Ok(false);
        }
        self.records = records;
        if let Some(detail) = &mut self.detail {
            let updated = detail.selected.item(self.records.get(&detail.item.id));
            if detail.item.status != Status::Conflict || updated.status == Status::Installed {
                detail.item.status = updated.status;
            }
            detail.item.installed = updated.installed;
            detail.item.error = updated.error;
        }
        Ok(true)
    }

    fn sync(&mut self) -> Result<bool> {
        let changed = self.records()?;
        let sources = source::load(&self.config)?;
        if sources == self.sources {
            return Ok(changed);
        }
        self.configure(sources);
        Ok(true)
    }

    fn configure(&mut self, sources: Vec<Source>) {
        let enabled = |url: &str| sources.iter().any(|s| s.enabled && s.url == url);
        if self.filter.as_deref().is_some_and(|url| !enabled(url)) {
            self.filter = None;
        }
        if self
            .detail
            .as_ref()
            .is_some_and(|d| !d.selected.source.url.is_empty() && !enabled(&d.selected.source.url))
        {
            self.detail = None;
        }
        self.origins.retain(|url, _| enabled(url));
        for source in sources.iter().filter(|s| s.enabled) {
            let origin = self
                .origins
                .entry(source.url.clone())
                .or_insert_with(|| Origin::new(&self.cache, source));
            for entry in origin.items.values_mut().flatten() {
                entry.source.clone_from(source);
            }
        }
        self.sources = sources;
    }

    fn filtered(&self) -> impl Iterator<Item = &Origin> {
        self.sources
            .iter()
            .filter(|s| self.filter.as_ref().is_none_or(|url| url == &s.url))
            .filter_map(|s| self.origins.get(&s.url))
    }

    fn selected(&self, id: &str, chosen: Option<&str>) -> Option<(&Candidate, Item)> {
        let candidates = self.filtered().filter_map(|o| o.candidates(id)).flatten();
        select(candidates, self.records.get(id), chosen)
    }

    fn publish(&self, busy: bool, ticket: Option<&str>) {
        let managed = self
            .records
            .values()
            .filter(|r| r.current.is_some())
            .map(|r| r.id.clone())
            .collect::<BTreeSet<_>>();
        let visible = self
            .filtered()
            .flat_map(|s| s.visible.iter())
            .collect::<BTreeSet<_>>();
        let decorate = |mut item: Item| {
            if let Some(image) = self.icons.get(&item.ticket) {
                item.image.clone_from(image);
            }
            if let Some(message) = self.install_errors.get(&item.ticket) {
                item.error = Some(message.clone());
            }
            if ticket == Some(&item.ticket) {
                item.status = Status::Busy;
            }
            item
        };
        let items = visible
            .iter()
            .filter_map(|id| self.selected(id, None))
            .map(|(_, i)| decorate(i))
            .collect();
        let updates = managed
            .iter()
            .filter_map(|id| self.selected(id, None))
            .filter(|(_, i)| matches!(i.status, Status::Update | Status::Conflict))
            .map(|(_, i)| decorate(i))
            .collect();
        let mut catalog = Catalog {
            sources: self.sources.clone(),
            offline: self
                .origins
                .iter()
                .filter_map(|(url, o)| Some((url.clone(), o.error.clone()?)))
                .collect(),
            check_errors: self
                .filtered()
                .flat_map(|o| o.lookup_errors.values().cloned())
                .collect(),
            filter: self.filter.clone(),
            items,
            updates,
            managed,
            detail: self.detail.as_ref().map(|d| decorate(d.item.clone())),
            last_install: self.last_install.clone(),
            more: self.query.is_some() && self.filtered().any(|o| o.more),
            busy,
            error: self.error.clone(),
        };
        let mut published = self.shared.published.lock().expect("store snapshot");
        catalog.busy |= published.queued > 0;
        published.catalog = Arc::new(catalog);
        drop(published);
        self.routes.notify_diagnostics();
    }

    fn finish(&mut self, result: Result<()>) {
        if let Err(e) = result {
            self.error = Some(format!("{e:#}"));
        }
        self.publish(false, None);
    }

    fn check(&mut self, more: bool) {
        let shared = &self.shared;
        let keep = || !shared.stopping.load(Ordering::Acquire);
        let query = self.query.as_deref();
        // 每个源仅一个在途查询。慢源与离线源不阻塞其他源的连接。
        thread::scope(|scope| {
            for (url, origin) in &mut self.origins {
                if self.filter.as_ref().is_some_and(|s| s != url) {
                    continue;
                }
                let source = self
                    .sources
                    .iter()
                    .find(|s| &s.url == url)
                    .expect("enabled source");
                let records = &self.records;
                scope.spawn(move || origin.refresh(source, records, query, more, keep));
            }
        });
        if more {
            let error = self
                .filtered()
                .filter(|o| o.more)
                .find_map(|o| o.error.clone());
            self.error = error;
        }
    }

    fn download(&self, candidate: &Candidate) -> Result<()> {
        let r = &candidate.package.release;
        // 一次安装只请求选定源，直接把该源的失败原因交给用户。
        let origin = self
            .origins
            .get(&candidate.source.url)
            .context("插件源已停用")?;
        let feed = origin.feed.as_ref().context("插件源离线，请刷新")?;
        let bytes = feed
            .download(&r.id, &r.version)
            .with_context(|| format!("从「{}」下载失败", candidate.source.name))?;
        self.apply_package(candidate, &bytes)
    }

    fn apply_package(&self, c: &Candidate, bytes: &[u8]) -> Result<()> {
        let id = &c.package.release.id;
        if !c.install(&self.root, bytes, Mode::Manual)? {
            return Ok(());
        }
        let enabled = if self.records.get(id).is_none_or(|r| r.current.is_none()) {
            enable_new(&self.config, id)
        } else {
            Ok(())
        };
        // 在线安装和本地导入共用热重载；是否启动由现有启用与隔离策略决定。
        (self.refresh)();
        enabled
    }

    fn install(&mut self, ticket: &str) -> Result<()> {
        let result = if self
            .detail
            .as_ref()
            .is_some_and(|d| d.item.ticket == ticket && d.local.is_some())
        {
            self.records()?;
            let detail = self.detail.as_ref().expect("已确认本地包详情");
            let c = &detail.selected;
            ensure!(
                matches!(
                    c.item(self.records.get(&detail.item.id)).status,
                    Status::Install | Status::Update
                ),
                "此包无法安装"
            );
            self.apply_package(c, detail.local.as_deref().expect("local import"))
        } else {
            self.sync()?;
            let chosen = self
                .detail
                .as_ref()
                .filter(|d| d.item.ticket == ticket)
                .and_then(|d| d.item.selected_url.as_deref());
            let id = self
                .filtered()
                .flat_map(|o| o.items.values().flatten())
                .find(|c| c.ticket == ticket)
                .map(|c| c.package.release.id.as_str())
                .context("发行信息已变化，请刷新")?;
            let (candidate, item) = self
                .selected(id, chosen)
                .context("发行信息已变化，请刷新")?;
            ensure!(
                item.ticket == ticket && matches!(item.status, Status::Install | Status::Update),
                "请重新选择安装来源"
            );
            self.download(candidate)
        };
        self.records()?;
        result
    }

    fn edit_sources(&mut self, edit: impl FnOnce(&mut Vec<Source>) -> Result<()>) -> Result<()> {
        let sources = source::edit(&self.config, edit)?;
        self.configure(sources);
        self.publish(true, None);
        self.check(false);
        Ok(())
    }

    fn open(&mut self, candidate: Candidate, mut item: Item, local: Option<Vec<u8>>) {
        let feed = self
            .origins
            .get(&candidate.source.url)
            .and_then(|o| o.feed.as_ref());
        item.readme = assets::readme(&candidate, feed, local.as_deref());
        if candidate.package.release.store.icon.is_some() {
            item.image = assets::image(&self.cache, &candidate, feed, local.as_deref(), None).ok();
        }
        self.detail = Some(Detail {
            selected: candidate,
            local,
            item,
        });
    }

    fn screenshot(&mut self, index: usize) {
        let Some(detail) = self.detail.as_mut() else {
            return;
        };
        let shots = &mut detail.item.screenshots;
        let Some(shot) = shots.get(index) else {
            return;
        };
        if shot.image.is_some() {
            return;
        }
        // 画廊只显示一张图。翻页复用已验签的磁盘缓存，不让多张 64 MiB 原图在两进程常驻。
        for shot in shots.iter_mut() {
            shot.image = None;
        }
        let shot = &mut shots[index];
        shot.image = assets::image(&self.cache, &detail.selected, None, None, Some(index)).ok();
        shot.failed = shot.image.is_none();
    }

    fn icons(&mut self, ids: Vec<String>) {
        let mut visible = BTreeMap::new();
        for id in ids {
            let Some((candidate, _)) = self.selected(&id, None) else {
                continue;
            };
            if candidate.package.release.store.icon.is_none()
                || self.shared.stopping.load(Ordering::Acquire)
            {
                continue;
            }
            let image = self
                .icons
                .get(&candidate.ticket)
                .cloned()
                .unwrap_or_else(|| {
                    let feed = self
                        .origins
                        .get(&candidate.source.url)
                        .and_then(|o| o.feed.as_ref());
                    assets::image(&self.cache, candidate, feed, None, None).ok()
                });
            visible.insert(candidate.ticket.clone(), image);
        }
        self.icons = visible;
    }

    fn handle(&mut self, action: Action) -> Result<()> {
        match action {
            Action::SaveSource {
                previous,
                mut source,
            } => self.edit_sources(|sources| {
                source.name = source.name.trim().to_owned();
                source.url = feed::normalize(&source.url)?;
                ensure!(!source.name.is_empty(), "请填写插件源名称");
                ensure!(
                    !sources
                        .iter()
                        .any(|s| s.url == source.url && Some(&s.url) != previous.as_ref()),
                    "该插件源已存在"
                );
                Feed::connect(&source.url).context("连接测试失败")?;
                if let Some(url) = previous {
                    *sources
                        .iter_mut()
                        .find(|s| s.url == url)
                        .context("插件源已移除")? = source;
                } else {
                    sources.push(source);
                }
                Ok(())
            })?,
            Action::RemoveSource(url) => self.edit_sources(|sources| {
                let index = sources
                    .iter()
                    .position(|s| s.url == url)
                    .context("插件源已移除")?;
                sources.remove(index);
                Ok(())
            })?,
            Action::EnableSource(url, enabled) => self.edit_sources(|sources| {
                sources
                    .iter_mut()
                    .find(|s| s.url == url)
                    .context("插件源已移除")?
                    .enabled = enabled;
                Ok(())
            })?,
            Action::Discover(query) => {
                self.sync()?;
                self.query = Some(query.trim().to_owned());
                self.check(false);
            }
            Action::Refresh => {
                self.sync()?;
                self.check(false);
            }
            Action::Filter(url) => {
                ensure!(
                    url.as_ref().is_none_or(|u| self.origins.contains_key(u)),
                    "该插件源未启用"
                );
                self.filter = url;
                self.check(false);
            }
            Action::More => self.check(true),
            Action::Detail(id) => self.details(id, None)?,
            Action::Choose { id, url } => self.details(id, Some(url))?,
            Action::CloseDetail => self.detail = None,
            Action::Visible(ids) => self.icons(ids),
            Action::Screenshot(i) => self.screenshot(i),
            Action::Import(path) => {
                self.detail = None;
                let bytes = island_script::package::read_file(&path)?;
                let name = path
                    .file_name()
                    .context("缺少插件包文件名")?
                    .to_string_lossy();
                let candidate = Candidate::local(&bytes, &name)?;
                let item = candidate.item(self.records.get(&candidate.package.release.id));
                self.open(candidate, item, Some(bytes));
            }
            Action::Install(ticket) => self.install(&ticket)?,
            Action::Uninstall(id) => {
                ensure!(
                    self.records.get(&id).is_some_and(|r| r.current.is_some()),
                    "插件未安装"
                );
                managed::uninstall(&self.root, &id)?;
                self.detail = None;
                (self.refresh)();
                self.records()?;
            }
        }
        Ok(())
    }

    fn details(&mut self, id: String, chosen: Option<String>) -> Result<()> {
        let record = self.records.get(&id);
        if let Some((candidate, item)) = self.selected(&id, chosen.as_deref()) {
            self.open(candidate.clone(), item, None);
        } else {
            let release = record
                .and_then(|r| r.current.as_ref())
                .context("插件已不在所选源中")?;
            let candidate = Candidate::saved(release)?;
            let item = candidate.item(record);
            self.open(candidate, item, None);
        }
        Ok(())
    }
}
