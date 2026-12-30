use super::*;

fn xml(body: &str) -> Vec<u8> {
    format!("<svg xmlns='http://www.w3.org/2000/svg' width='12' height='6' viewBox='0 0 2 1'>{body}</svg>").into_bytes()
}
fn icon() -> Vec<u8> {
    xml("<rect width='2' height='1' fill='red'/>")
}
fn setup(bytes: Vec<u8>) -> (SvgImages, NodeId) {
    let mut store = SvgImages::default();
    let doc = lavacat_html::parse_document(
        "<img src='a.svg'><img src='./a.svg'><video poster='a.svg'></video>",
        Default::default(),
    );
    store.offer("https://example.test/a.svg", bytes);
    store.bind(&doc, "https://example.test/");
    let ids = lavacat_html::collect_image_resources(&doc);
    assert_eq!(store.nodes.len(), 2);
    assert_eq!(store.nodes[&ids[0].node], store.nodes[&ids[1].node]);
    (store, ids[0].node)
}

#[test]
fn intrinsic_size_stays_distinct_from_cached_raster_sizes() {
    let (mut store, node) = setup(icon());
    let mut sizes = HashMap::new();
    store.add_sizes(&mut sizes);
    assert_eq!(sizes[&node], (12.0, 6.0));
    let first = store.image(node, 24.0, 12.0).unwrap();
    assert_eq!(first.pixel(5, 5), Some([255, 0, 0, 255]));
    assert!(Arc::ptr_eq(&first, &store.image(node, 23.8, 11.8).unwrap()));
    let second = store.image(node, 24.0, 24.0).unwrap();
    assert_eq!(second.pixel(5, 3), Some([0; 4]));
    assert_eq!(second.pixel(5, 9), Some([255, 0, 0, 255]));
    assert_eq!(store.cache.borrow().pixels, 24 * 36);
    let doc = lavacat_html::parse_document("<img src='other.svg'>", Default::default());
    store.bind(&doc, "https://example.test/");
    assert!(store.image(node, 24.0, 12.0).is_none());
}

#[test]
fn rejected_inputs_and_failed_renders_cannot_bypass_navigation_limits() {
    let mut store = SvgImages::default();
    for data in [vec![], vec![0xff], vec![b'<'; MAX_INPUT_BYTES + 1]] {
        store.offer("bad", data);
    }
    for _ in 0..MAX_DOCUMENTS {
        store.offer("broken", b"<not-svg/>".to_vec());
    }
    store.offer("good", icon());
    assert!(store.sources.is_empty());
    let (store, node) = setup(xml("<path d='Mbad'/>"));
    for _ in 0..2 {
        assert!(store.image(node, 24.0, 24.0).is_none());
    }
    assert_eq!(store.cache.borrow().pixels, 24 * 24);
    assert_eq!(store.cache.borrow().entries.len(), 1);
}

#[test]
fn target_limits_do_not_displace_existing_images() {
    let (store, node) = setup(icon());
    for v in [f32::INFINITY, f32::NAN, 0.0, -1.0, 4097.0] {
        assert!(store.image(node, v, 1.0).is_none());
    }
    assert!(store.image(node, 1025.0, 1024.0).is_none());
    let old = store.image(node, 10.0, 5.0).unwrap();
    {
        let mut cache = store.cache.borrow_mut();
        cache.pixels = MAX_PIXELS;
    }
    assert!(store.image(node, 12.0, 6.0).is_none());
    assert!(Arc::ptr_eq(&old, &store.image(node, 10.0, 5.0).unwrap()));
    let (store, node) = setup(icon());
    for width in 1..=MAX_TARGETS {
        assert!(store.image(node, width as f32, 1.0).is_some());
    }
    assert!(store.image(node, (MAX_TARGETS + 1) as f32, 1.0).is_none());
}

#[test]
fn byte_limits_apply_before_parsing_and_to_repeated_sizes() {
    let mut store = SvgImages {
        input_bytes: MAX_INPUT_BYTES - 1,
        ..Default::default()
    };
    store.offer("bad", icon());
    assert!(store.sources.is_empty());
    let (store, node) = setup(icon());
    store.cache.borrow_mut().parsed_bytes = MAX_REPARSED_BYTES - 1;
    assert!(store.image(node, 24.0, 24.0).is_none());
}
