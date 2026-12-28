//! Validate the suspended process token independently of child output.
use super::{Handle, SandboxError, Sid, last_error};
use std::ptr;
use windows_sys::Win32::{
    Foundation::HANDLE,
    Security::{
        EqualSid, GetTokenInformation, TOKEN_APPCONTAINER_INFORMATION, TOKEN_GROUPS, TOKEN_QUERY,
        TokenAppContainerSid, TokenCapabilities, TokenIsAppContainer,
    },
    System::Threading::OpenProcessToken,
};

pub(super) fn verify(process: HANDLE, sid: &Sid) -> Result<(), SandboxError> {
    let mut raw = ptr::null_mut();
    // SAFETY: the caller owns a live process handle. Query access is sufficient.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut raw) } == 0 {
        return Err(last_error("token_open"));
    }
    let token = Handle::new(raw)?;
    let mut is_container = 0u32;
    let mut returned = 0u32;
    // SAFETY: TokenIsAppContainer writes a DWORD into the provided buffer.
    let ok = unsafe {
        GetTokenInformation(
            token.0,
            TokenIsAppContainer,
            ptr::from_mut(&mut is_container).cast(),
            size_of::<u32>() as u32,
            &mut returned,
        )
    };
    if ok == 0 {
        return Err(last_error("token_query"));
    }
    if returned != size_of::<u32>() as u32 || is_container != 1 {
        return Err(SandboxError::Protocol("app_container"));
    }

    // An empty group list fits into TOKEN_GROUPS. Reject insufficient buffer
    // as well as any nonempty list instead of allocating for arbitrary groups.
    let mut groups = TOKEN_GROUPS::default();
    // SAFETY: groups is correctly aligned and initialized. Only inspect GroupCount.
    let ok = unsafe {
        GetTokenInformation(
            token.0,
            TokenCapabilities,
            ptr::from_mut(&mut groups).cast(),
            size_of::<TOKEN_GROUPS>() as u32,
            &mut returned,
        )
    };
    if ok == 0 {
        return Err(last_error("token_capabilities"));
    }
    if returned < size_of::<u32>() as u32 || groups.GroupCount != 0 {
        return Err(SandboxError::Protocol("capabilities"));
    }

    // Include space for the in-buffer SID, keep the header pointer-aligned.
    #[repr(C)]
    struct Container {
        info: TOKEN_APPCONTAINER_INFORMATION,
        data: [u8; 128],
    }
    let mut value = Container {
        info: TOKEN_APPCONTAINER_INFORMATION::default(),
        data: [0; 128],
    };
    // SAFETY: GetTokenInformation owns no storage beyond this bounded output.
    let ok = unsafe {
        GetTokenInformation(
            token.0,
            TokenAppContainerSid,
            ptr::from_mut(&mut value).cast(),
            size_of::<Container>() as u32,
            &mut returned,
        )
    };
    if ok == 0 {
        return Err(last_error("token_sid"));
    }
    let actual = value.info.TokenAppContainer;
    if returned < size_of::<TOKEN_APPCONTAINER_INFORMATION>() as u32 || actual.is_null() {
        return Err(SandboxError::Protocol("sid_missing"));
    }
    // SAFETY: the OS-supplied SID is live in value, the expected SID in sid.
    if unsafe { EqualSid(actual, sid.0) } == 0 {
        return Err(SandboxError::Protocol("sid_mismatch"));
    }
    Ok(())
}
