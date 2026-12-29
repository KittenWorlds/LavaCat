//! Synthetic, page-file backed input section. No names, paths or page data.
//! This probe does not change the runner's ipc-channel transport.
use super::{Handle, SandboxError, acl::LocalPtr, last_error};
use std::ptr;
use windows_sys::Win32::{
    Foundation::{DuplicateHandle, ERROR_ACCESS_DENIED, HANDLE, INVALID_HANDLE_VALUE},
    Security::{
        Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
            SE_KERNEL_OBJECT,
        },
        DACL_SECURITY_INFORMATION, IsValidAcl, SECURITY_ATTRIBUTES,
    },
    System::{
        Memory::{
            CreateFileMappingW, FILE_MAP, FILE_MAP_READ, FILE_MAP_WRITE, MapViewOfFile,
            PAGE_READWRITE, UnmapViewOfFile,
        },
        Threading::GetCurrentProcess,
    },
};

const BYTES: u32 = 4096;

fn section() -> Result<Handle, SandboxError> {
    let mut sd = ptr::null_mut();
    // SAFETY: static NUL-terminated SDDL and valid output pointer. D:P requests
    // a protected empty DACL. A null DACL would grant access, so check below.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            windows_sys::core::w!("D:P"),
            SDDL_REVISION_1,
            &mut sd,
            ptr::null_mut(),
        )
    } == 0
    {
        return Err(last_error("section_descriptor"));
    }
    let descriptor = LocalPtr(sd);
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: 0,
    };
    // SAFETY: a nonzero size with INVALID_HANDLE_VALUE requests private
    // page-file backing. No name. The descriptor lives through creation.
    let writer = Handle::new(unsafe {
        CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            &attributes,
            PAGE_READWRITE,
            0,
            BYTES,
            ptr::null(),
        )
    })?;
    let mut acl = ptr::null_mut();
    let mut actual = ptr::null_mut();
    // SAFETY: the creator owns the handle. Only the security descriptor
    // returned by GetSecurityInfo is freed, not the DACL inside it.
    let status = unsafe {
        GetSecurityInfo(
            writer.0,
            SE_KERNEL_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut acl,
            ptr::null_mut(),
            &mut actual,
        )
    };
    if status != 0 {
        return Err(SandboxError::Win32At("section_dacl", status));
    }
    let _actual = LocalPtr(actual);
    // SAFETY: the checked, non-null ACL is owned by the live descriptor.
    if acl.is_null() || unsafe { IsValidAcl(acl) == 0 || (*acl).AceCount != 0 } {
        return Err(SandboxError::Protocol("section_dacl"));
    }
    Ok(writer)
}

fn view(handle: HANDLE, access: FILE_MAP) -> Result<(), SandboxError> {
    // SAFETY: ask Windows for one fixed-size view of the probe object.
    // No bytes are dereferenced or exposed to the caller.
    let view = unsafe { MapViewOfFile(handle, access, 0, 0, BYTES as usize) };
    if view.Value.is_null() {
        return Err(last_error("section_view"));
    }
    // SAFETY: release the unique view returned by the call above exactly once.
    if unsafe { UnmapViewOfFile(view) } == 0 {
        return Err(last_error("section_unmap"));
    }
    Ok(())
}

/// Return only the reduced handle. No writer survives into process creation.
pub(super) fn reader() -> Result<Handle, SandboxError> {
    let writer = section()?;
    // A working writer is the positive control for the same mapping.
    view(writer.0, FILE_MAP_WRITE)?;
    let mut read = ptr::null_mut();
    // SAFETY: the pseudo-handle names this process on both sides. Pass only
    // read rights, without DUPLICATE_SAME_ACCESS or inheritance at this point.
    let ok = unsafe {
        let here = GetCurrentProcess();
        DuplicateHandle(here, writer.0, here, &mut read, FILE_MAP_READ, 0, 0)
    };
    if ok == 0 {
        return Err(last_error("section_duplicate"));
    }
    Handle::new(read)
}

/// Require both positive and negative OS evidence in the restricted child.
pub(super) fn verify(handle: HANDLE) -> Result<(), SandboxError> {
    view(handle, FILE_MAP_READ)?;
    match view(handle, FILE_MAP_WRITE) {
        Err(SandboxError::Win32At("section_view", ERROR_ACCESS_DENIED)) => Ok(()),
        Ok(()) => Err(SandboxError::Protocol("writable_section")),
        Err(other) => Err(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_reduced_handle_meets_the_input_contract() {
        let writer = section().unwrap();
        assert_eq!(
            verify(writer.0),
            Err(SandboxError::Protocol("writable_section"))
        );
        assert!(verify(ptr::null_mut()).is_err());
        let read = reader().unwrap();
        verify(read.0).unwrap();
    }
}
