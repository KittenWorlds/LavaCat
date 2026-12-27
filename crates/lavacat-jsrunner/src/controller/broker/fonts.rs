//! CSS Fonts §4. Reuse only anonymous font bytes confirmed by the
//! registering page. Every page owns its family and descriptor registry.
use lavacat_network::{Response, Url};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

const MAX_ENTRIES: usize = u32::BITS as usize;
const MAX_BYTES: usize = 32 * 1024 * 1024;

struct Entry {
    origin: Arc<str>,
    url: String,
    body: Arc<Vec<u8>>,
}

#[derive(Default)]
pub(super) struct Session {
    recent: VecDeque<Entry>,
    bytes: usize,
}

impl Session {
    fn get(&mut self, origin: &str, url: &str) -> Option<Arc<Vec<u8>>> {
        let index = self
            .recent
            .iter()
            .position(|e| e.origin.as_ref() == origin && e.url == url)?;
        let entry = self.recent.remove(index)?;
        let body = entry.body.clone();
        self.recent.push_back(entry);
        Some(body)
    }

    fn insert(&mut self, entry: Entry) {
        if let Some(index) = self
            .recent
            .iter()
            .position(|e| e.origin == entry.origin && e.url == entry.url)
            && let Some(old) = self.recent.remove(index)
        {
            self.bytes -= old.body.len();
        }
        self.bytes += entry.body.len();
        self.recent.push_back(entry);
        while self.bytes > MAX_BYTES || self.recent.len() > MAX_ENTRIES {
            let Some(old) = self.recent.pop_front() else {
                break;
            };
            self.bytes -= old.body.len();
        }
    }
}

pub(super) struct Candidates {
    origin: Option<Arc<str>>,
    session: Arc<Mutex<Session>>,
    pending: Mutex<Vec<Entry>>,
}

impl Candidates {
    pub(super) fn new(document_url: &str, session: Arc<Mutex<Session>>) -> Self {
        let origin = Url::parse(document_url)
            .ok()
            .and_then(|u| u.anonymous_http_origin())
            .map(Arc::from);
        Self {
            origin,
            session,
            pending: Mutex::default(),
        }
    }

    pub(super) fn lookup(&self, url: &str) -> Option<Arc<Vec<u8>>> {
        self.session.lock().ok()?.get(self.origin.as_deref()?, url)
    }

    // Explicit HTTP cache policy, validators, identity and redirects belong
    // to the HTTP cache. Never turn any of them into a session-long hit.
    pub(super) fn offer(&self, url: String, response: Response) -> Option<u32> {
        let origin = self.origin.clone()?;
        if response.status != 200
            || response.final_url != url
            || response.body.is_empty()
            || response.headers.iter().any(|(name, _)| {
                [
                    "cache-control",
                    "pragma",
                    "expires",
                    "etag",
                    "last-modified",
                    "vary",
                    "age",
                    "set-cookie",
                    "content-range",
                    "www-authenticate",
                ]
                .iter()
                .any(|field| name.eq_ignore_ascii_case(field))
            })
        {
            return None;
        }
        let mut pending = self.pending.lock().ok()?;
        if pending.len() >= MAX_ENTRIES
            || pending.iter().map(|entry| entry.body.len()).sum::<usize>() + response.body.len()
                > MAX_BYTES
        {
            return None;
        }
        let bit = 1 << pending.len();
        pending.push(Entry {
            origin,
            url,
            body: Arc::new(response.body),
        });
        Some(bit)
    }

