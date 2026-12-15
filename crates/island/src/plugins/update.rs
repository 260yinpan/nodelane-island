//! 宿主升级独立于插件源。启动只检查，下载和安装分别由用户确认，关偏好不影响下载。
#[cfg(test)]
mod tests;

use anyhow::{Context, Result, ensure};
use island::feed::{public_download, public_file};
use island_core::{
    activity::{ExpandedSize, ExpandedViews, HostCommand},
    prefs::window::{AppUpdate, Installer, UpdateStage},
    stage::Input,
    view::{Align, Color, Size, Stack, TextStyle, View, ViewKind, Width},
};
use island_script::package;
use island_win::{
    InputSender, launch_and_wait_ready, named_objects::Event, registry::CurrentUserKey,
};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::Deserialize;
use std::{
    fs,
    io::{Read, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, mpsc},
    thread,
    time::{Duration, Instant, SystemTime},
};

const INDEX: &str = "https://island.nodelane.net/updates/latest.json";
const PUBLIC_KEY: &str = include_str!("../../update-key.hex");
const MAX_SETUP: u64 = 128 << 20;
const ZONE: &[u8] = b"[ZoneTransfer]\r\nZoneId=3\r\n";
// 插件 ID 不含 NUL，宿主按钮不会与任何诊断目标重名。
pub(super) const ACTION: &str = "\0island/update/";

fn about_button(text: &str) -> View {
    let arrow = View::symbol_with("ChevronRight", Some(12.), None);
    let label = View::hstack(6., vec![View::text(text, TextStyle::Metric), arrow]);
    let mut button = View::accent_button(label, Color::rgb(0x1569E0)).key(ACTION);
    button.common.frame.width = Width::Fill;
    button.common.frame.min.width = 92.;
    button
}

fn ready_alert(setup: &Installer) -> HostCommand {
    let message = format!("v{} 已下载并验证", setup.version);
    island_script::host_alert(
        &format!("{ACTION}{}", setup.version),
        ExpandedViews {
            center: Some(View::text(&message, TextStyle::Title)),
            bottom: Some(about_button("选择更新时间")),
            ..Default::default()
        },
    )
}

fn announcement(setup: &Installer, notes: &str) -> HostCommand {
    use TextStyle::{Label, Metric, Subtitle, Title};
    let column = |spacing, children| {
        View::new(ViewKind::VStack(Stack {
            spacing,
            align: Align::Start,
            children,
        }))
    };
    let version = format!("v{}  →  v{}", env!("CARGO_PKG_VERSION"), setup.version);
    let size = format!("{:.1} MiB", setup.size as f64 / 1048576.);
    // 岛上只展示两行摘要，保留原始换行和完整说明供「关于」查看。
    let summary = notes.split_whitespace().collect::<Vec<_>>().join(" ");
    let summary = if summary.is_empty() {
        "请前往「关于」下载更新，下载完成后可选择安装时间。"
    } else {
        &summary
    };
    let mut body = View::text_with(summary, Subtitle, Some(Color::rgb(0xD6D6DE)), None);
    if let ViewKind::Text(text) = &mut body.kind {
        text.lines = 2;
    }
    // 普通按钮自动结束 Alert；只有带动作 Key 的主按钮才打开偏好窗口。
    let later = View::button(View::text("暂不更新", Label)).frame(Some(112.), None);
    let logo = island_script::decode_image(
        include_bytes!("../../update.png"),
        Some(Size::new(56., 56.)),
    )
    .map(|image| View::image(image, None, Some(0.)))
    .unwrap_or_else(|_| View::symbol("Sync"));
    let actions = View::hstack(10., vec![later, about_button("查看更新")]);
    let title = View::text("NodeLane Island 更新", Title);
    let version = View::text_with(&version, Subtitle, Some(Color::rgb(0x77BDFF)), None);
    let download = View::symbol_with("Download", Some(14.), Some(Color::ACCENT_DEFAULT));
    let expanded = ExpandedViews {
        size: ExpandedSize::L,
        leading: Some(logo),
        center: Some(column(2., vec![title, version])),
        trailing: Some(View::hstack(6., vec![download, View::text(&size, Metric)])),
        bottom: Some(column(0., vec![body, View::spacer(0.), actions])),
        ..Default::default()
    };
    island_script::host_alert(&format!("{ACTION}{}", setup.version), expanded)
}

