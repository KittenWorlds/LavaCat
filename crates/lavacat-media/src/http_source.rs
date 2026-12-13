//! HTML §4.8.11.5 and RFC 9110 §14. Keep one sliding window or a single
//! size-limited whole response for servers which ignore the initial range.
use crate::{MAX_MEDIA_BODY_BYTES, MediaError, MediaSource};
use lavacat_network::{NetworkFetcher, RangeError, RangeRequest, RangeResponse};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

const WINDOW: usize = 256 * 1024;

struct Window {
    start: u64,
    response: RangeResponse,
}

/// Thread-safe source with a bounded window. Random seeks only fetch the new
/// window and pin the original redirect target, length and strong validator.
pub struct HttpRangeSource {
    fetcher: Arc<dyn NetworkFetcher>,
    cancel: Arc<AtomicBool>,
    length: u64,
    window: Mutex<Window>,
}

impl HttpRangeSource {
    /// Fetch the initial window. Use a fresh cancellation flag per generation.
    pub fn open(
        fetcher: Arc<dyn NetworkFetcher>,
        url: &str,
        cancel: Arc<AtomicBool>,
    ) -> Result<Self, MediaError> {
        let response = fetcher
            .fetch_range(
                &RangeRequest {
                    url,
                    offset: 0,
                    length: WINDOW,
                    limit: MAX_MEDIA_BODY_BYTES,
                    if_range: None,
                },
                &cancel,
            )
            .map_err(map)?;
        if response.total > MAX_MEDIA_BODY_BYTES as u64 {
            return Err(MediaError::Budget);
        }
        if response.bytes.is_empty() || response.bytes.len() as u64 > response.total {
            return Err(MediaError::Network);
        }
        Ok(Self {
            fetcher,
            cancel,
            length: response.total,
            window: Mutex::new(Window { start: 0, response }),
        })
    }
}

fn map(err: RangeError) -> MediaError {
    match err {
        RangeError::TooLarge => MediaError::Budget,
        RangeError::Cancelled => MediaError::Aborted,
        RangeError::Unsupported => MediaError::Unsupported,
        _ => MediaError::Network,
    }
}

impl MediaSource for HttpRangeSource {
    fn len(&self) -> u64 {
        self.length
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, MediaError> {
        if self.cancel.load(Ordering::Acquire) {
            return Err(MediaError::Aborted);
        }
        if offset > self.length {
            return Err(MediaError::Network);
        }
        if offset == self.length || buf.is_empty() {
            return Ok(0);
        }
        let mut w = self.window.lock().map_err(|_| MediaError::Network)?;
        if offset < w.start || offset - w.start >= w.response.bytes.len() as u64 {
            let length = WINDOW.min((self.length - offset) as usize);
            let response = self
                .fetcher
                .fetch_range(
                    &RangeRequest {
                        url: &w.response.final_url,
                        offset,
                        length,
                        limit: MAX_MEDIA_BODY_BYTES,
                        if_range: w.response.etag.as_deref(),
                    },
                    &self.cancel,
                )
                .map_err(map)?;
            if response.total != self.length
                || response.final_url != w.response.final_url
                || response.etag != w.response.etag
                || response.bytes.is_empty()
                || response.bytes.len() > length
            {
                return Err(MediaError::Network);
            }
            *w = Window {
                start: offset,
                response,
            };
        }
        let bytes = &w.response.bytes[(offset - w.start) as usize..];
        let n = bytes.len().min(buf.len());
        buf[..n].copy_from_slice(&bytes[..n]);
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lavacat_network::{NetworkError, Request, Response};
    use std::sync::atomic::AtomicUsize;

    #[derive(Default)]
    struct Mock {
        gets: AtomicUsize,
        change: bool,
        ignores: bool,
    }
    impl NetworkFetcher for Mock {
        fn fetch(&self, _: &Request) -> Result<Response, NetworkError> {
            panic!("unbounded fetch")
        }
        fn fetch_range(
            &self,
            r: &RangeRequest<'_>,
            _: &AtomicBool,
        ) -> Result<RangeResponse, RangeError> {
            let seq = self.gets.fetch_add(1, Ordering::Relaxed);
            assert!(r.length <= WINDOW);
            assert_eq!(r.if_range, (seq > 0).then_some("\"v1\""));
            let total = if self.ignores {
                WINDOW * 2
            } else {
                MAX_MEDIA_BODY_BYTES
            };
            Ok(RangeResponse {
                total: total as u64,
                bytes: vec![(r.offset % 251) as u8; if self.ignores { total } else { r.length }],
                etag: Some("\"v1\"".into()),
                final_url: if seq > 0 && self.change {
                    "changed".into()
                } else {
                    r.url.to_owned()
                },
            })
        }
    }

    #[test]
    fn seeks_fetch_new_windows_only_and_cancel_without_rereading() {
        let f = Arc::new(Mock::default());
        let cancel = Arc::new(AtomicBool::new(false));
        let source =
            HttpRangeSource::open(f.clone(), "https://example.test/a", cancel.clone()).unwrap();
        let mut buf = [0; 16];
        assert_eq!(source.read_at((WINDOW - 1) as u64, &mut buf), Ok(1));
        assert_eq!(source.read_at(source.len() - 2, &mut buf), Ok(2));
        assert_eq!(buf[0], ((source.len() - 2) % 251) as u8);
        assert_eq!(source.read_at(source.len(), &mut buf), Ok(0));
        assert_eq!(source.read_at(0, &mut buf), Ok(16));
        assert_eq!(source.read_at(4096, &mut buf), Ok(16));
        assert_eq!(f.gets.load(Ordering::Relaxed), 3);
        assert_eq!(source.window.lock().unwrap().response.bytes.len(), WINDOW);
        cancel.store(true, Ordering::Release);
        assert_eq!(source.read_at(0, &mut buf), Err(MediaError::Aborted));
    }

    #[test]
    fn never_splices_redirected_versions_or_refetches_a_whole_body() {
        for ignores in [false, true] {
            let f = Arc::new(Mock {
                change: true,
                ignores,
                ..Mock::default()
            });
            let source =
                HttpRangeSource::open(f.clone(), "https://example.test/a", Arc::default()).unwrap();
            let result = source.read_at(WINDOW as u64, &mut [0; 10]);
            if ignores {
                assert_eq!(result, Ok(10));
                assert_eq!(f.gets.load(Ordering::Relaxed), 1);
            } else {
                assert_eq!(result, Err(MediaError::Network));
            }
        }
    }
}
