//! Installation can supply a pre-existing profile. Otherwise the probe
//! owns its transient profile until all of its child handles have closed.
use super::{APP_CONTAINER_NAME, SandboxError, Sid, wide};
use std::{ffi::OsStr, ptr};
use windows_sys::Win32::Security::Isolation::{
    CreateAppContainerProfile, DeleteAppContainerProfile,
};

pub(super) struct Profile {
    pub(super) sid: Sid,
    created: Option<Vec<u16>>,
}

impl Profile {
    pub(super) fn open() -> Result<Self, SandboxError> {
        let name = wide(OsStr::new(APP_CONTAINER_NAME));
        let mut raw = ptr::null_mut();
        // SAFETY: all strings are valid UTF-16 with a terminator, the
        // capability array is empty and raw receives the package SID.
        let hr = unsafe {
            CreateAppContainerProfile(
                name.as_ptr(),
                name.as_ptr(),
                name.as_ptr(),
                ptr::null(),
                0,
                &mut raw,
            )
        };
        // HRESULT_FROM_WIN32(ERROR_ALREADY_EXISTS). Never remove a profile
        // supplied by the installer or created by a different process.
        if hr == 0x800700B7u32 as i32 {
            return Ok(Self {
                sid: Sid::derive()?,
                created: None,
            });
        }
        if hr != 0 {
            return Err(SandboxError::HResult(hr));
        }
        if raw.is_null() {
            return Err(SandboxError::Protocol("profile_sid"));
        }
        Ok(Self {
            sid: Sid(raw),
            created: Some(name),
        })
    }

    pub(super) fn close(&mut self) -> Result<(), SandboxError> {
        if let Some(name) = self.created.take() {
            // SAFETY: only S_OK from creation grants ownership of this name.
            // The child and any job or token referencing it are gone.
            let hr = unsafe { DeleteAppContainerProfile(name.as_ptr()) };
            if hr != 0 {
                return Err(SandboxError::HResult(hr));
            }
        }
        Ok(())
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

// The Windows AppContainer startup path uses these variables even before
// user code runs. Get them from OS APIs, never copy the controller environment.
pub(super) fn environment(sid: &Sid) -> Result<Vec<u16>, SandboxError> {
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Globalization::lstrlenW,
        Security::{Authorization::ConvertSidToStringSidW, Isolation::GetAppContainerFolderPath},
        System::{Com::CoTaskMemFree, SystemInformation::GetSystemWindowsDirectoryW},
    };

    let mut system = vec![0u16; 32768];
    // SAFETY: the OS receives the writable capacity in UTF-16 units.
    let count =
        unsafe { GetSystemWindowsDirectoryW(system.as_mut_ptr(), system.len() as u32) } as usize;
    if count == 0 || count >= system.len() {
        return Err(super::last_error("system_root"));
    }
    system.truncate(count);
    let mut text = ptr::null_mut();
    // SAFETY: sid is live and owned by Profile, output is freed with LocalFree.
    if unsafe { ConvertSidToStringSidW(sid.0, &mut text) } == 0 {
        return Err(super::last_error("profile_sid"));
    }
    let mut folder = ptr::null_mut();
    // SAFETY: text is NUL-terminated. Copy the OS result before releasing
    // the path with its documented COM allocator.
    let path = unsafe {
        let hr = GetAppContainerFolderPath(text, &mut folder);
        LocalFree(text.cast());
        if hr != 0 {
            return Err(SandboxError::HResult(hr));
        }
        if folder.is_null() {
            return Err(SandboxError::Protocol("profile_path"));
        }
        let length = lstrlenW(folder) as usize;
        let path = std::slice::from_raw_parts(folder, length).to_vec();
        CoTaskMemFree(folder.cast());
        path
    };
    if path.is_empty() {
        return Err(SandboxError::Protocol("profile_path"));
    }
    let mut temp = path.clone();
    temp.extend(r"\Temp".encode_utf16());
    let mut block = Vec::new();
    for (name, value) in [
        ("LOCALAPPDATA", &path),
        ("SystemRoot", &system),
        ("TEMP", &temp),
        ("TMP", &temp),
        ("windir", &system),
    ] {
        block.extend(name.encode_utf16());
        block.push(b'=' as u16);
        block.extend_from_slice(value);
        block.push(0);
    }
    block.push(0);
    Ok(block)
}