fn filename(version: &str) -> String {
    format!("Island-{version}-windows-x64-setup.exe")
}

fn url(version: &str) -> String {
    format!(
        "https://island.nodelane.net/releases/{version}/{}",
        filename(version)
    )
}

#[derive(Deserialize)]
struct Manifest {
    schema: u32,
    channel: String,
    // 只有显式的 null 表示尚未首发，缺字段是无效响应。
    #[serde(deserialize_with = "Option::deserialize")]
    latest: Option<Release>,
}

#[derive(Deserialize)]
struct Release {
    version: String,
    published_at: String,
    notes: String,
    targets: Targets,
}

#[derive(Deserialize)]
struct Targets {
    #[serde(rename = "windows-x64")]
    setup: Setup,
}

#[derive(Deserialize)]
struct Setup {
    url: String,
    size: u64,
    sha256: String,
    signature: String,
}

fn hex<const N: usize>(text: &str) -> Result<[u8; N]> {
    ensure!(
        text.len() == 2 * N && text.bytes().all(|b| b.is_ascii_hexdigit()),
        "更新清单中的十六进制字段无效"
    );
    Ok(std::array::from_fn(|i| {
        u8::from_str_radix(&text[2 * i..2 * i + 2], 16).expect("已验证十六进制字节")
    }))
}

fn parse(bytes: &[u8], current: &str, key: &str) -> Result<AppUpdate> {
    let manifest: Manifest = serde_json::from_slice(bytes).context("更新清单格式无效")?;
    ensure!(
        manifest.schema == 1 && manifest.channel == "stable",
        "不支持的更新协议或渠道"
    );
    let Some(release) = manifest.latest else {
        return Ok(AppUpdate::Unpublished);
    };
    let version = release.version;
    let number = package::version(&version)?;
    ensure!(
        release
            .published_at
            .parse::<toml::value::Datetime>()
            .is_ok_and(|d| d.offset.is_some()),
        "发布时间无效"
    );
    let setup = release.targets.setup;
    // 完整匹配规范地址，同时锁定 HTTPS、同源、版本目录和文件名，不接受 URL 别名。
    ensure!(
        number.iter().all(|&n| n <= u16::MAX.into())
            && setup.url == url(&version)
            && (1..=MAX_SETUP).contains(&setup.size),
        "安装包地址、版本或大小无效"
    );
    hex::<32>(&setup.sha256)?;
    // 与 scripts/update-manifest.py 共用紧凑 UTF-8 JSON 数组，签名不依赖对象键顺序。
    let message = serde_json::to_vec(&(
        "app",
        1,
        "stable",
        &version,
        release.published_at,
        &release.notes,
        "windows-x64",
        setup.url,
        setup.size,
        &setup.sha256,
    ))?;
    UnparsedPublicKey::new(&ED25519, hex::<32>(key.trim())?)
        .verify(&message, &hex::<64>(&setup.signature)?)
        .map_err(|_| anyhow::anyhow!("更新清单签名无效"))?;
    if number <= package::version(current)? {
        return Ok(AppUpdate::Current);
    }
    let installer = Installer {
        version,
        size: setup.size,
        sha256: setup.sha256,
    };
    Ok(AppUpdate::Available(
        installer,
        release.notes.into(),
        UpdateStage::Offered,
    ))
}

