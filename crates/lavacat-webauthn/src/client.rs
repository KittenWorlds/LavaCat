//! WebAuthn §§5.1–5.8. Credentials and raw options intentionally omit Debug.
use crate::data;
use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use url::{Host, Url};

/// Web IDL exception classes used by the WebAuthn §5.1 algorithms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Origin or RP policy violation.
    Security,
    /// Invalid Web IDL dictionary.
    Type,
    /// Challenge or descriptor outside the supported range.
    Data,
    /// No ES256 offer.
    NotSupported,
    /// No suitable credential/device, no activation, or consent declined.
    NotAllowed,
    /// Credential exclusion matched.
    InvalidState,
    /// Required authenticator property is unavailable.
    Constraint,
    /// Caller cancelled.
    Abort,
    /// Ceremony deadline expired.
    Timeout,
    /// Malformed authenticator response or I/O failure.
    Unknown,
}

/// Whether a final navigation URL is potentially trustworthy for this client
/// (Secure Contexts §3.1). An IP may be trustworthy but cannot be an RP ID.
pub fn is_secure_context(page: &str) -> bool {
    Url::parse(page).is_ok_and(|url| trustworthy(&url))
}

fn trustworthy(url: &Url) -> bool {
    match (url.scheme(), url.host()) {
        ("https", Some(_)) | ("http", Some(Host::Domain("localhost"))) => true,
        ("http", Some(Host::Ipv4(ip))) => ip.is_loopback(),
        ("http", Some(Host::Ipv6(ip))) => ip.is_loopback(),
        _ => false,
    }
}

fn relying_party(origin: &Url, requested: Option<&str>) -> Result<String, Error> {
    let host = origin.domain().ok_or(Error::Security)?;
    let input = requested.unwrap_or(host);
    if input.contains('%') || input.len() > 1024 {
        return Err(Error::Security);
    }
    let Host::Domain(rp) = Host::parse(input).map_err(|_| Error::Security)? else {
        return Err(Error::Security);
    };
    if rp.len() > 253
        || rp.split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        || (rp != host && !host.strip_suffix(&rp).is_some_and(|p| p.ends_with('.')))
        || (rp != "localhost" && psl::domain_str(&rp).is_none())
    {
        return Err(Error::Security);
    }
    Ok(rp)
}

/// WebAuthn §5.4.6 and §5.8.5 preference values.
#[derive(Deserialize, Default, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Requirement {
    /// Fail if unavailable.
    Required,
    /// Use if available.
    #[default]
    Preferred,
    /// Avoid unless required by the device.
    Discouraged,
}

/// Authenticator attachment modality (WebAuthn §5.4.5).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Attachment {
    /// Built into the platform.
    Platform,
    /// Portable authenticator.
    CrossPlatform,
}

/// PublicKeyCredentialDescriptor (WebAuthn §5.8.3).
#[derive(Deserialize, Clone)]
pub struct CredentialDescriptor {
    /// Opaque credential identifier.
    pub id: Vec<u8>,
    /// Public key credential type.
    #[serde(rename = "type")]
    pub kind: String,
    /// Optional transport hints. NFC/BLE are hints only.
    #[serde(default)]
    pub transports: Vec<String>,
}

/// PublicKeyCredentialRpEntity (WebAuthn §5.4.2).
#[derive(Deserialize)]
pub struct RelyingParty {
    /// Requested domain, without port.
    pub id: Option<String>,
    /// UI display name.
    pub name: String,
}

/// PublicKeyCredentialUserEntity (WebAuthn §5.4.3).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct User {
    /// Opaque 1–64 byte handle.
    pub id: Vec<u8>,
    /// RP-supplied account name.
    pub name: String,
    /// RP-supplied display name.
    pub display_name: String,
}

/// PublicKeyCredentialParameters (WebAuthn §5.8.2).
#[derive(Deserialize)]
pub struct CredentialParameter {
    /// Credential type.
    #[serde(rename = "type")]
    pub kind: String,
    /// COSE algorithm identifier.
    pub alg: i64,
}

/// AuthenticatorSelectionCriteria (WebAuthn §5.4.4).
#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct AuthenticatorSelection {
    /// Optional platform restriction.
    pub authenticator_attachment: Option<Attachment>,
    /// Discoverable credential requirement.
    pub resident_key: Option<Requirement>,
    /// Level 1 fallback when residentKey is absent.
    pub require_resident_key: bool,
    /// User verification policy.
    pub user_verification: Requirement,
}

