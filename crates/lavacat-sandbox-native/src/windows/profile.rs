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
