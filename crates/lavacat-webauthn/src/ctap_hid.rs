//! CTAP 2.1 §§6 and 11.2. Only fixed 64-byte CTAPHID reports. No PIN,
//! CTAP1, Bluetooth, credential management or vendor-specific commands.
use crate::{
    Assertion, Attachment, Authenticator, Cancellation, Capabilities, Ceremony,
    CredentialDescriptor, Error, Options, Registration, Requirement,
    data::{decode, encode, field},
};
use ciborium::Value;
use hidapi::{BusType, HidApi, HidDevice};
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

const INIT: u8 = 0x86;
const CBOR: u8 = 0x90;
const CANCEL: u8 = 0x91;
const KEEPALIVE: u8 = 0xbb;
const HID_ERROR: u8 = 0xbf;
const MAX_PAYLOAD: usize = 57 + 128 * 59;
const BAD: Error = Error::Unknown;
const DENIED: Error = Error::NotAllowed;

trait Reports {
    fn write_report(&self, packet: &[u8; 64]) -> Result<(), Error>;
    fn read_report(&self, timeout: i32) -> Result<Option<[u8; 64]>, Error>;
}
impl Reports for HidDevice {
    fn write_report(&self, packet: &[u8; 64]) -> Result<(), Error> {
        // hidapi expects an extra, zero report ID for unnumbered OUTPUT.
        let mut buf = [0u8; 65];
        buf[1..].copy_from_slice(packet);
        match self.write(&buf) {
            Ok(65) => Ok(()),
            _ => Err(DENIED),
        }
    }

    fn read_report(&self, timeout: i32) -> Result<Option<[u8; 64]>, Error> {
        let mut buf = [0u8; 64];
        match self.read_timeout(&mut buf, timeout) {
            Ok(0) => Ok(None),
            Ok(64) => Ok(Some(buf)),
            Ok(_) => Err(BAD),
            Err(_) => Err(DENIED),
        }
    }
}

struct Channel<D> {
    device: D,
    id: [u8; 4],
}

impl<D: Reports> Channel<D> {
    fn send(&self, command: u8, bytes: &[u8]) -> Result<(), Error> {
        if bytes.len() > MAX_PAYLOAD {
            return Err(Error::Data);
        }
        let mut first = [0; 64];
        first[..4].copy_from_slice(&self.id);
        first[4] = command;
        first[5..7].copy_from_slice(&(bytes.len() as u16).to_be_bytes());
        let n = bytes.len().min(57);
        first[7..7 + n].copy_from_slice(&bytes[..n]);
        self.device.write_report(&first)?;
        for (index, chunk) in bytes[n..].chunks(59).enumerate() {
            let mut packet = [0; 64];
            packet[..4].copy_from_slice(&self.id);
            packet[4] = index as u8;
            packet[5..5 + chunk.len()].copy_from_slice(chunk);
            self.device.write_report(&packet)?;
        }
        Ok(())
    }

    fn exchange(
        &self,
        command: u8,
        bytes: &[u8],
        cancel: &Cancellation,
        max_wait: Duration,
    ) -> Result<Vec<u8>, Error> {
        let start = Instant::now();
        cancel.check()?;
        self.send(command, bytes)?;
        let mut result = Vec::new();
        let mut remaining = 0;
        let mut sequence = 0;
        loop {
            let left = max_wait
                .saturating_sub(start.elapsed())
                .min(cancel.remaining());
            if cancel.check().is_err() || left.is_zero() {
                if command == CBOR {
                    let _ = self.send(CANCEL, &[]);
                }
                cancel.check()?;
                return Err(Error::Timeout);
            }
            let Some(packet) = self
                .device
                .read_report(left.as_millis().clamp(1, 50) as i32)?
            else {
                continue;
            };
            if packet[..4] != self.id {
                continue;
            }
            if remaining != 0 {
                if packet[4] != sequence {
                    return Err(BAD);
                }
                let n = remaining.min(59);
                result.extend_from_slice(&packet[5..5 + n]);
                sequence += 1;
                remaining -= n;
            } else {
                let len = u16::from_be_bytes([packet[5], packet[6]]) as usize;
                match packet[4] {
                    KEEPALIVE if len == 1 && matches!(packet[7], 1 | 2) => continue,
                    HID_ERROR if len == 1 => return Err(status(packet[7])),
                    code if code == command && len <= MAX_PAYLOAD => {}
                    _ => return Err(BAD),
                }
                if command == INIT && packet[7..15] != *bytes {
                    continue;
                }
                let n = len.min(57);
                result.extend_from_slice(&packet[7..7 + n]);
                remaining = len - n;
            }
            if remaining == 0 {
                return Ok(result);
            }
        }
    }

