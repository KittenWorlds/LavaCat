//! Linux debug fixture driver for #30. Use tools/compat/observe.py.
//! Fetch and render like the window. Never grant credentials or device access.
#![forbid(unsafe_code)]
use lavacat_chrome::{
    render::{RenderThread, SharedFrame},
    resources::fetch_main,
};
use lavacat_jsrunner::{Isolation, LayoutFrame, Navigation, ResourceBroker, RunnerController};
use lavacat_network::{LocalAccess, ReqwestFetcher};
use lavacat_paint::{Command, Pixmap, Scene, Size, VelloCpuRasterizer};
use serde_json::json;
use std::{
    error::Error,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

const VIEW: Size = Size {
    width: 1000,
    height: 600,
};
const TIMEOUT: Duration = Duration::from_secs(15);

fn render(renderer: &RenderThread, layout: &LayoutFrame, y: f32) -> Result<Pixmap, Box<dyn Error>> {
    let (tx, rx) = mpsc::channel();
    renderer.request_shared(
        SharedFrame {
            layout: layout.clone(),
            generation: 1,
            origin_y: -y,
            viewport_y: 0.,
            video: Default::default(),
            overlay: Scene::default(),
        },
        VIEW,
        tx,
    )?;
    Ok(rx.recv_timeout(TIMEOUT)??)
}

fn peak_kib(pid: u32) -> Option<u64> {
    std::fs::read_to_string(format!("/proc/{pid}/status"))
        .ok()?
        .lines()
        .find_map(|s| s.strip_prefix("VmHWM:"))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

fn main() -> Result<(), Box<dyn Error>> {
    if !cfg!(all(target_os = "linux", debug_assertions)) {
        return Err("requires an isolated Linux debug build".into());
    }
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [executable, origin, route, marker, matching, output] = args.as_slice() else {
        return Err("expected runner, loopback origin, route, marker, matching and output".into());
    };
    let access = LocalAccess::only(origin).map_err(|_| "requires a loopback origin")?;
    let url = format!("{origin}{route}");
    if !route.starts_with('/')
        || route.starts_with("//")
        || !access.allows(&url)
        || marker.is_empty()
        || !matches!(matching.as_str(), "exact" | "contains")
    {
        return Err("invalid fixture".into());
    }
    let start = Instant::now();
    let mut page =
        RunnerController::spawn_with_isolation(executable, TIMEOUT, Isolation::Required)?;
    let pid = page
        .process_id()
        .filter(|_| page.is_isolated())
        .ok_or("unverified page")?;
    let transport =
        Arc::new(ReqwestFetcher::local(TIMEOUT, access).map_err(|_| "local transport failed")?);
    let (html, base_url) = fetch_main(transport.as_ref(), &url)?;
    if !access.allows(&base_url) {
        return Err("off-origin redirect".into());
    }
    let broker = ResourceBroker::with_fetcher(transport)?;
    let update = page.open_page_with_broker(
        Navigation {
            html,
            base_url,
            secure: true,
            viewport: [VIEW.width as f32, VIEW.height as f32],
        },
        &broker,
    )?;
    let layout = update.frame.ok_or("missing layout")?;
    let renderer = RenderThread::spawn(Arc::new(VelloCpuRasterizer::new()), Arc::new(|| {}));
    let pixmap = render(&renderer, &layout, 0.)?;
    let first_ms = start.elapsed().as_millis();
    let height = layout.node(0).ok_or("missing root")?.rect()[3];
    let max_scroll = (height - VIEW.height as f32).max(0.);
    let mut scroll_us = Vec::new();
    if max_scroll > 0. {
        // Exercise tile reuse from one immutable frame, at most 96 CSS px per step.
        for index in 1..=20 {
            let offset = (max_scroll / 20.).min(96.) * index as f32;
            let before = Instant::now();
            render(&renderer, &layout, offset)?;
            scroll_us.push(before.elapsed().as_micros());
        }
        scroll_us.sort_unstable();
    }
    let usage = page.usage()?;
    let rss = peak_kib(pid).ok_or("missing page RSS")?;
    page.heartbeat()?;
    let scene = layout.scene_for_band(0., VIEW.height as f32, |_| None);
    let secondary = scene
        .commands
        .iter()
        .map(|command| match command {
            Command::DrawText { glyphs, .. } => {
                glyphs.iter().filter(|glyph| glyph.font != 0).count()
            }
            _ => 0,
        })
        .sum::<usize>();
    // Explanatory paragraphs can quote the expected script output. For
    // result fields require a separate layout box with the complete text.
    let visible = layout.nodes().any(|node| {
        if matching == "exact" {
            // The frame concatenates visible runs. Spaces at a soft line
            // break may be absent. Only a space in the expected string can
            // be omitted, and both strings still have to end together.
            let mut text = node.text().trim().bytes().peekable();
            marker
                .bytes()
                .all(|b| text.next_if_eq(&b).is_some() || b == b' ')
                && text.next().is_none()
        } else {
            node.text().contains(marker)
        }
    });
    let overflow = layout
        .nodes()
        .filter(|node| {
            let [x, _, w, _] = node.rect();
            x < -1. || x + w > VIEW.width as f32 + 1.
        })
        .count();
    let ink = pixmap
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[3] > 0 && p[..3].iter().any(|v| *v < 240))
        .count();
    image::save_buffer_with_format(
        output,
        &pixmap.data,
        VIEW.width,
        VIEW.height,
        image::ColorType::Rgba8,
        image::ImageFormat::Png,
    )?;
    println!(
        "{}",
        json!({
            "engine": page.engine(),
            "marker": visible,
            "ink_pixels": ink,
            "images": scene.images.len(),
            "dom_nodes": usage.dom_nodes,
            "layout_nodes": layout.node_count(),
            "overflow_boxes": overflow,
            "scroll_areas": layout.scroll_areas().count(),
            "secondary_font_glyphs": secondary,
            "script_errors": update.effects.script_errors,
            "first_frame_ms": first_ms,
            "scroll_p95_us": scroll_us.get(18),
            "peak_page_kib": rss
        })
    );
    Ok(())
}
