//! ZIP 版只管理发行清单列出的文件，不假定整个解压目录归 Island 所有。
use super::{attempt, bundled_plugin, folder, hex, host_dir, publish, registered};
use anyhow::{Context, Result, ensure};
use island_core::prefs::window::Installer;
use island_script::package;
use island_win::{launch_and_wait_ready, named_objects::create_named_mutex};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path, PathBuf, Prefix},
};

pub const UPDATER: &str = "island-updater.exe";
pub const PENDING: &str = ".island-update";
pub const MUTEX: &str = r"Local\Island.ZipUpdate";
pub const MANIFEST: &str = "manifest.json";
pub const MAX_MANIFEST: u64 = 256 << 10;
pub const MAX_FILE: u64 = 128 << 20;
const REQUIRED: &[&str] = &[
    "island.exe",
    "island-preferences.exe",
    UPDATER,
    "lua51.dll",
    "vcruntime140.dll",
    "THIRD-PARTY-NOTICES.txt",
];

#[derive(Deserialize)]
pub struct Distribution {
    pub version: String,
    pub sha256: BTreeMap<String, String>,
    pub signer: String,
    app_signature: Option<String>,
    layout: u32,
    target: String,
    distribution: String,
}

fn crt(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".dll") else {
        return false;
    };
    ["vcruntime", "msvcp", "concrt", "vccorlib", "vcomp"]
        .iter()
        .any(|prefix| {
            stem.strip_prefix(prefix).is_some_and(|suffix| {
                suffix.starts_with(|c: char| c.is_ascii_digit())
                    && suffix
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            })
        })
}

impl Distribution {
    fn verify_signer(&self, key: &str) -> Result<()> {
        if self.signer != "UNSIGNED" {
            ensure!(self.app_signature.is_none(), "ZIP 发行签名标识冲突");
            hex::<20>(&self.signer).context("ZIP 发行签名标识无效")?;
            return Ok(());
        }
        // 无 Windows 证书时仅接受应用签名的正式 ZIP。用独立前缀和排序后的原始摘要，不能复用更新清单签名。
        let signature = self.app_signature.as_deref().context("缺少 ZIP 发行签名")?;
        let message = serde_json::to_vec(&(
            &self.distribution,
            self.layout,
            &self.version,
            &self.target,
            &self.signer,
            &self.sha256,
        ))?;
        super::verify_signature(key, &message, signature).context("ZIP 发行签名无效")
    }

    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let mut manifest: Self = serde_json::from_slice(bytes)?;
        ensure!(
            manifest.distribution == "zip"
                && manifest.layout == 2
                && manifest.target == "x86_64-pc-windows-msvc"
                && REQUIRED
                    .iter()
                    .all(|&name| manifest.sha256.contains_key(name)),
            "不是完整的 Windows x64 ZIP 发行包"
        );
        package::version(&manifest.version)?;
        manifest.verify_signer(super::PUBLIC_KEY)?;
        let mut ids = BTreeSet::new();
        // 旧清单也不可信：绝不能把它变成任意文件删除列表。只允许规范的根文件与随包插件。
        for (name, hash) in &mut manifest.sha256 {
            hex::<32>(hash)?;
            hash.make_ascii_lowercase();
            if REQUIRED.contains(&name.as_str()) || crt(name) {
                continue;
            }
            let (id, _) = bundled_plugin(name)?.context("发行清单包含非程序文件")?;
            ensure!(ids.insert(id), "重复的随包插件：{id}");
        }
        Ok(manifest)
    }
}

#[test]
fn app_signed_zip_binds_the_version_and_sorted_file_hashes() {
    // Python 以 bytes(range(32)) 测试种子生成；故意逆序放入摘要，验证两端序列化一致。
    let key = "03a107bff3ce10be1d70dd18e74bc09967e4d6309ba50d5f1ddc8664125531b8";
    let mut manifest: Distribution = serde_json::from_value(serde_json::json!({
        "distribution":"zip", "layout":2, "version":"1.2.3", "target":"x86_64-pc-windows-msvc",
        "signer":"UNSIGNED", "sha256":{"lua51.dll":"B".repeat(64),"island.exe":"A".repeat(64)},
        "app_signature":"05836e95e3212f1a55dc8708f7c926b9ba04ce7df22e2639cae3be67782b3fb7b67494eaed82e5c1781f1d4d700f293dc2f2399b6c2e40b1a05d44fd1ca5e209"
    })).unwrap();
    manifest.verify_signer(key).unwrap();
    assert!(manifest.verify_signer(super::PUBLIC_KEY).is_err());
    manifest.version = "1.2.4".into();
    assert!(manifest.verify_signer(key).is_err());
    manifest.version = "1.2.3".into();
    manifest.sha256.remove("lua51.dll");
    assert!(manifest.verify_signer(key).is_err());
}

