use super::{Command, Error, Factory, Signals, Snapshot, preview::Tile};
use crate::native::Apartment;
use gpui::{RenderImage, Window};
use island_core::{
    prefs::{PrefsNode as Node, store::Action},
    view::DecodedImage,
};
use std::{
    collections::HashMap,
    os::windows::io::AsRawHandle,
    sync::{Arc, Mutex, Weak, mpsc},
    thread::{self, JoinHandle},
};
use windows::Win32::{
    Foundation::{HANDLE, WAIT_FAILED},
    System::Threading::{INFINITE, WaitForMultipleObjects},
};

#[derive(Default)]
pub(super) struct Images(HashMap<(u64, u32, u32), Arc<RenderImage>>);

fn visit_media(nodes: &[Node], add: &mut impl FnMut(&DecodedImage)) {
    for node in nodes {
        match node.content() {
            Node::Image(item) | Node::Avatar(item) | Node::QrCode(item) => add(&item.source),
            Node::Stack { children, .. }
            | Node::Grid { children, .. }
            | Node::Card { children, .. }
            | Node::Tree { children, .. }
            | Node::Section { children, .. } => visit_media(children, add),
            Node::Row {
                trailing: Some(child),
                ..
            } => visit_media(std::slice::from_ref(child.as_ref()), add),
            _ => {}
        }
    }
}

impl Images {
    pub fn get(&self, image: &DecodedImage) -> Option<&Arc<RenderImage>> {
        self.0.get(&(image.source_hash, image.width, image.height))
    }

    pub fn replace(&mut self, next: Self, window: &mut Window) {
        for (key, image) in std::mem::replace(self, next).0 {
            if !self.0.get(&key).is_some_and(|new| Arc::ptr_eq(new, &image)) {
                let _ = window.drop_image(image);
            }
        }
    }

    // 截图可能有数百万像素；在服务线程转直通 BGRA，窗口只接收可绘制的帧。
    fn prepare(&self, snapshot: &Snapshot, visible: &[String]) -> Self {
        let store = &snapshot.store;
        let icons = snapshot.plugins.iter().filter_map(|p| p.image.as_ref());
        let cards = store
            .items
            .iter()
            .chain(&store.updates)
            .filter(|item| visible.contains(&item.id))
            .filter_map(|item| item.image.as_ref());
        let detail = store.detail.iter().flat_map(|item| {
            item.image
                .iter()
                .chain(item.screenshots.iter().filter_map(|s| s.image.as_ref()))
        });
        let mut next = Self::default();
        let mut add = |image: &DecodedImage| {
            let key = (image.source_hash, image.width, image.height);
            if let std::collections::hash_map::Entry::Vacant(slot) = next.0.entry(key)
                && let Some(frame) = self
                    .get(image)
                    .cloned()
                    .or_else(|| super::render_image(image.width, image.height, image.bgra.to_vec()))
            {
                slot.insert(frame);
            }
        };
        for image in icons.chain(cards).chain(detail) {
            add(image);
        }
        if let Some(page) = snapshot.session.as_ref().and_then(|s| s.page.as_deref()) {
            // 窗口切换标签不重新请求快照；草稿打开时只有子视图可见。
            if let Some(draft) = &page.subview {
                visit_media(&draft.children, &mut add);
            } else {
                for tab in &page.tabs {
                    visit_media(&tab.children, &mut add);
                }
            }
        }
        next
    }
}

#[derive(Default)]
struct Exchange {
    commands: Vec<Command>,
    sent: u64,
    last_action: u64,
    raster: Option<Vec<Weak<Tile>>>,
    latest: Option<(u64, Snapshot, Images)>,
    closed: bool,
}

pub(super) struct Service {
    data: Arc<Mutex<Exchange>>,
    wakes: Arc<Signals>,
    worker: Option<JoinHandle<()>>,
    pub monitor: Option<(i32, i32)>,
}

impl Service {
    pub fn start(factory: Arc<Factory>, wakes: Arc<Signals>) -> Result<Self, Error> {
        let data = Arc::<Mutex<Exchange>>::default();
        let shared = data.clone();
        let signals = wakes.clone();
        let (start, ready) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("Island preferences service".into())
            .spawn(move || {
                if let Err(error) = serve(factory, &shared, &signals, start) {
                    let mut slot = shared.lock().expect("preferences exchange");
                    slot.closed = true;
                    slot.commands.clear();
                    let snapshot = Snapshot {
                        error: Some(format!("偏好服务已停止：{error}").into()),
                        ..Default::default()
                    };
                    slot.latest = Some((slot.sent, snapshot, Images::default()));
                    drop(slot);
                    signals.notify();
                }
            })?;
        // 初始显示器在首份快照前交出，使窗口设备初始化与诊断、图像解码并行。
        Ok(Self {
            data,
            wakes,
            worker: Some(worker),
            monitor: ready.recv().unwrap_or_default(),
        })
    }

    pub fn take(&self) -> Option<(u64, Snapshot, Images)> {
        self.data
            .lock()
            .expect("preferences exchange")
            .latest
            .take()
    }

