//! Browser-side Fetch broker. Only the browser can create a transport or
//! issue an endpoint. Each endpoint belongs to one Open and one worker.
mod fonts;
use crate::protocol::{ResourceData, ResourceLane, ResourceQuery};
use crate::{RunnerError, error};
use ipc_channel::{
    TryRecvError,
    ipc::{self, IpcReceiver, IpcSender, IpcSharedMemory},
};
use lavacat_network::{
    CachedFetcher, Destination, Method, NetworkFetcher, Request, ReqwestFetcher, Url,
};
use lavacat_page::resources::MAX_CONCURRENT_FETCHES;
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
    },
    time::{Duration, Instant},
};

const MAX_REQUESTS: usize = 4096;
const MAX_TRANSFER_BYTES: usize = 256 * 1024 * 1024;

/// Browser-owned, session-scoped Fetch §2.2.5 subresource transport. Reusing
/// it preserves the HTTP cache across page replacements. Workers never own a
/// document, the user's credentials or any device session.
pub struct ResourceBroker {
    fonts: Arc<Mutex<fonts::Session>>,
    workers: Vec<SyncSender<WorkerLane>>,
}

impl ResourceBroker {
    /// Use the browser's HTTP cache and a ten second whole-response timeout.
    pub fn new() -> Result<Self, RunnerError> {
        let transport = ReqwestFetcher::with_timeout(Duration::from_secs(10))
            .map_err(|_| error("network initialization failed"))?;
        Self::with_fetcher(Arc::new(CachedFetcher::new(transport)))
    }

    /// Use a trusted browser-owned Fetch backend. It must enforce bounded
    /// reads, HTTP(S)-only anonymous redirects and finite transport timeouts.
    /// This is a host capability, never supplied by a page.
    pub fn with_fetcher(transport: Arc<dyn NetworkFetcher>) -> Result<Self, RunnerError> {
        let mut workers = Vec::with_capacity(MAX_CONCURRENT_FETCHES);
        for _ in 0..MAX_CONCURRENT_FETCHES {
            // A timed-out fetch may still be unwinding. Queue at most one
            // successor, without spawning another pool or blocking the UI.
            let (tx, rx) = mpsc::sync_channel::<WorkerLane>(1);
            let transport = transport.clone();
            std::thread::Builder::new()
                .name("lavacat-resource".into())
                .spawn(move || {
                    for lane in rx {
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            lane.serve(transport.as_ref());
                        }));
                    }
                })
                .map_err(|_| error("resource worker unavailable"))?;
            workers.push(tx);
        }
        Ok(Self {
            workers,
            fonts: Arc::default(),
        })
    }

    pub(super) fn begin(
        &self,
        timeout: Duration,
        document_url: &str,
    ) -> Result<(Load, Vec<ResourceLane>), RunnerError> {
        let load = Load(Arc::new(Grant {
            fonts: fonts::Candidates::new(document_url, self.fonts.clone()),
            deadline: Instant::now() + timeout,
            revoked: AtomicBool::new(false),
            requests: Mutex::new(MAX_REQUESTS),
            bytes: Mutex::new(MAX_TRANSFER_BYTES),
        }));
        let mut lanes = Vec::with_capacity(self.workers.len());
        for worker in &self.workers {
            let (requests, rx) =
                ipc::channel().map_err(|_| error("resource channel unavailable"))?;
            let (tx, responses) =
                ipc::channel().map_err(|_| error("resource channel unavailable"))?;
            worker
                .try_send(WorkerLane {
                    rx,
                    tx,
                    grant: load.0.clone(),
                })
                .map_err(|_| error("resource worker busy"))?;
            lanes.push(ResourceLane {
                requests,
                responses,
            });
        }
        Ok((load, lanes))
    }
}

pub(super) struct Load(Arc<Grant>);
impl Load {
    pub(super) fn registered_fonts(&self, registered: u32) {
        if self.0.active() {
            self.0.fonts.commit(registered);
        }
    }
}
impl Drop for Load {
    fn drop(&mut self) {
        self.0.revoked.store(true, Ordering::Release);
    }
}

