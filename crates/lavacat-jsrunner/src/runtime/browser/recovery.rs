//! Capture the navigation response and exact subresource bodies once. An
//! import can reinstall callbacks without refetching potentially changed JS.
use super::{Browser, RealmFactory, check_viewport};
use crate::protocol::PageBackup;
use crate::runtime::ir::{self, DomSnapshot};
use crate::{MAX_RESOURCE_BYTES, MAX_SNAPSHOT_BYTES, Navigation, RunnerError, error};
use ipc_channel::ipc::IpcSharedMemory;
use lavacat_dom::NodeId;
use lavacat_layout::TextPosition;
use lavacat_network::{NetworkError, NetworkFetcher, Request, Response};
use lavacat_page::{media, script::ScriptSession};
use rkyv::{Archive, Deserialize, Serialize, rancor::Error};
use std::{collections::BTreeMap, sync::Mutex};

#[derive(Archive, Serialize, Deserialize)]
struct Source {
    base: String,
    secure: bool,
    html: String,
    bodies: BTreeMap<String, Vec<u8>>,
}

#[derive(Default)]
struct Bodies {
    bytes: usize,
    values: BTreeMap<String, Vec<u8>>,
}

pub(super) struct Recorder<F> {
    inner: F,
    recorded: Mutex<Option<Bodies>>,
}
impl<F> Recorder<F> {
    pub(super) fn new(inner: F) -> Self {
        Self {
            inner,
            recorded: Mutex::new(Some(Bodies::default())),
        }
    }
    pub(super) fn freeze(self, page: &mut Browser, secure: bool) -> Option<IpcSharedMemory> {
        let bodies = self.recorded.into_inner().ok()??;
        if bodies.bytes.saturating_add(page.data.html.len()) > MAX_RESOURCE_BYTES {
            return None;
        }
        let source = Source {
            base: page.base.clone(),
            secure,
            html: std::mem::take(&mut page.data.html),
            bodies: bodies.values,
        };
        let bytes = rkyv::to_bytes::<Error>(&source).ok()?;
        (bytes.len() <= MAX_RESOURCE_BYTES).then(|| IpcSharedMemory::from_bytes(&bytes))
    }
}

impl<F: NetworkFetcher> NetworkFetcher for Recorder<F> {
    fn fetch(&self, req: &Request) -> Result<Response, NetworkError> {
        self.fetch_bounded(req, usize::MAX)
    }

    fn fetch_bounded(&self, req: &Request, limit: usize) -> Result<Response, NetworkError> {
        let response = self.inner.fetch_bounded(req, limit)?;
        if (200..300).contains(&response.status)
            && let Ok(mut slot) = self.recorded.lock()
            && let Some(records) = slot.as_mut()
        {
            let total = records
                .bytes
                .saturating_add(req.url.len())
                .saturating_add(response.body.len());
            if total > MAX_RESOURCE_BYTES || records.values.len() >= 4096 {
                *slot = None;
            } else {
                records.bytes = total;
                records
                    .values
                    .insert(req.url.clone(), response.body.clone());
            }
        }
        Ok(response)
    }
}

// Resource assembly only consumes successful bodies. A failed original GET
// is still missing on restore and cannot fall through to a live network.
struct Replay(BTreeMap<String, Vec<u8>>);
impl NetworkFetcher for Replay {
    fn fetch(&self, req: &Request) -> Result<Response, NetworkError> {
        self.fetch_bounded(req, usize::MAX)
    }

    fn fetch_bounded(&self, req: &Request, limit: usize) -> Result<Response, NetworkError> {
        let body = self.0.get(&req.url).ok_or(NetworkError::Transport)?;
        if body.len() > limit {
            return Err(NetworkError::TooLarge);
        }
        Ok(Response {
            body: body.clone(),
            status: 200,
            headers: Vec::new(),
            final_url: req.url.clone(),
        })
    }
}

#[derive(Archive, Serialize, Deserialize)]
struct MediaState {
    node: u64,
    json: String,
    size: Option<[u32; 2]>,
    show_frame: bool,
}
#[derive(Archive, Serialize, Deserialize)]
struct State {
    dom: DomSnapshot,
    viewport: [f32; 2],
    scroll: Vec<(u32, f32)>,
    selection: Option<[(u32, u64); 2]>,
    execution: Option<String>,
    media: Vec<MediaState>,
}

