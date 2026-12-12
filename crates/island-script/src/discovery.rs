//! Discover plugins and read their Header and Settings before starting any VM.
mod config;
mod header;

use config::Config;
use island_core::{HotkeyConfig, MonitorPolicy, arbiter::PluginPolicy, stage::ReducedMotionPolicy};
use mlua::{IntoLua, Lua, Table, Value};
use std::{
    collections::{BTreeMap, btree_map::Entry},
    fs, io,
    io::Read,
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::Arc,
};
use thiserror::Error;
use tracing::warn;

#[derive(Clone, Debug)]
pub struct PluginSpec {
    pub id: String,
    pub name: String,
    pub version: String,
    pub api: u32,
    pub author: Option<String>,
    pub description: Option<String>,
    /// Absolute path of the single file or directory plugin's init.lua.
    pub source: PathBuf,
    pub(crate) directory_plugin: bool,
    /// The exact source whose Header was accepted by discovery.
    pub(crate) script: Arc<str>,
    pub settings: toml::Table,
    pub policy: PluginPolicy,
}

#[derive(Debug)]
pub struct Discovery {
    /// Includes disabled plugins so their Settings and Channel policies remain available.
    pub plugins: Vec<PluginSpec>,
    pub idle_visible: Option<bool>,
    pub monitor_policy: MonitorPolicy,
    pub reduced_motion: ReducedMotionPolicy,
    pub fullscreen_hide: bool,
    /// A malformed shortcut leaves other settings and plugins available.
    pub hotkey: Result<HotkeyConfig, DiscoveryError>,
    /// Entry points that could not be read or parsed during this scan.
    pub(crate) rejected: Vec<PathBuf>,
}

#[derive(Debug, Error)]
#[error("{path}: {source}")]
pub struct DiscoveryError {
    path: PathBuf,
    #[source]
    source: Box<ReadError>,
}

#[derive(Debug, Error)]
enum ReadError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Toml(#[from] toml::de::Error),
    #[error("{0}")]
    Invalid(String),
}

impl DiscoveryError {
    fn at(path: &Path, source: impl Into<ReadError>) -> Self {
        Self {
            path: path.to_owned(),
            source: Box::new(source.into()),
        }
    }
}

/// Scan the default directory first, then additional directories in configuration order.
/// For duplicate ids, the first valid entry wins. Entries within a directory are sorted by path.
pub fn discover(config_dir: &Path) -> Result<Discovery, DiscoveryError> {
    discover_watching(config_dir, |_| Ok(()))
}

pub(crate) fn discover_watching(
    config_dir: &Path,
    mut watch: impl FnMut(&[PathBuf]) -> io::Result<()>,
) -> Result<Discovery, DiscoveryError> {
    let root = std::path::absolute(config_dir).map_err(|e| DiscoveryError::at(config_dir, e))?;
    let path = root.join("config.toml");
    let default_dir = root.join("plugins");
    fs::create_dir_all(&default_dir).map_err(|e| DiscoveryError::at(&default_dir, e))?;
    let config = Config::read(&path).map_err(|e| DiscoveryError::at(&path, e))?;
    let mut dirs = vec![default_dir.clone()];
    for extra in &config.plugin_dirs {
        let dir =
            std::path::absolute(root.join(extra)).map_err(|e| DiscoveryError::at(extra, e))?;
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    // Arm the directories before taking a snapshot. A save during the scan stays queued.
    watch(&dirs).map_err(|e| DiscoveryError::at(config_dir, e))?;
    install_luals(&default_dir);

    let mut plugins = BTreeMap::new();
    let mut rejected = Vec::new();
    for dir in &dirs {
        if let Err(error) = scan(dir, &config, &mut plugins, &mut rejected) {
            if dir == &default_dir {
                return Err(DiscoveryError::at(dir, error));
            }
            if error.kind() != io::ErrorKind::NotFound {
                rejected.push(dir.clone());
            }
            warn!(path = %dir.display(), %error, "skipping plugin directory");
        }
    }
    Ok(Discovery {
        plugins: plugins.into_values().collect(),
        idle_visible: config.idle_visible,
        monitor_policy: config.monitor_policy,
        reduced_motion: config.reduced_motion,
        fullscreen_hide: config.fullscreen_hide.unwrap_or(true),
        hotkey: config
            .hotkey()
            .map_err(|error| DiscoveryError::at(&path, error)),
        rejected,
    })
}

fn install_luals(dir: &Path) {
    const LUARC: &str = r#"{
  "runtime.version": "LuaJIT",
  "workspace.library": [".island"],
  "workspace.checkThirdParty": false
}
"#;
    const FILES: &[(&str, &str)] = &[
        (".luarc.json", LUARC),
        (
            ".island/island.d.lua",
            include_str!("../../../sdk/lua/island.d.lua"),
        ),
        (
            ".island/island/http.d.lua",
            include_str!("../../../sdk/lua/island/http.d.lua"),
        ),
        (
            ".island/island/process.d.lua",
            include_str!("../../../sdk/lua/island/process.d.lua"),
        ),
        (
            ".island/island/utf8.d.lua",
            include_str!("../../../sdk/lua/island/utf8.d.lua"),
        ),
        (
            ".island/island/media.d.lua",
            include_str!("../../../sdk/lua/island/media.d.lua"),
        ),
        (
            ".island/island/power.d.lua",
            include_str!("../../../sdk/lua/island/power.d.lua"),
        ),
        (
            ".island/island/devices.d.lua",
            include_str!("../../../sdk/lua/island/devices.d.lua"),
        ),
    ];
    let modules = dir.join(".island/island");
    if let Err(error) = fs::create_dir_all(&modules) {
        warn!(path = %modules.display(), %error, "creating LuaLS directory");
    }
    for &(relative, text) in FILES {
        let path = dir.join(relative);
        if let Err(error) = write_changed(&path, text.as_bytes()) {
            warn!(path = %path.display(), %error, "installing LuaLS file");
        }
    }
}

