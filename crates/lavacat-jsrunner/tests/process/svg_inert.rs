//! SVG 2 secure static mode at HTML integration points. Test even without SVG rendering.

use super::{executable, launch, nav, text};
use lavacat_jsrunner::{PageUpdate, ResourceBroker};
use lavacat_network::{Destination, NetworkError, NetworkFetcher, Request, Response};
use std::sync::{Arc, Mutex};

const PAGE: &str = include_str!("../../../../tools/acceptance/pages/platform/svg-inert.html");

#[derive(Default)]
struct Requests(Mutex<Vec<String>>);

impl NetworkFetcher for Requests {
    fn fetch(&self, request: &Request) -> Result<Response, NetworkError> {
        self.0.lock().unwrap().push(request.url.clone());
        Err(NetworkError::Transport)
    }

    fn fetch_resource(&self, request: &Request, _: Destination) -> Result<Response, NetworkError> {
        self.fetch(request)
    }
}

fn check(update: PageUpdate) {
    assert_eq!(update.effects.title.as_deref(), Some("SVG 静态子树通过"));
    assert_eq!(
        update.effects.favicon.as_deref(),
        Some("https://example.test/favicon.ico")
    );
    assert!(update.effects.media.as_ref().is_some_and(Vec::is_empty));
    assert!(update.effects.requests.is_empty());
    assert!(text(&update.frame.unwrap()).contains("outer-script-ok"));
}

#[test]
fn inline_svg_does_not_authorize_scripts_subresources_or_media() {
    for engine in [executable(), env!("CARGO_BIN_EXE_lavacat-jsrunner-boa")] {
        let requests = Arc::new(Requests::default());
        let broker = ResourceBroker::with_fetcher(requests.clone()).unwrap();
        let mut runner = launch(engine, 15);
        let opened = runner.open_page_with_broker(nav(PAGE), &broker).unwrap();
        assert_eq!(*requests.0.lock().unwrap(), Vec::<String>::new());
        check(opened);
        runner.terminate();
        check(runner.recover_page().unwrap());
        assert!(requests.0.lock().unwrap().is_empty());
        runner.terminate();
    }
}

#[test]
fn svg_html_integration_points_stop_at_the_subtree_boundary() {
    use lavacat_page::{
        pipeline::document_title,
        resources::{collect_favicon_url, collect_script_resources},
    };
    let doc = lavacat_html::parse_document(
        r#"<svg><title>graphic</title>
        <foreignObject><title>nested</title><link rel="icon" href="nested.ico"><style>p{color:red}</style></foreignObject>
        <desc><script>ignored()</script><img src="hidden.png"><audio src="hidden.ogg"></audio></desc></svg>
        <title>outer</title><link rel="icon" href="outer.ico"><style>p{color:blue}</style>
        <img src="shown.png"><audio src="shown.ogg"></audio><script>outside()</script>"#,
        Default::default(),
    );
    assert_eq!(document_title(&doc).as_deref(), Some("outer"));
    assert_eq!(
        collect_favicon_url(&doc, "https://example.test/").as_deref(),
        Some("https://example.test/outer.ico")
    );
    assert_eq!(collect_script_resources(&doc).len(), 1);
    let images = lavacat_html::collect_image_resources(&doc);
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].src, "shown.png");
    let media = lavacat_html::collect_media_resources(&doc);
    assert_eq!(media.len(), 1);
    assert_eq!(media[0].src.as_deref(), Some("shown.ogg"));
    assert_eq!(lavacat_html::collect_style_resources(&doc).len(), 1);
}
