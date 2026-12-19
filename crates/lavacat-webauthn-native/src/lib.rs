//! FFI adapter to Microsoft's webauthn.h (Windows 10 1903+). No raw ABI
//! types escape, all output buffers are copied before their matching Free.
//! This crate does not decide origin, RP ID, or which credential to select.
#![cfg(windows)]
#![deny(unsafe_op_in_unsafe_fn)]

use std::{ptr, sync::mpsc, time::Duration};
use windows_sys::{
    Win32::{
        Foundation::*, Networking::WindowsWebServices::*,
        UI::WindowsAndMessaging::GetWindowThreadProcessId,
    },
    core::GUID,
};

/// Failures with defined WebAuthn §5.1 mapping.
#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    /// No device or user denial.
    Denied,
    /// An excluded credential exists.
    Excluded,
    /// Operation canceled.
    Cancelled,
    /// Deadline elapsed.
    Timeout,
    /// Unsupported options.
    Unsupported,
    /// Unexpected native failure or malformed output.
    Invalid,
}

/// WebAuthn §5.4.6 user verification and resident-key preference.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Preference {
    /// Mandatory.
    Required,
    /// Use when available.
    Preferred,
    /// Avoid when possible.
    Discouraged,
}

/// Inputs shared by both Windows API calls. All data is held for the whole
/// synchronous call. HWND is checked against the current process.
pub struct Request<'a> {
    /// Browser window, never accepted from the page.
    pub window: isize,
    /// Normalized WebAuthn RP ID.
    pub rp_id: &'a str,
    /// Exact serialized client data (WebAuthn §5.8.1).
    pub client_data: &'a [u8],
    /// Exclusion or allow list.
    pub credentials: Vec<&'a [u8]>,
    /// Time remaining.
    pub timeout: Duration,
    /// User verification preference.
    pub verification: Preference,
}

/// Options unique to WebAuthNAuthenticatorMakeCredential.
pub struct Registration<'a> {
    /// RP display name.
    pub rp_name: &'a str,
    /// User handle.
    pub user: &'a [u8],
    /// Account name.
    pub name: &'a str,
    /// Display name.
    pub display_name: &'a str,
    /// Discoverable credential preference.
    pub resident_key: Preference,
}

/// Owned fields returned by WebAuthNAuthenticatorGetAssertion.
pub struct Assertion {
    /// Credential ID.
    pub id: Vec<u8>,
    /// Authenticator data.
    pub data: Vec<u8>,
    /// DER signature.
    pub signature: Vec<u8>,
    /// User ID for discoverable assertions.
    pub user: Option<Vec<u8>>,
}

/// Platform availability as reported by WebAuthNIsUserVerifyingPlatformAuthenticatorAvailable.
pub fn available() -> bool {
    let mut value = 0;
    // SAFETY: value is writable for the duration of this synchronous query.
    unsafe { WebAuthNIsUserVerifyingPlatformAuthenticatorAvailable(&mut value) >= 0 && value != 0 }
}

fn check(hr: i32) -> Result<(), Failure> {
    if hr >= 0 {
        return Ok(());
    }
    Err(match hr {
        NTE_EXISTS => Failure::Excluded,
        NTE_USER_CANCELLED => Failure::Cancelled,
        NTE_NOT_SUPPORTED => Failure::Unsupported,
        NTE_NOT_FOUND | NTE_DEVICE_NOT_FOUND => Failure::Denied,
        h if h as u32 == 0x80070000 | ERROR_CANCELLED => Failure::Cancelled,
        h if h as u32 == 0x80070000 | ERROR_TIMEOUT => Failure::Timeout,
        _ => Failure::Invalid,
    })
}

fn wide(s: &str) -> Result<Vec<u16>, Failure> {
    if s.len() > 1024 || s.contains('\0') {
        return Err(Failure::Invalid);
    }
    Ok(s.encode_utf16().chain(Some(0)).collect())
}

// SAFETY: the caller supplies a buffer from a live successful WebAuthn result.
// Its lifetime ends at the corresponding WebAuthNFree* call.
unsafe fn copy(p: *const u8, n: u32, max: u32) -> Result<Vec<u8>, Failure> {
    if p.is_null() || n == 0 || n > max {
        return Err(Failure::Invalid);
    }
    // SAFETY: required by this function's caller, size is nonzero and bounded.
    Ok(unsafe { std::slice::from_raw_parts(p, n as usize) }.to_vec())
}

// Keep both pointer arrays and their backing storage live until invoke returns.
struct Inputs {
    hwnd: HWND,
    rp: Vec<u16>,
    client: Vec<u8>,
    ids: Vec<Vec<u8>>,
    verification: u32,
    timeout: u32,
}

