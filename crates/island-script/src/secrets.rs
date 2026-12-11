//! Generic credentials belong to the current Windows user and stay on this machine.
use mlua::{ExternalResult, Lua, LuaString, Table};
use std::{ptr, slice};
use windows::{
    Win32::{
        Foundation::ERROR_NOT_FOUND,
        Security::Credentials::{
            CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
            CREDENTIALW, CredDeleteW, CredEnumerateW, CredFree, CredReadW, CredWriteW,
        },
    },
    core::{HSTRING, PWSTR},
};

struct Allocation<T>(*mut T);

impl<T> Drop for Allocation<T> {
    fn drop(&mut self) {
        // SAFETY: Only a successful CredReadW or CredEnumerateW creates this owner.
        unsafe { CredFree(self.0.cast()) };
    }
}

#[derive(Clone)]
pub struct Credentials(String);

#[derive(Debug, thiserror::Error)]
pub enum CredentialError {
    #[error("invalid credential namespace")]
    Namespace,
    #[error("expected a nonempty credential slot without NUL")]
    Slot,
    #[error("credential exceeds the CredMan blob limit")]
    TooLong,
    #[error(transparent)]
    Windows(#[from] windows::core::Error),
    #[error("credential target is not valid UTF-16")]
    TargetName,
}

type Result<T> = std::result::Result<T, CredentialError>;

pub(crate) fn check_prefix(prefix: &str) -> Result<()> {
    if prefix.is_empty() || prefix.contains([':', '*', '\0']) {
        return Err(CredentialError::Namespace);
    }
    Ok(())
}

impl Credentials {
    pub fn for_plugin(plugin: &str) -> Result<Self> {
        Self::with_prefix("Island", plugin)
    }

    pub fn with_prefix(prefix: &str, plugin: &str) -> Result<Self> {
        check_prefix(prefix)?;
        if !crate::crash::valid_id(plugin) {
            return Err(CredentialError::Namespace);
        }
        Ok(Self(format!("{prefix}:{plugin}:")))
    }
    /// Resolve the slot declared by a managed secret_ref, including the empty default.
    pub fn setting_slot(spec: &crate::PluginSpec, key: &str) -> Option<String> {
        let declaration = spec.schema.get(key)?;
        let value = crate::setting_from_toml(spec.settings.get(key)?);
        declaration.secret_slot(key, &value).map(str::to_owned)
    }

    fn target(&self, slot: &str) -> Result<HSTRING> {
        if slot.is_empty() || slot.contains('\0') {
            return Err(CredentialError::Slot);
        }
        Ok(format!("{}{slot}", self.0).into())
    }