    fn init(&mut self, nonce: [u8; 8], cancel: &Cancellation) -> Result<(), Error> {
        let result = self.exchange(INIT, &nonce, cancel, Duration::from_millis(750))?;
        if result.len() < 17 || result[16] & 4 == 0 {
            return Err(DENIED);
        }
        self.id.copy_from_slice(&result[8..12]);
        if self.id == [0; 4] || self.id == [255; 4] {
            return Err(BAD);
        }
        Ok(())
    }

    fn command(&self, bytes: &[u8], cancel: &Cancellation) -> Result<Value, Error> {
        let timeout = if bytes == [4] {
            Duration::from_secs(1)
        } else {
            cancel.remaining()
        };
        let result = self.exchange(CBOR, bytes, cancel, timeout)?;
        match result.split_first() {
            Some((0, [])) if bytes == [11] => Ok(Value::Null),
            Some((0, body)) => decode(body),
            Some((code, _)) => Err(status(*code)),
            None => Err(BAD),
        }
    }
}

fn status(code: u8) -> Error {
    match code {
        0x05 | 0x2f | 0x3a => Error::Timeout,
        0x19 => Error::InvalidState,
        0x26 => Error::NotSupported,
        0x28 | 0x2b | 0x2c => Error::Constraint,
        0x2d => Error::Abort,
        0x39 => Error::Data,
        0x06 | 0x22 | 0x27 | 0x2e | 0x30..=0x37 | 0x3b | 0x3c | 0x3f => DENIED,
        _ => BAD,
    }
}

struct Info {
    caps: Capabilities,
    selection: bool,
    max_message: usize,
    max_count: usize,
    max_id: usize,
}
impl Info {
    fn parse(value: &Value) -> Result<Self, Error> {
        let versions = field(value, 1).and_then(Value::as_array).ok_or(BAD)?;
        let selection = versions.iter().any(|v| v.as_text() == Some("FIDO_2_1"));
        if !selection && !versions.iter().any(|v| v.as_text() == Some("FIDO_2_0")) {
            return Err(DENIED);
        }
        if field(value, 3)
            .and_then(Value::as_bytes)
            .is_none_or(|b| b.len() != 16)
        {
            return Err(BAD);
        }
        if let Some(algorithms) = field(value, 10)
            && !algorithms.as_array().ok_or(BAD)?.iter().any(|a| {
                field(a, "alg") == Some(&Value::from(-7))
                    && field(a, "type").and_then(Value::as_text) == Some("public-key")
            })
        {
            return Err(Error::NotSupported);
        }
        let option = |name: &str| {
            field(value, 4)
                .and_then(|opts| field(opts, name))
                .and_then(Value::as_bool)
                == Some(true)
        };
        let bound = |key: i32, default: usize| -> Result<usize, Error> {
            let Some(v) = field(value, key) else {
                return Ok(default);
            };
            usize::try_from(v.as_integer().ok_or(BAD)?)
                .ok()
                .filter(|n| *n > 0)
                .ok_or(BAD)
        };
        Ok(Self {
            caps: Capabilities {
                attachment: Attachment::CrossPlatform,
                resident_key: option("rk"),
                user_verification: option("uv"),
                transport: "usb",
            },
            selection,
            max_message: bound(5, 1024)?.min(MAX_PAYLOAD),
            max_count: bound(7, 64)?,
            max_id: bound(8, 1023)?,
        })
    }