    pub fn rasterize(&self, missing: Vec<Weak<Tile>>) -> Result<(), Error> {
        // 仅保留当前排版的缺图集合；离开页面后空集合通知后台释放预览设备。
        self.data.lock().expect("preferences exchange").raster = Some(missing);
        self.wakes.service.signal()
    }

    pub fn action_after(&self, through: u64) -> bool {
        self.data.lock().expect("preferences exchange").last_action > through
    }

    pub fn send(&self, command: Command) -> Result<u64, Error> {
        let mut queue = self.data.lock().expect("preferences exchange");
        if queue.closed {
            return Err(Error::Check("偏好服务已停止，请重新打开窗口"));
        }
        // 连续滚动只保留最终视口；切页和离散操作是不可跨越的提交边界。
        if matches!(
            (queue.commands.last(), &command),
            (
                Some(Command::VisibleChannels(_)),
                Command::VisibleChannels(_)
            ) | (
                Some(Command::Store(Action::Visible(_))),
                Command::Store(Action::Visible(_))
            )
        ) {
            queue.commands.pop();
        } else if let (
            Some(Command::Setting {
                plugin: a, key: k, ..
            }),
            Command::Setting {
                plugin: b, key: l, ..
            },
        ) = (queue.commands.last(), &command)
            && a == b
            && k == l
        {
            queue.commands.pop();
        }
        if queue.commands.len() == 64 {
            return Err(Error::Check("偏好服务繁忙，操作未提交，请重试"));
        }
        queue.sent += 1;
        let serial = queue.sent;
        if matches!(command, Command::Action { .. }) {
            queue.last_action = serial;
        }
        queue.commands.push(command);
        drop(queue);
        self.wakes.service.signal()?;
        Ok(serial)
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.data.lock().expect("preferences exchange").closed = true;
        let _ = self.wakes.service.signal();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn serve(
    factory: Arc<Factory>,
    data: &Mutex<Exchange>,
    wakes: &Signals,
    start: mpsc::SyncSender<Option<(i32, i32)>>,
) -> Result<(), Error> {
    let _apartment = Apartment::init()?;
    let mut backend = factory();
    let _ = start.send(backend.monitor_point());
    let mut failure = None;
    let mut store_failure = None;
    let mut renderer = None;
    let mut images = Images::default();
    let mut visible = Vec::new();
    loop {
        // 取走整批命令时固定确认序号；处理期间新入队的编辑只能由下一份快照确认。
        let (commands, through, raster, closed) = {
            let mut slot = data.lock().expect("preferences exchange");
            (
                std::mem::take(&mut slot.commands),
                slot.sent,
                slot.raster.take(),
                slot.closed,
            )
        };
        if commands.iter().any(|c| {
            !matches!(
                c,
                Command::VisibleChannels(_)
                    | Command::Store(Action::Visible(_) | Action::Screenshot(_))
            )
        }) {
            failure = None;
        }
        for command in commands {
            let store = matches!(&command, Command::Store(action) if !action.quiet());
            if let Command::Store(Action::Visible(ids)) = &command {
                visible.clone_from(ids);
            }
            let result = match command {
                Command::Accessibility => {
                    crate::open_path("ms-settings:easeofaccess-visualeffects".as_ref())
                        .map_err(|err| err.to_string())
                }
                other => backend.command(other),
            };
            // 转交失败不能被同批或后到的无关错误覆盖，也不能误认上一次安装回执。
            if store {
                store_failure = result.err();
            } else if let Err(error) = result {
                failure = Some(Arc::from(error));
            }
        }
        // 关窗前的最后一次失焦仍须提交，服务析构随后释放选择及订阅。
        if closed {
            break;
        }
        if let Some(jobs) = raster {
            if jobs.is_empty() {
                renderer = None;
            }
            for job in jobs {
                if let Some(tile) = job.upgrade() {
                    tile.draw(&mut renderer);
                }
            }
        }
        let mut snapshot = backend.snapshot();
        if let Some(error) = &store_failure {
            Arc::make_mut(&mut snapshot.store).error = Some(error.clone());
        }
        if failure.is_some() {
            snapshot.error.clone_from(&failure);
        }
        images = images.prepare(&snapshot, &visible);
        let next_images = Images(images.0.clone());
        let mut slot = data.lock().expect("preferences exchange");
        // 合并未读快照时保留失败回执；紧跟错误的重建不能让窗口误判操作成功。
        if let Some((_, unread, _)) = &slot.latest {
            if snapshot.error.is_none() {
                snapshot.error.clone_from(&unread.error);
            }
            if let (Some(new), Some(old)) = (&mut snapshot.session, &unread.session)
                && new.id == old.id
                && new.error.is_none()
            {
                new.error.clone_from(&old.error);
            }
        }
        let previous = slot.latest.replace((through, snapshot, next_images));
        drop(slot);
        drop(previous);
        wakes.notify();

        let borrowed = backend.handles();
        let mut handles = vec![wakes.service.handle()];
        handles.extend(borrowed.iter().map(|h| HANDLE(h.as_raw_handle())));
        // SAFETY: 后端在等待期间被不可变借用；预览超时和撤销到期也由事件通知。
        if unsafe { WaitForMultipleObjects(&handles, false, INFINITE) } == WAIT_FAILED {
            return Err(windows::core::Error::from_thread().into());
        }
    }
    Ok(())
}