    // A page can only acknowledge slots in its own Open. It supplies neither
    // the key nor the bytes; an unconfirmed candidate dies with the grant.
    pub(super) fn commit(&self, registered: u32) {
        let (Ok(mut pending), Ok(mut session)) = (self.pending.lock(), self.session.lock()) else {
            return;
        };
        for (index, entry) in pending.drain(..).enumerate() {
            if registered & (1 << index) != 0 {
                session.insert(entry);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "https://fonts.test/a.ttf";
    const PAGE: &str = "https://page.test/";
    fn response(url: &str, len: usize) -> Response {
        Response {
            status: 200,
            final_url: url.to_owned(),
            headers: vec![],
            body: vec![0; len],
        }
    }

    #[test]
    fn unacknowledged_candidates_and_opaque_documents_do_not_persist() {
        let session = Arc::default();
        let a = Candidates::new(PAGE, Arc::clone(&session));
        let b = Candidates::new("https://PAGE.TEST:443/two", Arc::clone(&session));
        assert_eq!(a.offer(URL.into(), response(URL, 1)), Some(1));
        b.commit(u32::MAX);
        assert!(b.lookup(URL).is_none());
        a.commit(!1);
        assert!(b.lookup(URL).is_none());
        assert_eq!(a.offer(URL.into(), response(URL, 1)), Some(1));
        a.commit(1);
        assert!(b.lookup(URL).is_some());
        for page in [
            "https://page.test:8443/",
            "http://page.test",
            "https://other.test/",
        ] {
            assert!(Candidates::new(page, session.clone()).lookup(URL).is_none());
        }
        for invalid in ["about:blank", "file:///a", "https://user@page.test/", ""] {
            let c = Candidates::new(invalid, session.clone());
            assert!(c.lookup(URL).is_none());
            assert_eq!(c.offer(URL.into(), response(URL, 1)), None);
        }
    }

    #[test]
    fn validators_explicit_policy_and_redirects_stay_with_http() {
        let candidates = Candidates::new(PAGE, Arc::default());
        for (name, value) in [
            ("cache-CONTROL", "no-store"),
            ("Cache-Control", "max-age=0"),
            ("Cache-Control", "no-cache"),
            ("Vary", "Origin"),
            ("Pragma", "no-cache"),
            ("ETag", "v1"),
            ("Age", "100"),
            ("Last-Modified", "x"),
            ("Expires", "0"),
            ("Set-Cookie", "x"),
            ("Content-Range", "bytes 0-2/3"),
            ("WWW-Authenticate", "x"),
        ] {
            let mut r = response(URL, 4);
            r.headers.push((name.into(), value.into()));
            assert!(candidates.offer(URL.into(), r).is_none(), "{name}");
        }
        assert!(
            candidates
                .offer(URL.into(), response("https://fonts.test/b", 4))
                .is_none()
        );
        assert!(candidates.offer(URL.into(), response(URL, 0)).is_none());
    }

    #[test]
    fn fixed_slots_evict_the_least_recently_used_entry() {
        let c = Candidates::new(PAGE, Arc::default());
        for i in 0..=MAX_ENTRIES {
            let url = format!("{URL}?{i}");
            let bit = c.offer(url.clone(), response(&url, 2));
            assert_eq!(bit, 1u32.checked_shl(i as u32));
        }
        c.commit(u32::MAX);
        assert!(c.lookup(&format!("{URL}?0")).is_some());
        c.offer(URL.into(), response(URL, 4)).unwrap();
        c.commit(1);
        assert!(c.lookup(&format!("{URL}?1")).is_none());
        assert!(c.lookup(&format!("{URL}?0")).is_some());
        assert_eq!(c.session.lock().unwrap().bytes, (MAX_ENTRIES - 1) * 2 + 4);
    }

    #[test]
    fn pending_and_committed_bytes_are_both_bounded() {
        let c = Candidates::new(PAGE, Arc::default());
        let b = "https://fonts.test/b.ttf";
        let len = MAX_BYTES / 2 + 1;
        c.offer(URL.into(), response(URL, len)).unwrap();
        assert!(c.offer(b.into(), response(b, len)).is_none());
        c.commit(1);
        c.offer(b.into(), response(b, len)).unwrap();
        c.commit(1);
        assert!(c.lookup(URL).is_none());
        assert_eq!(c.lookup(b).unwrap().len(), len);
        assert_eq!(c.session.lock().unwrap().bytes, len);
    }
}