struct Grant {
    fonts: fonts::Candidates,
    deadline: Instant,
    revoked: AtomicBool,
    requests: Mutex<usize>,
    bytes: Mutex<usize>,
}

fn debit(remaining: &Mutex<usize>, amount: usize) -> bool {
    let Ok(mut remaining) = remaining.lock() else {
        return false;
    };
    let Some(next) = remaining.checked_sub(amount) else {
        return false;
    };
    *remaining = next;
    true
}

impl Grant {
    fn active(&self) -> bool {
        !self.revoked.load(Ordering::Acquire) && Instant::now() < self.deadline
    }

    fn fetch(&self, transport: &dyn NetworkFetcher, query: ResourceQuery) -> Option<ResourceData> {
        if !self.active() || !debit(&self.requests, 1) {
            return None;
        }
        let (url, destination) = match query {
            ResourceQuery::Style(url) => (url, Destination::Style),
            ResourceQuery::Script(url) => (url, Destination::Script),
            ResourceQuery::Font(url) => (url, Destination::Font),
            ResourceQuery::Image(url) => (url, Destination::Image),
        };
        if url.len() > crate::MAX_URL_BYTES || !debit(&self.bytes, url.len()) {
            return None;
        }
        let url = Url::parse(&url).ok()?;
        if !url.is_anonymous_http() || url.as_str().len() > crate::MAX_URL_BYTES {
            return None;
        }
        if destination == Destination::Font
            && let Some(body) = self.fonts.lookup(url.as_str())
        {
            if !self.active()
                || body.len() > destination.max_body_bytes()
                || !debit(&self.bytes, body.len())
            {
                return None;
            }
            return Some(ResourceData {
                bytes: IpcSharedMemory::from_bytes(&body),
                font_bit: 0,
            });
        }
        let request = Request {
            method: Method::Get,
            url: url.as_str().to_owned(),
            headers: Vec::new(),
        };
        let response = transport.fetch_resource(&request, destination).ok()?;
        // Parallel requests can finish in any order. Debit exactly once at
        // publication, even for a cache hit, before allocating shared memory.
        if !self.active()
            || !(200..300).contains(&response.status)
            || !Url::parse(&response.final_url).ok()?.is_anonymous_http()
            || response.body.len() > destination.max_body_bytes()
            || !debit(&self.bytes, response.body.len())
        {
            return None;
        }
        let bytes = IpcSharedMemory::from_bytes(&response.body);
        let font_bit = if destination == Destination::Font {
            self.fonts.offer(request.url, response).unwrap_or(0)
        } else {
            0
        };
        Some(ResourceData { bytes, font_bit })
    }
}

struct WorkerLane {
    rx: IpcReceiver<ResourceQuery>,
    tx: IpcSender<Option<ResourceData>>,
    grant: Arc<Grant>,
}

