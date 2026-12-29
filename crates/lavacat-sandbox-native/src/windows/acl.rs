//! Explicit, file-scoped installation step. The probe never edits ACLs.
use super::{SandboxError, Sid, last_error};
use std::{
    ffi::c_void,
    fs::OpenOptions,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
    ptr,
};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{
        ACL,
        Authorization::{
            EXPLICIT_ACCESS_W, GRANT_ACCESS, GetSecurityInfo, SE_FILE_OBJECT, SetEntriesInAclW,
            SetSecurityInfo, TRUSTEE_IS_SID, TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
        },
        DACL_SECURITY_INFORMATION, NO_INHERITANCE,
    },
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ,
        FILE_READ_ATTRIBUTES, FILE_SHARE_READ, GetFileInformationByHandle, READ_CONTROL, WRITE_DAC,
    },
};

/// `LocalFree` 管理的 Win32 本地分配指针（安全描述符或 ACL）。
pub(super) struct LocalPtr(pub(super) *mut c_void);

impl Drop for LocalPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: 指针来自 GetSecurityInfo、SDDL 转换或 SetEntriesInAclW，均要求 LocalFree。
            unsafe { LocalFree(self.0) };
        }
    }
}

/// Only touch a single regular executable, by the same handle throughout.
pub(crate) fn provision(executable: &Path) -> Result<(), SandboxError> {
    if !executable
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        return Err(SandboxError::Protocol("executable_required"));
    }
    let file = OpenOptions::new()
        .access_mode(READ_CONTROL | WRITE_DAC | FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .share_mode(FILE_SHARE_READ)
        .open(executable)
        .map_err(|e| SandboxError::Win32At("acl_open", e.raw_os_error().unwrap_or(0) as u32))?;
    let handle = file.as_raw_handle();
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the file owns this handle and info is an initialized output buffer.
    if unsafe { GetFileInformationByHandle(handle, &mut info) } == 0 {
        return Err(last_error("acl_file"));
    }
    if info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != 0
        || info.nNumberOfLinks != 1
    {
        return Err(SandboxError::Protocol("single_file_required"));
    }
    let sid = Sid::derive()?;
    let mut old_acl: *mut ACL = ptr::null_mut();
    let mut sd: *mut c_void = ptr::null_mut();
    // SAFETY: 当前文件句柄存活；请求 DACL 及完整安全描述符，
    // 仅安全描述符指针可交给 LocalFree（DACL 是其内部偏移）。
    let status = unsafe {
        GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut old_acl,
            ptr::null_mut(),
            &mut sd,
        )
    };
    let _sd = LocalPtr(sd);
    if status != 0 {
        return Err(SandboxError::Win32At("acl_get", status));
    }
    if old_acl.is_null() {
        return Err(SandboxError::Protocol("missing_dacl"));
    }
    let entry = EXPLICIT_ACCESS_W {
        grfAccessPermissions: FILE_GENERIC_READ | FILE_GENERIC_EXECUTE,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: NO_INHERITANCE,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: ptr::null_mut(),
            MultipleTrusteeOperation: 0,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_UNKNOWN,
            // SAFETY: TrusteeForm=TRUSTEE_IS_SID 时该字段按 PSID 解释。
            ptstrName: sid.0 as windows_sys::core::PWSTR,
        },
    };
    let mut new_acl: *mut ACL = ptr::null_mut();
    // SAFETY: entry 与 old_acl（位于 _sd 内）有效；新 ACL 由 LocalPtr 释放。
    let status = unsafe { SetEntriesInAclW(1, &entry, old_acl, &mut new_acl) };
    let _new = LocalPtr(new_acl as *mut c_void);
    if status != 0 {
        return Err(SandboxError::Win32At("acl_merge", status));
    }
    // SAFETY: new_acl is valid until _new drops. No temporary path is reopened.
    let status = unsafe {
        SetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            new_acl,
            ptr::null_mut(),
        )
    };
    if status != 0 {
        return Err(SandboxError::Win32At("acl_set", status));
    }
    Ok(())
}