pub(super) fn folder(publishing: bool) -> Result<(PathBuf, [fs::File; 2])> {
    let base = PathBuf::from(std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA missing")?);
    ensure!(base.is_absolute(), "本地数据目录不可用");
    // Shell 会再次按路径打开文件，故从本机数据根逐层锁到安装程序接手。
    let root = base.join("Island");
    fs::create_dir_all(&root)?;
    let island = package::lock_directory(&root, false)?;
    let dir = root.join("updates");
    fs::create_dir_all(&dir)?;
    let updates = package::lock_directory(&dir, publishing)?;
    Ok((dir, [island, updates]))
}

fn newer_than_record(bytes: &[u8], version: &str) -> Result<bool> {
    let next = package::version(version)?;
    let last = str::from_utf8(bytes)
        .ok()
        .and_then(|s| package::version(s).ok());
    Ok(last.is_none_or(|v| v < next))
}

fn should_notify(dir: &Path, version: &str) -> Result<bool> {
    let last = crate::config_writer::read_file(&dir.join("notified"))?;
    newer_than_record(last.as_deref().unwrap_or_default(), version)
}

pub(super) fn mark_notified(dir: &Path, version: &str) -> Result<bool> {
    // 只记最高已提醒版本，清单回退也不重复打扰。
    crate::config_writer::update_file(&dir.join("notified"), |bytes| {
        Ok(newer_than_record(bytes, version)?.then(|| version.to_owned()))
    })
}

fn verify(installer: &Installer, bytes: &[u8]) -> Result<()> {
    ensure!(bytes.len() as u64 == installer.size, "安装包大小不符");
    ensure!(
        package::sha256(bytes).eq_ignore_ascii_case(&installer.sha256),
        "安装包 SHA-256 不符"
    );
    Ok(())
}

fn save(dir: &Path, installer: &Installer, bytes: &[u8]) -> Result<()> {
    verify(installer, bytes)?;
    // 写完并保留 Windows 的 Internet 来源标记后才发布 .exe；失败不覆盖已有文件。
    // 异常退出的残片即使遇到 PID 复用也不阻断下一次下载，不覆盖来源不明的旧文件。
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)?
        .as_nanos();
    let temp = dir.join(format!(".island-{}-{stamp}.part", std::process::id()));
    let mut file = fs::File::options()
        .write(true)
        .create_new(true)
        .share_mode(0)
        .open(&temp)?;
    (|| -> Result<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::write(temp.with_extension("part:Zone.Identifier"), ZONE)?;
        fs::rename(&temp, dir.join(filename(&installer.version)))?;
        Ok(())
    })()
    .inspect_err(|_| {
        let _ = fs::remove_file(&temp);
    })
}

pub(super) fn installation() -> Result<Option<PathBuf>> {
    let exe = std::env::current_exe()?;
    let dir = exe.parent().context("找不到程序目录")?;
    let key = CurrentUserKey::new(
        r"Software\Microsoft\Windows\CurrentVersion\Uninstall\NodeLane.Island_is1",
    )?;
    // 首启和应用升级只适用于当前用户通过安装程序安装的 Island。
    Ok((exe
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("island.exe"))
        && key.string_eq_ignore_case("Inno Setup: App Path", dir.as_os_str())?)
    .then(|| dir.to_owned()))
}

fn verified_file(path: &Path, installer: &Installer) -> Result<[fs::File; 2]> {
    let (mut file, size) = package::lock_file(path)?.context("安装包路径无效")?;
    ensure!(size == installer.size, "安装包大小不符");
    let mut bytes = Vec::with_capacity(installer.size as usize);
    file.read_to_end(&mut bytes)?;
    verify(installer, &bytes)?;
    // 来源标记是独立数据流，需要单独锁到 Shell 完成检查。
    let (mut zone, _) =
        package::lock_file(&path.with_extension("exe:Zone.Identifier"))?.context("来源标记无效")?;
    bytes.clear();
    (&mut zone)
        .take(ZONE.len() as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes == ZONE, "安装包来源标记已改变");
    Ok([file, zone])
}

pub(super) fn launch(installer: &Installer, restart: bool) -> Result<()> {
    // 退出时安装可能距下载已有数小时，两种入口都必须重新锁定并验证。
    let (updates, _locks) = folder(false)?;
    let path = updates.join(filename(&installer.version));
    let _file = verified_file(&path, installer).context("更新文件已改变，请重试")?;
    let dir = installation()?.context("找不到 NodeLane Island 的安装位置")?;
    // 重试须有自己的握手事件，上一轮超时后的迟到信号不能令宿主退出。
    let attempt = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)?
        .as_nanos();
    let id = format!("{}.{attempt}", std::process::id());
    let ready = Event::auto_reset(Some(&format!(r"Local\Island.Update.{id}")))?;
    let args = format!(
        r#"/SILENT /NORESTART /NOCLOSEAPPLICATIONS /ISLANDUPDATE={id} /ISLANDRESTART={} /DIR="{}""#,
        u8::from(restart),
        dir.to_str().context("无法识别安装路径")?
    );
    Ok(launch_and_wait_ready(&path, &args, &ready)?)
}