impl WorkerLane {
    fn serve(self, transport: &dyn NetworkFetcher) {
        while self.grant.active() {
            if !self.grant.requests.lock().is_ok_and(|n| *n > 0) {
                break;
            }
            let query = match self.rx.try_recv_timeout(Duration::from_millis(100)) {
                Ok(query) => query,
                Err(TryRecvError::Empty) => continue,
                Err(TryRecvError::IpcError(_)) => break,
            };
            let reply = self.grant.fetch(transport, query);
            if !self.grant.active() || self.tx.send(reply).is_err() {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lavacat_network::{NetworkError, Response};
    use std::sync::atomic::AtomicUsize;

    const URL: &str = "https://page.test/a";
    struct Probe {
        requests: AtomicUsize,
        status: u16,
        len: usize,
        final_url: &'static str,
    }
    impl Default for Probe {
        fn default() -> Self {
            Self {
                requests: AtomicUsize::new(0),
                status: 200,
                len: 4,
                final_url: URL,
            }
        }
    }
    impl NetworkFetcher for Probe {
        fn fetch(&self, _: &Request) -> Result<Response, NetworkError> {
            panic!("unexpected unbounded fetch")
        }
        fn fetch_resource(&self, _: &Request, _: Destination) -> Result<Response, NetworkError> {
            self.requests.fetch_add(1, Ordering::Relaxed);
            Ok(Response {
                final_url: self.final_url.to_owned(),
                status: self.status,
                headers: Vec::new(),
                body: vec![1; self.len],
            })
        }
    }

    fn grant(requests: usize, bytes: usize) -> Grant {
        Grant {
            fonts: fonts::Candidates::new(URL, Arc::default()),
            deadline: Instant::now() + Duration::from_secs(5),
            revoked: AtomicBool::new(false),
            requests: Mutex::new(requests),
            bytes: Mutex::new(bytes),
        }
    }
    fn script() -> ResourceQuery {
        ResourceQuery::Script(URL.into())
    }

    #[test]
    fn rejects_local_schemes_and_url_credentials_before_transport() {
        let probe = Probe::default();
        let g = grant(12, MAX_TRANSFER_BYTES);
        for url in [
            "file:///a",
            "data:text/plain,x",
            "blob:https://page.test/a",
            "https://user@page.test/a",
            "http://:pw@page.test/a",
            "x",
            &format!("https://page.test/{}", "a".repeat(crate::MAX_URL_BYTES)),
        ] {
            assert!(g.fetch(&probe, ResourceQuery::Image(url.into())).is_none());
        }
        assert_eq!(probe.requests.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn checks_the_final_destination_status_and_size_again_before_mapping() {
        for probe in [
            Probe {
                final_url: "file:///b",
                ..Probe::default()
            },
            Probe {
                final_url: "https://name@page.test/",
                ..Probe::default()
            },
            Probe {
                status: 302,
                ..Probe::default()
            },
            Probe {
                len: Destination::Script.max_body_bytes() + 1,
                ..Probe::default()
            },
        ] {
            assert!(
                grant(1, MAX_TRANSFER_BYTES)
                    .fetch(&probe, script())
                    .is_none()
            );
            assert_eq!(probe.requests.load(Ordering::Relaxed), 1);
        }
    }

    #[test]
    fn exhaustion_and_expiry_do_not_issue_additional_requests() {
        let probe = Probe::default();
        let g = grant(1, URL.len() + 4);
        assert_eq!(&*g.fetch(&probe, script()).unwrap().bytes, &[1; 4]);
        assert!(g.fetch(&probe, script()).is_none());
        let mut g = grant(1, MAX_TRANSFER_BYTES);
        g.deadline = Instant::now();
        assert!(g.fetch(&probe, script()).is_none());
        let load = Load(Arc::new(grant(1, MAX_TRANSFER_BYTES)));
        let g = load.0.clone();
        drop(load);
        assert!(g.fetch(&probe, script()).is_none());
        assert_eq!(probe.requests.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_font_hit_still_spends_credits_and_never_supplies_a_script() {
        let g = grant(4, 4 * URL.len() + 3 * 4);
        let probe = Probe::default();
        let font = || ResourceQuery::Font(URL.into());
        let first = g.fetch(&probe, font()).unwrap();
        g.fonts.commit(first.font_bit);
        assert_eq!(g.fetch(&probe, font()).unwrap().font_bit, 0);
        assert_eq!(probe.requests.load(Ordering::Relaxed), 1);
        assert!(g.fetch(&probe, script()).is_some());
        assert_eq!(probe.requests.load(Ordering::Relaxed), 2);
        assert!(g.fetch(&probe, font()).is_none());
        assert_eq!(probe.requests.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn parallel_publication_cannot_overdraw_the_remaining_body_budget() {
        // A fourth body cannot fit even if it finishes before any of the
        // remaining descriptors arrive. All eight URLs still fit.
        let probe = Probe {
            len: 4096,
            ..Probe::default()
        };
        let g = grant(8, 8 * URL.len() + 3 * probe.len);
        let delivered = std::thread::scope(|scope| {
            let work: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| g.fetch(&probe, script()).is_some()))
                .collect();
            work.into_iter()
                .map(|worker| usize::from(worker.join().unwrap()))
                .sum::<usize>()
        });
        assert_eq!(delivered, 3);
        assert_eq!(*g.bytes.lock().unwrap(), 0);
    }
}