/// PublicKeyCredentialCreationOptions subset (WebAuthn §5.4).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreationOptions {
    /// RP data.
    pub rp: RelyingParty,
    /// User data.
    pub user: User,
    /// Challenge snapshot.
    pub challenge: Vec<u8>,
    /// Algorithm offers.
    pub pub_key_cred_params: Vec<CredentialParameter>,
    /// Credential IDs to exclude.
    #[serde(default)]
    pub exclude_credentials: Vec<CredentialDescriptor>,
    /// Requested timeout in milliseconds.
    pub timeout: Option<u64>,
    /// Attachment, discoverability and verification.
    #[serde(default)]
    pub authenticator_selection: AuthenticatorSelection,
}

/// PublicKeyCredentialRequestOptions subset (WebAuthn §5.5).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestOptions {
    /// Requested RP domain.
    pub rp_id: Option<String>,
    /// Challenge snapshot.
    pub challenge: Vec<u8>,
    /// Empty selects the discoverable branch.
    #[serde(default)]
    pub allow_credentials: Vec<CredentialDescriptor>,
    /// Requested timeout in milliseconds.
    pub timeout: Option<u64>,
    /// User verification policy.
    #[serde(default)]
    pub user_verification: Requirement,
}

/// Normalized, browser-validated WebAuthn §5.1 request. Only constructors in
/// this module can set the effective RP and serialized client data.
pub struct Ceremony {
    origin: String,
    rp_id: String,
    client_data: Vec<u8>,
    timeout: Duration,
    options: Options,
}

/// Request payload selected by the calling Web IDL method.
pub enum Options {
    /// Registration.
    Create(CreationOptions),
    /// Authentication.
    Get(RequestOptions),
}

#[derive(Serialize)]
struct CollectedClientData<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    challenge: String,
    origin: &'a str,
    #[serde(rename = "crossOrigin")]
    cross_origin: bool,
}

impl Ceremony {
    /// Decode a bounded binding message. Only top-level documents are supported
    /// (WebAuthn §5.9). The page URL must come from browser navigation.
    pub fn from_json(page: &str, create: bool, json: &str, activated: bool) -> Result<Self, Error> {
        if !is_secure_context(page) {
            return Err(Error::Security);
        }
        if json.len() > 128 * 1024 {
            return Err(Error::Data);
        }
        let options = if create {
            Options::Create(serde_json::from_str(json).map_err(|_| Error::Type)?)
        } else {
            Options::Get(serde_json::from_str(json).map_err(|_| Error::Type)?)
        };
        Self::new(page, options, activated)
    }

    /// Validate before contacting an authenticator (WebAuthn §§5.1.3–4).
    pub fn new(page: &str, options: Options, activated: bool) -> Result<Self, Error> {
        let url = Url::parse(page).map_err(|_| Error::Security)?;
        if !trustworthy(&url) {
            return Err(Error::Security);
        }
        let (kind, challenge, requested, timeout, list) = match &options {
            Options::Create(c) => (
                "webauthn.create",
                &c.challenge,
                c.rp.id.as_deref(),
                c.timeout,
                &c.exclude_credentials,
            ),
            Options::Get(g) => (
                "webauthn.get",
                &g.challenge,
                g.rp_id.as_deref(),
                g.timeout,
                &g.allow_credentials,
            ),
        };
        let rp_id = relying_party(&url, requested)?;
        if !(1..=1024).contains(&challenge.len())
            || list.len() > 64
            || list.iter().any(|d| {
                d.kind != "public-key"
                    || !(1..=1023).contains(&d.id.len())
                    || d.transports.len() > 16
                    || d.transports.iter().any(|t| t.len() > 32)
            })
        {
            return Err(Error::Data);
        }
        match &options {
            Options::Create(c) => {
                if !(1..=64).contains(&c.user.id.len())
                    || [&c.user.name, &c.user.display_name, &c.rp.name]
                        .iter()
                        .any(|s| s.contains('\0') || s.len() > 1024)
                {
                    return Err(Error::Type);
                }
                if c.pub_key_cred_params.len() > 64
                    || !c
                        .pub_key_cred_params
                        .iter()
                        .any(|p| p.kind == "public-key" && p.alg == -7)
                {
                    return Err(Error::NotSupported);
                }
            }
            Options::Get(_) if list.is_empty() && !activated => return Err(Error::NotAllowed),
            _ => {}
        }
        let origin = url.origin().ascii_serialization();
        let client_data = serde_json::to_vec(&CollectedClientData {
            kind,
            origin: &origin,
            challenge: BASE64_URL_SAFE_NO_PAD.encode(challenge),
            cross_origin: false,
        })
        .map_err(|_| Error::Unknown)?;
        Ok(Self {
            origin,
            rp_id,
            client_data,
            timeout: Duration::from_millis(timeout.unwrap_or(60_000).clamp(15_000, 120_000)),
            options,
        })
    }

