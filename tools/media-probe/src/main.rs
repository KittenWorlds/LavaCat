//! Command-line native probe; never linked into the browser.

#![forbid(unsafe_code)]

use lavacat_media_probe::{native, source};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    for library in native::check_runtime()? {
        println!("{} {}: {}", library.name, library.version, library.license);
        println!("configuration: {}", library.configuration);
    }
    let path = std::env::args_os()
        .nth(1)
        .ok_or("usage: media-probe <local-media-file>")?;
    let bytes = source::read_bounded(std::fs::File::open(path)?)?;
    // Contexts are created, used and dropped entirely inside this worker.
    let info = std::thread::spawn(move || native::probe(bytes))
        .join()
        .map_err(|_| "demux worker panicked")??;
    println!(
        "container={} streams={} packets={}",
        info.container, info.streams, info.packets
    );
    Ok(())
}
