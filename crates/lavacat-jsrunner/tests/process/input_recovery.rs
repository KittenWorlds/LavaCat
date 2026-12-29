//! Deterministic page-input checks for #26 T8. No external site or device.
use super::{KeyAction, executable, key, launch, nav, text};
use lavacat_jsrunner::{LayoutFrame, ResourceBroker};
use lavacat_network::{Destination, NetworkError, NetworkFetcher, Request, Response};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Fixtures(Mutex<Vec<Option<Destination>>>);

impl NetworkFetcher for Fixtures {
    fn fetch(&self, _: &Request) -> Result<Response, NetworkError> {
        self.0.lock().unwrap().push(None);
        Err(NetworkError::Transport)
    }

    fn fetch_resource(
        &self,
        req: &Request,
        destination: Destination,
    ) -> Result<Response, NetworkError> {
        let body = match (req.url.as_str(), destination) {
            // Both resources are truncated before even the first table/chunk.
            ("https://example.test/path/cut.png", Destination::Image) => {
                b"\x89PNG\r\n\x1a\n".to_vec()
            }
            ("https://example.test/path/cut.ttf", Destination::Font) => b"\0\x01\0\0".to_vec(),
            _ => return self.fetch(req),
        };
        self.0.lock().unwrap().push(Some(destination));
        Ok(Response {
            final_url: req.url.clone(),
            status: 200,
            headers: Vec::new(),
            body,
        })
    }
}

fn check_frame(frame: LayoutFrame, marker: &str) {
    let visible = text(&frame);
    assert!(visible.contains(marker), "expected {marker}");
    assert!(!visible.contains("rule-missing"));
    assert!(frame.scene_for_band(0., 300., |_| None).images.is_empty());
}

#[test]
fn local_errors_preserve_later_content_and_recover_without_network() {
    // HTML §13.2.5.36 and CSS Syntax §5. The parser must finish the
    // quoted attribute and resume at display after each invalid declaration.
    let depth = lavacat_dom::MAX_TREE_DEPTH + 1;
    let html = format!(
        r#"<!doctype html>
        <style>
          @font-face {{font-family:LocalTest; src:url(cut.ttf)}}
          #hidden {{ color:rgb(no); width:{long}; display:none }}
          #result {{ font-family: LocalTest, sans-serif }}
        </style>
        <div hidden style="display:none">{start}<span id="too-deep">cut</span>{end}</div>
        <p id="hidden">rule-missing</p>
        <img src="cut.png">
        <p id="result" data-note="{long}&amp;">starting</p>
        <script>
          var result = document.getElementById('result');
          function show(phase) {{
            var value = result.getAttribute('data-note');
            if (!document.getElementById('too-deep') && value.endsWith('&'))
              result.textContent = phase + value.length;
          }}
          show('open');
          document.addEventListener('keydown', function() {{ show('key') }});
        </script>"#,
        start = "<div>".repeat(depth),
        end = "</div>".repeat(depth),
        long = "x".repeat(64 * 1024),
    );
    for engine in [executable(), env!("CARGO_BIN_EXE_lavacat-jsrunner-boa")] {
        let fixtures = Arc::new(Fixtures::default());
        let broker = ResourceBroker::with_fetcher(fixtures.clone()).unwrap();
        let mut runner = launch(engine, 15);
        let opened = runner.open_page_with_broker(nav(&html), &broker).unwrap();
        check_frame(opened.frame.unwrap(), "open65537");
        assert!(runner.checkpoint_bytes() > 0);
        let original = runner.process_id();
        runner.terminate();
        let restored = runner.recover_page().unwrap();
        assert_ne!(runner.process_id(), original);
        check_frame(restored.frame.unwrap(), "open65537");
        let input = runner.turn(vec![key(1, "x", KeyAction::None)]).unwrap();
        check_frame(input.frame.unwrap(), "key65537");
        let next = runner
            .open_page_with_broker(nav("<p>next</p>"), &broker)
            .unwrap();
        check_frame(next.frame.unwrap(), "next");
        runner.heartbeat().unwrap();
        let hits = fixtures.0.lock().unwrap();
        assert_eq!(hits.len(), 2);
        assert!(
            hits.contains(&Some(Destination::Image)) && hits.contains(&Some(Destination::Font))
        );
    }
}
