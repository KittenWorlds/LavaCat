use crate::protocol::{Bootstrap, Request, Response};
use crate::snapshot::{LayoutNode, LayoutSnapshot};
use crate::{ABI_VERSION, MAX_SNAPSHOT_BYTES, RunnerError, error};
use ipc_channel::ipc::IpcOneShotServer;
use lavacat_css::{MediaViewport, Stylesheet};
mod browser;
mod icon;
mod ir;
use browser::Browser;
use ir::{export, import};
use lavacat_dom::{Document, Event, NodeId};
use lavacat_page::{pipeline, script::ScriptSession};
use std::{cell::RefCell, io::Write, rc::Rc};

/// Distribution entry point for binding a realm to an existing DOM arena.
/// The hook runs only on the page thread (HTML §8.1.4).
pub type RealmFactory =
    fn(Rc<RefCell<Document>>) -> Result<lavacat_dom::JsrtRuntime, lavacat_dom::JsrtError>;

/// Serve the versioned IPC contract for one fixed engine. A new distribution
/// supplies this function with its identity and a realm factory. The browser
/// cannot change the engine of a running process.
pub fn serve(engine: &str, factory: RealmFactory) -> Result<(), RunnerError> {
    // Linux namespace entry must precede worker creation. This private
    // argument comes from the controller, never from navigation data.
    #[cfg(target_os = "linux")]
    let isolated = {
        use lavacat_sandbox_linux as sandbox;
        let stage = std::env::args_os().nth(2);
        if stage.as_deref() == Some(std::ffi::OsStr::new(sandbox::SUPERVISE)) {
            match sandbox::supervise().map_err(|_| error("Linux sandbox unavailable"))? {
                sandbox::Role::Finished => return Ok(()),
                sandbox::Role::Page => true,
            }
        } else {
            false
        }
    };
    let (server, name) = IpcOneShotServer::<Bootstrap>::new()
        .map_err(|e| error(format!("create bootstrap: {e}")))?;
    println!("{name}");
    std::io::stdout()
        .flush()
        .map_err(|e| error(format!("stdout flush: {e}")))?;
    let (_, bootstrap) = server
        .accept()
        .map_err(|e| error(format!("accept bootstrap: {e}")))?;
    // Only trusted channel handles have crossed IPC. The controller waits
    // for a live, verified Hello before sending any page content.
    #[cfg(target_os = "linux")]
    let extra = if isolated {
        if lavacat_text::preload_system_fonts() == 0 {
            return Err(error("no sandbox system fonts"));
        }
        Some(
            lavacat_sandbox_linux::seal()
                .map_err(|_| error("Linux sandbox verification failed"))?,
        )
    } else {
        None
    };
    #[cfg(not(target_os = "linux"))]
    let extra: Option<String> = None;
    let engine = engine.to_owned();
    // Windows' default main-thread stack is too small for 512 DOM levels.
    // Keep all !Send engine state on this single bounded worker (HTML §8).
    std::thread::Builder::new()
        .name("jsrunner-main".into())
        .stack_size(32 * 1024 * 1024)
        .spawn(move || run(bootstrap, engine, factory, extra.as_deref()))
        .map_err(|_| error("page worker unavailable"))?
        .join()
        .map_err(|_| error("page worker failed"))?
}

fn run(
    bootstrap: Bootstrap,
    engine: String,
    factory: RealmFactory,
    extra: Option<&str>,
) -> Result<(), RunnerError> {
    bootstrap
        .replies
        .send(Response::Hello {
            abi: ABI_VERSION,
            engine,
            version: env!("CARGO_PKG_VERSION").into(),
            capabilities: crate::protocol::REQUIRED
                .iter()
                .copied()
                .chain(extra)
                .map(String::from)
                .collect(),
        })
        .map_err(error)?;
    // The first message selects the one-shot decoder or the ordinary page
    // protocol. Do not create a realm, shaper or page for the decoder.
    let Ok(first) = bootstrap.commands.recv() else {
        return Ok(());
    };
    if let Request::RenderSvgIcon(bytes) = first.request {
        if !first.released.is_empty() {
            return Err(error("unexpected frame credits on icon request"));
        }
        return bootstrap
            .replies
            .send(Response::SvgIcon(icon::rasterize(&bytes)))
            .map_err(error);
    }
    let mut state = State {
        factory,
        page: None,
        browser: None,
        parked: Default::default(),
        script: None,
        css: String::new(),
        suspended: false,
        sequence: 0,
        publisher: Default::default(),
        shaper: lavacat_text::ParleyTextShaper::new(),
    };
    for envelope in
        std::iter::once(first).chain(std::iter::from_fn(|| bootstrap.commands.recv().ok()))
    {
        state.publisher.release(envelope.released)?;
        let request = envelope.request;
        if matches!(request, Request::Shutdown) {
            break;
        }
        let response = state
            .handle(request)
            .unwrap_or_else(|e| Response::Error(e.0));
        if bootstrap.replies.send(response).is_err() {
            break;
        }
    }
    Ok(())
}

