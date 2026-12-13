//! Deterministic WebAuthn §6 authenticator for tests. Keys are derivable by
//! anyone. Never enable for ordinary origins or silently use as a fallback.
use crate::{
    Assertion, Attachment, Authenticator, Cancellation, Capabilities, Ceremony, Error, Options,
    Registration, Requirement, data,
};
use ciborium::Value;
use p256::ecdsa::{Signature, SigningKey, signature::Signer};
use sha2::{Digest, Sha256};

struct Entry {
    rp: String,
    id: Vec<u8>,
    user: Vec<u8>,
    key: SigningKey,
    resident: bool,
    counter: u32,
}

/// In-memory test authenticator with stable ES256 keys and per-credential
/// signature counters. Restricted to the test-authenticator feature.
#[derive(Default)]
pub struct VirtualAuthenticator {
    entries: Vec<Entry>,
    serial: u64,
}

fn auth_data(request: &Ceremony, registration: bool, count: u32) -> Vec<u8> {
    let mut bytes = Sha256::digest(request.rp_id()).to_vec();
    let uv = request.verification() != Requirement::Discouraged;
    bytes.push(1 | (u8::from(uv) << 2) | (u8::from(registration) << 6));
    bytes.extend(count.to_be_bytes());
    bytes
}

impl Authenticator for VirtualAuthenticator {
    fn make_credential(
        &mut self,
        request: &Ceremony,
        cancel: &Cancellation,
    ) -> Result<Registration, Error> {
        let Options::Create(c) = request.options() else {
            return Err(Error::Type);
        };
        cancel.check()?;
        if self.entries.iter().any(|entry| {
            entry.rp == request.rp_id() && c.exclude_credentials.iter().any(|d| d.id == entry.id)
        }) {
            return Err(Error::InvalidState);
        }
        if self.entries.len() >= 128 {
            return Err(Error::Constraint);
        }
        self.serial += 1;
        let seed = Sha256::new()
            .chain_update(b"LavaCat virtual test key\0")
            .chain_update(self.serial.to_be_bytes())
            .chain_update(request.rp_id())
            .chain_update(&c.user.id)
            .finalize();
        let key = SigningKey::from_slice(&seed).map_err(|_| Error::Unknown)?;
        let point = key.verifying_key().to_sec1_point(false);
        let public = point.as_bytes();
        let id = Sha256::digest(public).to_vec();
        let mut bytes = auth_data(request, true, 0);
        bytes.extend([0u8; 16]);
        bytes.extend((id.len() as u16).to_be_bytes());
        bytes.extend(&id);
        bytes.extend(data::encode(&Value::Map(vec![
            (1.into(), 2.into()),
            (3.into(), (-7).into()),
            ((-1).into(), 1.into()),
            ((-2).into(), Value::Bytes(public[1..33].to_vec())),
            ((-3).into(), Value::Bytes(public[33..].to_vec())),
        ]))?);
        cancel.check()?;
        let resident = request.resident_key() != Requirement::Discouraged;
        if resident {
            self.entries
                .retain(|e| !(e.resident && e.rp == request.rp_id() && e.user == c.user.id));
        }
        self.entries.push(Entry {
            rp: request.rp_id().into(),
            id,
            user: c.user.id.clone(),
            key,
            resident,
            counter: 0,
        });
        Ok(Registration {
            authenticator_data: bytes,
        })
    }

    fn get_assertion(
        &mut self,
        request: &Ceremony,
        cancel: &Cancellation,
    ) -> Result<Assertion, Error> {
        let Options::Get(g) = request.options() else {
            return Err(Error::Type);
        };
        cancel.check()?;
        let entry = self
            .entries
            .iter_mut()
            .find(|e| {
                e.rp == request.rp_id()
                    && if g.allow_credentials.is_empty() {
                        e.resident
                    } else {
                        g.allow_credentials.iter().any(|d| d.id == e.id)
                    }
            })
            .ok_or(Error::NotAllowed)?;
        entry.counter = entry.counter.checked_add(1).ok_or(Error::Unknown)?;
        let bytes = auth_data(request, false, entry.counter);
        let mut signed = bytes.clone();
        signed.extend(request.client_data_hash());
        let signature: Signature = entry.key.try_sign(&signed).map_err(|_| Error::Unknown)?;
        Ok(Assertion {
            id: entry.id.clone(),
            authenticator_data: bytes,
            signature: signature.to_der().as_bytes().to_vec(),
            user_handle: entry.resident.then(|| entry.user.clone()),
        })
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            attachment: Attachment::Platform,
            resident_key: true,
            user_verification: true,
            transport: "internal",
        }
    }
}
