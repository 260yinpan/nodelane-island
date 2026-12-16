//! 同卷暂存、逐文件替换。清单最后发布；中断时只需对照两份清单恢复，重试仍然安全。
use anyhow::{Context, Result, bail, ensure};
use island::upgrade::{publish, registered, write_new, zip::*};
use island_script::package;
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

type Files = BTreeMap<String, Vec<u8>>;
type Entry<'a> = (&'a str, Option<&'a String>, Option<&'a String>);

struct Plan {
    old: Distribution,
    new: Distribution,
    names: Vec<String>,
}

impl Plan {
    fn new(old: &[u8], new: &[u8]) -> Result<Self> {
        let old = Distribution::parse(old)?;
        let new = Distribution::parse(new)?;
        // 与手动切换一致，已有 Windows 签名的副本不能降为仅应用签名。
        ensure!(
            old.signer == "UNSIGNED" || new.signer != "UNSIGNED",
            "不能用无 Windows 签名的 ZIP 覆盖已签名版本"
        );
        ensure!(
            package::version(&new.version)? > package::version(&old.version)?,
            "不能降级"
        );
        let added = new.sha256.keys().filter(|n| !old.sha256.contains_key(*n));
        let mut names: Vec<_> = old.sha256.keys().chain(added).cloned().collect();
        // 先就位新版依赖，再换宿主，最后退役旧文件；中断后宿主仍能加载并请求恢复。
        names.sort_by_key(|name| (!new.sha256.contains_key(name), name == "island.exe"));
        Ok(Self { old, new, names })
    }

    fn entries(&self) -> impl DoubleEndedIterator<Item = Entry<'_>> {
        self.names.iter().map(|name| {
            (
                name.as_str(),
                self.old.sha256.get(name),
                self.new.sha256.get(name),
            )
        })
    }

    fn changed(&self) -> impl DoubleEndedIterator<Item = Entry<'_>> {
        self.entries().filter(|(_, before, after)| before != after)
    }

    fn plugins(&self, app: &Path, create: bool) -> Result<Option<File>> {
        if !self.names.iter().any(|n| n.starts_with("plugins/")) {
            return Ok(None);
        }
        let dir = app.join("plugins");
        if !dir.try_exists()? {
            if !create {
                return Ok(None);
            }
            fs::create_dir(&dir)?;
        }
        Ok(Some(package::lock_directory(&dir, true)?))
    }

    fn prepare(&self, app: &Path, stage: &Path, files: Files, old: &[u8]) -> Result<()> {
        let _stage = package::lock_directory(stage, true)?;
        let _plugins = self.plugins(app, false)?;
        ensure!(
            files.len() == self.new.sha256.len() + 1,
            "ZIP 文件数与清单不符"
        );
        for (name, before, after) in self.entries() {
            let path = app.join(name);
            if let Some(hash) = before {
                let (_, data) = checked(&path, hash)?;
                // 保留一份预检快照；实际移走的文件若在交接期间被修改，不能用它恢复程序。
                if before != after {
                    write_new(&slot(stage, "old", name), &data)?;
                }
            } else {
                ensure!(missing(&path)?, "同名文件不属于当前版本：{name}");
            }
            if let Some(hash) = after {
                let data = files
                    .get(name)
                    .with_context(|| format!("ZIP 缺少 {name}"))?;
                ensure!(
                    !data.is_empty() && package::sha256(data) == *hash,
                    "ZIP 文件摘要不符：{name}"
                );
                if before != after {
                    write_new(&slot(stage, "new", name), data)?;
                }
            }
        }
        write_new(&stage.join("old.json"), old)?;
        write_new(&stage.join("new.json"), &files[MANIFEST])
    }

    fn replace(&self, app: &Path, journal: &Path, old: &[u8], new: &[u8]) -> Result<()> {
        let _plugins = self.plugins(app, true)?;
        ensure!(
            read(&app.join(MANIFEST), MAX_MANIFEST)? == old,
            "退出期间发行清单已更改"
        );
        // 退出后重新确认旧文件归属；新增文件由 move_new 原子拒绝同名冲突。
        for (name, before, after) in self.entries() {
            let path = app.join(name);
            if let Some(hash) = before {
                checked(&path, hash)?;
            }
            if before == after {
                continue;
            }
            let staged = slot(journal, "new", name);
            let backup = slot(journal, "moved", name);
            if let Some(hash) = after {
                checked(&staged, hash)?;
            }
            if let Some(hash) = before {
                ensure!(missing(&backup)?, "备份文件冲突：{name}");
                if after.is_some() {
                    package::replace_file(&path, &staged, &backup)
                        .with_context(|| format!("无法替换 {name}"))?;
                } else {
                    package::move_new(&path, &backup)
                        .with_context(|| format!("无法退役 {name}"))?;
                }
                // 预检和替换之间可能有同步软件写入，实际移走的文件也必须属于旧版。
                checked(&backup, hash)?;
            } else {
                package::move_new(&staged, &path).with_context(|| format!("无法新增 {name}"))?;
            }
        }
        publish(&app.join(MANIFEST), new, false)
    }

    fn rollback(&self, app: &Path, journal: &Path) -> Result<()> {
        let _plugins = self.plugins(app, false)?;
        // 逆序恢复：旧版独有的运行库须在旧宿主之前回来。
        for (name, before, after) in self.changed().rev() {
            let path = app.join(name);
            let staged = slot(journal, "new", name);
            let moved = slot(journal, "moved", name);
            if let Some(hash) = after
                && !missing(&staged)?
            {
                // 也可能是回退时刚移回的文件，重试不能把其它程序写入的内容当作暂存件。
                checked(&staged, hash)?;
                // ReplaceFileW 错误 1177 会留下备份和暂存件，原路径缺失时仍须还原。
                if before.is_none() || !missing(&path)? {
                    continue;
                }
            } else if after.is_none() && missing(&moved)? {
                // 尚未退役或已还原，原文件可能已被用户修改，不再触碰。
                continue;
            }
            let current = if missing(&path)? {
                None
            } else {
                Some(package::sha256(&read(&path, MAX_FILE)?))
            };
            if current.as_ref() == before {
                continue;
            }
            ensure!(
                current.is_none() || current.as_ref() == after,
                "文件已被其它程序修改，保留备份：{name}"
            );
            if let Some(hash) = before {
                // 优先还原原件（含属性和数据流），有并发改动时保留原件并用已验证快照回退。
                let backup = if checked(&moved, hash).is_ok() {
                    moved
                } else {
                    let snapshot = slot(journal, "old", name);
                    checked(&snapshot, hash)?;
                    snapshot
                };
                if current.is_some() {
                    package::replace_file(&path, &backup, &staged)?;
                } else {
                    package::move_new(&backup, &path)?;
                }
            } else {
                package::move_new(&path, &staged)?;
            }
            if let Some(hash) = current {
                checked(&staged, &hash)?;
            }
        }
        Ok(())
    }

    fn clean(&self, stage: &Path) {
        // 只清理自己的暂存文件；即使目录里多了其它内容，也不递归删除。
        let Ok(guard) = package::lock_directory(stage, true) else {
            return;
        };
        for (name, before, after) in self.changed() {
            for (kind, hash) in [("old", before), ("moved", before), ("new", after)] {
                let path = slot(stage, kind, name);
                if let Some(hash) = hash
                    && checked(&path, hash).is_ok()
                {
                    let _ = fs::remove_file(path);
                }
            }
        }
        for name in ["old.json", "new.json"] {
            let _ = fs::remove_file(stage.join(name));
        }
        drop(guard);
        let _ = fs::remove_dir(stage);
    }
}