struct State {
    factory: RealmFactory,
    page: Option<pipeline::Page>,
    browser: Option<Browser>,
    parked: std::collections::BTreeMap<u64, Browser>,
    script: Option<ScriptSession>,
    css: String,
    suspended: bool,
    sequence: u64,
    publisher: crate::display::Publisher,
    shaper: lavacat_text::ParleyTextShaper,
}
impl State {
    fn install(&mut self, page: pipeline::Page, css: String) -> Result<(), RunnerError> {
        let sheets = author_sheets(&page.document.borrow(), &css);
        let session = ScriptSession::with_runtime(
            (self.factory)(page.document.clone()).map_err(error)?,
            &sheets,
        );
        let page = pipeline::build_page(page.document, sheets, page.images);
        self.browser = None;
        self.page = Some(page);
        self.script = Some(session);
        self.css = css;
        Ok(())
    }
    fn handle(&mut self, request: Request) -> Result<Response, RunnerError> {
        match request {
            Request::Open { .. } | Request::Turn(_) if self.suspended => {
                Err(error("runner is suspended"))
            }
            Request::Status => {
                let (asset_bytes, retained_frames) = self.publisher.usage();
                let docs = self.browser.iter().chain(self.parked.values());
                let usage = crate::Usage {
                    documents: docs.clone().count() + usize::from(self.page.is_some()),
                    dom_nodes: docs.map(Browser::nodes).sum::<usize>()
                        + self
                            .page
                            .as_ref()
                            .map_or(0, |p| p.document.borrow().node_count()),
                    asset_bytes,
                    retained_frames,
                    frames: self.sequence,
                };
                Ok(Response::Status(usage))
            }
            Request::Park {
                tab,
                backup,
                same_engine,
            } => {
                if self.browser.is_some()
                    || self.page.is_some()
                    || self.parked.len() >= crate::MAX_BACKGROUND_PAGES
                    || self.parked.contains_key(&tab)
                {
                    return Err(error("invalid background slot"));
                }
                let mut page = Browser::restore(backup, same_engine, self.factory)?;
                page.freeze(true);
                self.parked.insert(tab, page);
                Ok(Response::Ack)
            }
            Request::Remove(tab) => {
                self.parked
                    .remove(&tab)
                    .ok_or_else(|| error("unknown background tab"))?;
                Ok(Response::Ack)
            }
            Request::Promote(tab) => {
                if self.parked.len() != 1 {
                    return Err(error("promote requires a dedicated process"));
                }
                let mut page = self
                    .parked
                    .remove(&tab)
                    .ok_or_else(|| error("unknown background tab"))?;
                page.freeze(false);
                let next = page.turn(vec![], &mut self.publisher, &mut self.sequence)?;
                self.browser = Some(page);
                Ok(Response::Page(Box::new(next)))
            }
            Request::SavePage => {
                let page = self
                    .browser
                    .as_mut()
                    .ok_or_else(|| error("no browser context"))?;
                page.save().map(Response::Saved)
            }
            Request::RestorePage {
                backup,
                same_engine,
            } => {
                let mut page = Browser::restore(backup, same_engine, self.factory)?;
                let reply = page.turn(vec![], &mut self.publisher, &mut self.sequence)?;
                self.browser = Some(page);
                Ok(Response::Page(Box::new(reply)))
            }
            Request::Open {
                navigation,
                resources,
            } => {
                let (mut browser, registered_fonts) =
                    Browser::open(navigation, self.factory, resources)?;
                let mut next = browser.turn(vec![], &mut self.publisher, &mut self.sequence)?;
                next.registered_fonts = registered_fonts;
                self.page = None;
                self.script = None;
                self.browser = Some(browser);
                Ok(Response::Page(Box::new(next)))
            }
            Request::Turn(inputs) => {
                let browser = self
                    .browser
                    .as_mut()
                    .ok_or_else(|| error("no browser context"))?;
                let next = browser.turn(inputs, &mut self.publisher, &mut self.sequence)?;
                Ok(Response::Page(Box::new(next)))
            }
            Request::Create { html, css } => {
                if html.len() > 4 * 1024 * 1024 || css.len() > 1024 * 1024 {
                    return Err(error("context input exceeds budget"));
                }
                if self.suspended {
                    return Err(error("runner is suspended"));
                }
                // Inline script scheduling stays explicit in this prototype. Import
                // and recovery must never replay scripts with external side effects.
                self.install(pipeline::load_page(&html, &css), css)?;
                Ok(Response::Ack)
            }
            Request::Eval(source) => {
                if self.suspended {
                    return Err(error("runner is suspended"));
                }
                if source.len() > 1024 * 1024 {
                    return Err(error("script exceeds budget"));
                }
                let session = self.script.as_mut().ok_or_else(|| error("no context"))?;
                session.eval(&source, "ipc-eval").map_err(error)?;
                session.pump().map_err(error)?;
                Ok(Response::Ack)
            }
            Request::Dispatch { node, kind } => {
                if self.suspended {
                    return Err(error("runner is suspended"));
                }
                if kind.len() > 256 || node > usize::MAX as u64 {
                    return Err(error("invalid event"));
                }
                let page = self.page.as_ref().ok_or_else(|| error("no context"))?;
                let target = NodeId::from_index(node as usize);
                if page.document.borrow().node(target).is_none() {
                    return Err(error("unknown target"));
                }
                let session = self.script.as_mut().ok_or_else(|| error("no context"))?;
                session
                    .dispatch(target, &mut Event::new(kind, true, true))
                    .map_err(error)?;
                session.pump().map_err(error)?;
                Ok(Response::Ack)
            }
            Request::Layout { width, height } => {
                if !width.is_finite()
                    || !height.is_finite()
                    || !(1.0..=16384.0).contains(&width)
                    || !(1.0..=16384.0).contains(&height)
                {
                    return Err(error("invalid viewport"));
                }
                let page = self.page.as_mut().ok_or_else(|| error("no context"))?;
                // Reconcile embedded style DOM before both layout and export/import
                // comparisons; otherwise dynamic style text would change only on restore.
                let sheets = author_sheets(&page.document.borrow(), &self.css);
                if let Some(session) = &mut self.script {
                    session.update_stylesheets(&sheets);
                }
                pipeline::replace_stylesheets(page, sheets);
                pipeline::recascade(page, MediaViewport { width, height });
                let root = pipeline::layout_page(page, &self.shaper, width)
                    .ok_or_else(|| error("no layout root"))?;
                publish(
                    page,
                    &root,
                    [width, height],
                    &[],
                    &mut self.publisher,
                    &mut self.sequence,
                )
                .map(Response::Frame)
            }
            Request::Export => {
                let page = self.page.as_ref().ok_or_else(|| error("no context"))?;
                Ok(Response::Checkpoint(ir::archive(&export(
                    &page.document.borrow(),
                    self.css.clone(),
                )?)?))
            }
            Request::Import(snapshot) => {
                let snapshot = ir::decode(&snapshot)?;
                let document = import(&snapshot)?;
                let css = snapshot.css;
                let page = pipeline::build_page(
                    Rc::new(RefCell::new(document)),
                    vec![Stylesheet::parse(&css)],
                    Default::default(),
                );
                self.install(page, css)?;
                Ok(Response::Ack)
            }
            Request::Suspend => {
                if let Some(page) = self.browser.as_mut() {
                    page.freeze(true);
                }
                self.suspended = true;
                Ok(Response::Ack)
            }
            Request::Resume => {
                if let Some(page) = self.browser.as_mut() {
                    page.freeze(false);
                }
                self.suspended = false;
                Ok(Response::Ack)
            }
            Request::Heartbeat => Ok(Response::Ack),
            Request::RenderSvgIcon(_) => Err(error("icon decoding requires a fresh process")),
            Request::Shutdown => unreachable!(),
        }
    }
}

