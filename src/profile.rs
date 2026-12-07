use std::{ffi::OsString, io, os::windows::{ffi::OsStringExt, io::{AsRawHandle, FromRawHandle, OwnedHandle}}, path::PathBuf, ptr::null_mut};
use windows_core::{HRESULT, PWSTR};
use windows_sys::{
    core::GUID,
    Win32::{
        Security::{GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, SECURITY_MAX_SID_SIZE, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenIntegrityLevel},
        System::{Com::CoTaskMemFree, SystemServices::SECURITY_MANDATORY_MEDIUM_RID, Threading::{GetCurrentProcess, OpenProcessToken}},
        UI::Shell::{FOLDERID_LocalAppData, FOLDERID_LocalAppDataLow, KF_FLAG_CREATE, KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath},
    },
};

pub fn data_directory() -> Result<PathBuf, Box<dyn std::error::Error>> {
    let mut local = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA is not set")?);
    // Preserve an explicit LOCALAPPDATA override (including test profiles).
    // A low-integrity process cannot write the ordinary Windows LocalAppData.
    if low_integrity()? && local == known_folder(&FOLDERID_LocalAppData, KF_FLAG_DONT_VERIFY as u32)? {
        local = known_folder(&FOLDERID_LocalAppDataLow, KF_FLAG_CREATE as u32)?;
    }
    Ok(local.join("LightBrowser"))
}

fn low_integrity() -> io::Result<bool> {
    let mut handle = null_mut();
    // SAFETY: GetCurrentProcess returns a valid pseudo-handle, and handle is writable.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut handle) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: OpenProcessToken succeeded and transferred ownership of the handle.
    let token = unsafe { OwnedHandle::from_raw_handle(handle) };
    const WORDS: usize = (size_of::<TOKEN_MANDATORY_LABEL>() + SECURITY_MAX_SID_SIZE as usize).div_ceil(size_of::<usize>());
    let mut buffer = [0usize; WORDS];
    let mut returned = 0;
    // SAFETY: buffer has pointer alignment and space for the label plus its SID.
    if unsafe { GetTokenInformation(token.as_raw_handle(), TokenIntegrityLevel, buffer.as_mut_ptr().cast(),
        size_of_val(&buffer) as u32, &mut returned) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: Windows returned a mandatory label whose valid SID is in buffer.
    unsafe {
        let sid = (*buffer.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        let count = *GetSidSubAuthorityCount(sid);
        if count == 0 { return Err(io::Error::new(io::ErrorKind::InvalidData, "empty integrity SID")); }
        Ok(*GetSidSubAuthority(sid, u32::from(count - 1)) < SECURITY_MANDATORY_MEDIUM_RID as u32)
    }
}

fn known_folder(id: &GUID, flags: u32) -> windows_core::Result<PathBuf> {
    let mut value = null_mut();
    // SAFETY: value is an out pointer. Any returned string is owned by the caller
    // and NUL-terminated on success; copy it before releasing the allocation.
    unsafe {
        let result = HRESULT(SHGetKnownFolderPath(id, flags, null_mut(), &mut value)).ok();
        let path = result.map(|()| PathBuf::from(OsString::from_wide(PWSTR::from_raw(value).as_wide())));
        CoTaskMemFree(value.cast());
        path
    }
}