// 白名单只允许固定根文件与 plugins/ 下的规范 .island 名，平铺保存无需跟随子目录。
fn slot(stage: &Path, kind: &str, name: &str) -> PathBuf {
    stage.join(format!(
        "{kind}-{}",
        name.strip_prefix("plugins/").unwrap_or(name)
    ))
}

fn missing(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e),
    }
}

pub fn install(
    app: &Path,
    id: &str,
    version: &str,
    files: Files,
    exit: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let old = read(&app.join(MANIFEST), MAX_MANIFEST)?;
    let new = files.get(MANIFEST).context("缺少 ZIP 发行清单")?.clone();
    let plan = Plan::new(&old, &new)?;
    ensure!(
        plan.old.version == env!("CARGO_PKG_VERSION") && plan.new.version == version,
        "ZIP 版本不符"
    );
    let stage = app.join(format!(".island-stage-{id}"));
    let journal = app.join(PENDING);
    ensure!(missing(&journal)?, "上次更新尚未恢复");
    fs::create_dir(&stage).context("请将 ZIP 解压到可写的本机目录后更新")?;
    let result = (|| -> Result<()> {
        plan.prepare(app, &stage, files, &old)?;
        exit()?;
        ensure!(!registered(app)?, "安装位置已变化");
        // 仅在暂存件及两版清单落盘且宿主正常退出后发布恢复目录。
        package::move_new(&stage, &journal)?;
        let guard = package::lock_directory(&journal, true)?;
        let result = plan.replace(app, &journal, &old, &new);
        if result.is_err() {
            plan.rollback(app, &journal)
                .context("回退未完成，请关闭占用文件的程序后重新启动")?;
        }
        drop(guard);
        package::move_new(&journal, &stage)?;
        result
    })();
    plan.clean(&stage);
    if stage.try_exists()? {
        return result.with_context(|| format!("未清理的文件保留在 {}", stage.display()));
    }
    result
}

pub fn recover(app: &Path, id: &str) -> Result<()> {
    let journal = app.join(PENDING);
    let guard = package::lock_directory(&journal, true)?;
    let old = read(&journal.join("old.json"), MAX_MANIFEST)?;
    let new = read(&journal.join("new.json"), MAX_MANIFEST)?;
    let plan = Plan::new(&old, &new)?;
    let active = read(&app.join(MANIFEST), MAX_MANIFEST)?;
    if active == old {
        plan.rollback(app, &journal)?;
    } else if active == new {
        // 清单已发布也可能遇到文件丢失或损坏；核对整版后才能舍弃旧备份。
        let _plugins = plan.plugins(app, false)?;
        for (name, hash) in &plan.new.sha256 {
            checked(&app.join(name), hash).context("新版文件不完整，保留更新备份")?;
        }
    } else {
        bail!("发行清单已被修改，保留更新备份");
    }
    drop(guard);
    let stage = app.join(format!(".island-stage-{id}"));
    package::move_new(&journal, &stage)?;
    plan.clean(&stage);
    Ok(())
}
