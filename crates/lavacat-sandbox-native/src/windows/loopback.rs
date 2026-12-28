//! Check the effective Windows loopback exception list for this probe's SID.
//! Never change the list or retain or log any of its entries.
use super::{SandboxError, Sid};
use std::ptr;
use windows_sys::Win32::{
    NetworkManagement::WindowsFirewall::NetworkIsolationGetAppContainerConfig,
    Security::EqualSid,
    System::Memory::{GetProcessHeap, HeapFree},
};

pub(super) fn require_restricted(sid: &Sid) -> Result<(), SandboxError> {
    let mut count = 0;
    let mut entries = ptr::null_mut();
    // SAFETY: the OS fills a count and an array of SID_AND_ATTRIBUTES.
    // On success we own the array and each referenced SID.
    let error = unsafe { NetworkIsolationGetAppContainerConfig(&mut count, &mut entries) };
    if error != 0 {
        return Err(SandboxError::Win32At("loopback_config", error));
    }
    if entries.is_null() {
        return if count == 0 {
            Ok(())
        } else {
            Err(SandboxError::Protocol("loopback_config"))
        };
    }
    let mut restricted = true;
    // SAFETY: the count and owned entries come from the same successful
    // call. The documented allocator is the process heap for both levels.
    // Check only equality to the probe SID. Do not return before freeing all.
    unsafe {
        let heap = GetProcessHeap();
        for i in 0..count {
            let entry = (*entries.add(i as usize)).Sid;
            if entry.is_null() {
                restricted = false;
                continue;
            }
            if EqualSid(entry, sid.0) != 0 {
                restricted = false;
            }
            HeapFree(heap, 0, entry.cast());
        }
        HeapFree(heap, 0, entries.cast());
    }
    if !restricted {
        return Err(SandboxError::Protocol("loopback_exemption"));
    }
    Ok(())
}
