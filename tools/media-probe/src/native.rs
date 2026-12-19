//! Shared, panic-contained native boundary for the probe and worker.

use lavacat_media::{BytesSource, MediaError, MediaSource};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};

use rsmpeg::avformat::{AVFormatContextInput, AVIOContextContainer, AVIOContextCustom};
use rsmpeg::avutil::{AVDictionary, AVMem};
use rsmpeg::{avcodec, avdevice, avfilter, avformat, avutil, ffi, swresample, swscale};

use crate::{policy, source};

/// Validated runtime library evidence, containing no binding types.
#[derive(Debug)]
pub struct Library {
    /// Library name.
    pub name: &'static str,
    /// Runtime ABI version.
    pub version: String,
    /// Actual linked library configuration, not a CLI executable's build flags.
    pub configuration: String,
    /// Actual native license string.
    pub license: String,
}

/// Check all seven libraries linked by rusty_ffmpeg before creating contexts.
pub fn check_runtime() -> Result<Vec<Library>, String> {
    let mut libraries = Vec::new();
    macro_rules! check {
        ($module:ident) => {{
            let actual = $module::version();
            let built = $module::VERSION;
            policy::validate_version(
                (actual.major, actual.minor, actual.micro),
                (built.major, built.minor, built.micro),
            )?;
            let configuration = $module::configuration().to_string_lossy().into_owned();
            let license = $module::license().to_string_lossy().into_owned();
            policy::validate_configuration(&configuration, &license)
                .map_err(|e| format!("{}: {e}", stringify!($module)))?;
            libraries.push(Library {
                name: stringify!($module),
                version: actual.to_string(),
                configuration,
                license,
            });
        }};
    }
    check!(avformat);
    check!(avcodec);
    check!(avutil);
    check!(swscale);
    check!(swresample);
    check!(avdevice);
    check!(avfilter);
    Ok(libraries)
}

fn callback<T>(failure: T, action: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(action)).unwrap_or(failure)
}

fn custom_io(source: Arc<dyn MediaSource>) -> AVIOContextCustom {
    let length = source.len();
    let reader = Arc::new(Mutex::new(0_u64));
    let seeker = reader.clone();
    AVIOContextCustom::alloc_context(
        AVMem::new(32 * 1024),
        false,
        Vec::new(),
        Some(Box::new(move |_, buffer| {
            callback(-5, || {
                let Ok(mut cursor) = reader.lock() else {
                    return -5;
                };
                match source.read_at(*cursor, buffer) {
                    Ok(0) => ffi::AVERROR_EOF,
                    Ok(len) if len <= buffer.len() && len as u64 <= length - *cursor => {
                        *cursor += len as u64;
                        i32::try_from(len).unwrap_or(-5)
                    }
                    Ok(_) => -5,
                    Err(_) => -5,
                }
            })
        })),
        None,
        Some(Box::new(move |_, offset, whence| {
            callback(-5, || {
                let Ok(mut cursor) = seeker.lock() else {
                    return -5;
                };
                let whence = whence & !(ffi::AVSEEK_FORCE as i32);
                if whence == ffi::AVSEEK_SIZE as i32 {
                    return length as i64;
                }
                source::position(*cursor, length, offset, whence)
                    .map(|position| {
                        *cursor = position;
                        position as i64
                    })
                    .unwrap_or(-22)
            })
        })),
    )
}

/// Open a bounded byte provider. No file path, protocol or URL is accepted.
pub(crate) fn open_input(source: Arc<dyn MediaSource>) -> Result<AVFormatContextInput, MediaError> {
    check_runtime().map_err(|_| MediaError::Unavailable)?;
    if source.len() > source::MAX_BODY_BYTES as u64 {
        return Err(MediaError::Budget);
    }
    let options = AVDictionary::new(c"format_whitelist", c"mov,matroska,webm,ogg", 0)
        .set(
            c"codec_whitelist",
            c"h264,vp8,vp9,av1,aac,opus,vorbis,mp3,flac",
            0,
        )
        .set(c"protocol_whitelist", c"", 0)
        .set_int(c"max_streams", 8, 0)
        .set_int(c"probesize", 1024 * 1024, 0)
        .set_int(c"analyzeduration", 1_000_000, 0);
    let mut options = Some(options);
    AVFormatContextInput::builder()
        .io_context(AVIOContextContainer::Custom(custom_io(source)))
        .options(&mut options)
        .open()
        .map_err(|_| MediaError::Decode)
}

/// Metadata from the custom-IO demux smoke test, not decoded playback frames.
#[derive(Debug)]
pub struct ProbeInfo {
    /// Demuxer name.
    pub container: String,
    /// Number of streams discovered.
    pub streams: usize,
    /// Packets read before EOF (or the smoke-test limit of 128).
    pub packets: usize,
}

/// Open bytes without a URL and read packets through bounded, panic-safe AVIO.
///
/// The format context owns custom IO until it closes. It is created and used in
/// one thread; Send is a compile-time requirement, not permission to share it.
/// Native memory corruption, abort and allocator OOM remain outside this guard.
pub fn probe(bytes: Vec<u8>) -> Result<ProbeInfo, String> {
    check_runtime()?;
    if bytes.len() > source::MAX_BODY_BYTES {
        return Err("media body exceeds budget".into());
    }
    fn assert_send<T: Send>() {}
    assert_send::<AVIOContextCustom>();
    assert_send::<AVFormatContextInput>();
    callback(Err("Rust panic in demux probe".into()), || {
        let input = BytesSource::new(bytes).map_err(|_| "oversized input")?;
        let mut context = open_input(Arc::new(input)).map_err(|e| format!("{e:?}"))?;
        let mut info = ProbeInfo {
            container: context.iformat().name().to_string_lossy().into_owned(),
            streams: context.streams().len(),
            packets: 0,
        };
        while info.packets < 128 && context.read_packet().map_err(|e| e.to_string())?.is_some() {
            info.packets += 1;
        }
        Ok(info)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panic_cannot_escape_callback() {
        assert_eq!(callback(-5, || panic!("simulated read failure")), -5);
        assert_eq!(callback(-5_i64, || panic!("simulated seek failure")), -5);
    }

    #[test]
    fn native_libraries_are_lgpl_and_compatible() {
        assert_eq!(check_runtime().unwrap().len(), 7);
    }

    #[test]
    fn demuxes_memory_and_rejects_damage_and_unlisted_containers() {
        let info = probe(include_bytes!("../fixtures/tone.ogg").to_vec()).unwrap();
        assert_eq!(info.container, "ogg");
        assert_eq!(info.streams, 1);
        assert!(info.packets > 0);
        for bytes in [
            b"".as_slice(),
            b"not media",
            include_bytes!("../fixtures/tone.wav"),
        ] {
            assert!(probe(bytes.to_vec()).is_err());
        }
    }
}
