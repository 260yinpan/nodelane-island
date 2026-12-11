use anyhow::Result;
use island_win::registry::CurrentUserKey;
use std::{env, ffi::OsString, path::Path};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE: &str = "Island";

pub(crate) fn enabled() -> Result<bool> {
    enabled_in(&CurrentUserKey::new(RUN_KEY)?, &env::current_exe()?)
}

pub(crate) fn set_enabled(enabled: bool) -> Result<()> {
    set_enabled_in(&CurrentUserKey::new(RUN_KEY)?, enabled)
}

fn quoted_exe(exe: &Path) -> OsString {
    let mut command = OsString::from("\"");
    command.push(exe);
    command.push("\"");
    command
}

fn enabled_in(key: &CurrentUserKey, exe: &Path) -> Result<bool> {
    Ok(key.string_eq_ignore_case(VALUE, &quoted_exe(exe))?)
}

fn set_enabled_in(key: &CurrentUserKey, enabled: bool) -> Result<()> {
    if enabled {
        key.set_string(VALUE, &quoted_exe(&env::current_exe()?))?;
    } else {
        key.delete_value(VALUE)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{Context, ensure};
    use std::{
        ffi::OsStr,
        os::windows::ffi::{OsStrExt, OsStringExt},
        path::PathBuf,
        process,
        time::{SystemTime, UNIX_EPOCH},
    };

    struct TestKey {
        key: CurrentUserKey,
        reg_path: String,
    }

    impl TestKey {
        fn new(label: &str) -> Result<Self> {
            let unique = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
            let path = format!(
                r"Software\Island.Test.Autostart.{}.{label}.{unique}",
                process::id()
            );
            Ok(Self {
                key: CurrentUserKey::new(&path)?,
                reg_path: format!(r"HKCU\{path}"),
            })
        }

        fn reg(&self, action: &str, args: &[&str]) -> Result<String> {
            let output = process::Command::new("reg.exe")
                .arg(action)
                .arg(&self.reg_path)
                .args(args)
                .output()?;
            ensure!(output.status.success(), "reg {action} failed: {output:?}");
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        }
    }

    impl Drop for TestKey {
        fn drop(&mut self) {
            let _ = self.key.delete_leaf();
        }
    }

    #[test]
    fn toggling_is_idempotent_and_preserves_other_values() -> Result<()> {
        let fixture = TestKey::new("toggle")?;
        let key = &fixture.key;
        let exe = env::current_exe()?;
        assert!(!enabled_in(key, &exe)?);
        set_enabled_in(key, false)?;
        assert!(
            !key.delete_leaf()?,
            "reading or disabling created an absent key"
        );
        key.set_string("Neighbor", OsStr::new("keep"))?;

        // An old installation can have spaces, non-ASCII, and unpaired UTF-16.
        let mut old_exe = OsString::from(r"C:\Program Files\");
        old_exe.push(r"目录\".repeat(96));
        old_exe.push(OsString::from_wide(&[0xd800]));
        old_exe.push(".exe");
        let old_command = quoted_exe(Path::new(&old_exe));
        let quote = u16::from(b'"');
        let expected: Vec<_> = [quote]
            .into_iter()
            .chain(old_exe.encode_wide())
            .chain([quote])
            .collect();
        assert!(old_command.encode_wide().eq(expected));
        key.set_string(VALUE, &old_command)?;
        assert_eq!(key.read_string(VALUE)?, Some(old_command));
        assert!(!enabled_in(key, &exe)?);

        for _ in 0..2 {
            set_enabled_in(key, true)?;
            assert!(enabled_in(key, &exe)?);
            let command = key.read_string(VALUE)?.unwrap();
            assert!(
                command.encode_wide().eq([quote]
                    .into_iter()
                    .chain(exe.as_os_str().encode_wide())
                    .chain([quote]))
            );
        }
        for _ in 0..2 {
            set_enabled_in(key, false)?;
            assert!(!enabled_in(key, &exe)?);
            assert_eq!(key.read_string(VALUE)?, None);
        }
        assert_eq!(key.read_string("Neighbor")?, Some("keep".into()));
        assert!(key.delete_leaf()?);
        assert!(!key.delete_leaf()?);
        Ok(())
    }

    #[test]
    fn matches_the_full_expanded_command_and_replaces_foreign_values() -> Result<()> {
        let fixture = TestKey::new("types")?;
        let key = &fixture.key;
        let system_root = PathBuf::from(env::var_os("SystemRoot").context("SystemRoot missing")?);
        let expanded_exe = system_root.join(r"Été\Island.exe");
        let exe = env::current_exe()?;
        let enable_and_check = || -> Result<()> {
            set_enabled_in(key, true)?;
            let listing = fixture.reg("query", &["/v", VALUE])?;
            assert!(
                listing
                    .lines()
                    .any(|line| line.split_ascii_whitespace().take(2).eq([VALUE, "REG_SZ"])),
                "{listing}"
            );
            assert_eq!(key.read_string(VALUE)?, Some(quoted_exe(&exe)));
            assert!(enabled_in(key, &exe)?);
            Ok(())
        };
        for (kind, data, matches) in [
            ("REG_EXPAND_SZ", r#""%SystemRoot%\été\ISLAND.EXE""#, true),
            ("REG_EXPAND_SZ", r#""%SystemRoot%\Other.exe""#, false),
            ("REG_DWORD", "1", false),
            ("REG_MULTI_SZ", r"first\0second", false),
        ] {
            fixture.reg("add", &["/v", VALUE, "/t", kind, "/d", data, "/f"])?;
            assert_eq!(enabled_in(key, &expanded_exe)?, matches, "{kind} {data}");
            enable_and_check()?;
        }
        let expected_exe = Path::new(r"C:\Été\Island.exe");
        key.set_string(VALUE, OsStr::new(""))?;
        assert!(!enabled_in(key, expected_exe)?);
        enable_and_check()?;
        let mut changed_case = quoted_exe(Path::new(r"c:\ÉTÉ\island.EXE"));
        key.set_string(VALUE, &changed_case)?;
        assert!(enabled_in(key, expected_exe)?);
        changed_case.push(" --stats");
        key.set_string(VALUE, &changed_case)?;
        assert!(!enabled_in(key, expected_exe)?);
        enable_and_check()?;
        assert!(key.delete_leaf()?);
        Ok(())
    }
}