impl Inputs {
    fn new(request: Request<'_>) -> Result<Self, Failure> {
        let hwnd = request.window as HWND;
        let mut pid = 0;
        // SAFETY: hwnd is an opaque handle checked by the OS, pid is a valid out pointer.
        if hwnd.is_null()
            || unsafe { GetWindowThreadProcessId(hwnd, &mut pid) } == 0
            || pid != std::process::id()
        {
            return Err(Failure::Denied);
        }
        if !(1..=8192).contains(&request.client_data.len())
            || request.credentials.len() > 64
            || request
                .credentials
                .iter()
                .any(|id| !(1..=1023).contains(&id.len()))
        {
            return Err(Failure::Invalid);
        }
        let verification = match request.verification {
            Preference::Required => WEBAUTHN_USER_VERIFICATION_REQUIREMENT_REQUIRED,
            Preference::Preferred => WEBAUTHN_USER_VERIFICATION_REQUIREMENT_PREFERRED,
            Preference::Discouraged => WEBAUTHN_USER_VERIFICATION_REQUIREMENT_DISCOURAGED,
        };
        Ok(Self {
            hwnd,
            rp: wide(request.rp_id)?,
            client: request.client_data.to_vec(),
            ids: request.credentials.iter().map(|id| id.to_vec()).collect(),
            verification,
            timeout: request.timeout.as_millis().clamp(1, 120_000) as u32,
        })
    }

    fn invoke<T>(
        &mut self,
        cancelled: impl Fn() -> bool + Sync,
        call: impl FnOnce(
            &Self,
            WEBAUTHN_CLIENT_DATA,
            WEBAUTHN_CREDENTIALS,
            &mut GUID,
        ) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        if cancelled() {
            return Err(Failure::Cancelled);
        }
        let client = WEBAUTHN_CLIENT_DATA {
            dwVersion: WEBAUTHN_CLIENT_DATA_CURRENT_VERSION,
            cbClientDataJSON: self.client.len() as u32,
            pbClientDataJSON: self.client.as_mut_ptr(),
            pwszHashAlgId: WEBAUTHN_HASH_ALGORITHM_SHA_256,
        };
        let mut credentials: Vec<_> = self
            .ids
            .iter_mut()
            .map(|id| WEBAUTHN_CREDENTIAL {
                dwVersion: WEBAUTHN_CREDENTIAL_CURRENT_VERSION,
                cbId: id.len() as u32,
                pbId: id.as_mut_ptr(),
                pwszCredentialType: WEBAUTHN_CREDENTIAL_TYPE_PUBLIC_KEY,
            })
            .collect();
        let list = WEBAUTHN_CREDENTIALS {
            cCredentials: credentials.len() as u32,
            pCredentials: if credentials.is_empty() {
                ptr::null_mut()
            } else {
                credentials.as_mut_ptr()
            },
        };
        let mut id = GUID::default();
        // SAFETY: the OS fills the caller-owned GUID synchronously.
        check(unsafe { WebAuthNGetCancellationId(&mut id) })?;
        let watch_id = id;
        std::thread::scope(|scope| {
            let (tx, rx) = mpsc::channel::<()>();
            let cancelled = &cancelled;
            scope.spawn(move || {
                while let Err(mpsc::RecvTimeoutError::Timeout) =
                    rx.recv_timeout(Duration::from_millis(40))
                {
                    if cancelled() {
                        // SAFETY: only a copy of the active operation's GUID is used.
                        unsafe {
                            WebAuthNCancelCurrentOperation(&watch_id);
                        }
                    }
                }
            });
            let result = call(self, client, list, &mut id);
            drop(tx);
            result
        })
    }
}

