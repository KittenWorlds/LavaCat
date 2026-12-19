//! WebAuthn §§6.1, 6.5.1 and CTAP2 §8. Constrain CBOR *before* allocation,
//! including bogus 64-bit length hints in a small device report.
use crate::{Assertion, Ceremony, Error, RequestOptions, Requirement};
use ciborium::Value;
use ciborium_ll::{Decoder, Header};
use p256::{PublicKey, ecdsa::Signature, pkcs8::EncodePublicKey};
use sha2::{Digest, Sha256};

pub(crate) const LIMIT: usize = 12 * 1024;
const MAX_DEPTH: usize = 12;
const BAD: Error = Error::Unknown;

pub(crate) fn encode(value: &Value) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    ciborium::into_writer(value, &mut bytes).map_err(|_| BAD)?;
    Ok(bytes)
}

// The CTAP2 subset only uses definite lengths, integer/text keys and no tags.
// ciborium-ll handles header syntax. The cursor can only advance within input.
fn scan(input: &[u8], depth: usize, budget: &mut usize) -> Result<usize, Error> {
    if depth > MAX_DEPTH || *budget == 0 {
        return Err(BAD);
    }
    *budget -= 1;
    let mut decoder = Decoder::from(input);
    let header = decoder.pull().map_err(|_| BAD)?;
    let mut pos = decoder.offset();
    let children = match header {
        Header::Positive(_) | Header::Negative(_) | Header::Simple(20..=22) => 0,
        Header::Bytes(Some(n)) | Header::Text(Some(n)) if n <= input.len() - pos => {
            return Ok(pos + n);
        }
        Header::Array(Some(n)) if n <= 128 => n,
        Header::Map(Some(n)) if n <= 64 => n * 2,
        _ => return Err(BAD),
    };
    for _ in 0..children {
        pos += scan(&input[pos..], depth + 1, budget)?;
    }
    Ok(pos)
}