    /// Origin displayed by the browser (WebAuthn §5.8.1).
    pub fn origin(&self) -> &str {
        &self.origin
    }
    /// Validated RP ID.
    pub fn rp_id(&self) -> &str {
        &self.rp_id
    }
    /// Timeout after clamping to the browser's ceremony policy.
    pub fn timeout(&self) -> Duration {
        self.timeout
    }
    /// The original options. Use rp_id() for the validated RP.
    pub fn options(&self) -> &Options {
        &self.options
    }
    /// Exact CollectedClientData serialization to return to the RP.
    pub fn client_data_json(&self) -> &[u8] {
        &self.client_data
    }
    /// SHA-256(clientDataJSON) for an authenticator command.
    pub fn client_data_hash(&self) -> [u8; 32] {
        Sha256::digest(&self.client_data).into()
    }
    /// Effective verification rule (WebAuthn §5.1).
    pub fn verification(&self) -> Requirement {
        match &self.options {
            Options::Create(c) => c.authenticator_selection.user_verification,
            Options::Get(g) => g.user_verification,
        }
    }
    /// Effective discoverability rule for registration.
    pub fn resident_key(&self) -> Requirement {
        match &self.options {
            Options::Create(c) => c.authenticator_selection.resident_key.unwrap_or(
                if c.authenticator_selection.require_resident_key {
                    Requirement::Required
                } else {
                    Requirement::Discouraged
                },
            ),
            Options::Get(_) => Requirement::Discouraged,
        }
    }
    /// Attachment requested by the RP during registration.
    pub fn attachment(&self) -> Option<Attachment> {
        match &self.options {
            Options::Create(c) => c.authenticator_selection.authenticator_attachment,
            Options::Get(_) => None,
        }
    }

    /// Perform one ceremony and validate all untrusted fields before exposing
    /// the response. Run on the authenticator worker (WebAuthn §5.1).
    pub fn execute(
        &self,
        auth: &mut dyn Authenticator,
        cancel: &Cancellation,
    ) -> Result<PublicKeyCredential, Error> {
        cancel.check()?;
        let caps = auth.capabilities();
        if self.attachment().is_some_and(|a| a != caps.attachment) {
            return Err(Error::NotAllowed);
        }
        if (self.resident_key() == Requirement::Required && !caps.resident_key)
            || (self.verification() == Requirement::Required && !caps.user_verification)
        {
            return Err(Error::Constraint);
        }
        let (raw_id, response) = match &self.options {
            Options::Create(c) => {
                let registration = auth.make_credential(self, cancel)?;
                let mut data = registration.authenticator_data;
                let (id, public_key) = data::registration(&data, self)?;
                if c.exclude_credentials.iter().any(|d| d.id == id) {
                    return Err(Error::InvalidState);
                }
                // "none" attestation. Never expose unique device identity.
                data[37..53].fill(0);
                let attestation_object = data::attestation(&data)?;
                (
                    id,
                    CredentialResponse::Registration {
                        client_data_json: self.client_data.clone(),
                        attestation_object,
                        authenticator_data: data,
                        public_key,
                        transports: vec![caps.transport.to_owned()],
                    },
                )
            }
            Options::Get(g) => {
                let assertion = auth.get_assertion(self, cancel)?;
                data::assertion(&assertion, self, g)?;
                (
                    assertion.id,
                    CredentialResponse::Assertion {
                        client_data_json: self.client_data.clone(),
                        authenticator_data: assertion.authenticator_data,
                        signature: assertion.signature,
                        user_handle: assertion.user_handle,
                    },
                )
            }
        };
        cancel.check()?;
        Ok(PublicKeyCredential {
            id: BASE64_URL_SAFE_NO_PAD.encode(&raw_id),
            raw_id,
            authenticator_attachment: caps.attachment,
            response,
        })
    }
}

/// Bounded operation lifetime. Clones share cancellation with the I/O worker.
#[derive(Clone)]
pub struct Cancellation {
    aborted: Arc<AtomicBool>,
    deadline: Instant,
}