/// Windows Hello registration via WebAuthNAuthenticatorMakeCredential. The
/// caller checks RP, UV, flags, CBOR and COSE after return (WebAuthn §6.1).
pub fn register(
    request: Request<'_>,
    user: Registration<'_>,
    cancelled: impl Fn() -> bool + Sync,
) -> Result<Vec<u8>, Failure> {
    if !(1..=64).contains(&user.user.len()) {
        return Err(Failure::Invalid);
    }
    let mut inputs = Inputs::new(request)?;
    let rp_name = wide(user.rp_name)?;
    let name = wide(user.name)?;
    let display = wide(user.display_name)?;
    let mut handle = user.user.to_vec();
    inputs.invoke(cancelled, |inputs, client, list, id| {
        let rp = WEBAUTHN_RP_ENTITY_INFORMATION {
            dwVersion: WEBAUTHN_RP_ENTITY_INFORMATION_CURRENT_VERSION,
            pwszId: inputs.rp.as_ptr(),
            pwszName: rp_name.as_ptr(),
            ..Default::default()
        };
        let account = WEBAUTHN_USER_ENTITY_INFORMATION {
            dwVersion: WEBAUTHN_USER_ENTITY_INFORMATION_CURRENT_VERSION,
            cbId: handle.len() as u32,
            pbId: handle.as_mut_ptr(),
            pwszName: name.as_ptr(),
            pwszDisplayName: display.as_ptr(),
            ..Default::default()
        };
        let mut alg = WEBAUTHN_COSE_CREDENTIAL_PARAMETER {
            dwVersion: WEBAUTHN_COSE_CREDENTIAL_PARAMETER_CURRENT_VERSION,
            pwszCredentialType: WEBAUTHN_CREDENTIAL_TYPE_PUBLIC_KEY,
            lAlg: WEBAUTHN_COSE_ALGORITHM_ECDSA_P256_WITH_SHA256,
        };
        let params = WEBAUTHN_COSE_CREDENTIAL_PARAMETERS {
            cCredentialParameters: 1,
            pCredentialParameters: &mut alg,
        };
        // SAFETY: version query takes no arguments and has no preconditions.
        let modern = unsafe { WebAuthNGetApiVersionNumber() } >= WEBAUTHN_API_VERSION_3;
        let options = WEBAUTHN_AUTHENTICATOR_MAKE_CREDENTIAL_OPTIONS {
            dwVersion: if modern {
                WEBAUTHN_AUTHENTICATOR_MAKE_CREDENTIAL_OPTIONS_VERSION_4
            } else {
                WEBAUTHN_AUTHENTICATOR_MAKE_CREDENTIAL_OPTIONS_VERSION_2
            },
            dwTimeoutMilliseconds: inputs.timeout,
            CredentialList: list,
            pCancellationId: id,
            dwAuthenticatorAttachment: WEBAUTHN_AUTHENTICATOR_ATTACHMENT_PLATFORM,
            dwUserVerificationRequirement: inputs.verification,
            bRequireResidentKey: i32::from(user.resident_key == Preference::Required),
            bPreferResidentKey: i32::from(modern && user.resident_key == Preference::Preferred),
            dwAttestationConveyancePreference: WEBAUTHN_ATTESTATION_CONVEYANCE_PREFERENCE_NONE,
            ..Default::default()
        };
        let mut out = ptr::null_mut();
        // SAFETY: all referenced buffers, UTF-16 strings and list entries remain
        // live through this synchronous call. The out pointer starts null.
        check(unsafe {
            WebAuthNAuthenticatorMakeCredential(
                inputs.hwnd,
                &rp,
                &account,
                &params,
                &client,
                &options,
                &mut out,
            )
        })?;
        // SAFETY: success transfers an attestation valid until the matching Free.
        let data = unsafe { out.as_ref() }.ok_or(Failure::Invalid)?;
        // SAFETY: use only v1 fields while the OS owns their backing memory.
        let result = unsafe {
            copy(
                data.pbAuthenticatorData,
                data.cbAuthenticatorData,
                12 * 1024,
            )
        };
        // SAFETY: the successful call allocated out, freed exactly once here.
        unsafe {
            WebAuthNFreeCredentialAttestation(out);
        }
        result
    })
}

/// Windows Hello assertion via WebAuthNAuthenticatorGetAssertion.
pub fn authenticate(
    request: Request<'_>,
    cancelled: impl Fn() -> bool + Sync,
) -> Result<Assertion, Failure> {
    Inputs::new(request)?.invoke(cancelled, |inputs, client, list, id| {
        let options = WEBAUTHN_AUTHENTICATOR_GET_ASSERTION_OPTIONS {
            dwVersion: WEBAUTHN_AUTHENTICATOR_GET_ASSERTION_OPTIONS_VERSION_3,
            dwTimeoutMilliseconds: inputs.timeout,
            CredentialList: list,
            pCancellationId: id,
            dwAuthenticatorAttachment: WEBAUTHN_AUTHENTICATOR_ATTACHMENT_PLATFORM,
            dwUserVerificationRequirement: inputs.verification,
            ..Default::default()
        };
        let mut out = ptr::null_mut();
        // SAFETY: the inputs and out slot live throughout this synchronous call.
        check(unsafe {
            WebAuthNAuthenticatorGetAssertion(
                inputs.hwnd,
                inputs.rp.as_ptr(),
                &client,
                &options,
                &mut out,
            )
        })?;
        // SAFETY: success transfers an assertion valid until the matching Free.
        let data = unsafe { out.as_ref() }.ok_or(Failure::Invalid)?;
        // SAFETY: only v1 fields are read from the OS-owned result. Capture
        // errors inside the closure so malformed output also reaches Free.
        let result = (|| unsafe {
            Ok(Assertion {
                id: copy(data.Credential.pbId, data.Credential.cbId, 1023)?,
                data: copy(
                    data.pbAuthenticatorData,
                    data.cbAuthenticatorData,
                    12 * 1024,
                )?,
                signature: copy(data.pbSignature, data.cbSignature, 72)?,
                user: if data.cbUserId == 0 {
                    None
                } else {
                    Some(copy(data.pbUserId, data.cbUserId, 64)?)
                },
            })
        })();
        // SAFETY: out came from the matching API and has not been freed.
        unsafe {
            WebAuthNFreeAssertion(out);
        }
        result
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn windows_error_and_input_boundaries() {
        assert_eq!(check(NTE_EXISTS), Err(Failure::Excluded));
        assert_eq!(check(NTE_DEVICE_NOT_FOUND), Err(Failure::Denied));
        assert_eq!(check(NTE_USER_CANCELLED), Err(Failure::Cancelled));
        assert!(wide("a\0b").is_err());
        assert_eq!(wide("a").unwrap(), [97, 0]);
        // This is a capability query only. No prompt or credential is created.
        let _ = available();
    }
}
