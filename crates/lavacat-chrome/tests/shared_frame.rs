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