    fn request(&self, req: &Ceremony) -> Result<Vec<u8>, Error> {
        let hash = Value::Bytes(req.client_data_hash().into());
        let mut opts = vec![];
        let (cmd, mut map, ids, list_key, opts_key) = match req.options() {
            Options::Create(c) => {
                if self.caps.resident_key && req.resident_key() != Requirement::Discouraged {
                    opts.push(("rk".into(), true.into()));
                }
                let rp = Value::Map(vec![
                    ("id".into(), req.rp_id().into()),
                    ("name".into(), c.rp.name.clone().into()),
                ]);
                let user = Value::Map(vec![
                    ("id".into(), Value::Bytes(c.user.id.clone())),
                    ("name".into(), c.user.name.clone().into()),
                    ("displayName".into(), c.user.display_name.clone().into()),
                ]);
                let alg = Value::Map(vec![
                    ("alg".into(), (-7).into()),
                    ("type".into(), "public-key".into()),
                ]);
                (
                    1,
                    vec![
                        (1.into(), hash),
                        (2.into(), rp),
                        (3.into(), user),
                        (4.into(), Value::Array(vec![alg])),
                    ],
                    &c.exclude_credentials,
                    5,
                    7,
                )
            }
            Options::Get(g) => {
                opts.push(("up".into(), true.into()));
                (
                    2,
                    vec![(1.into(), req.rp_id().into()), (2.into(), hash)],
                    &g.allow_credentials,
                    3,
                    5,
                )
            }
        };
        if ids.len() > self.max_count || ids.iter().any(|d| d.id.len() > self.max_id) {
            return Err(Error::Constraint);
        }
        if !ids.is_empty() {
            map.push((
                list_key.into(),
                Value::Array(ids.iter().map(descriptor).collect()),
            ));
        }
        if self.caps.user_verification && req.verification() != Requirement::Discouraged {
            opts.push(("uv".into(), true.into()));
        }
        if !opts.is_empty() {
            map.push((opts_key.into(), Value::Map(opts)));
        }
        let mut message = vec![cmd];
        message.extend(encode(&Value::Map(map))?);
        if message.len() > self.max_message {
            return Err(Error::Data);
        }
        Ok(message)
    }
}

fn descriptor(d: &CredentialDescriptor) -> Value {
    Value::Map(vec![
        ("id".into(), Value::Bytes(d.id.clone())),
        ("type".into(), "public-key".into()),
    ])
}

/// One selected USB authenticator. Open, call and drop on the I/O worker.
pub struct UsbAuthenticator {
    channel: Channel<HidDevice>,
    info: Info,
}

impl UsbAuthenticator {
    /// Discover FIDO HID endpoints and negotiate CTAP2 getInfo (CTAP §§6.4, 6.9).
    /// Never perform makeCredential on more than one device.
    pub fn open(request: &Ceremony, cancel: &Cancellation) -> Result<Self, Error> {
        cancel.check()?;
        let api = HidApi::new().map_err(|_| DENIED)?;
        let mut candidates = vec![];
        let mut last = DENIED;
        for device in api
            .device_list()
            .filter(|d| {
                d.usage_page() == 0xf1d0
                    && d.usage() == 1
                    && matches!(d.bus_type(), BusType::Usb | BusType::Unknown)
            })
            .take(8)
        {
            cancel.check()?;
            let Ok(device) = device.open_device(&api) else {
                continue;
            };
            let mut channel = Channel {
                device,
                id: [255; 4],
            };
            let mut nonce = [0; 8];
            getrandom::fill(&mut nonce).map_err(|_| BAD)?;
            let info = channel
                .init(nonce, cancel)
                .and_then(|_| channel.command(&[4], cancel))
                .and_then(|v| Info::parse(&v));
            let info = match info {
                Ok(info) => info,
                Err(e) => {
                    last = e;
                    continue;
                }
            };
            if (request.resident_key() == Requirement::Required && !info.caps.resident_key)
                || (request.verification() == Requirement::Required && !info.caps.user_verification)
            {
                last = Error::Constraint;
                continue;
            }
            if let Err(e) = info.request(request) {
                last = e;
                continue;
            }
            candidates.push(Self { channel, info });
        }
        cancel.check()?;
        if candidates.len() < 2 || candidates.iter().any(|d| !d.info.selection) {
            return candidates.into_iter().next().ok_or(last);
        }
        // Race only selection, then cancel all losing transactions.
        let selection = Cancellation::new(cancel.remaining());
        let (tx, rx) = mpsc::channel();
        for device in candidates {
            let (tx, selection) = (tx.clone(), selection.clone());
            std::thread::spawn(move || {
                let result = device.channel.command(&[11], &selection).map(|_| device);
                let _ = tx.send(result);
            });
        }
        drop(tx);
        let result = loop {
            if let Err(e) = cancel.check() {
                break Err(e);
            }
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(Ok(device)) => break Ok(device),
                Ok(Err(e)) => last = e,
                Err(mpsc::RecvTimeoutError::Disconnected) => break Err(last),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        };
        selection.cancel();
        result
    }
}