fn publish(
    page: &pipeline::Page,
    root: &lavacat_layout::Fragment,
    [width, height]: [f32; 2],
    highlights: &[lavacat_layout::Rect],
    publisher: &mut crate::display::Publisher,
    sequence: &mut u64,
) -> Result<crate::protocol::Published, RunnerError> {
    let mut nodes = Vec::new();
    flatten(root, u32::MAX, [0.0, 0.0], &mut nodes, &mut 0)?;
    *sequence = sequence
        .checked_add(1)
        .ok_or_else(|| error("frame sequence exhausted"))?;
    let snapshot = LayoutSnapshot {
        abi: ABI_VERSION,
        sequence: *sequence,
        width,
        height,
        nodes,
        display: Default::default(),
    };
    let (scene, video) = lavacat_page::media::scene(page, root, highlights);
    let canvas = lavacat_paint::Scene {
        commands: pipeline::canvas_background_commands(page, width, height),
        ..Default::default()
    };
    let areas = pipeline::collect_container_scroll_areas(root, &page.scroll_offsets);
    publisher.publish(snapshot, scene, canvas, &video, areas)
}

fn author_sheets(document: &Document, css: &str) -> Vec<Stylesheet> {
    let mut sheets = vec![Stylesheet::parse(css)];
    for resource in lavacat_html::collect_style_resources(document) {
        if let lavacat_html::StyleResource::Inline { css } = resource {
            sheets.push(Stylesheet::parse(&css));
        }
    }
    sheets
}

