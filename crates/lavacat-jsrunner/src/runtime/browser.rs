//! HTML §§8, 13 in the page process. One thread owns the document, engine,
//! timers, font registry, layout, selection and the input default actions.
mod client;
mod recovery;
use super::{RealmFactory, publish};
use crate::display::Publisher;
use crate::protocol::{PageReply, ResourceLane};
use crate::{
    Cursor, Input, KeyAction, KeyInput, Navigation, PageEffects, Pointer, PointerPhase,
    RunnerError, error,
};
use lavacat_css::MediaViewport;
use lavacat_dom::{DeltaMode, Event, KeyboardEvent, MouseEvent, NodeId, PumpStatus, WheelEvent};
use lavacat_layout::{Fragment, TextMap};
use lavacat_network::NetworkFetcher;
use lavacat_page::{
    media,
    pipeline::{self, HoverKind, Page},
    resources::{self, FetchedPageData, FontOrchestrator},
    script::{self, ScriptSession},
    selection::{self, Selection},
};
use lavacat_text::ParleyTextShaper;
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

struct Press {
    at: (f32, f32),
    target: NodeId,
}

pub(super) struct Browser {
    page: Page,
    resources: Option<ipc_channel::ipc::IpcSharedMemory>,
    media_state: std::collections::BTreeMap<u64, media::MediaTask>,
    base: String,
    data: FetchedPageData,
    script: Option<ScriptSession>,
    viewport: [f32; 2],
    shaper: ParleyTextShaper,
    root: Option<Fragment>,
    map: Option<TextMap>,
    selection: Selection,
    press: Option<Press>,
    last_click: Option<(Instant, (f32, f32))>,
    relayout: bool,
    repaint: bool,
    refresh: bool,
    timer: Option<u64>,
    startup_errors: u32,
}

fn check_viewport(viewport: [f32; 2]) -> Result<(), RunnerError> {
    if viewport.iter().all(|v| (1.0..=16384.0).contains(v)) {
        Ok(())
    } else {
        Err(error("invalid viewport"))
    }
}

impl Browser {
    pub(super) fn nodes(&self) -> usize {
        self.page.document.borrow().node_count()
    }

    pub(super) fn freeze(&mut self, frozen: bool) {
        if let Some(js) = self.script.as_mut() {
            js.freeze_timers(frozen);
        }
        if frozen {
            self.press = None;
            self.selection.finish();
        } else {
            self.repaint = true;
        }
    }

    pub(super) fn open(
        nav: Navigation,
        factory: RealmFactory,
        resources: Vec<ResourceLane>,
    ) -> Result<(Self, u32), RunnerError> {
        check_viewport(nav.viewport)?;
        let fetcher = recovery::Recorder::new(client::ResourceClient::new(resources));
        let secure = nav.secure;
        let mut fonts = FontOrchestrator::new();
        let mut page = Self::load(nav, factory, &fetcher, &mut fonts)?;
        let registered = fetcher.inner.registered_fonts(&fonts);
        page.resources = fetcher.freeze(&mut page, secure);
        Ok((page, registered))
    }

