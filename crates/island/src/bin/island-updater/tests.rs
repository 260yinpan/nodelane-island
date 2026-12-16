use super::*;
use serde_json::json;

const NEXT: &str = "60000.0.1";
const NEW_FILE: &str = "plugins/new-2.0.0.island";
const OLD_FILE: &str = "plugins/old-1.0.0.island";

fn release(version: &str, plugin: &str) -> Files {
    let mut files = Files::new();
    for name in [
        "island.exe",
        UPDATER,
        "island-preferences.exe",
        "lua51.dll",
        "vcruntime140.dll",
        "THIRD-PARTY-NOTICES.txt",
        plugin,
    ] {
        files.insert(name.into(), format!("{name} {version}").into_bytes());
    }
    let hashes: BTreeMap<_, _> = files.iter().map(|(k, v)| (k, package::sha256(v))).collect();
    let manifest = json!({
        "version": version, "layout": 2, "distribution":"zip", "signer":"A".repeat(40),
        "target":"x86_64-pc-windows-msvc", "sha256":hashes,
    });
    files.insert(MANIFEST.into(), manifest.to_string().into_bytes());
    files
}

fn check(app: &Path, expected: &Files) -> Result<()> {
    for (name, bytes) in expected {
        assert_eq!(&fs::read(app.join(name))?, bytes, "{name}");
    }
    assert_eq!(fs::read(app.join("user.txt"))?, b"user");
    assert_eq!(fs::read(app.join("plugins/custom.lua"))?, b"custom");
    assert!(!app.join(PENDING).exists());
    Ok(())
}