impl Cancellation {
    /// Start the ceremony deadline (WebAuthn §§5.1.3–4).
    pub fn new(timeout: Duration) -> Self {
        Self {
            aborted: Arc::new(AtomicBool::new(false)),
            deadline: Instant::now() + timeout.min(Duration::from_secs(120)),
        }
    }
    /// Called on navigation, window close, AbortSignal or user dismissal.
    pub fn cancel(&self) {
        self.aborted.store(true, Ordering::Release);
    }
    /// Remaining lifetime. Backends poll at I/O boundaries.
    pub fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }
    /// Check cancellation before making any device call and before returning.
    pub fn check(&self) -> Result<(), Error> {
        if self.aborted.load(Ordering::Acquire) {
            Err(Error::Abort)
        } else if self.remaining().is_zero() {
            Err(Error::Timeout)
        } else {
            Ok(())
        }
    }
}

/// Authenticator capabilities for WebAuthn §5.4.4 selection.
#[derive(Debug, Clone, Copy)]
pub struct Capabilities {
    /// Attachment modality.
    pub attachment: Attachment,
    /// Can store discoverable credentials.
    pub resident_key: bool,
    /// Can perform built-in verification.
    pub user_verification: bool,
    /// Transport actually used, e.g. "usb" or "internal".
    pub transport: &'static str,
}

/// Authenticator response to authenticatorMakeCredential (WebAuthn §6.3.2).
pub struct Registration {
    /// Authenticator data including the attested credential (WebAuthn §6.1).
    pub authenticator_data: Vec<u8>,
}

/// Authenticator response to authenticatorGetAssertion (WebAuthn §6.3.3).
pub struct Assertion {
    /// Selected credential ID.
    pub id: Vec<u8>,
    /// Raw authenticator data.
    pub authenticator_data: Vec<u8>,
    /// ES256 signature in ASN.1 DER.
    pub signature: Vec<u8>,
    /// Account handle for discoverable assertions.
    pub user_handle: Option<Vec<u8>>,
}

/// Device interface, with no DOM, engine or transport types (WebAuthn §6.3).
/// Construct and use on a worker, including for thread-affine implementations.
pub trait Authenticator {
    /// WebAuthn §6.3.2.
    fn make_credential(
        &mut self,
        request: &Ceremony,
        cancel: &Cancellation,
    ) -> Result<Registration, Error>;
    /// WebAuthn §6.3.3.
    fn get_assertion(
        &mut self,
        request: &Ceremony,
        cancel: &Cancellation,
    ) -> Result<Assertion, Error>;
    /// WebAuthn §5.1.7. A USB key alone never satisfies this query.
    fn is_uvpaa(&self) -> bool {
        let caps = self.capabilities();
        caps.attachment == Attachment::Platform && caps.user_verification
    }
    /// Negotiated capabilities before executing a request.
    fn capabilities(&self) -> Capabilities;
}

/// PublicKeyCredential (WebAuthn §5.1). Binary fields stay octets internally.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicKeyCredential {
    /// Base64url credential ID without padding.
    pub id: String,
    /// Raw credential ID.
    pub raw_id: Vec<u8>,
    /// Modality actually used.
    pub authenticator_attachment: Attachment,
    /// Attestation or assertion.
    pub response: CredentialResponse,
}

impl PublicKeyCredential {
    /// Serialize into the bounded host bridge representation. Never log it.
    pub fn to_json(&self) -> Result<String, Error> {
        let json = serde_json::to_string(self).map_err(|_| Error::Unknown)?;
        if json.len() > 128 * 1024 {
            return Err(Error::Unknown);
        }
        Ok(json)
    }
}

/// WebAuthn §5.2 response classes.
#[derive(Serialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
pub enum CredentialResponse {
    /// AuthenticatorAttestationResponse.
    Registration {
        /// CollectedClientData bytes.
        #[serde(rename = "clientDataJSON")]
        client_data_json: Vec<u8>,
        /// CBOR none attestation.
        attestation_object: Vec<u8>,
        /// Raw authData.
        authenticator_data: Vec<u8>,
        /// ES256 SubjectPublicKeyInfo.
        public_key: Vec<u8>,
        /// Authenticator transport.
        transports: Vec<String>,
    },
    /// AuthenticatorAssertionResponse.
    Assertion {
        /// CollectedClientData bytes.
        #[serde(rename = "clientDataJSON")]
        client_data_json: Vec<u8>,
        /// Raw authData.
        authenticator_data: Vec<u8>,
        /// DER encoded signature.
        signature: Vec<u8>,
        /// Selected account handle.
        user_handle: Option<Vec<u8>>,
    },
}

