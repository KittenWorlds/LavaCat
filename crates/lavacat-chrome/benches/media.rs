//! 720p30 decode → IPC → CPU raster throughput, excluding window presentation.
use lavacat_chrome::render::RenderThread;
use lavacat_media::{BytesSource, DecodedFrame, MediaDecoder, WorkerDecoder};
use lavacat_paint::{Command, Image, Rect, Scene, Size, VelloCpuRasterizer};
use std::{path::Path, sync::Arc, time::Instant};

fn main() {
    let Some(worker) = std::env::var_os("LAVACAT_MEDIA_DECODER") else {
        println!("Set LAVACAT_MEDIA_DECODER to the release decoder to run this benchmark.");
        return;
    };
    let data = include_bytes!("../../../tools/acceptance/assets/media/hd.mp4");
    let render = RenderThread::spawn(Arc::new(VelloCpuRasterizer::new()), Arc::new(|| {}));
    let mut times = Vec::new();
    for _ in 0..3 {
        let source = Arc::new(BytesSource::new(data.to_vec()).unwrap());
        let start = Instant::now();
        let mut decoder =
            WorkerDecoder::open_at(Path::new(&worker), source, Default::default()).unwrap();
        let mut count = 0;
        while let Some(frame) = decoder.next_frame().unwrap() {
            let DecodedFrame::Video(frame) = frame else {
                continue;
            };
            let size = Size {
                width: frame.width,
                height: frame.height,
            };
            assert_eq!((size.width, size.height), (1280, 720));
            let rect = Rect {
                x: 0.,
                y: 0.,
                width: 1280.,
                height: 720.,
            };
            let picture = Image::new(size.width, size.height, frame.data);
            let scene = Scene {
                commands: vec![Command::DrawImage { image: 0, rect }],
                images: vec![Arc::new(picture)],
            };
            std::hint::black_box(render.render(scene, size).unwrap());
            count += 1;
        }
        assert_eq!(count, 90);
        times.push(count as f64 / start.elapsed().as_secs_f64());
    }
    times.sort_by(f64::total_cmp);
    println!(
        "720p30, 90 frames x 3, decode + IPC + CPU raster: {times:.1?} fps (median {:.1})",
        times[1]
    );
}
