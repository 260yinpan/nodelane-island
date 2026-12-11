use crate::{Error, native::Apartment};
use std::{
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
};
use windows::{
    Win32::{
        Foundation::{MAX_PATH, RPC_E_CHANGED_MODE},
        System::SystemInformation::GetSystemDirectoryW,
        UI::{
            Shell::{SE_ERR_ASSOCINCOMPLETE, SE_ERR_NOASSOC, ShellExecuteW},
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    },
    core::{HSTRING, PCWSTR, w},
};

/// Opens a file or directory with its registered Shell open verb.
pub fn open_path(path: &Path) -> Result<(), Error> {
    check(shell_open(&shell_path(path)?, None)?)
}

/// Opens a text file with its registered handler, falling back to the system
/// Notepad only when the association is missing or incomplete.
pub fn open_text_file(path: &Path) -> Result<(), Error> {
    open_text_with(path, shell_open)
}

fn shell_path(path: &Path) -> Result<HSTRING, Error> {
    let wide = HSTRING::from(path);
    if wide.is_empty() || wide.contains(&0) {
        return Err(Error::Check("expected a nonempty path without NUL"));
    }
    Ok(wide)
}

fn shell_open(file: &HSTRING, parameters: Option<&HSTRING>) -> Result<isize, Error> {
    // Shell extensions can require COM. Preserve an existing MTA on the caller.
    let _apartment = match Apartment::init() {
        Ok(apartment) => Some(apartment),
        Err(error) if error.code() == RPC_E_CHANGED_MODE => None,
        Err(error) => return Err(error.into()),
    };
    let parameters = parameters.map_or(PCWSTR::null(), |text| PCWSTR(text.as_ptr()));
    // SAFETY: HSTRING supplies terminated UTF-16 storage for the duration of the
    // synchronous call. The executable and its optional arguments are distinct.
    let status = unsafe { ShellExecuteW(None, w!("open"), file, parameters, None, SW_SHOWNORMAL) };
    Ok(status.0 as isize)
}

fn check(status: isize) -> Result<(), Error> {
    if status <= 32 {
        return Err(std::io::Error::other(format!("ShellExecuteW(open) returned {status}")).into());
    }
    Ok(())
}

pub(super) fn open_text_with(
    path: &Path,
    mut execute: impl FnMut(&HSTRING, Option<&HSTRING>) -> Result<isize, Error>,
) -> Result<(), Error> {
    let mut file = shell_path(path)?;
    let quote = u16::from(b'"');
    if file.contains(&quote) {
        return Err(Error::Check("a Windows file name cannot contain a quote"));
    }
    // Resolve once so both attempts name the same file even if a Shell extension
    // changes the process working directory during the association lookup.
    if !path.is_absolute() {
        file = HSTRING::from(std::path::absolute(path)?.as_path());
    }
    let status = execute(&file, None)?;
    if !matches!(
        u32::try_from(status),
        Ok(SE_ERR_NOASSOC | SE_ERR_ASSOCINCOMPLETE)
    ) {
        return check(status);
    }
    let slash = u16::from(b'\\');
    let trailing = file.iter().rev().take_while(|&&unit| unit == slash).count();
    let mut argument = Vec::with_capacity(file.len() + trailing + 2);
    argument.push(quote);
    argument.extend_from_slice(&file);
    // Backslashes immediately before the closing quote must occur in pairs.
    argument.extend(std::iter::repeat_n(slash, trailing));
    argument.push(quote);
    check(execute(
        &system_notepad()?,
        Some(&HSTRING::from_wide(&argument)),
    )?)
}

fn system_notepad() -> Result<HSTRING, Error> {
    let mut directory = vec![0; MAX_PATH as usize];
    loop {
        // SAFETY: The buffer length is supplied in UTF-16 code units. On an
        // insufficient buffer the returned capacity includes the terminator.
        let length = unsafe { GetSystemDirectoryW(Some(&mut directory)) } as usize;
        if length == 0 {
            return Err(windows::core::Error::from_thread().into());
        }
        if length < directory.len() {
            let system = PathBuf::from(OsString::from_wide(&directory[..length]));
            return Ok(HSTRING::from(system.join("notepad.exe").as_path()));
        }
        directory.resize(length + 1, 0);
    }
}
