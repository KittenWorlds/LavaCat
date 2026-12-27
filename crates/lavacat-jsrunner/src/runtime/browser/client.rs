//! Page-side Fetch §2.2.5 adapter. Browser-issued channels are the only
//! transport and are dropped before the first page reply is published.
use crate::protocol::{ResourceLane, ResourceQuery};
use lavacat_network::{Destination, Method, NetworkError, NetworkFetcher, Request, Response};
use std::sync::Mutex;

pub(super) struct ResourceClient(Mutex<Vec<ResourceLane>>);

impl ResourceClient {
    pub(super) fn new(lanes: Vec<ResourceLane>) -> Self {
        Self(Mutex::new(lanes))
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
            .0
            .lock()
            .map_err(|_| NetworkError::Transport)?
            .pop()
            .ok_or(NetworkError::Transport)?;
        lane.requests
            .send(query(req.url.clone()))
            .map_err(|_| NetworkError::Transport)?;
        let reply = lane.responses.recv().map_err(|_| NetworkError::Transport)?;
        self.0
            .lock()
            .map_err(|_| NetworkError::Transport)?
            .push(lane);
        let bytes = reply.ok_or(NetworkError::Transport)?;
        if bytes.len() > destination.max_body_bytes() {
            return Err(NetworkError::TooLarge);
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
