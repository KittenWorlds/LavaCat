//! Cross-process pixel checks. CI builds the installed runner first.
#![cfg(all(feature = "runner", feature = "pipeline", feature = "media"))]
use lavacat_chrome::{
    pipeline,
    render::{RenderThread, SharedFrame},
};
use lavacat_jsrunner::{Input, Navigation, RunnerController};
use lavacat_paint::{Command, Image, Pixmap, Rasterizer, Rect, Scene, Size, VelloCpuRasterizer};
use lavacat_text::ParleyTextShaper;
use std::{
    sync::{Arc, mpsc},
    time::Duration,
};

fn open(html: &str) -> (RunnerController, lavacat_jsrunner::PageUpdate) {
    let runner = std::env::var_os("LAVACAT_TEST_RUNNER").expect("runner executable");
    let mut child = RunnerController::spawn(runner, Duration::from_secs(15)).unwrap();
    let update = child
        .open_page(Navigation {
            base_url: "https://example.test/photo".into(),
            secure: true,
            html: html.into(),
            viewport: [400., 600.],
        })
        .unwrap();
    (child, update)
}
fn draw(renderer: &RenderThread, frame: SharedFrame, size: Size) -> Pixmap {
    let (tx, rx) = mpsc::channel();
    renderer.request_shared(frame, size, tx).unwrap();
    rx.recv_timeout(Duration::from_secs(15)).unwrap().unwrap()
}
fn renderer() -> RenderThread {
    RenderThread::spawn(Arc::new(VelloCpuRasterizer::new()), Arc::new(|| {}))
}

#[test]
#[ignore = "CI provides LAVACAT_TEST_RUNNER"]
fn scroll_tiles_match_the_original_page_renderer_after_process_exit() {
    let css = "body {margin:0;background:#678} div {height:260px;background:linear-gradient(90deg,red,blue);border-radius:7px} p {height:25px;overflow:hidden;color:rgba(50,100,200,0.5);background:rgba(90,180,20,0.25)}";
    let html = "<div>glyphs at a tile edge</div><p>second line</p><div>scroll</div><p>last line</p><div>end</div>";
    let (mut child, update) = open(&format!("<style>{css}</style>{html}"));
    let layout = update.frame.unwrap();
    child.terminate();
    let page = pipeline::load_page(html, css);
    let root = pipeline::layout_page(&page, &ParleyTextShaper::new(), 400.).unwrap();
    let local = pipeline::build_scene(&page, &root);
    let renderer = renderer();
    let size = Size {
        width: 400,
        height: 600,
    };
    for offset in [0., -20., -250., -257., -250.25] {
        let actual = draw(
            &renderer,
            SharedFrame {
                layout: layout.clone(),
                generation: 1,
                origin_y: offset,
                viewport_y: 0.,
                video: Default::default(),
                overlay: Scene::default(),
            },
            size,
        );
        let mut scene = local.translated(0., offset);
        scene.commands.splice(
            0..0,
            pipeline::canvas_background_commands(&page, 400., 600.),
        );
        let expected = VelloCpuRasterizer::new().rasterize(&scene, size).unwrap();
        let max = actual
            .data
            .iter()
            .zip(&expected.data)
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap();
        assert!(max <= 2, "RGBA8 error at {offset}: {max}");
    }
}

#[test]
#[ignore = "CI provides LAVACAT_TEST_RUNNER"]
fn video_and_toolbar_use_independent_image_pools_in_the_same_render_pass() {
    let (mut child, opened) = open(
        "<style>body{margin:0}video{display:block;width:200px;height:200px}</style><video src='demo.mp4'></video>",
    );
    let node = opened.effects.media.unwrap()[0].node;
    let update = child
        .turn(vec![Input::Media(lavacat_page::media::MediaTask {
            node,
            json: "{}".into(),
            event: None,
            size: Some([160, 90]),
            show_frame: true,
        })])
        .unwrap();
    let layout = update.frame.unwrap();
    let renderer = renderer();
    let image = |rgba: [u8; 4]| Arc::new(Image::new(1, 1, rgba.to_vec()));
    for color in [[255, 0, 0, 255], [0, 255, 0, 255]] {
        let pixmap = draw(
            &renderer,
            SharedFrame {
                layout: layout.clone(),
                generation: 3,
                origin_y: 40.,
                viewport_y: 40.,
                video: [(node, image(color))].into(),
                overlay: Scene {
                    commands: vec![Command::DrawImage {
                        rect: Rect {
                            x: 0.,
                            y: 0.,
                            width: 400.,
                            height: 40.,
                        },
                        image: 0,
                    }],
                    images: vec![image([0, 0, 255, 255])],
                },
            },
            Size {
                width: 400,
                height: 640,
            },
        );
        let pixel = |x: usize, y: usize| &pixmap.data[(y * 400 + x) * 4..(y * 400 + x + 1) * 4];
        assert_eq!(pixel(80, 20), [0, 0, 255, 255]);
        assert_eq!(pixel(80, 60), [0, 0, 0, 255]);
        assert_eq!(pixel(80, 140), color);
    }
}