/// The explicit virtual authenticator is limited to loopback DNS origins.
/// IP literals remain invalid RP IDs (WebAuthn §5.1).
#[cfg(feature = "test-authenticator")]
pub fn is_test_origin(url: &str) -> bool {
    Url::parse(url).is_ok_and(|u| trustworthy(&u) && u.domain() == Some("localhost"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn registration() -> Value {
        json!({"user":{"id":[1],"name":"bob","displayName":"Bob"}, "rp":{"name":"site"},
            "pubKeyCredParams":[{"type":"public-key","alg":-7}], "challenge":[251,255]})
    }
    const PAGE: &str = "https://Login.Example.com:8443/path";

    #[test]
    fn secure_context_rp_and_origin_matrix() {
        for page in [
            "https://example.com",
            "http://127.0.0.1",
            "http://[::1]:80",
            "http://localhost:8472",
        ] {
            assert!(is_secure_context(page));
        }
        for page in [
            "http://a.org",
            "http://localhost.evil.org",
            "data:text/html,foo",
            "file:///foo",
            "blob:https://a.org",
            "invalid",
        ] {
            assert!(!is_secure_context(page));
            assert_eq!(
                Ceremony::from_json(page, true, "{}", false).err(),
                Some(Error::Security)
            );
        }
        for (url, rp) in [
            (PAGE, "com"),
            (PAGE, "ample.com"),
            (PAGE, ".example.com"),
            (PAGE, "other.example.com"),
            (PAGE, "example.com:8443"),
            (PAGE, "https://example.com"),
            (PAGE, "example.com."),
            (PAGE, "ex%61mple.com"),
            ("https://a.b.co.uk", "co.uk"),
            ("https://test.github.io", "github.io"),
            ("https://127.0.0.1", "127.0.0.1"),
            ("http://[::1]", "[::1]"),
            ("https://a.example.org", "xn--"),
            ("https://a.com", "a..com"),
            ("https://x.co.uk", "x.co.uk\u{0}"),
        ] {
            let options = json!({"challenge":[1],"rpId":rp});
            assert_eq!(
                Ceremony::from_json(url, false, &options.to_string(), true).err(),
                Some(Error::Security),
                "{url} {rp}"
            );
        }
        let mut c = registration();
        let req = Ceremony::from_json(PAGE, true, &c.to_string(), false).unwrap();
        assert_eq!(req.rp_id(), "login.example.com");
        assert_eq!(req.client_data_json(), br#"{"type":"webauthn.create","challenge":"-_8","origin":"https://login.example.com:8443","crossOrigin":false}"#);
        c["rp"]["id"] = json!("EXAMPLE.COM");
        assert_eq!(
            Ceremony::from_json(PAGE, true, &c.to_string(), false)
                .unwrap()
                .rp_id(),
            "example.com"
        );
        assert_eq!(
            Ceremony::from_json(
                "http://localhost:8472",
                true,
                &registration().to_string(),
                false
            )
            .unwrap()
            .rp_id(),
            "localhost"
        );
        assert_eq!(
            Ceremony::from_json(
                "https://bücher.de:443/ok",
                true,
                &registration().to_string(),
                false
            )
            .unwrap()
            .origin(),
            "https://xn--bcher-kva.de"
        );
    }

    #[test]
    fn input_bounds_timeout_and_activation() {
        for (key, value, error) in [
            ("challenge", json!([]), Error::Data),
            ("challenge", json!(vec![1; 1025]), Error::Data),
            ("pubKeyCredParams", json!([]), Error::NotSupported),
            (
                "pubKeyCredParams",
                json!([{"type":"public-key","alg":-257}]),
                Error::NotSupported,
            ),
            (
                "excludeCredentials",
                json!([{"type":"public-key","id":[]}]),
                Error::Data,
            ),
        ] {
            let mut c = registration();
            c[key] = value;
            assert_eq!(
                Ceremony::from_json(PAGE, true, &c.to_string(), true).err(),
                Some(error)
            );
        }
        let mut c = registration();
        for n in [0, 65] {
            c["user"]["id"] = json!(vec![0; n]);
            assert_eq!(
                Ceremony::from_json(PAGE, true, &c.to_string(), false).err(),
                Some(Error::Type)
            );
        }
        for (ms, expected) in [(0, 15), (30_000, 30), (130_000, 120)] {
            let g = json!({"challenge":[1], "timeout":ms});
            assert_eq!(
                Ceremony::from_json(PAGE, false, &g.to_string(), true)
                    .unwrap()
                    .timeout(),
                Duration::from_secs(expected)
            );
            assert_eq!(
                Ceremony::from_json(PAGE, false, &g.to_string(), false).err(),
                Some(Error::NotAllowed)
            );
        }
        let cancel = Cancellation::new(Duration::ZERO);
        assert_eq!(cancel.check(), Err(Error::Timeout));
        cancel.cancel();
        assert_eq!(cancel.check(), Err(Error::Abort));
    }

    #[cfg(feature = "test-authenticator")]
    #[test]
    fn resident_and_allow_list_signatures_are_bound_to_rp_and_counter() {
        use p256::{
            ecdsa::{Signature, VerifyingKey, signature::Verifier},
            pkcs8::DecodePublicKey,
        };
        let mut device = crate::VirtualAuthenticator::default();
        let cancel = Cancellation::new(Duration::from_secs(30));
        let mut create = registration();
        create["authenticatorSelection"] =
            json!({"residentKey":"required","userVerification":"required"});
        let register = |c: &Value| Ceremony::from_json(PAGE, true, &c.to_string(), false).unwrap();
        let result = register(&create).execute(&mut device, &cancel).unwrap();
        let desc = json!({"type":"public-key","id":result.raw_id});
        assert!(device.is_uvpaa());
        assert!(!result.id.contains('='));
        assert!(result.to_json().unwrap().contains("clientDataJSON"));
        let CredentialResponse::Registration {
            public_key,
            authenticator_data,
            attestation_object,
            ..
        } = &result.response
        else {
            panic!()
        };
        let key = VerifyingKey::from_public_key_der(public_key).unwrap();
        let obj = data::decode(attestation_object).unwrap();
        assert_eq!(data::field(&obj, "fmt").unwrap().as_text(), Some("none"));
        assert_eq!(
            data::field(&obj, "authData").unwrap().as_bytes(),
            Some(authenticator_data)
        );
        for n in 0..authenticator_data.len() {
            assert!(data::registration(&authenticator_data[..n], &register(&create)).is_err());
        }
        let mut corrupt = authenticator_data.clone();
        corrupt[0] ^= 1;
        assert_eq!(
            data::registration(&corrupt, &register(&create)).err(),
            Some(Error::Unknown)
        );
        corrupt = authenticator_data.clone();
        corrupt[32] &= !4;
        assert_eq!(
            data::registration(&corrupt, &register(&create)).err(),
            Some(Error::NotAllowed)
        );
        corrupt = authenticator_data.clone();
        corrupt[53] = 255;
        assert_eq!(
            data::registration(&corrupt, &register(&create)).err(),
            Some(Error::Unknown)
        );
        create["excludeCredentials"] = json!([desc]);
        assert_eq!(
            register(&create).execute(&mut device, &cancel).err(),
            Some(Error::InvalidState)
        );
        for (i, allow) in [json!([]), json!([desc])].iter().enumerate() {
            let g = json!({"challenge":[17,120],"allowCredentials":allow,"userVerification":"required"});
            let get = |page| Ceremony::from_json(page, false, &g.to_string(), true).unwrap();
            assert_eq!(
                get("https://example.com")
                    .execute(&mut device, &cancel)
                    .err(),
                Some(Error::NotAllowed)
            );
            let request = get(PAGE);
            let credential = request.execute(&mut device, &cancel).unwrap();
            assert_eq!(credential.raw_id, result.raw_id);
            let CredentialResponse::Assertion {
                authenticator_data,
                signature,
                user_handle,
                ..
            } = credential.response
            else {
                panic!()
            };
            assert_eq!(user_handle, Some(vec![1]));
            assert_eq!(&authenticator_data[33..37], &(i as u32 + 1).to_be_bytes());
            let mut signed = authenticator_data;
            signed.extend(request.client_data_hash());
            let signature = Signature::from_der(&signature).unwrap();
            key.verify(&signed, &signature).unwrap();
            signed[0] ^= 1;
            assert!(key.verify(&signed, &signature).is_err());
        }
        cancel.cancel();
        assert_eq!(
            register(&create).execute(&mut device, &cancel).err(),
            Some(Error::Abort)
        );
    }
}