type Job = Box<dyn FnOnce(&Service) -> Result<()> + Send>;

#[derive(Default)]
struct State {
    update: AppUpdate,
    epoch: u64,
    workers: u8,
    queued: Option<Job>,
}

impl State {
    fn stage(&mut self, installer: &Installer) -> Result<&mut UpdateStage> {
        if let AppUpdate::Available(shown, _, stage) = &mut self.update
            && shown == installer
        {
            return Ok(stage);
        }
        anyhow::bail!("版本已变化，请重新检查更新")
    }

    fn begin_download(&mut self, installer: &Installer) -> Result<u64> {
        let id = self.epoch + 1;
        let stage = self.stage(installer)?;
        ensure!(*stage == UpdateStage::Offered, "下载状态已变化");
        *stage = UpdateStage::Downloading {
            id,
            received: 0,
            bytes_per_second: 0,
        };
        self.epoch = id;
        Ok(id)
    }

    fn downloading(&mut self, id: u64) -> Option<&mut UpdateStage> {
        if let AppUpdate::Available(_, _, stage) = &mut self.update
            && matches!(stage, UpdateStage::Downloading { id: current, .. } if *current == id)
        {
            return Some(stage);
        }
        None
    }

    fn ready(&mut self, installer: &Installer) -> Result<&mut UpdateStage> {
        let stage = self.stage(installer)?;
        ensure!(
            matches!(stage, UpdateStage::Ready | UpdateStage::OnExit),
            "更新尚未下载完成"
        );
        Ok(stage)
    }
}

pub(super) struct Service {
    state: Mutex<State>,
    // 下载进度单独唤醒偏好，避免每个采样点都重建插件诊断和同步商店。
    pub changed: Event,
}

impl Service {
    pub fn new() -> Result<Arc<Self>> {
        let update = match installation() {
            Ok(Some(_)) => AppUpdate::Idle,
            _ => AppUpdate::Disabled,
        };
        Ok(Arc::new(Self {
            state: Mutex::new(State {
                update,
                ..Default::default()
            }),
            changed: Event::auto_reset(None)?,
        }))
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("app update")
    }

    pub fn snapshot(&self) -> AppUpdate {
        self.lock().update.clone()
    }

    pub fn check(self: &Arc<Self>, startup: Option<InputSender>) {
        let mut state = self.lock();
        if matches!(state.update, AppUpdate::Disabled | AppUpdate::Available(..))
            || state.update.busy()
        {
            return;
        }
        state.update = AppUpdate::Checking;
        self.start(&mut state, move |service| {
            let data = public_file(INDEX, 64 << 10).context("无法获取更新清单")?;
            let mut update = parse(&data, env!("CARGO_PKG_VERSION"), PUBLIC_KEY)?;
            if let AppUpdate::Available(setup, notes, stage) = &mut update
                && let Ok((dir, _locks)) = folder(false)
            {
                // 未选择安装或系统提示取消后可复用已验证的包，不沿用上次的安装决定。
                if verified_file(&dir.join(filename(&setup.version)), setup).is_ok() {
                    *stage = UpdateStage::Ready;
                }
                // 全屏、暂停或排队过期都不算看过；首帧回执交给宿主后台写入。
                if let Some(ui) = startup
                    && should_notify(&dir, &setup.version).unwrap_or(false)
                {
                    let alert = if *stage == UpdateStage::Ready {
                        ready_alert(setup)
                    } else {
                        announcement(setup, notes)
                    };
                    ui.send(Input::Command(alert))?;
                }
            }
            service.lock().update = update;
            Ok(())
        });
    }

    pub fn download(self: &Arc<Self>, installer: Installer, ui: InputSender) -> Result<()> {
        let mut state = self.lock();
        let id = state.begin_download(&installer)?;
        self.start(&mut state, move |service| {
            public_download(&url(&installer.version), installer.size)
                .and_then(|reader| service.receive(id, &installer, reader))
                .context("无法下载更新")?;
            // 关窗后仍能从岛上直达「关于」。提醒被压制不影响已下载状态。
            let _ = ui.send(Input::Command(ready_alert(&installer)));
            Ok(())
        });
        Ok(())
    }

