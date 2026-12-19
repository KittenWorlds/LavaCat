//! RFC 9110 §§13.1.5, 14, 15.3.7.1. Only identity-coded single ranges have
//! unambiguous offsets for a seekable source. Multipart assembly is out of scope.

use super::{NetworkError, ReqwestFetcher, map_request_error};
use reqwest::header::{self, HeaderMap, HeaderName};
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Single range GET. The total budget applies even if the origin ignores Range.
#[derive(Clone, Debug)]
pub struct RangeRequest<'a> {
    /// Absolute HTTP(S) URL.
    pub url: &'a str,
    /// Zero-based first byte position.
    pub offset: u64,
    /// Nonzero number of bytes to request.
    pub length: usize,
    /// Maximum complete representation size, including the 200 fallback.
    pub limit: usize,
    /// Strong ETag from a previous response (RFC 9110 §13.1.5).
    pub if_range: Option<&'a str>,
}

/// Validated 206, or a bounded 200 for the initial read.
#[derive(Debug, PartialEq, Eq)]
pub struct RangeResponse {
    /// Complete representation length, not the downloaded length.
    pub total: u64,
    /// Bytes starting exactly at the requested offset.
    pub bytes: Vec<u8>,
    /// Strong validator if available.
    pub etag: Option<String>,
    /// Effective URL after any redirects.
    pub final_url: String,
}

/// Reasons a range cannot be safely joined to the current source.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum RangeError {
    /// The backend does not implement bounded reads.
    Unsupported,
    /// Connection, URL or timeout failure.
    Network(NetworkError),
    /// The resource no longer matches the requested validator or offsets.
    Invalid,
    /// RFC 9110 §15.5.17, HTTP 416.
    Unsatisfiable,
    /// The response or representation exceeds caller limits.
    TooLarge,
    /// The session was destroyed.
    Cancelled,
}

fn check(cancel: &AtomicBool) -> Result<(), RangeError> {
    if cancel.load(Ordering::Acquire) {
        return Err(RangeError::Cancelled);
    }
    Ok(())
}

fn one(headers: &HeaderMap, key: HeaderName) -> Result<Option<&str>, RangeError> {
    let mut iter = headers.get_all(key).iter();
    let value = iter
        .next()
        .map(|v| v.to_str())
        .transpose()
        .map_err(|_| RangeError::Invalid)?;
    if iter.next().is_some() {
        return Err(RangeError::Invalid);
    }
    Ok(value)
}

fn number(s: &str) -> Result<u64, RangeError> {
    if !s.bytes().all(|c| c.is_ascii_digit()) {
        return Err(RangeError::Invalid);
    }
    s.parse().map_err(|_| RangeError::Invalid)
}

fn strong(s: &str) -> bool {
    s.len() >= 2
        && s.starts_with('"')
        && s.ends_with('"')
        && s.as_bytes()[1..s.len() - 1]
            .iter()
            .all(|&c| (0x21..=0x7e).contains(&c) && c != b'"')
}

fn partial(value: &str, first: u64, last: u64) -> Result<(u64, u64), RangeError> {
    let (unit, rest) = value.split_once(' ').ok_or(RangeError::Invalid)?;
    let (span, total) = rest.split_once('/').ok_or(RangeError::Invalid)?;
    let (start, end) = span.split_once('-').ok_or(RangeError::Invalid)?;
    let (start, end, total) = (number(start)?, number(end)?, number(total)?);
    if !unit.eq_ignore_ascii_case("bytes")
        || start != first
        || end < start
        || end > last
        || end >= total
    {
        return Err(RangeError::Invalid);
    }
    Ok((end - start + 1, total))
}