fn write_changed(path: &Path, bytes: &[u8]) -> io::Result<()> {
    match fs::read(path) {
        Ok(old) if old == bytes => return Ok(()),
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    fs::write(path, bytes)
}

fn scan(
    dir: &Path,
    config: &Config,
    plugins: &mut BTreeMap<String, PluginSpec>,
    rejected: &mut Vec<PathBuf>,
) -> io::Result<()> {
    let mut paths = Vec::new();
    for entry in fs::read_dir(dir)? {
        match entry {
            Ok(entry) if !entry.file_name().as_encoded_bytes().starts_with(b".") => {
                paths.push(entry.path());
            }
            Ok(_) => {}
            Err(error) => warn!(path = %dir.display(), %error, "reading plugin directory entry"),
        }
    }
    paths.sort_unstable();
    for path in &paths {
        let plugin = match read_plugin(path, config) {
            Ok(Some(plugin)) => plugin,
            Ok(None) => continue,
            Err(error) => {
                rejected.push(path.clone());
                warn!(path = %path.display(), %error, "skipping plugin");
                continue;
            }
        };
        match plugins.entry(plugin.id.clone()) {
            Entry::Vacant(entry) => {
                entry.insert(plugin);
            }
            Entry::Occupied(entry) => {
                warn!(plugin = %plugin.id, path = %plugin.source.display(),
                    first = %entry.get().source.display(), "skipping duplicate plugin id");
            }
        }
    }
    Ok(())
}

fn read_plugin(path: &Path, config: &Config) -> Result<Option<PluginSpec>, ReadError> {
    let metadata = fs::metadata(path)?;
    let source = if metadata.is_dir() {
        let init = path.join("init.lua");
        match fs::metadata(&init) {
            Ok(metadata) if metadata.is_file() => init,
            Ok(_) => return Ok(None),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        }
    } else if metadata.is_file()
        && path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("lua"))
    {
        path.to_owned()
    } else {
        return Ok(None);
    };
    let script = read_source(&source)?.into();
    let mut spec = header::parse(source, script, metadata.is_dir())?;
    config.apply(&mut spec)?;
    Ok(Some(spec))
}

/// Editors and linkers can open with FILE_SHARE_READ while still writing. Deny
/// concurrent writes for the duration of this read, retrying only a transient lock.
fn read_source(path: &Path) -> io::Result<String> {
    use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;
    crate::fs_retry::transient(|| {
        let mut text = String::new();
        fs::File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ.0)
            .open(path)?
            .read_to_string(&mut text)?;
        Ok(text)
    })
}

pub(crate) fn settings_table(lua: &Lua, settings: &toml::Table) -> mlua::Result<Table> {
    let table = lua.create_table_with_capacity(0, settings.len())?;
    for (key, value) in settings {
        table.raw_set(key.as_str(), settings_value(lua, value)?)?;
    }
    Ok(table)
}

fn settings_value(lua: &Lua, value: &toml::Value) -> mlua::Result<Value> {
    match value {
        toml::Value::String(s) => s.as_str().into_lua(lua),
        // Beyond LuaJIT's consecutive integer range, an int64_t literal preserves all 64 bits.
        toml::Value::Integer(i) if i.unsigned_abs() > 1 << f64::MANTISSA_DIGITS => {
            lua.load(format!("return 0x{i:x}LL")).eval()
        }
        toml::Value::Integer(i) => i.into_lua(lua),
        toml::Value::Float(f) => f.into_lua(lua),
        toml::Value::Boolean(b) => b.into_lua(lua),
        toml::Value::Datetime(d) => d.to_string().into_lua(lua),
        toml::Value::Array(values) => {
            let array = lua.create_table_with_capacity(values.len(), 0)?;
            for (i, value) in values.iter().enumerate() {
                array.raw_set(i + 1, settings_value(lua, value)?)?;
            }
            Ok(Value::Table(array))
        }
        toml::Value::Table(table) => settings_table(lua, table).map(Value::Table),
    }
}
