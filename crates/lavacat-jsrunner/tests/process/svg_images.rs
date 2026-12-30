//! SVG 2 secure static mode at the real resource, layout, frame and replay boundary.

use super::{executable, launch, nav, text};
use lavacat_jsrunner::{LayoutFrame, ResourceBroker};
use lavacat_network::{Destination, NetworkError, NetworkFetcher, Request, Response};
use lavacat_paint::Command;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Fixtures(Mutex<Vec<String>>);

impl NetworkFetcher for Fixtures {
    fn fetch(&self, _: &Request) -> Result<Response, NetworkError> {
        panic!("expected typed image request")
    }

    fn fetch_resource(
        &self,
        req: &Request,
        destination: Destination,
    ) -> Result<Response, NetworkError> {
        self.0.lock().unwrap().push(req.url.clone());
        assert_eq!(destination, Destination::Image);
        let body: &[u8] = match req.url.as_str() {
            "https://example.test/path/dashes.svg" => include_bytes!("../../../../tools/acceptance/pages/platform/dashes.svg"),
            "https://example.test/path/icon.svg" => br#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12" viewBox="0 0 12 12"><path fill="red" d="M0 0H12V12H0Z"/></svg>"#,
            "https://example.test/path/dtd.svg" => br#"<!DOCTYPE svg SYSTEM "https://example.test/path/forbidden"><svg xmlns="http://www.w3.org/2000/svg"/>"#,
            "https://example.test/path/ref.svg" => br#"<svg xmlns="http://www.w3.org/2000/svg"><image href="forbidden"/></svg>"#,
            "https://example.test/path/script.svg" => br#"<svg xmlns="http://www.w3.org/2000/svg"><script>document.title='injected'</script></svg>"#,
            _ => return Err(NetworkError::Transport),
        };
        Ok(Response {
            status: 200,
            final_url: req.url.clone(),
            headers: vec![],
            body: body.to_vec(),
        })
    }
}

fn check(frame: &LayoutFrame) {
    let scene = frame.scene_for_band(0.0, 900.0, |_| None);
    let images: Vec<_> = scene
        .commands
        .iter()
        .filter_map(|c| match c {
            Command::DrawImage { image, .. } => Some(&scene.images[*image]),
            _ => None,
        })
        .collect();
    assert_eq!(images.len(), 3);
    assert_eq!((images[0].width, images[0].height), (12, 12));
    assert_eq!(images[0].pixel(6, 6), Some([255, 0, 0, 255]));
    assert_eq!((images[1].width, images[1].height), (48, 24));
    assert!(Arc::ptr_eq(images[1], images[2]));
    assert_eq!(images[1].pixel(4, 10), Some([0; 4]));
    assert_eq!(images[1].pixel(15, 10), Some([255, 0, 0, 255]));
    assert!(text(frame).contains("still-alive"));
}

#[test]
fn static_images_use_target_sizes_and_survive_offline_recovery() {
    for engine in [executable(), env!("CARGO_BIN_EXE_lavacat-jsrunner-boa")] {
        let fixtures = Arc::new(Fixtures::default());
        let broker = ResourceBroker::with_fetcher(fixtures.clone()).unwrap();
        let mut runner = launch(engine, 15);
        let navigation = nav(r#"<title>safe</title><p>still-alive</p>
            <img src="icon.svg">
            <img src="./icon.svg" width="48" height="24">
            <img style="display:block" src="icon.svg" width="48" height="24">
            <img width="4" height="4" src="dtd.svg">
            <img width="4" height="4" src="ref.svg">
            <img width="4" height="4" src="script.svg">"#);
        let opened = runner.open_page_with_broker(navigation, &broker).unwrap();
        assert_eq!(opened.effects.title.as_deref(), Some("safe"));
        check(&opened.frame.unwrap());
        runner.terminate();
        let restored = runner.recover_page().unwrap();
        check(&restored.frame.unwrap());
        let mut seen = fixtures.0.lock().unwrap().clone();
        seen.sort();
        assert_eq!(
            seen,
            ["dtd.svg", "icon.svg", "ref.svg", "script.svg"]
                .map(|file| format!("https://example.test/path/{file}"))
        );
        runner.terminate();
    }
}

fn check_dashes(frame: &LayoutFrame) {
    let scene = frame.scene_for_band(0., 900., |_| None);
    let images: Vec<_> = scene
        .commands
        .iter()
        .filter_map(|cmd| match cmd {
            Command::DrawImage { image, .. } => Some(&scene.images[*image]),
            _ => None,
        })
        .collect();
    assert_eq!(images.len(), 1);
    let img = images[0];
    assert_eq!((img.width, img.height), (160, 96));
    let green = [20, 119, 107, 255];
    let pale = [226, 234, 242, 255];
    let purple = [123, 61, 156, 255];
    for x in 8..152 {
        let step = (x - 8) % 16;
        for (y, on) in [(16, step < 12), (36, (step + 8) % 16 < 12), (56, step < 8)] {
            assert_eq!(
                img.pixel(x, y),
                Some(if on { green } else { pale }),
                "{x} {y}"
            );
        }
    }
    for x in (8..152).step_by(16) {
        assert_eq!(img.pixel(x, 76), Some(purple));
        assert_eq!(img.pixel(x + 8, 76), Some(pale));
    }
}

#[test]
fn external_dashes_survive_both_engine_replays_without_refetch() {
    let html = include_str!("../../../../tools/acceptance/pages/platform/svg-dashes.html");
    for engine in [executable(), env!("CARGO_BIN_EXE_lavacat-jsrunner-boa")] {
        let fixtures = Arc::new(Fixtures::default());
        let broker = ResourceBroker::with_fetcher(fixtures.clone()).unwrap();
        let mut runner = launch(engine, 15);
        let opened = runner.open_page_with_broker(nav(html), &broker).unwrap();
        assert_eq!(opened.effects.script_errors, 0);
        check_dashes(&opened.frame.unwrap());
        runner.terminate();
        check_dashes(&runner.recover_page().unwrap().frame.unwrap());
        assert_eq!(
            *fixtures.0.lock().unwrap(),
            ["https://example.test/path/dashes.svg"]
        );
        runner.terminate();
    }
}