pub(super) fn get(
    fetcher: &ReqwestFetcher,
    req: &RangeRequest<'_>,
    cancel: &AtomicBool,
) -> Result<RangeResponse, RangeError> {
    check(cancel)?;
    let url =
        reqwest::Url::parse(req.url).map_err(|_| RangeError::Network(NetworkError::InvalidUrl))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(RangeError::Network(NetworkError::InvalidUrl));
    }
    let first = req.offset;
    let last = first
        .checked_add(req.length.checked_sub(1).ok_or(RangeError::Invalid)? as u64)
        .ok_or(RangeError::Invalid)?;
    if last >= req.limit as u64 {
        return Err(RangeError::TooLarge);
    }
    let mut request = fetcher
        .client
        .get(url)
        .timeout(Duration::from_secs(8))
        .header(header::RANGE, format!("bytes={first}-{last}"))
        .header(header::ACCEPT_ENCODING, "identity");
    if let Some(tag) = req.if_range {
        if !strong(tag) {
            return Err(RangeError::Invalid);
        }
        request = request.header(header::IF_RANGE, tag);
    }
    let mut res = request
        .send()
        .map_err(|e| RangeError::Network(map_request_error(e)))?;
    check(cancel)?;
    let headers = res.headers();
    if one(headers, header::CONTENT_ENCODING)?.is_some_and(|v| !v.eq_ignore_ascii_case("identity"))
    {
        return Err(RangeError::Invalid);
    }
    let etag = one(headers, header::ETAG)?
        .filter(|s| strong(s))
        .map(str::to_owned);
    if req.if_range.is_some() && etag.as_deref() != req.if_range {
        return Err(RangeError::Invalid);
    }
    let length = one(headers, header::CONTENT_LENGTH)?
        .map(number)
        .transpose()?;
    let range = one(headers, header::CONTENT_RANGE)?;
    let (expected, total) = match res.status().as_u16() {
        206 => {
            let (size, total) = partial(range.ok_or(RangeError::Invalid)?, first, last)?;
            if length.is_some_and(|n| n != size) {
                return Err(RangeError::Invalid);
            }
            (Some(size), Some(total))
        }
        200 if first == 0 && req.if_range.is_none() && range.is_none() => (length, length),
        416 => return Err(RangeError::Unsatisfiable),
        _ => return Err(RangeError::Invalid),
    };
    if total.is_some_and(|n| n > req.limit as u64) {
        return Err(RangeError::TooLarge);
    }
    let cap = expected.map_or(req.limit, |n| n as usize);
    let mut bytes = Vec::new();
    let mut scratch = [0u8; 16 * 1024];
    loop {
        check(cancel)?;
        let n = res.read(&mut scratch).map_err(|e| {
            RangeError::Network(if e.kind() == std::io::ErrorKind::TimedOut {
                NetworkError::Timeout
            } else {
                NetworkError::Transport
            })
        })?;
        if n == 0 {
            break;
        }
        if n > cap - bytes.len() {
            return Err(RangeError::TooLarge);
        }
        bytes.try_reserve(n).map_err(|_| RangeError::TooLarge)?;
        bytes.extend_from_slice(&scratch[..n]);
    }
    check(cancel)?;
    if bytes.is_empty() || expected.is_some_and(|n| bytes.len() as u64 != n) {
        return Err(RangeError::Invalid);
    }
    Ok(RangeResponse {
        total: total.unwrap_or(bytes.len() as u64),
        bytes,
        etag,
        final_url: res.url().to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NetworkFetcher;
    use crate::test_loopback::{Server, respond};

    fn request(url: &str) -> RangeRequest<'_> {
        RangeRequest {
            url,
            offset: 0,
            length: 3,
            limit: 8,
            if_range: None,
        }
    }

    #[test]
    fn validates_offsets_and_strong_etag_across_gets() {
        let server = Server::start(2, |index, _| {
            let (range, data) = if index == 0 {
                ("Bytes 0-2/5", &b"abc"[..])
            } else {
                ("bytes 3-4/5", &b"de"[..])
            };
            respond(
                206,
                "Partial Content",
                &[("Content-Range", range), ("ETag", "\"stable\"")],
                data,
            )
        });
        let fetcher = ReqwestFetcher::new().unwrap();
        #[cfg(feature = "cache")]
        let fetcher = crate::CachedFetcher::new(fetcher);
        let cancel = AtomicBool::new(false);
        let first = fetcher
            .fetch_range(&request(server.base()), &cancel)
            .unwrap();
        assert_eq!(first.total, 5);
        assert_eq!(first.bytes, b"abc");
        let second = fetcher
            .fetch_range(
                &RangeRequest {
                    offset: 3,
                    if_range: first.etag.as_deref(),
                    ..request(&first.final_url)
                },
                &cancel,
            )
            .unwrap();
        assert_eq!(second.bytes, b"de");
        let requests = server.requests();
        assert!(requests[0].to_lowercase().contains("range: bytes=0-2"));
        assert!(
            requests[0]
                .to_lowercase()
                .contains("accept-encoding: identity")
        );
        assert!(requests[1].to_lowercase().contains("if-range: \"stable\""));
        server.join();
    }

    fn read(wire: &'static str) -> Result<RangeResponse, RangeError> {
        let server = Server::start(1, move |_, _| wire.as_bytes().to_vec());
        let result = ReqwestFetcher::new()
            .unwrap()
            .fetch_range(&request(server.base()), &AtomicBool::new(false));
        server.join();
        result
    }

    #[test]
    fn only_initial_bounded_whole_fallback_is_safe() {
        let response =
            read("HTTP/1.1 200 OK\r\nConnection: close\r\nETag: W/\"old\"\r\n\r\nhello").unwrap();
        assert_eq!(response.bytes, b"hello");
        assert_eq!(response.total, 5);
        assert_eq!(response.etag, None);
        assert_eq!(
            read("HTTP/1.1 200 OK\r\nContent-Length: 999999\r\n\r\n"),
            Err(RangeError::TooLarge)
        );
        assert_eq!(
            read(
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n9\r\n123456789\r\n0\r\n\r\n"
            ),
            Err(RangeError::TooLarge)
        );
        assert!(read("HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\ncut").is_err());
        assert_eq!(
            read("HTTP/1.1 416 Error\r\nContent-Range: bytes */0\r\n\r\n"),
            Err(RangeError::Unsatisfiable)
        );
    }

    #[test]
    fn rejects_inconsistent_partial_content_and_transformed_bodies() {
        for value in [
            "bytes 1-2/5",
            "bytes 0-3/5",
            "items 0-2/5",
            "bytes 0-2/2",
            "bytes 0-2/*",
            "bytes +0-2/5",
            "bytes 0-2/18446744073709551616",
            "bytes 0-2/5, 7-8/9",
        ] {
            assert_eq!(partial(value, 0, 2), Err(RangeError::Invalid), "{value}");
        }
        for wire in [
            "HTTP/1.1 206 Partial\r\nContent-Length: 3\r\n\r\nabc",
            "HTTP/1.1 206 Partial\r\nContent-Range: bytes 0-2/5\r\nContent-Length: 1\r\n\r\na",
            "HTTP/1.1 206 Partial\r\nContent-Range: bytes 0-2/5\r\n\r\na",
            "HTTP/1.1 206 Partial\r\nContent-Range: bytes 0-2/5\r\nContent-Range: bytes 0-2/5\r\n\r\nabc",
            "HTTP/1.1 206 Partial\r\nContent-Range: bytes 0-2/5\r\nContent-Encoding: gzip\r\n\r\nabc",
        ] {
            assert_eq!(read(wire), Err(RangeError::Invalid), "{wire}");
        }
        assert_eq!(
            read("HTTP/1.1 206 Partial\r\nContent-Range: bytes 0-2/9\r\n\r\nabc"),
            Err(RangeError::TooLarge)
        );
        assert_eq!(
            read("HTTP/1.1 206 Partial\r\nContent-Range: bytes 0-2/5\r\n\r\nabcd"),
            Err(RangeError::TooLarge)
        );
    }

    #[test]
    fn fails_before_io_on_cancellation_or_invalid_request() {
        let fetcher = ReqwestFetcher::new().unwrap();
        let cancel = AtomicBool::new(true);
        let mut req = request("http://invalid.test");
        assert_eq!(
            fetcher.fetch_range(&req, &cancel),
            Err(RangeError::Cancelled)
        );
        cancel.store(false, Ordering::Release);
        req.offset = u64::MAX;
        assert_eq!(fetcher.fetch_range(&req, &cancel), Err(RangeError::Invalid));
        req.offset = 0;
        req.if_range = Some("W/\"bad\"");
        assert_eq!(fetcher.fetch_range(&req, &cancel), Err(RangeError::Invalid));
        req.url = "file:///etc/hosts";
        assert_eq!(
            fetcher.fetch_range(&req, &cancel),
            Err(RangeError::Network(NetworkError::InvalidUrl))
        );
    }

    #[test]
    fn rejects_changed_representation_on_resume() {
        let server = Server::start(2, |index, _| {
            if index == 0 {
                respond(200, "OK", &[], b"abcd")
            } else {
                respond(
                    206,
                    "Partial",
                    &[("ETag", "\"new\""), ("Content-Range", "bytes 2-3/4")],
                    b"cd",
                )
            }
        });
        let fetcher = ReqwestFetcher::new().unwrap();
        for if_range in [None, Some("\"old\"")] {
            let req = RangeRequest {
                offset: 2,
                if_range,
                ..request(server.base())
            };
            assert_eq!(
                fetcher.fetch_range(&req, &AtomicBool::new(false)),
                Err(RangeError::Invalid)
            );
        }
        server.join();
    }
}