    fn receive(&self, id: u64, installer: &Installer, mut reader: impl Read) -> Result<()> {
        let mut bytes = Vec::new();
        let mut chunk = [0; 64 * 1024];
        let mut sample = Instant::now();
        let mut previous = 0;
        loop {
            ensure!(self.lock().epoch == id, "下载已取消");
            let n = reader.read(&mut chunk)?;
            if n == 0 {
                break;
            }
            bytes.extend_from_slice(&chunk[..n]);
            // 按数据到达节流，不为进度安排轮询或额外的定时唤醒。
            let elapsed = sample.elapsed();
            if elapsed >= Duration::from_millis(250) {
                let received = bytes.len() as u64;
                *self.lock().downloading(id).context("下载已取消")? = UpdateStage::Downloading {
                    id,
                    received,
                    bytes_per_second: ((received - previous) as f64 / elapsed.as_secs_f64()) as u64,
                };
                previous = received;
                sample = Instant::now();
                self.changed.signal()?;
            }
        }
        // 和取消共用同一把锁；只有先到达文件末尾的本次下载才能发布安装包。
        *self.lock().downloading(id).context("下载已取消")? = UpdateStage::Verifying;
        self.changed.signal()?;
        save(&folder(true)?.0, installer, &bytes)?;
        *self.lock().stage(installer)? = UpdateStage::Ready;
        Ok(())
    }

    pub fn cancel(&self, id: u64) {
        let mut state = self.lock();
        if let Some(stage) = state.downloading(id) {
            *stage = UpdateStage::Offered;
            // 立即允许重试，仍在同步网络调用中的旧任务不能覆盖新状态。
            state.epoch += 1;
            state.queued = None;
        }
    }

    pub fn schedule(&self, installer: &Installer, enabled: bool) -> Result<()> {
        *self.lock().ready(installer)? = if enabled {
            UpdateStage::OnExit
        } else {
            UpdateStage::Ready
        };
        Ok(())
    }

    pub fn deferred(&self) -> Option<Installer> {
        match self.snapshot() {
            AppUpdate::Available(installer, _, UpdateStage::OnExit) => Some(installer),
            _ => None,
        }
    }

    pub fn install(
        self: &Arc<Self>,
        installer: Installer,
        ui: InputSender,
        drained: mpsc::Receiver<()>,
    ) -> Result<()> {
        let mut state = self.lock();
        state.ready(&installer)?;
        state.update = AppUpdate::Installing;
        self.start(&mut state, move |_| {
            // Inno 给宿主的退出时间有限，只有确认立即重启后才排空商店。
            drained.recv().context("插件商店已停止")?;
            launch(&installer, true)?;
            Ok(ui.quit()?)
        });
        Ok(())
    }

    fn start(
        self: &Arc<Self>,
        state: &mut State,
        work: impl FnOnce(&Self) -> Result<()> + Send + 'static,
    ) {
        // 允许一次立即重试。若两次取消都卡在同步读取，只保留最新请求，
        // 复用先返回的线程，避免慢网下反复取消堆积线程、连接与安装包缓存。
        let mut job: Job = Box::new(work);
        if state.workers == 2 {
            state.queued = Some(job);
            return;
        }
        state.workers += 1;
        let service = self.clone();
        let mut epoch = state.epoch;
        if let Err(error) = thread::Builder::new()
            .name("Island update".into())
            .spawn(move || {
                loop {
                    let current = service.lock().epoch == epoch;
                    let result = if current { job(&service) } else { Ok(()) };
                    let mut state = service.lock();
                    if state.epoch == epoch {
                        if let Err(error) = result {
                            state.update = AppUpdate::Failed(format!("{error:#}"));
                        }
                        let _ = service.changed.signal();
                    }
                    let Some(next) = state.queued.take() else {
                        state.workers -= 1;
                        return;
                    };
                    job = next;
                    epoch = state.epoch;
                }
            })
        {
            state.workers -= 1;
            state.update = AppUpdate::Failed(format!("无法启动更新任务：{error}"));
        }
    }
}
