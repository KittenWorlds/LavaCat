//! Windows Hello. The system UI is parented to the browser's HWND. Input
//! normalization and response checks are shared with USB and virtual devices.
use crate::{
    Assertion, Attachment, Authenticator, Cancellation, Capabilities, Ceremony, Error, Options,
    Registration, Requirement,
};
use lavacat_webauthn_native as native;

/// WebAuthn platform authenticator on Windows 10 1903+.
pub struct WindowsHello {
    window: isize,
}

impl WindowsHello {
    /// Windows' isUserVerifyingPlatformAuthenticatorAvailable query.
    pub fn available() -> bool {
        native::available()
    }

    /// Use only a trusted window handle supplied by the embedding browser.
    pub fn new(window: isize) -> Self {
        Self { window }
    }

    fn request<'a>(&self, request: &'a Ceremony, cancel: &Cancellation) -> native::Request<'a> {
        let list = match request.options() {
            Options::Create(c) => &c.exclude_credentials,
            Options::Get(g) => &g.allow_credentials,
        };
        native::Request {
            window: self.window,
            rp_id: request.rp_id(),
            client_data: request.client_data_json(),
            credentials: list.iter().map(|d| d.id.as_slice()).collect(),
            timeout: cancel.remaining(),
            verification: preference(request.verification()),
        }
    }
}

fn preference(value: Requirement) -> native::Preference {
    match value {
        Requirement::Required => native::Preference::Required,
        Requirement::Preferred => native::Preference::Preferred,
        Requirement::Discouraged => native::Preference::Discouraged,
    }
}

fn failure(reason: native::Failure) -> Error {
    match reason {
        native::Failure::Denied => Error::NotAllowed,
        native::Failure::Cancelled => Error::Abort,
        native::Failure::Excluded => Error::InvalidState,
        native::Failure::Timeout => Error::Timeout,
        native::Failure::Unsupported => Error::NotSupported,
        native::Failure::Invalid => Error::Unknown,
    }
}

impl Authenticator for WindowsHello {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            attachment: Attachment::Platform,
            transport: "internal",
            resident_key: true,
            user_verification: Self::available(),
        }
    }
    fn make_credential(
        &mut self,
        request: &Ceremony,
        cancel: &Cancellation,
    ) -> Result<Registration, Error> {
        let Options::Create(c) = request.options() else {
            return Err(Error::Type);
        };
        let user = native::Registration {
            rp_name: &c.rp.name,
            user: &c.user.id,
            name: &c.user.name,
            display_name: &c.user.display_name,
            resident_key: preference(request.resident_key()),
        };
        let result = native::register(self.request(request, cancel), user, || {
            cancel.check().is_err()
        });
        cancel.check()?;
        Ok(Registration {
            authenticator_data: result.map_err(failure)?,
        })
    }
    fn get_assertion(
        &mut self,
        request: &Ceremony,
        cancel: &Cancellation,
    ) -> Result<Assertion, Error> {
        if !matches!(request.options(), Options::Get(_)) {
            return Err(Error::Type);
        }
        let result =
            native::authenticate(self.request(request, cancel), || cancel.check().is_err());
        cancel.check()?;
        let response = result.map_err(failure)?;
        Ok(Assertion {
            id: response.id,
            signature: response.signature,
            user_handle: response.user,
            authenticator_data: response.data,
        })
    }
}