    fn read(&self, slot: &str) -> Result<Option<Allocation<CREDENTIALW>>> {
        let target = self.target(slot)?;
        let mut credential = ptr::null_mut();
        // SAFETY: The target is terminated and Windows fills the out pointer on success.
        match unsafe { CredReadW(&target, CRED_TYPE_GENERIC, None, &mut credential) } {
            Ok(()) => Ok(Some(Allocation(credential))),
            Err(e) if e.code() == ERROR_NOT_FOUND.to_hresult() => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub fn get(&self, slot: &str) -> Result<Option<Vec<u8>>> {
        let Some(credential) = self.read(slot)? else {
            return Ok(None);
        };
        // SAFETY: This successful CredReadW allocation owns the structure and its blob.
        let entry = unsafe { &*credential.0 };
        let bytes = if entry.CredentialBlobSize == 0 {
            &[]
        } else {
            // SAFETY: CredMan supplies this many initialized bytes, live until CredFree.
            unsafe {
                slice::from_raw_parts(entry.CredentialBlob, entry.CredentialBlobSize as usize)
            }
        };
        Ok(Some(bytes.to_vec()))
    }

    pub fn set(&self, slot: &str, bytes: &[u8]) -> Result<()> {
        let target = self.target(slot)?;
        let size = bytes.len();
        if size > CRED_MAX_CREDENTIAL_BLOB_SIZE as usize {
            return Err(CredentialError::TooLong);
        }
        let entry = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            TargetName: PWSTR(target.as_ptr().cast_mut()),
            CredentialBlob: bytes.as_ptr().cast_mut(),
            CredentialBlobSize: size as u32,
            ..Default::default()
        };
        // SAFETY: CredWriteW only reads the target and the counted blob during this call.
        Ok(unsafe { CredWriteW(&entry, 0) }?)
    }

    pub fn has(&self, slot: &str) -> Result<bool> {
        Ok(self.read(slot)?.is_some())
    }

    pub fn delete(&self, slot: &str) -> Result<bool> {
        let target = self.target(slot)?;
        // SAFETY: The terminated target stays valid for this call.
        match unsafe { CredDeleteW(&target, CRED_TYPE_GENERIC, None) } {
            Ok(()) => Ok(true),
            Err(e) if e.code() == ERROR_NOT_FOUND.to_hresult() => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    pub fn list(&self) -> Result<Vec<String>> {
        let filter = HSTRING::from(format!("{}*", self.0));
        let (mut count, mut entries) = (0, ptr::null_mut());
        // SAFETY: The filter is terminated. Both writable out parameters live through the call.
        match unsafe { CredEnumerateW(&filter, None, &mut count, &mut entries) } {
            Err(e) if e.code() == ERROR_NOT_FOUND.to_hresult() => return Ok(Vec::new()),
            result => result?,
        }
        let allocation = Allocation(entries);
        let mut slots = Vec::new();
        for i in 0..count as usize {
            // SAFETY: CredEnumerateW returns count pointers in one allocation. Each entry
            // owns a terminated TargetName. Only names, never blobs, leave this enumeration.
            let entry = unsafe { &**allocation.0.add(i) };
            if entry.Type == CRED_TYPE_GENERIC {
                // SAFETY: The entry still belongs to the live enumeration allocation.
                let name = unsafe { entry.TargetName.to_string() }
                    .map_err(|_| CredentialError::TargetName)?;
                if let Some(slot) = name.strip_prefix(&self.0) {
                    slots.push(slot.to_owned());
                }
            }
        }
        slots.sort_unstable();
        Ok(slots)
    }
}

pub(crate) fn table(lua: &Lua, prefix: &str, plugin: &str) -> mlua::Result<Table> {
    let store = Credentials::with_prefix(prefix, plugin).into_lua_err()?;
    let secrets = lua.create_table()?;
    let s = store.clone();
    secrets.set(
        "get",
        lua.create_function(move |lua, slot: String| {
            s.get(&slot)
                .into_lua_err()?
                .map(|bytes| lua.create_string(bytes))
                .transpose()
        })?,
    )?;
    let s = store.clone();
    secrets.set(
        "has",
        lua.create_function(move |_, slot: String| s.has(&slot).into_lua_err())?,
    )?;
    let s = store.clone();
    secrets.set(
        "set",
        lua.create_function(move |_, (slot, value): (String, LuaString)| {
            s.set(&slot, &value.as_bytes()).into_lua_err()
        })?,
    )?;
    let s = store.clone();
    secrets.set(
        "delete",
        lua.create_function(move |_, slot: String| s.delete(&slot).into_lua_err())?,
    )?;
    secrets.set(
        "list",
        lua.create_function(move |_, ()| store.list().into_lua_err())?,
    )?;
    Ok(secrets)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn lua_credentials_are_local_to_the_plugin_and_leave_no_entries() -> mlua::Result<()> {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let prefix = format!("IslandTest-{}-{nonce}", std::process::id());
        struct Cleanup(String);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                for id in ["a", "ab"] {
                    let store = Credentials::with_prefix(&self.0, id).unwrap();
                    for slot in store.list().unwrap() {
                        store.delete(&slot).unwrap();
                    }
                }
            }
        }
        let _cleanup = Cleanup(prefix.clone());
        let lua = Lua::new();
        lua.globals().set("a", table(&lua, &prefix, "a")?)?;
        lua.globals().set("b", table(&lua, &prefix, "ab")?)?;
        lua.load(
            r#"
            local slot, secret = "账户:测试", "bytes\0\255"
            assert(#a.list() == 0 and #b.list() == 0)
            a.set(slot, secret)
            assert(a.has(slot) and a.get(slot) == secret and a.list()[1] == slot)
            assert(not b.has(slot) and b.get(slot) == nil and #b.list() == 0)
            b.set(slot, "separate")
            a.set(slot, "")
            assert(a.get(slot) == "" and b.get(slot) == "separate")
            assert(not pcall(a.set, "bad\0slot", secret))
            assert(a.delete(slot) and not a.delete(slot))
            assert(not a.has(slot) and b.delete(slot))
            assert(#a.list() == 0 and #b.list() == 0)
        "#,
        )
        .exec()
    }
}