fn flatten(
    fragment: &lavacat_layout::Fragment,
    parent: u32,
    origin: [f32; 2],
    out: &mut Vec<LayoutNode>,
    bytes: &mut usize,
) -> Result<(), RunnerError> {
    if out.len() >= 100_000 {
        return Err(error("layout node budget exceeded"));
    }
    let x = origin[0] + fragment.border_box.x;
    let y = origin[1] + fragment.border_box.y;
    let index = out.len() as u32;
    let mut text = String::new();
    for line in &fragment.lines {
        for run in &line.runs {
            let visible = run
                .text
                .get(run.text_start as usize..run.text_end as usize)
                .unwrap_or("");
            *bytes = bytes.saturating_add(visible.len() + 64);
            if *bytes > MAX_SNAPSHOT_BYTES {
                return Err(error("layout text exceeds budget"));
            }
            text.push_str(visible);
        }
    }
    out.push(LayoutNode {
        node: if fragment.anonymous {
            u64::MAX
        } else {
            fragment.node.index() as u64
        },
        parent,
        rect: [x, y, fragment.border_box.width, fragment.border_box.height],
        text,
    });
    let content = [
        x + fragment.border.left + fragment.padding.left,
        y + fragment.border.top + fragment.padding.top,
    ];
    let mut line_offset = 0.0;
    for line in &fragment.lines {
        for atomic in &line.boxes {
            flatten(
                atomic,
                index,
                [content[0], content[1] + line_offset],
                out,
                bytes,
            )?;
        }
        line_offset += line.height;
    }
    for child in &fragment.children {
        flatten(child, index, content, out, bytes)?;
    }
    Ok(())
}

#[cfg(all(test, feature = "quickjs"))]
mod tests {
    use super::*;
    use lavacat_dom::NodeKind;
    #[test]
    fn dom_ir_roundtrips_templates_detached_nodes_and_attributes() {
        let page = pipeline::load_page(
            "<!doctype html><template><b title='x'>template</b></template><p id='live'>hello</p>",
            "p{color:red}",
        );
        page.document
            .borrow_mut()
            .create_node(NodeKind::Text("detached".into()));
        let snapshot = export(&page.document.borrow(), "p{color:red}".into()).unwrap();
        let restored = import(&snapshot).unwrap();
        assert_eq!(export(&restored, snapshot.css.clone()).unwrap(), snapshot);
    }
    #[test]
    fn icon_requests_cannot_reuse_page_state_or_release_a_frame() {
        use crate::protocol::Envelope;
        use ipc_channel::ipc::{IpcSharedMemory, channel};
        let icon = || Request::RenderSvgIcon(IpcSharedMemory::from_bytes(b"<svg/>"));
        let mut page = state();
        page.handle(Request::Create {
            html: "<p>original</p>".into(),
            css: String::new(),
        })
        .unwrap();
        assert!(page.handle(icon()).is_err());
        assert!(matches!(page.handle(Request::Heartbeat), Ok(Response::Ack)));

        let (tx, commands) = channel().unwrap();
        let (replies, rx) = channel().unwrap();
        tx.send(Envelope {
            released: vec![(0, 1)],
            request: icon(),
        })
        .unwrap();
        drop(tx);
        assert!(
            run(
                Bootstrap { commands, replies },
                "quickjs-ng".into(),
                crate::quickjs,
                None
            )
            .is_err()
        );
        assert!(matches!(rx.recv(), Ok(Response::Hello { .. })));
        assert!(rx.recv().is_err());
    }