    fn load(
        nav: Navigation,
        factory: RealmFactory,
        fetcher: &dyn NetworkFetcher,
        fonts: &mut FontOrchestrator,
    ) -> Result<Self, RunnerError> {
        let Navigation {
            html,
            base_url: base,
            secure,
            viewport,
        } = nav;
        let parsed = lavacat_html::parse_document(&html, lavacat_html::ParseOptions::default());
        #[cfg(feature = "svg")]
        let (data, svg) = resources::fetch_runner_page_data(fetcher, &base, &parsed, html);
        #[cfg(not(feature = "svg"))]
        let data = resources::fetch_page_data(fetcher, &base, &parsed, html, &mut || {});
        let parts = resources::assemble_page_data(&parsed, &base, &data);
        let scripts = resources::collect_script_resources(&parsed);
        let doc = Rc::new(RefCell::new(parsed));
        let mut startup_errors = 0;
        let mut script = script::install_scripts(
            &scripts,
            &data.scripts,
            &|path| lavacat_network::resolve(&base, path).ok(),
            || {
                let mut js = ScriptSession::with_runtime(factory(doc.clone())?, &parts.stylesheets);
                js.set_secure_context(secure);
                Ok(js)
            },
            |_, _| startup_errors += 1,
        )
        .map_err(error)?;
        if let Some(js) = &mut script {
            let root = doc.borrow().root();
            for mut event in [Event::dom_content_loaded(), Event::load()] {
                if js.dispatch(root, &mut event).is_err() {
                    startup_errors += 1;
                }
                if js.pump().is_err() {
                    startup_errors += 1;
                }
            }
        }
        let requests = fonts.collect(&parts.stylesheets, &base);
        fonts.register(resources::fetch_fonts(fetcher, &requests));
        let shaper = ParleyTextShaper::with_registry(fonts.registry());
        let page = pipeline::build_page(doc, parts.stylesheets, parts.images);
        #[cfg(feature = "svg")]
        let page = {
            let mut page = page;
            page.svg_images = svg;
            page
        };
        Ok(Self {
            resources: None,
            media_state: Default::default(),
            page,
            data,
            base,
            script,
            viewport,
            shaper,
            root: None,
            map: None,
            selection: Selection::new(),
            press: None,
            last_click: None,
            relayout: true,
            repaint: true,
            refresh: true,
            timer: None,
            startup_errors,
        })
    }

    // Drain reactions after each task, before exposing the next input or
    // completion. A page exception cannot invalidate the transport.
    fn pump(&mut self, effects: &mut PageEffects) {
        let Some(js) = &mut self.script else {
            return;
        };
        self.timer = match js.pump() {
            Ok(PumpStatus::Idle) => None,
            Ok(PumpStatus::Waiting(due)) => Some(due),
            Err(_) => {
                effects.script_errors += 1;
                Some(0)
            }
        };
        self.refresh |= js.take_mutated();
        effects.requests.extend(js.take_requests());
    }

    fn reconcile(&mut self, effects: &mut PageEffects) -> Result<(), RunnerError> {
        if self.refresh {
            let doc = self.page.document.borrow();
            let parts = resources::assemble_page_data(&doc, &self.base, &self.data);
            #[cfg(feature = "svg")]
            self.page.svg_images.bind(&doc, &self.base);
            effects.title = Some(pipeline::document_title(&doc).unwrap_or_default());
            if self.root.is_none() {
                effects.favicon = resources::collect_favicon_url(&doc, &self.base);
            }
            drop(doc);
            if let Some(js) = &mut self.script {
                js.update_stylesheets(&parts.stylesheets);
            }
            pipeline::replace_stylesheets(&mut self.page, parts.stylesheets);
            self.page.images = parts.images;
            let media = media::elements(&self.page, &self.base);
            self.media_state
                .retain(|id, _| media.iter().any(|item| item.node == *id));
            effects.media = Some(media);
            self.refresh = false;
            self.relayout = true;
        }
        if self.relayout {
            let [width, height] = self.viewport;
            pipeline::recascade(&mut self.page, MediaViewport { width, height });
            let root = pipeline::layout_page(&self.page, &self.shaper, width)
                .ok_or_else(|| error("no layout root"))?;
            pipeline::clamp_scroll_offsets(&root, &mut self.page.scroll_offsets);
            let map = TextMap::new(&root);
            self.selection.resolve(&map);
            self.map = Some(map);
            self.root = Some(root);
            self.relayout = false;
            self.repaint = true;
        }
        Ok(())
    }