fn locked(path: &Path, max: u64) -> Result<(fs::File, Vec<u8>)> {
    package::read_locked(path, max)
        .with_context(|| format!("无法读取 {}", path.display()))?
        .filter(|(_, bytes)| !bytes.is_empty())
        .context("发行文件无效或为空")
}

pub fn read(path: &Path, max: u64) -> Result<Vec<u8>> {
    Ok(locked(path, max)?.1)
}

pub fn checked(path: &Path, expected: &str) -> Result<(fs::File, Vec<u8>)> {
    let (file, data) = locked(path, MAX_FILE)?;
    ensure!(
        package::sha256(&data) == expected,
        "文件已变化：{}",
        path.display()
    );
    Ok((file, data))
}

fn distribution(app: &Path, recovering: bool) -> Result<Distribution> {
    let manifest = Distribution::parse(&read(&app.join(MANIFEST), MAX_MANIFEST)?)?;
    // 中断时宿主可能已被替换，而清单仍是旧版。
    ensure!(
        recovering || manifest.version == env!("CARGO_PKG_VERSION"),
        "ZIP 发行版本不符"
    );
    Ok(manifest)
}

pub fn lock_app(app: &Path, publishing: bool) -> Result<fs::File> {
    ensure!(!registered(app)?, "安装版不能使用 ZIP 更新");
    let lock = package::lock_destination(app, publishing)?;
    // 与手动切换脚本一致：更新副本和备份不能与用户数据或下载缓存相互覆盖。
    let program = app.canonicalize()?;
    ensure!(
        matches!(program.components().next(), Some(Component::Prefix(p))
        if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))),
        "请使用本机程序目录"
    );
    for key in ["LOCALAPPDATA", "APPDATA"] {
        let base = PathBuf::from(std::env::var_os(key).context("用户数据目录不可用")?);
        ensure!(base.is_absolute(), "用户数据目录不可用");
        let data = base.join("Island");
        let data = if data.try_exists()? {
            data.canonicalize()?
        } else {
            base.canonicalize()?.join("Island")
        };
        ensure!(
            !program.starts_with(&data) && !data.starts_with(&program),
            "程序目录与用户数据目录必须分开"
        );
    }
    Ok(lock)
}

pub fn is_distribution(app: &Path) -> bool {
    !cfg!(any(debug_assertions, feature = "dev-tools"))
        && app.join(UPDATER).is_file()
        && distribution(app, false).is_ok()
        && lock_app(app, false).is_ok()
}

pub fn intercept_start() -> Result<bool> {
    if cfg!(any(debug_assertions, feature = "dev-tools")) {
        return Ok(false);
    }
    // 防止旧宿主刚退出、更新程序还没开始替换时，另一次启动抢先加载旧版。
    let Some(guard) = create_named_mutex(MUTEX)? else {
        return Ok(true);
    };
    let exe = std::env::current_exe()?;
    let Ok(app) = host_dir(&exe) else {
        return Ok(false);
    };
    if !app.join(PENDING).join("old.json").try_exists()? || registered(app)? {
        return Ok(false);
    }
    drop(guard);
    launch(app, true, None).inspect_err(|error| {
        island_win::preferences::warning("NodeLane Island · 更新恢复失败", &format!("{error:#}"));
    })?;
    Ok(true)
}

pub fn launch(app: &Path, restart: bool, update: Option<(&Installer, &[u8])>) -> Result<()> {
    let _app = lock_app(app, false)?;
    let (updates, _locks) = folder(true)?;
    let runner = updates.join("zip-runner");
    fs::create_dir_all(&runner)?;
    let _runner = package::lock_directory(&runner, true)?;
    let pending = app.join(PENDING);
    let recovering = update.is_none();
    let _journal = recovering
        .then(|| package::lock_directory(&pending, false))
        .transpose()?;
    let manifest = distribution(app, recovering)?;
    // 更新程序也要被替换。从缓存运行同版副本，恢复中断时优先使用与当前清单匹配的旧备份。
    let mut locks = Vec::new();
    for (name, hash) in &manifest.sha256 {
        if name != UPDATER && !crt(name) {
            continue;
        }
        // 旧版可选运行库可能已退役，磁盘上缺失或已是新版时都从经核对的备份恢复。
        let (_, bytes) = match checked(&app.join(name), hash) {
            Err(_) if recovering => checked(&pending.join(format!("old-{name}")), hash)?,
            result => result?,
        };
        let path = runner.join(name);
        publish(&path, &bytes, name == UPDATER)?;
        drop(bytes);
        locks.push(checked(&path, hash)?.0);
    }
    let digest = if let Some((installer, index)) = update {
        let path = runner.join("latest.json");
        publish(&path, index, false)?;
        locks.push(package::lock_file(&path)?.context("更新清单无效")?.0);
        &installer.sha256
    } else {
        "recover"
    };
    let (id, ready) = attempt()?;
    let args = format!("{id} {} {digest}", u8::from(restart));
    Ok(launch_and_wait_ready(&runner.join(UPDATER), &args, &ready)?)
}
