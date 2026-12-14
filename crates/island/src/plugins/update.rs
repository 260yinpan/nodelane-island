//! 宿主升级独立于插件源。只检查和下载，安装由用户在资源管理器中发起。
#[cfg(test)]
mod tests;

use anyhow::{Context, Result, ensure};
use island::feed::public_file;
use island_core::prefs::window::{AppUpdate, Installer};
use island_script::{PluginRouter, package};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::Deserialize;
use std::{
    fs,
    io::Write,
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread,
    time::SystemTime,
};

const INDEX: &str = "https://island.nodelane.net/updates/latest.json";
const PUBLIC_KEY: &str = include_str!("../../update-key.hex");
const MAX_SETUP: u64 = 128 << 20;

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
    Ok(AppUpdate::Available(installer, release.notes))
}

pub(super) fn folder() -> Result<PathBuf> {
    let mut dir = PathBuf::from(std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA missing")?);
    ensure!(dir.is_absolute(), "本地数据目录不可用");
    for name in ["Island", "updates"] {
        dir.push(name);
        fs::create_dir_all(&dir)?;
        ensure!(fs::symlink_metadata(&dir)?.is_dir(), "更新目录不可用");
    }
    Ok(dir)
}

fn save(dir: &Path, installer: &Installer, bytes: &[u8]) -> Result<()> {
    ensure!(bytes.len() as u64 == installer.size, "安装包大小不符");
    ensure!(
        package::sha256(bytes).eq_ignore_ascii_case(&installer.sha256),
        "安装包 SHA-256 不符"
    );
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
        fs::write(
            temp.with_extension("part:Zone.Identifier"),
            b"[ZoneTransfer]\r\nZoneId=3\r\n",
        )?;
        fs::rename(&temp, dir.join(filename(&installer.version)))?;
        Ok(())
    })()
    .inspect_err(|_| {
        let _ = fs::remove_file(&temp);
    })
}

#[derive(Default)]
pub(super) struct Service(Arc<Mutex<AppUpdate>>);

impl Service {
    pub fn snapshot(&self) -> AppUpdate {
        self.0.lock().expect("app update").clone()
    }

    pub fn check(&self, routes: &PluginRouter) {
        self.start(routes, AppUpdate::Checking, || {
            let data = public_file(INDEX, 64 << 10).context("无法获取更新清单")?;
            parse(&data, env!("CARGO_PKG_VERSION"), PUBLIC_KEY)
        });
    }

    pub fn download(&self, routes: &PluginRouter, installer: Installer) -> Result<()> {
        ensure!(
            matches!(self.snapshot(), AppUpdate::Available(shown, _) if shown == installer),
            "版本已变化，请重新检查更新"
        );
        self.start(routes, AppUpdate::Downloading, move || {
            let bytes =
                public_file(&url(&installer.version), installer.size).context("无法下载安装包")?;
            save(&folder()?, &installer, &bytes)?;
            Ok(AppUpdate::Downloaded(installer.version))
        });
        Ok(())
    }

    fn start(
        &self,
        routes: &PluginRouter,
        pending: AppUpdate,
        work: impl FnOnce() -> Result<AppUpdate> + Send + 'static,
    ) {
        // 单次工作持有快照和事件源，不持有 Runtime；关偏好不取消，宿主退出不等网络。
        let mut state = self.0.lock().expect("app update");
        if state.busy() {
            return;
        }
        *state = pending;
        let result = self.0.clone();
        let routes = routes.clone();
        if let Err(error) = thread::Builder::new()
            .name("Island update".into())
            .spawn(move || {
                let next = work().unwrap_or_else(|e| AppUpdate::Failed(format!("{e:#}")));
                *result.lock().expect("app update") = next;
                routes.notify_diagnostics();
            })
        {
            *state = AppUpdate::Failed(format!("无法启动更新检查：{error}"));
        }
    }
}