fn fixture(run: impl FnOnce(&Path, &Files, Files) -> Result<()>) -> Result<()> {
    let app = std::env::temp_dir().join(format!(
        "Island ZIP {} {:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    fs::create_dir(&app)?;
    fs::create_dir(app.join("plugins"))?;
    let old = release(env!("CARGO_PKG_VERSION"), OLD_FILE);
    for (name, data) in &old {
        fs::write(app.join(name), data)?;
    }
    fs::write(app.join("user.txt"), b"user")?;
    fs::write(app.join("plugins/custom.lua"), b"custom")?;
    let result = run(&app, &old, release(NEXT, NEW_FILE));
    fs::remove_dir_all(&app)?;
    result
}

fn prepared(app: &Path, old: &Files, new: &Files) -> Result<(PathBuf, Plan)> {
    let journal = app.join(PENDING);
    fs::create_dir(&journal)?;
    let plan = Plan::new(&old[MANIFEST], &new[MANIFEST])?;
    plan.prepare(app, &journal, new.clone(), &old[MANIFEST])?;
    Ok((journal, plan))
}

#[test]
fn apply_preserves_unmanaged_files_and_retires_only_owned_files() -> Result<()> {
    fixture(|app, old, new| {
        install(app, "1", NEXT, new.clone(), || check(app, old))?;
        assert!(!app.join(".island-stage-1").exists());
        assert!(!app.join(OLD_FILE).exists());
        check(app, &new)
    })
}

#[test]
fn tampering_conflicts_and_failed_handoff_do_not_change_the_live_version() -> Result<()> {
    fixture(|app, old, new| {
        let mut bad = new.clone();
        bad.insert("lua51.dll".into(), b"bad".to_vec());
        assert!(install(app, "1", NEXT, bad, || panic!("不能通知宿主退出")).is_err());
        fs::write(app.join(NEW_FILE), b"user")?;
        assert!(install(app, "2", NEXT, new.clone(), || panic!("不能覆盖同名文件")).is_err());
        assert_eq!(fs::read(app.join(NEW_FILE))?, b"user");
        fs::remove_file(app.join(NEW_FILE))?;
        fs::hard_link(app.join(OLD_FILE), app.join("link"))?;
        assert!(install(app, "3", NEXT, new.clone(), || panic!("不能跟随硬链接")).is_err());
        fs::remove_file(app.join("link"))?;
        // 用户可以在就绪信号之后才同步同名文件，不能把新文件当成事务的产物删除。
        let conflict = || Ok(fs::write(app.join(NEW_FILE), b"late user file")?);
        assert!(install(app, "4", NEXT, new.clone(), conflict).is_err());
        assert_eq!(fs::read(app.join(NEW_FILE))?, b"late user file");
        fs::remove_file(app.join(NEW_FILE))?;
        assert!(install(app, "5", NEXT, new, || bail!("宿主异常退出")).is_err());
        check(app, old)
    })
}

#[test]
fn sharing_violation_after_several_replacements_restores_the_whole_release() -> Result<()> {
    fixture(|app, old, new| {
        let lock = package::lock_file(&app.join("island.exe"))?.unwrap();
        let error = install(app, "1", NEXT, new, || Ok(())).unwrap_err();
        assert!(
            error.to_string().contains("无法替换 island.exe"),
            "{error:#}"
        );
        drop(lock);
        assert!(!app.join(NEW_FILE).exists());
        check(app, old)
    })
}

#[test]
fn late_change_to_an_obsolete_file_does_not_block_rollback() -> Result<()> {
    fixture(|app, old, new| {
        let mut expected = old.clone();
        expected.insert(OLD_FILE.into(), b"user edit".to_vec());
        let edit = || Ok(fs::write(app.join(OLD_FILE), &expected[OLD_FILE])?);
        assert!(install(app, "1", NEXT, new, edit).is_err());
        check(app, &expected)
    })
}

#[test]
fn recovery_preserves_concurrent_edits_and_repairs_a_half_moved_file() -> Result<()> {
    fixture(|app, old, new| {
        let (journal, _) = prepared(app, old, &new)?;
        // 模拟预检与替换之间的外部写入，随后另一个文件只移走了原件。
        let name = "THIRD-PARTY-NOTICES.txt";
        fs::write(app.join(name), b"user edit")?;
        package::replace_file(
            &app.join(name),
            &slot(&journal, "new", name),
            &slot(&journal, "moved", name),
        )?;
        package::move_new(&app.join(UPDATER), &slot(&journal, "moved", UPDATER))?;
        // 暂存件不符时保留现场；修复后可重试，改写过的原件须另存。
        let staged = slot(&journal, "new", NEW_FILE);
        fs::write(&staged, b"unknown")?;
        assert!(recover(app, "1").is_err());
        assert_eq!(fs::read(&staged)?, b"unknown");
        fs::write(staged, &new[NEW_FILE])?;
        recover(app, "2")?;
        assert_eq!(
            fs::read(slot(&app.join(".island-stage-2"), "moved", name))?,
            b"user edit"
        );
        check(app, old)
    })
}

#[test]
fn interrupted_update_recovers_on_either_side_of_manifest_commit() -> Result<()> {
    for committed in [false, true] {
        fixture(|app, old, new| {
            let (journal, plan) = prepared(app, old, &new)?;
            plan.replace(app, &journal, &old[MANIFEST], &new[MANIFEST])?;
            if committed {
                let missing = "island-preferences.exe";
                fs::remove_file(app.join(missing))?;
                assert!(recover(app, "1").is_err());
                assert!(slot(&journal, "old", "island.exe").is_file());
                fs::write(app.join(missing), &new[missing])?;
            } else {
                // 模拟清单尚未生效，回退更新程序后再次中断。
                fs::write(app.join(MANIFEST), &old[MANIFEST])?;
                fs::rename(slot(&journal, "moved", UPDATER), app.join(UPDATER))?;
            }
            recover(app, "1")?;
            assert_eq!(app.join(NEW_FILE).exists(), committed);
            check(app, if committed { &new } else { old })
        })?;
    }
    Ok(())
}

#[test]
fn untrusted_old_manifest_cannot_name_arbitrary_paths() {
    let old = release(env!("CARGO_PKG_VERSION"), OLD_FILE);
    let mut manifest: serde_json::Value = serde_json::from_slice(&old[MANIFEST]).unwrap();
    for invalid in [
        "../user.txt",
        "plugins/../test-1.0.0.island",
        "vcruntime1.dll:alt",
        "user.txt",
        "plugins/con-1.0.0.island",
    ] {
        manifest["sha256"][invalid] = "0".repeat(64).into();
        assert!(Distribution::parse(manifest.to_string().as_bytes()).is_err());
        manifest["sha256"].as_object_mut().unwrap().remove(invalid);
    }
    manifest["distribution"] = "setup".into();
    assert!(Distribution::parse(manifest.to_string().as_bytes()).is_err());
    manifest["distribution"] = "zip".into();
    manifest["signer"] = "UNSIGNED".into();
    assert!(Distribution::parse(manifest.to_string().as_bytes()).is_err());
}