    fn state() -> State {
        State {
            factory: crate::quickjs,
            page: None,
            browser: None,
            parked: Default::default(),
            script: None,
            css: String::new(),
            suspended: false,
            sequence: 0,
            publisher: Default::default(),
            shaper: lavacat_text::ParleyTextShaper::new(),
        }
    }
    fn frame(state: &mut State, inbox: &mut crate::snapshot::FrameInbox) -> crate::LayoutFrame {
        match state
            .handle(Request::Layout {
                width: 400.0,
                height: 300.0,
            })
            .unwrap()
        {
            Response::Frame(data) => inbox.receive(data).unwrap(),
            _ => panic!("frame"),
        }
    }
    #[test]
    fn inline_atomic_text_and_embedded_styles_survive_checkpoint_import() {
        let mut source = state();
        let mut source_assets = Default::default();
        source.handle(Request::Create { html: "<style id='dynamic'>.hidden{display:none}</style><p><span style='display:inline-block'>atomic text</span></p><p class=hidden>must hide</p>".into(), css: "p{margin:0}".into() }).unwrap();
        let before = frame(&mut source, &mut source_assets);
        let text = before
            .nodes()
            .map(|n| n.text().to_owned())
            .collect::<String>();
        assert!(text.contains("atomic text"));
        assert!(!text.contains("must hide"));
        let snapshot = match source.handle(Request::Export).unwrap() {
            Response::Checkpoint(snapshot) => snapshot,
            _ => panic!("checkpoint"),
        };
        let mut restored = state();
        let mut restored_assets = Default::default();
        restored.handle(Request::Import(snapshot)).unwrap();
        let after = frame(&mut restored, &mut restored_assets);
        let digest = |frame: &crate::LayoutFrame| {
            frame
                .nodes()
                .map(|n| (n.identity(), n.parent(), n.rect(), n.text().to_owned()))
                .collect::<Vec<_>>()
        };
        assert_eq!(digest(&before), digest(&after));
        source
            .handle(Request::Eval(
                "document.getElementById('dynamic').textContent = 'p{display:none}'".into(),
            ))
            .unwrap();
        assert!(
            !frame(&mut source, &mut source_assets)
                .nodes()
                .any(|n| n.text().contains("atomic text"))
        );
        let snapshot = match source.handle(Request::Export).unwrap() {
            Response::Checkpoint(s) => s,
            _ => panic!("snapshot"),
        };
        restored.handle(Request::Import(snapshot)).unwrap();
        assert!(
            !frame(&mut restored, &mut restored_assets)
                .nodes()
                .any(|n| n.text().contains("atomic text"))
        );
    }
    #[test]
    fn script_dom_lifecycle_and_error_paths_work_without_a_transport() {
        let mut state = state();
        let mut state_assets = Default::default();
        assert!(state.handle(Request::Eval("1".into())).is_err());
        state
            .handle(Request::Create {
                html: "<p id='live'>before</p>".into(),
                css: String::new(),
            })
            .unwrap();
        state
            .handle(Request::Eval(
                "document.getElementById('live').textContent='after'".into(),
            ))
            .unwrap();
        assert!(
            frame(&mut state, &mut state_assets)
                .nodes()
                .any(|n| n.text().contains("after"))
        );
        state.handle(Request::Suspend).unwrap();
        assert!(state.handle(Request::Eval("1".into())).is_err());
        state.handle(Request::Heartbeat).unwrap();
        state.handle(Request::Resume).unwrap();
        assert!(
            state
                .handle(Request::Eval("throw new Error('expected')".into()))
                .is_err()
        );
        state
            .handle(Request::Eval(
                "document.getElementById('live').textContent='healthy'".into(),
            ))
            .unwrap();
        assert!(
            frame(&mut state, &mut state_assets)
                .nodes()
                .any(|n| n.text().contains("healthy"))
        );
    }

    #[test]
    fn invalid_dom_graphs_never_reach_unchecked_insertion() {
        let page = pipeline::load_page("<div><p>safe</p></div>", "");
        let snapshot = export(&page.document.borrow(), String::new()).unwrap();
        let mut invalid = snapshot.clone();
        invalid.nodes[0].children.push(0);
        assert!(import(&invalid).is_err());
        let mut invalid = snapshot.clone();
        invalid.nodes[0].children.push(u32::MAX);
        assert!(import(&invalid).is_err());
        let mut invalid = snapshot.clone();
        invalid.nodes[0]
            .children
            .extend(snapshot.nodes[0].children.iter());
        assert!(import(&invalid).is_err());
        let mut invalid = snapshot;
        invalid.nodes[0].template = Some(u32::MAX);
        assert!(import(&invalid).is_err());
    }
}