fn parse_assertion(value: &Value, allowed: &[CredentialDescriptor]) -> Result<Assertion, Error> {
    let id = match field(value, 1) {
        Some(d) if field(d, "type").and_then(Value::as_text) == Some("public-key") => {
            field(d, "id").and_then(Value::as_bytes).ok_or(BAD)?.clone()
        }
        None if allowed.len() == 1 => allowed[0].id.clone(),
        _ => return Err(BAD),
    };
    let user_handle = field(value, 4)
        .map(|user| {
            field(user, "id")
                .and_then(Value::as_bytes)
                .cloned()
                .ok_or(BAD)
        })
        .transpose()?;
    Ok(Assertion {
        id,
        user_handle,
        authenticator_data: field(value, 2)
            .and_then(Value::as_bytes)
            .ok_or(BAD)?
            .clone(),
        signature: field(value, 3)
            .and_then(Value::as_bytes)
            .ok_or(BAD)?
            .clone(),
    })
}

impl Authenticator for UsbAuthenticator {
    fn capabilities(&self) -> Capabilities {
        self.info.caps
    }
    fn make_credential(
        &mut self,
        req: &Ceremony,
        cancel: &Cancellation,
    ) -> Result<Registration, Error> {
        if !matches!(req.options(), Options::Create(_)) {
            return Err(Error::Type);
        }
        let result = self.channel.command(&self.info.request(req)?, cancel)?;
        field(&result, 1).and_then(Value::as_text).ok_or(BAD)?;
        field(&result, 3).and_then(Value::as_map).ok_or(BAD)?;
        Ok(Registration {
            authenticator_data: field(&result, 2)
                .and_then(Value::as_bytes)
                .ok_or(BAD)?
                .clone(),
        })
    }
    fn get_assertion(&mut self, req: &Ceremony, cancel: &Cancellation) -> Result<Assertion, Error> {
        let Options::Get(g) = req.options() else {
            return Err(Error::Type);
        };
        parse_assertion(
            &self.channel.command(&self.info.request(req)?, cancel)?,
            &g.allow_credentials,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, collections::VecDeque};

    #[derive(Default)]
    struct Mock {
        tx: RefCell<Vec<[u8; 64]>>,
        rx: RefCell<VecDeque<[u8; 64]>>,
        cancel_on_read: Option<Cancellation>,
    }

    impl Reports for Mock {
        fn write_report(&self, report: &[u8; 64]) -> Result<(), Error> {
            self.tx.borrow_mut().push(*report);
            Ok(())
        }
        fn read_report(&self, _: i32) -> Result<Option<[u8; 64]>, Error> {
            if let Some(c) = &self.cancel_on_read {
                c.cancel();
                return Ok(None);
            }
            self.rx.borrow_mut().pop_front().map(Some).ok_or(BAD)
        }
    }
    impl Channel<Mock> {
        fn scripted() -> Self {
            Self {
                device: Mock::default(),
                id: [255; 4],
            }
        }
        fn queue(&self, command: u8, payload: &[u8]) {
            self.send(command, payload).unwrap();
            self.device.rx.borrow_mut().extend(self.device.tx.take());
        }
    }
    fn deadline() -> Cancellation {
        Cancellation::new(Duration::from_secs(5))
    }

    #[test]
    fn init_nonce_keepalive_fragmentation_and_boundaries() {
        let mut channel = Channel::scripted();
        let mut init = [0; 17];
        init[8..12].copy_from_slice(&[1, 2, 3, 4]);
        init[16] = 4;
        channel.queue(INIT, &init);
        init[..8].fill(9);
        channel.queue(INIT, &init);
        channel.init([9; 8], &deadline()).unwrap();
        assert_eq!(channel.id, [1, 2, 3, 4]);
        let writes = channel.device.tx.take();
        assert_eq!(&writes[0][..7], &[255, 255, 255, 255, 0x86, 0, 8]);
        for n in [1, 57, 58, 116, 117, MAX_PAYLOAD] {
            let payload: Vec<_> = (0..n).map(|i| i as u8).collect();
            channel.queue(KEEPALIVE, &[2]);
            channel.queue(CBOR, &payload);
            assert_eq!(
                channel
                    .exchange(CBOR, &payload, &deadline(), Duration::from_secs(1))
                    .unwrap(),
                payload
            );
            let writes = channel.device.tx.take();
            assert_eq!(writes.len(), 1 + n.saturating_sub(57).div_ceil(59));
            for (seq, packet) in writes[1..].iter().enumerate() {
                assert_eq!(packet[4], seq as u8);
            }
        }
        assert_eq!(
            channel.send(CBOR, &vec![1; MAX_PAYLOAD + 1]),
            Err(Error::Data)
        );
        channel.queue(CBOR, &[0; 93]);
        channel.device.rx.borrow_mut()[1][4] = 1;
        assert_eq!(channel.command(&[4], &deadline()), Err(BAD));
    }

    #[test]
    fn no_pin_fallback_and_cancel_sends_hid_cancel() {
        for (code, expected) in [
            (0x19, Error::InvalidState),
            (0x26, Error::NotSupported),
            (0x36, DENIED),
            (0x2b, Error::Constraint),
            (0x2d, Error::Abort),
            (0x2e, DENIED),
            (0x2f, Error::Timeout),
            (0xff, BAD),
        ] {
            let channel = Channel::scripted();
            channel.queue(CBOR, &[code]);
            assert_eq!(channel.command(&[1], &deadline()), Err(expected));
        }
        let cancel = deadline();
        let mut channel = Channel::scripted();
        channel.device.cancel_on_read = Some(cancel.clone());
        assert_eq!(channel.command(&[1], &cancel), Err(Error::Abort));
        assert_eq!(channel.device.tx.take()[1][4], CANCEL);
    }

    #[test]
    fn negotiated_get_info_create_and_assertion() {
        let value = Value::Map(vec![
            (1.into(), Value::Array(vec!["FIDO_2_1".into()])),
            (3.into(), Value::Bytes(vec![0; 16])),
            (
                4.into(),
                Value::Map(vec![("rk".into(), true.into()), ("uv".into(), true.into())]),
            ),
            (5.into(), 1024.into()),
            (7.into(), 1.into()),
            (8.into(), 64.into()),
        ]);
        let info = Info::parse(&value).unwrap();
        assert!(info.selection && info.caps.user_verification && info.caps.resident_key);
        let page = "https://example.com";
        let req=Ceremony::from_json(page,true,r#"{"user":{"id":[7],"name":"u","displayName":"U"},"rp":{"name":"test"},"challenge":[1],"pubKeyCredParams":[{"type":"public-key","alg":-7}],"authenticatorSelection":{"residentKey":"required"}}"#,false).unwrap();
        let create = info.request(&req).unwrap();
        assert_eq!(create[0], 1);
        let params = decode(&create[1..]).unwrap();
        assert_eq!(
            field(&params, 1).unwrap().as_bytes().unwrap(),
            &req.client_data_hash()
        );
        assert_eq!(field(field(&params, 7).unwrap(), "rk"), Some(&true.into()));
        let get = Ceremony::from_json(
            page,
            false,
            r#"{"challenge":[9],"allowCredentials":[{"type":"public-key","id":[7]}]}"#,
            false,
        )
        .unwrap();
        let command = info.request(&get).unwrap();
        assert_eq!(command[0], 2);
        let params = decode(&command[1..]).unwrap();
        assert_eq!(field(&params, 1).unwrap().as_text(), Some("example.com"));
        assert_eq!(field(field(&params, 5).unwrap(), "uv"), Some(&true.into()));
        let result = Value::Map(vec![
            (2.into(), Value::Bytes(vec![0; 37])),
            (3.into(), Value::Bytes(vec![1; 71])),
        ]);
        let Options::Get(g) = get.options() else {
            panic!()
        };
        assert_eq!(
            parse_assertion(&result, &g.allow_credentials).unwrap().id,
            [7]
        );
        assert!(parse_assertion(&result, &[]).is_err());
        assert!(Info::parse(&result).is_err());
    }
}
