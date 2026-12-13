//! Dedicated decoder service. No argv, URLs or files in the media path.
#![forbid(unsafe_code)]

fn main() {
    lavacat_media::serve_decoder::<lavacat_media_probe::FfmpegDecoder>();
}