fn validate_keys(value: &Value) -> Result<(), Error> {
    match value {
        Value::Map(fields) => {
            for (i, (key, item)) in fields.iter().enumerate() {
                if !matches!(key, Value::Text(_) | Value::Integer(_))
                    || fields[..i].iter().any(|(k, _)| k == key)
                {
                    return Err(BAD);
                }
                validate_keys(item)?;
            }
        }
        Value::Array(items) => {
            for item in items {
                validate_keys(item)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn prefix(bytes: &[u8]) -> Result<(Value, usize), Error> {
    if bytes.len() > LIMIT {
        return Err(BAD);
    }
    let n = scan(bytes, 0, &mut 1024)?;
    let item = ciborium::de::from_reader_with_recursion_limit(&bytes[..n], MAX_DEPTH + 2)
        .map_err(|_| BAD)?;
    validate_keys(&item)?;
    Ok((item, n))
}

pub(crate) fn decode(bytes: &[u8]) -> Result<Value, Error> {
    let (item, n) = prefix(bytes)?;
    if n != bytes.len() {
        return Err(BAD);
    }
    Ok(item)
}

pub(crate) fn field(value: &Value, key: impl Into<Value>) -> Option<&Value> {
    let key = key.into();
    value
        .as_map()?
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v)
}

fn spki(cose: &Value) -> Result<Vec<u8>, Error> {
    // RFC 9053 §7.1.1. EC2 / ES256 / P-256 with two 32-byte coordinates.
    for (key, expected) in [(1, 2), (3, -7), (-1, 1)] {
        if field(cose, key) != Some(&Value::from(expected)) {
            return Err(BAD);
        }
    }
    if cose.as_map().is_none_or(|m| m.len() != 5) {
        return Err(BAD);
    }
    let mut point = [0u8; 65];
    point[0] = 4;
    for (key, start) in [(-2, 1), (-3, 33)] {
        let coordinate = field(cose, key)
            .and_then(Value::as_bytes)
            .filter(|b| b.len() == 32)
            .ok_or(BAD)?;
        point[start..start + 32].copy_from_slice(coordinate);
    }
    let key = PublicKey::from_sec1_bytes(&point).map_err(|_| BAD)?;
    Ok(key
        .to_public_key_der()
        .map_err(|_| BAD)?
        .as_bytes()
        .to_vec())
}

fn flags(bytes: &[u8], request: &Ceremony, registration: bool) -> Result<u8, Error> {
    let expected: [u8; 32] = Sha256::digest(request.rp_id()).into();
    if !(37..=LIMIT).contains(&bytes.len()) || bytes[..32] != expected {
        return Err(BAD);
    }
    let flags = bytes[32];
    if (flags & 0x40 != 0) != registration || (flags & 0x10 != 0 && flags & 8 == 0) {
        return Err(BAD);
    }
    if flags & 1 == 0 || (request.verification() == Requirement::Required && flags & 4 == 0) {
        return Err(Error::NotAllowed);
    }
    Ok(flags)
}

fn extensions(bytes: &[u8], flags: u8) -> Result<(), Error> {
    if flags & 0x80 != 0 {
        if decode(bytes)?.as_map().is_none() {
            return Err(BAD);
        }
    } else if !bytes.is_empty() {
        return Err(BAD);
    }
    Ok(())
}

pub(crate) fn registration(bytes: &[u8], request: &Ceremony) -> Result<(Vec<u8>, Vec<u8>), Error> {
    let flags = flags(bytes, request, true)?;
    if bytes.len() < 55 {
        return Err(BAD);
    }
    let n = u16::from_be_bytes([bytes[53], bytes[54]]) as usize;
    if !(1..=1023).contains(&n) || bytes.len() < 55 + n {
        return Err(BAD);
    }
    let id = &bytes[55..55 + n];
    let tail = &bytes[55 + n..];
    let (cose, used) = prefix(tail)?;
    extensions(&tail[used..], flags)?;
    Ok((id.to_vec(), spki(&cose)?))
}

pub(crate) fn attestation(data: &[u8]) -> Result<Vec<u8>, Error> {
    encode(&Value::Map(vec![
        ("fmt".into(), "none".into()),
        ("attStmt".into(), Value::Map(vec![])),
        ("authData".into(), Value::Bytes(data.into())),
    ]))
}

pub(crate) fn assertion(
    assertion: &Assertion,
    request: &Ceremony,
    options: &RequestOptions,
) -> Result<(), Error> {
    let bytes = &assertion.authenticator_data;
    let flags = flags(bytes, request, false)?;
    extensions(&bytes[37..], flags)?;
    if !(1..=1023).contains(&assertion.id.len())
        || assertion
            .user_handle
            .as_ref()
            .is_some_and(|h| !(1..=64).contains(&h.len()))
        || (options.allow_credentials.is_empty() && assertion.user_handle.is_none())
        || !(8..=72).contains(&assertion.signature.len())
        || Signature::from_der(&assertion.signature).is_err()
    {
        return Err(BAD);
    }
    if !options.allow_credentials.is_empty()
        && !options
            .allow_credentials
            .iter()
            .any(|d| d.id == assertion.id)
    {
        return Err(Error::NotAllowed);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_damaged_cbor_without_using_declared_lengths_for_allocation() {
        for bad in [
            &[][..],
            &[0xbf, 0xff],
            &[0xa1, 1],
            &[0x9b, 255, 255, 255, 255, 255, 255, 255, 255],
            &[0x5b, 255, 255, 255, 255, 255, 255, 255, 255],
            &[0xa2, 1, 2, 1, 3],
            &[0x81, 0x9f, 0xff],
            &[0xa0, 0x00],
            &[0x81; MAX_DEPTH + 3],
            &[0x61, 0xff],
            &[0xc0, 0x00],
        ] {
            assert_eq!(decode(bad), Err(BAD));
        }
        let mut deep = vec![0x81; MAX_DEPTH + 1];
        deep.push(0);
        assert_eq!(decode(&deep), Err(BAD));
        assert_eq!(decode(&vec![0; LIMIT + 1]), Err(BAD));
        assert_eq!(
            decode(&[0xa1, 1, 2]).unwrap(),
            Value::Map(vec![(1.into(), 2.into())])
        );
    }

    #[test]
    fn deterministic_malformed_input_sweep() {
        let request =
            Ceremony::from_json("https://example.org", false, r#"{"challenge":[1]}"#, true)
                .unwrap();
        let mut seed = 0x12345678u32;
        for n in 0..4096 {
            let mut bytes = vec![0; n % 300];
            for b in &mut bytes {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                *b = seed as u8;
            }
            let _ = decode(&bytes);
            if bytes.len() >= 55 {
                bytes[..32].copy_from_slice(&Sha256::digest(b"example.org"));
                bytes[32] |= 0x41;
                bytes[53] = 0;
                let _ = registration(&bytes, &request);
            }
        }
    }
}