#[test]
#[ignore = "CI provides both sibling runners"]
fn shell_worker_owns_policy_tab_migration_probes_and_automatic_hang_recovery() {
    use lavacat_chrome::runner::{Action, Change, Worker};
    use lavacat_jsrunner::{KeyAction, KeyInput, Mode};
    let path = std::path::PathBuf::from(std::env::var_os("LAVACAT_TEST_RUNNER").unwrap());
    let (tx, rx) = mpsc::channel();
    let worker = Worker::spawn(
        path.parent().unwrap().into(),
        Arc::new(renderer()),
        move |notice| tx.send(notice).is_ok(),
    )
    .unwrap();
    let run = |generation, action| {
        worker.submit(generation, action).unwrap();
        let notice = rx.recv_timeout(Duration::from_secs(40)).unwrap();
        assert_eq!(notice.generation, generation);
        if let Err(e) = &notice.result {
            panic!("controller transaction failed: {e}");
        }
        notice
    };
    let nav = |html: &str| Navigation {
        html: html.into(),
        base_url: "https://example.test/page".into(),
        secure: true,
        viewport: [400., 240.],
    };
    let doc = r#"<p id=p>first</p><script>
        document.addEventListener('keydown',e=>{
           if(e.key==='hang') {while(true){}}
           document.getElementById('p').textContent=e.key;
        });
    </script>"#;
    let key = |key: &str| {
        Action::Turn(vec![Input::Key(KeyInput {
            key: key.into(),
            down: true,
            serial: 1,
            repeat: false,
            code: String::new(),
            modifiers: Default::default(),
            action: KeyAction::None,
        })])
    };
    let opened = run(1, Action::Open(nav(doc)));
    assert_eq!(opened.change, Change::Document);
    assert_eq!(opened.metrics.engine, "quickjs-ng");
    assert_eq!(opened.metrics.timer_delay(1), Duration::from_millis(4));
    let usage = run(1, Action::Probe);
    assert_eq!(usage.metrics.probes, 1);
    assert_eq!(usage.metrics.usage.documents, 1);
    assert!(usage.metrics.checkpoint_bytes > 0);
    let second = run(
        2,
        Action::Activate {
            from: 1,
            to: 2,
            create: Some(nav("<p>second</p>")),
            close: false,
        },
    );
    assert_eq!(second.metrics.background_tabs, 1);
    assert!(second.metrics.background_pid.is_some());
    let released = run(2, Action::ReleaseBackground);
    assert!(released.metrics.background_pid.is_none());
    let back = run(
        3,
        Action::Activate {
            from: 2,
            to: 1,
            create: None,
            close: true,
        },
    );
    assert_eq!(back.metrics.background_tabs, 0);
    let has_text = |result: lavacat_chrome::runner::Notice, expected: &str| {
        assert!(
            result
                .result
                .unwrap()
                .unwrap()
                .frame
                .unwrap()
                .nodes()
                .any(|n| n.text().contains(expected))
        );
    };
    has_text(back, "first");
    let switched = run(3, Action::Profile(Mode::Economy));
    assert_eq!(switched.metrics.engine, "boa");
    assert_eq!(switched.metrics.timer_delay(1), Duration::from_millis(33));
    assert_eq!(switched.change, Change::Realm);
    has_text(run(3, key("boa")), "boa");
    let cycled = run(3, Action::Cycle);
    assert_eq!(cycled.metrics.engine, "quickjs-ng");
    let upgraded = run(3, Action::Upgrade);
    assert_eq!(upgraded.metrics.switches, 3);
    has_text(run(3, key("healthy")), "healthy");
    let recovered = run(3, key("hang"));
    assert_eq!(recovered.change, Change::Realm);
    assert_eq!(recovered.metrics.recoveries, 1);
    assert_ne!(recovered.metrics.pid, upgraded.metrics.pid);
    has_text(recovered, "healthy");
    has_text(run(3, key("after")), "after");
}
