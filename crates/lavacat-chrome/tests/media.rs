//! HTML §§4.8.8, 4.8.11, native decoder and actual JS acceptance page.
#![cfg(feature = "media-tests")]

use lavacat_chrome::{
    media::{Delivery, MediaHost},
    pipeline::{self, Page},
    resources::{assemble_page_data, collect_script_resources, fetch_document},
    script::{self, ScriptSession},
};
use lavacat_dom::{Event, HostError, HostOperation, HostRequest, NodeId, NodeKind};
use lavacat_network::ReqwestFetcher;
use lavacat_page::media::{elements, scene, update_layout};
use lavacat_text::ParleyTextShaper;
use std::{
    cell::RefCell,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

#[test]
fn policy_rejections_and_source_replacement_always_release_requests() {
    let page = pipeline::load_page("<video src='/film'></video>", "");
    let list = elements(&page, "https://example.org");
    let node = list[0].node;
    let mut host = MediaHost::for_tests(Arc::new(ReqwestFetcher::new().unwrap()), "unused".into());
    host.sync(list);
    let now = Instant::now();
    // No live requests leave the test. This also exercises the no-src path.
    let mut empty = elements(&page, "https://example.org");
    empty[0].urls.clear();
    empty[0].specified = false;
    host.sync(empty);
    for (i, action) in ["play", "pause", "volume", "jump", "load"]
        .iter()
        .enumerate()
    {
        host.submit(
            HostRequest {
                id: i as u32 + 1,
                operation: HostOperation::Media,
                payload: serde_json::json!({"node":node, "action": action, "value":2}).to_string(),
                user_activation: false,
            },
            now,
        );
    }
    let tick = host.poll(now);
    let results = tick
        .deliveries
        .into_iter()
        .filter_map(|d| match d {
            Delivery::Completion(c) => Some((c.id, c.result.err())),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        results,
        [
            (1, Some(HostError::NotAllowedError)),
            (2, None),
            (3, Some(HostError::DataError)),
            (4, Some(HostError::TypeError)),
            (5, None)
        ]
    );
    assert!(tick.next.is_none());
    assert!(host.poll(now).deliveries.is_empty());
}

struct Browser {
    page: Page,
    base: String,
    js: ScriptSession,
    host: MediaHost,
    node: u64,
    now: Instant,
}

impl Browser {
    fn open() -> Self {
        let base = std::env::var("LAVACAT_MEDIA_PAGE").unwrap();
        let decoder = std::env::var_os("LAVACAT_MEDIA_DECODER").unwrap();
        let fetcher = Arc::new(ReqwestFetcher::new().unwrap());
        let fetched = fetch_document(fetcher.as_ref(), &base).unwrap();
        let doc = Rc::new(RefCell::new(lavacat_html::parse_document(
            &fetched.data.html,
            Default::default(),
        )));
        let assets = assemble_page_data(&doc.borrow(), &base, &fetched.data);
        let scripts = collect_script_resources(&doc.borrow());
        let js = script::install_for_context(
            &doc,
            &scripts,
            &fetched.data.scripts,
            &|_| None,
            &assets.stylesheets,
            true,
            |_, e| panic!("{e}"),
        )
        .unwrap()
        .unwrap();
        let page = pipeline::build_page(doc, assets.stylesheets, assets.images);
        let desc = elements(&page, &base);
        assert_eq!(desc.len(), 2);
        assert!(desc[0].poster);
        let node = desc[0].node;
        Self {
            page,
            base,
            js,
            host: MediaHost::for_tests(fetcher, decoder.into()),
            node,
            now: Instant::now(),
        }
    }

    fn click(&mut self, id: &str) {
        let doc = self.page.document.borrow();
        let node = (0..doc.node_count()).map(NodeId::from_index).find(|n| {
            matches!(doc.node(*n), Some(NodeKind::Element(el)) if el.attributes.iter().any(|a|a.name=="id" && a.value==id))
        }).unwrap();
        drop(doc);
        self.js
            .dispatch_user_input(node, &mut Event::new("click", true, true))
            .unwrap();
    }

    fn step(&mut self) -> Option<Duration> {
        self.js.pump().unwrap();
        self.host.sync(elements(&self.page, &self.base));
        for req in self.js.take_requests() {
            self.host.submit(req, self.now);
        }
        let tick = self.host.poll(self.now);
        for delivery in tick.deliveries {
            match delivery {
                Delivery::Task(task) => {
                    let node = NodeId::from_index(task.node as usize);
                    update_layout(&mut self.page, &task);
                    self.js.update_media(node, &task.json).unwrap();
                    if let Some(event) = task.event {
                        self.js
                            .dispatch(node, &mut Event::new(&event, false, false))
                            .unwrap();
                    }
                }
                Delivery::Completion(c) => {
                    assert!(self.js.complete(c));
                }
            }
            self.js.pump().unwrap();
        }
        tick.next
    }

    fn idle(&mut self) {
        let end = Instant::now() + Duration::from_secs(15);
        while let Some(delay) = self.step() {
            assert!(Instant::now() < end, "decoder did not settle");
            self.now += delay;
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn check(&mut self, expr: &str) {
        self.js
            .eval(
                &format!("if(!({expr})) throw Error(log.join(','))"),
                "media",
            )
            .unwrap_or_else(|e| panic!("{expr} failed: {e:?}"));
    }
}

#[test]
#[ignore = "requires the pinned dynamic worker and local acceptance server"]
fn acceptance_document_with_real_range_loading_and_native_decode() {
    let mut b = Browser::open();
    b.idle();
    b.check("result.textContent === 'NotAllowedError' && clip.paused && clip.videoWidth===160 && clip.videoHeight===90");
    b.check("log.filter(e=>!e.startsWith('Ogg ')&&e!='NotAllowedError').join()==='loadedmetadata,loadeddata,canplay'");
    let shaper = ParleyTextShaper::new();
    let root = pipeline::layout_page(&b.page, &shaper, 800.).unwrap();
    let (_, slots) = scene(&b.page, &root, &[]);
    assert!(slots.is_empty(), "poster stays until play");
    let picture = b.host.frame(b.node).unwrap();
    assert_eq!(picture.data.len(), 160 * 90 * 4);
    b.click("play");
    b.step();
    b.check("!clip.paused && log.slice(-3).join()==='play,playing,resolved'");
    let (_, slots) = scene(&b.page, &root, &[]);
    assert!(slots.values().any(|&n| n == b.node));
    b.click("pause");
    b.step();
    b.check("clip.paused && log.at(-1)==='pause'");
    b.click("play");
    b.click("pause");
    b.click("play");
    b.step();
    b.check("result.textContent==='播放已开始' && !clip.paused");
    b.click("pause");
    b.step();
    b.click("seek");
    b.idle();
    b.check("clip.currentTime===1 && !clip.seeking && log.includes('seeked')");
    b.click("volume");
    b.click("mute");
    b.step();
    b.check("clip.muted && clip.volume===0.25 && clip.playbackRate===1");
    b.js.eval("play(clip)", "muted").unwrap();
    b.idle();
    b.check(
        "clip.ended && clip.paused && clip.duration===clip.currentTime && log.at(-1)==='ended'",
    );
    b.js.eval("clip.muted=false; play(clip);", "autoplay")
        .unwrap();
    b.step();
    b.check("clip.paused && result.textContent==='NotAllowedError'");
    b.click("ogg");
    b.idle();
    b.check("tone.ended && log.includes('Ogg playing')");
    b.click("bad");
    b.idle();
    b.check("clip.error.code >= 3 && log.at(-1)==='error' && clip.videoWidth===0");
    assert!(b.host.frame(b.node).is_none());
    b.click("webm");
    b.idle();
    b.check("!clip.error && clip.currentSrc.endsWith('av.webm') && clip.readyState>=3");
    b.js.eval("clip.muted=true; play(clip); clip.muted=false;", "autoplay")
        .unwrap();
    b.step();
    b.check("clip.paused && result.textContent==='AbortError'");
    b.click("silent");
    b.idle();
    b.check("clip.videoWidth===213 && clip.videoHeight===90");
    b.click("hd");
    b.idle();
    b.check("clip.videoWidth===1280 && clip.videoHeight===720");
    b.click("play");
    b.click("pause");
    b.step();
    b.check("result.textContent==='AbortError'");
    b.click("mp4");
    b.step();
    b.host.clear();
    assert!(b.host.frame(b.node).is_none());
    let stale = b.host.poll(b.now + Duration::from_secs(30));
    assert!(stale.deliveries.is_empty() && stale.next.is_none());
}
