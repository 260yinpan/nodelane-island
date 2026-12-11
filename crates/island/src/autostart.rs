use anyhow::Result;
use island_win::registry::CurrentUserKey;
use std::{env, ffi::OsString, path::Path};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE: &str = "Island";

pub(crate) fn enabled() -> Result<bool> {
    enabled_in(&CurrentUserKey::new(RUN_KEY)?)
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

fn enabled_in(key: &CurrentUserKey) -> Result<bool> {
    let Some(command) = key.read_string(VALUE)? else {
        return Ok(false);
    };
    Ok(command == quoted_exe(&env::current_exe()?))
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
    use std::{
        ffi::OsStr,
        os::windows::ffi::{OsStrExt, OsStringExt},
        process,
        time::{SystemTime, UNIX_EPOCH},
    };

    struct TestKey(CurrentUserKey);

    impl Drop for TestKey {
        fn drop(&mut self) {
            let _ = self.0.delete_leaf();
        }
    }

    #[test]
    fn toggling_is_idempotent_and_preserves_other_values() -> Result<()> {
        let unique = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let fixture = TestKey(CurrentUserKey::new(&format!(
            r"Software\Island.Test.Autostart.{}.{unique}",
            process::id()
        ))?);
        let key = &fixture.0;
        assert!(!enabled_in(key)?);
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
        assert!(!enabled_in(key)?);

        let exe = env::current_exe()?;
        for _ in 0..2 {
            set_enabled_in(key, true)?;
            assert!(enabled_in(key)?);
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
            assert!(!enabled_in(key)?);
            assert_eq!(key.read_string(VALUE)?, None);
        }
        assert_eq!(key.read_string("Neighbor")?, Some("keep".into()));
        assert!(key.delete_leaf()?);
        assert!(!key.delete_leaf()?);
        Ok(())
    }
}
