//! Wide-string registry operations under HKEY_CURRENT_USER.

use crate::Error;
use std::{
    ffi::{OsStr, OsString},
    os::windows::ffi::{OsStrExt, OsStringExt},
};
use windows::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_PATH_NOT_FOUND, WIN32_ERROR},
        System::Registry::{
            HKEY_CURRENT_USER, REG_SZ, RRF_NOEXPAND, RRF_RT_REG_SZ, RegDeleteKeyValueW,
            RegDeleteKeyW, RegGetValueW, RegSetKeyValueW,
        },
    },
    core::HSTRING,
};

fn wide_name(name: &str) -> Result<HSTRING, Error> {
    if name.contains('\0') {
        return Err(Error::Check("registry name contains NUL"));
    }
    Ok(HSTRING::from(name))
}

fn deleted(status: WIN32_ERROR) -> Result<bool, Error> {
    if matches!(status, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
        return Ok(false);
    }
    status.ok()?;
    Ok(true)
}

/// A subkey path. Only writing a value creates a missing key.
pub struct CurrentUserKey(HSTRING);

impl CurrentUserKey {
    pub fn new(path: &str) -> Result<Self, Error> {
        if path.is_empty() {
            return Err(Error::Check("expected a current-user registry subkey"));
        }
        Ok(Self(wide_name(path)?))
    }

    pub fn read_string(&self, name: &str) -> Result<Option<OsString>, Error> {
        let name = wide_name(name)?;
        let mut buffer = vec![0_u16; 256];
        loop {
            let mut bytes = u32::try_from(size_of_val(buffer.as_slice()))
                .map_err(|_| Error::Check("REG_SZ exceeds Win32 byte count"))?;
            // SAFETY: The key and value names are terminated. The aligned output
            // buffer is writable for exactly the byte count passed to RegGetValueW.
            let status = unsafe {
                RegGetValueW(
                    HKEY_CURRENT_USER,
                    &self.0,
                    &name,
                    RRF_RT_REG_SZ | RRF_NOEXPAND,
                    None,
                    Some(buffer.as_mut_ptr().cast()),
                    Some(&mut bytes),
                )
            };
            match status {
                ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => return Ok(None),
                ERROR_MORE_DATA => {
                    buffer.resize((bytes as usize).div_ceil(size_of::<u16>()), 0);
                    continue;
                }
                _ => status.ok()?,
            }
            if !bytes.is_multiple_of(2) {
                return Err(Error::Check("odd byte count in REG_SZ"));
            }
            let text = buffer[..bytes as usize / 2]
                .strip_suffix(&[0])
                .filter(|s| !s.contains(&0))
                .ok_or(Error::Check("expected one terminated REG_SZ string"))?;
            return Ok(Some(OsString::from_wide(text)));
        }
    }

    pub fn set_string(&self, name: &str, value: &OsStr) -> Result<(), Error> {
        let name = wide_name(name)?;
        let mut data: Vec<_> = value.encode_wide().collect();
        if data.contains(&0) {
            return Err(Error::Check("registry string contains NUL"));
        }
        data.push(0);
        let bytes = u32::try_from(size_of_val(data.as_slice()))
            .map_err(|_| Error::Check("REG_SZ exceeds Win32 byte count"))?;
        // SAFETY: Both names stay live, and data owns all bytes including the terminating NUL.
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &self.0,
                &name,
                REG_SZ.0,
                Some(data.as_ptr().cast()),
                bytes,
            )
        }
        .ok()?;
        Ok(())
    }

    /// Returns whether the value existed.
    pub fn delete_value(&self, name: &str) -> Result<bool, Error> {
        let name = wide_name(name)?;
        // SAFETY: Both NUL-terminated names remain live through the call.
        deleted(unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &self.0, &name) })
    }

    /// Deletes this key and its values if it has no subkeys. Returns whether it existed.
    pub fn delete_leaf(&self) -> Result<bool, Error> {
        // SAFETY: self holds the terminated, nonempty subkey path through the call.
        deleted(unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, &self.0) })
    }
}
