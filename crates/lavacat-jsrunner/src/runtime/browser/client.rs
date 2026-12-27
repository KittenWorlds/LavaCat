//! Page-side Fetch §2.2.5 adapter. Browser-issued channels are the only
//! transport and are dropped before the first page reply is published.
use crate::protocol::{ResourceLane, ResourceQuery};
use lavacat_network::{Destination, Method, NetworkError, NetworkFetcher, Request, Response};
use std::sync::Mutex;

pub(super) struct ResourceClient {
    lanes: Mutex<Vec<ResourceLane>>,
    candidates: Mutex<Vec<(String, u32)>>,
}

impl ResourceClient {
    pub(super) fn new(lanes: Vec<ResourceLane>) -> Self {
        Self {
            lanes: Mutex::new(lanes),
            candidates: Mutex::default(),
        }
    }

    pub(super) fn registered_fonts(
        &self,
        fonts: &lavacat_page::resources::FontOrchestrator,
    ) -> u32 {
        let Ok(candidates) = self.candidates.lock() else {
            return 0;
        };
        candidates
            .iter()
            .filter(|(url, _)| fonts.registered(url))
            .fold(0, |bits, (_, bit)| bits | bit)
    }
}

impl NetworkFetcher for ResourceClient {
    fn fetch(&self, _: &Request) -> Result<Response, NetworkError> {
        Err(NetworkError::Transport)
    }

    fn fetch_resource(
        &self,
        req: &Request,
        destination: Destination,
    ) -> Result<Response, NetworkError> {
        if req.method != Method::Get
            || !req.headers.is_empty()
            || req.url.len() > crate::MAX_URL_BYTES
        {
            return Err(NetworkError::InvalidUrl);
        }
        let query = match destination {
            Destination::Style => ResourceQuery::Style,
            Destination::Script => ResourceQuery::Script,
            Destination::Image => ResourceQuery::Image,
            Destination::Font => ResourceQuery::Font,
        };
        let lane = self
            .lanes
            .lock()
            .map_err(|_| NetworkError::Transport)?
            .pop()
            .ok_or(NetworkError::Transport)?;
        lane.requests
            .send(query(req.url.clone()))
            .map_err(|_| NetworkError::Transport)?;
        let reply = lane.responses.recv().map_err(|_| NetworkError::Transport)?;
        self.lanes
            .lock()
            .map_err(|_| NetworkError::Transport)?
            .push(lane);
        let response = reply.ok_or(NetworkError::Transport)?;
        let bytes = response.bytes;
        if bytes.len() > destination.max_body_bytes() {
            return Err(NetworkError::TooLarge);
        }
        if destination == Destination::Font
            && response.font_bit != 0
            && let Ok(mut pending) = self.candidates.lock()
        {
            pending.push((req.url.clone(), response.font_bit));
        }
        // As in offline Replay, only the body is consumed. No response headers,
        // redirect targets, credentials or transport diagnostics cross IPC.
        Ok(Response {
            status: 200,
            final_url: req.url.clone(),
            headers: Vec::new(),
            body: bytes.to_vec(),
        })
    }
}