impl Browser {
    pub(in crate::runtime) fn save(&mut self) -> Result<PageBackup, RunnerError> {
        let resources = self
            .resources
            .clone()
            .ok_or_else(|| error("navigation exceeded recovery pack limit"))?;
        let dom = ir::export(&self.page.document.borrow(), String::new())?;
        let execution = self
            .script
            .as_mut()
            .map(ScriptSession::save_state)
            .transpose()
            .map_err(error)?;
        let state = State {
            dom,
            viewport: self.viewport,
            execution,
            scroll: self
                .page
                .scroll_offsets
                .iter()
                .map(|(id, offset)| (id.index() as u32, *offset))
                .collect(),
            selection: self
                .selection
                .positions()
                .map(|(a, b)| [a, b].map(|p| (p.node.index() as u32, p.offset as u64))),
            media: self
                .media_state
                .values()
                .map(|t| MediaState {
                    node: t.node,
                    json: t.json.clone(),
                    size: t.size,
                    show_frame: t.show_frame,
                })
                .collect(),
        };
        let bytes = rkyv::to_bytes::<Error>(&state).map_err(error)?;
        if bytes.len() > MAX_SNAPSHOT_BYTES {
            return Err(error("page exceeds checkpoint limit"));
        }
        Ok(PageBackup {
            resources,
            state: IpcSharedMemory::from_bytes(&bytes),
        })
    }

    pub(in crate::runtime) fn restore(
        backup: PageBackup,
        same_engine: bool,
        factory: RealmFactory,
    ) -> Result<Self, RunnerError> {
        if backup.resources.len() > MAX_RESOURCE_BYTES || backup.state.len() > MAX_SNAPSHOT_BYTES {
            return Err(error("invalid page checkpoint size"));
        }
        let source = rkyv::from_bytes::<Source, Error>(&backup.resources).map_err(error)?;
        let state = rkyv::from_bytes::<State, Error>(&backup.state).map_err(error)?;
        check_viewport(state.viewport)?;
        let restored = ir::import(&state.dom)?;
        let nav = Navigation {
            html: source.html,
            base_url: source.base,
            secure: source.secure,
            viewport: state.viewport,
        };
        let mut page = Self::load(nav, factory, &Replay(source.bodies))?;
        // Initial scripts ran against the original document, in the original
        // node order. The saved arena is authoritative, including detached nodes.
        if let Some(js) = &mut page.script {
            let data = if same_engine {
                state.execution.as_deref()
            } else {
                None
            };
            js.finish_replay(data).map_err(error)?;
        }
        page.resources = Some(backup.resources);
        page.data.html.clear();
        *page.page.document.borrow_mut() = restored;
        page.page.scroll_offsets = state
            .scroll
            .into_iter()
            .filter(|(_, y)| y.is_finite())
            .map(|(id, y)| (NodeId::from_index(id as usize), y))
            .collect();
        if let Some(ends) = state.selection {
            let [a, b] = ends.map(|(id, offset)| TextPosition {
                node: NodeId::from_index(id as usize),
                offset: offset as usize,
            });
            page.selection.select(a, b);
        }
        for saved in state.media {
            let task = media::MediaTask {
                node: saved.node,
                json: saved.json,
                event: None,
                size: saved.size,
                show_frame: saved.show_frame,
            };
            media::update_layout(&mut page.page, &task);
            if let Some(js) = &mut page.script {
                js.update_media(NodeId::from_index(task.node as usize), &task.json)
                    .map_err(error)?;
            }
            page.media_state.insert(task.node, task);
        }
        Ok(page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lavacat_network::Method;

    #[test]
    fn recording_and_restoration_preserve_the_consumers_limit() {
        let request = Request {
            url: "https://page.test/data".into(),
            method: Method::Get,
            headers: Vec::new(),
        };
        let original = Replay(BTreeMap::from([(request.url.clone(), b"body".to_vec())]));
        let recorder = Recorder::new(original);
        assert_eq!(
            recorder.fetch_bounded(&request, 3),
            Err(NetworkError::TooLarge)
        );
        assert!(
            recorder
                .recorded
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .values
                .is_empty()
        );
        let response = recorder.fetch_bounded(&request, 4).unwrap();
        assert_eq!(response.body, b"body");
        let replay = Replay(recorder.recorded.into_inner().unwrap().unwrap().values);
        assert_eq!(
            replay.fetch_bounded(&request, 0),
            Err(NetworkError::TooLarge)
        );
        assert_eq!(replay.fetch_bounded(&request, 4).unwrap(), response);
    }
}