    pub(super) fn turn(
        &mut self,
        inputs: Vec<Input>,
        publisher: &mut Publisher,
        sequence: &mut u64,
    ) -> Result<PageReply, RunnerError> {
        let mut effects = PageEffects {
            script_errors: std::mem::take(&mut self.startup_errors),
            ..Default::default()
        };
        self.pump(&mut effects);
        for input in inputs {
            match input {
                Input::Resize(size) => {
                    check_viewport(size)?;
                    self.relayout |= self.viewport != size;
                    self.viewport = size;
                }
                Input::CancelPointer => {
                    self.press = None;
                    self.selection.finish();
                }
                Input::Complete(reply) => {
                    if let Some(js) = &mut self.script {
                        js.complete(reply);
                    }
                }
                Input::Media(task) => {
                    if self.media_state.len() < 64 || self.media_state.contains_key(&task.node) {
                        self.media_state.insert(task.node, task.clone());
                    }
                    self.relayout |= media::update_layout(&mut self.page, &task);
                    let node = NodeId::from_index(task.node as usize);
                    if let Some(js) = &mut self.script {
                        js.update_media(node, &task.json).map_err(error)?;
                        if let Some(kind) = task.event {
                            self.dispatch(
                                node,
                                Event::new(kind, false, false),
                                false,
                                &mut effects,
                            );
                        }
                    }
                }
                input => {
                    self.reconcile(&mut effects)?;
                    self.interact(input, &mut effects)?;
                }
            }
            self.pump(&mut effects);
        }
        self.reconcile(&mut effects)?;
        effects.node_count = self.page.document.borrow().node_count() as u64;
        let frame = if self.repaint {
            let root = self.root.as_ref().ok_or_else(|| error("missing layout"))?;
            let highlights = self
                .map
                .as_ref()
                .map(|map| self.selection.rects(map))
                .unwrap_or_default();
            let frame = publish(
                &self.page,
                root,
                self.viewport,
                &highlights,
                publisher,
                sequence,
            )?;
            self.repaint = false;
            Some(frame)
        } else {
            None
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        effects.timer_ms = self.timer.map(|due| due.saturating_sub(now));
        Ok(PageReply {
            frame,
            effects,
            registered_fonts: 0,
        })
    }

    fn dispatch(
        &self,
        node: NodeId,
        mut event: Event,
        activate: bool,
        effects: &mut PageEffects,
    ) -> bool {
        let Some(js) = &self.script else {
            return true;
        };
        let result = if activate {
            js.dispatch_user_input(node, &mut event)
        } else {
            js.dispatch(node, &mut event)
        };
        if result.is_err() {
            effects.script_errors += 1;
        }
        !event.default_prevented()
    }

    fn interact(&mut self, input: Input, effects: &mut PageEffects) -> Result<(), RunnerError> {
        let root = self.root.as_ref().ok_or_else(|| error("missing layout"))?;
        let before = self.selection.positions();
        match input {
            Input::ScrollContainer(node, offset) => {
                if offset.is_finite() {
                    self.page
                        .scroll_offsets
                        .insert(NodeId::from_index(node as usize), offset);
                    pipeline::clamp_scroll_offsets(root, &mut self.page.scroll_offsets);
                    self.repaint = true;
                }
            }
            Input::Key(key) => self.key(key, effects),
            Input::Pointer(phase, at) => self.pointer(phase, at, effects),
            Input::Wheel {
                at,
                delta,
                lines,
                pixels,
            } => {
                let mut event = WheelEvent::new("wheel", true, true);
                event.delta_x = delta[0];
                event.delta_y = delta[1];
                event.delta_mode = if lines {
                    DeltaMode::Line
                } else {
                    DeltaMode::Pixel
                };
                let [x, y] = at.client;
                let y = y + at.scroll_y;
                if self.dispatch(self.target(x, y), event.into(), false, effects) {
                    for (node, old, max) in
                        pipeline::scroll_chain_at(root, x, y, &self.page.scroll_offsets)
                    {
                        let next = (old + pixels).clamp(0., max);
                        if next != old {
                            self.page.scroll_offsets.insert(node, next);
                            self.repaint = true;
                            return Ok(());
                        }
                    }
                    effects.scroll_by += pixels;
                }
            }
            _ => unreachable!(),
        }
        self.repaint |= before != self.selection.positions();
        Ok(())
    }

    fn key(&mut self, key: KeyInput, effects: &mut PageEffects) {
        let activate = key.activates();
        let mut e = KeyboardEvent::new(if key.down { "keydown" } else { "keyup" }, true, true);
        e.key = key.key;
        e.code = key.code;
        e.repeat = key.repeat;
        e.ctrl_key = key.modifiers.ctrl;
        e.shift_key = key.modifiers.shift;
        e.alt_key = key.modifiers.alt;
        e.meta_key = key.modifiers.meta;
        let root = self.page.document.borrow().root();
        let allowed = self.dispatch(root, e.into(), activate, effects);
        let mut copied = None;
        if allowed
            && key.down
            && let Some(map) = &self.map
        {
            match key.action {
                KeyAction::SelectAll => {
                    if let Some((start, end)) = map.all() {
                        self.selection.select(start, end)
                    }
                }
                KeyAction::Copy => {
                    let text = self.selection.text(map);
                    if !text.is_empty() && text.len() <= crate::MAX_COPY_BYTES {
                        copied = Some(text);
                    }
                }
                KeyAction::None => {}
            }
        }
        effects.keys.push((key.serial, allowed, copied));
    }

    fn target(&self, x: f32, y: f32) -> NodeId {
        self.root
            .as_ref()
            .and_then(|root| pipeline::hit_test_scrolled(root, x, y, &self.page.scroll_offsets))
            .map_or_else(|| self.page.document.borrow().root(), |hit| hit.node)
    }

    fn pointer(&mut self, phase: PointerPhase, at: Pointer, effects: &mut PageEffects) {
        let [x, client_y] = at.client;
        let y = client_y + at.scroll_y;
        let point = (x, client_y);
        let target = self.target(x, y);
        let mouse = |kind: &str, buttons| {
            let mut e = MouseEvent::new(kind, true, true);
            e.client_x = x as i32;
            e.client_y = client_y as i32;
            e.buttons = buttons;
            e.detail = u32::from(kind != "mousemove");
            e.ctrl_key = at.modifiers.ctrl;
            e.shift_key = at.modifiers.shift;
            e.alt_key = at.modifiers.alt;
            e.meta_key = at.modifiers.meta;
            Event::from(e)
        };
        match phase {
            PointerPhase::Down => {
                self.press = None;
                if !self.dispatch(target, mouse("mousedown", 1), true, effects) {
                    return;
                }
                let now = Instant::now();
                let double = self.last_click.is_some_and(|(then, p)| {
                    now.duration_since(then) <= Duration::from_millis(400)
                        && selection::is_click(p, point)
                });
                self.last_click = Some((now, point));
                if let Some(map) = &self.map
                    && let Some(position) = map.hit(x, y)
                {
                    if double && let Some((from, to)) = map.word_range(position) {
                        self.selection.select(from, to);
                    } else {
                        self.selection.begin(position, at.modifiers.shift);
                    }
                } else {
                    self.selection.clear();
                }
                self.press = Some(Press { at: point, target });
            }
            PointerPhase::Move => {
                self.dispatch(
                    target,
                    mouse("mousemove", u16::from(self.press.is_some())),
                    false,
                    effects,
                );
                if self.selection.is_dragging()
                    && let Some(map) = &self.map
                    && let Some(position) = map.hit(x, y).or_else(|| map.nearest(x, y))
                {
                    self.selection.extend_to(position);
                }
                if let Some(root) = &self.root {
                    effects.cursor = Some(match pipeline::hover_kind(&self.page, root, x, y) {
                        HoverKind::Default => Cursor::Default,
                        HoverKind::Pointer => Cursor::Link,
                        HoverKind::Text => Cursor::Text,
                    });
                }
            }
            PointerPhase::Up => {
                self.selection.finish();
                let Some(press) = self.press.take() else {
                    return;
                };
                self.dispatch(target, mouse("mouseup", 0), false, effects);
                self.pump(effects);
                if press.target == target
                    && selection::is_click(press.at, point)
                    && self.dispatch(target, mouse("click", 0), true, effects)
                    && let Some(href) = pipeline::link_target(&self.page, target)
                {
                    effects.navigate = lavacat_network::resolve(&self.base, &href).ok();
                }
            }
        }
    }
}
