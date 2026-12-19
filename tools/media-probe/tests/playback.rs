#![cfg(feature = "ffmpeg")]
#![forbid(unsafe_code)]
//! Use real pipes and the linked decoder. No external CLI or audio device.

use lavacat_media::{
    BytesSource, Container, DecodedFrame, MediaDecoder, MediaError, WorkerDecoder,
};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const MP4: &[u8] = include_bytes!("../../acceptance/assets/media/av.mp4");
const WEBM: &[u8] = include_bytes!("../../acceptance/assets/media/av.webm");
const SILENT: &[u8] = include_bytes!("../../acceptance/assets/media/silent.mp4");
const OGG: &[u8] = include_bytes!("../../acceptance/assets/media/tone.ogg");
const WORKER: &str = env!("CARGO_BIN_EXE_lavacat-media-decoder");

fn open(bytes: &[u8]) -> Result<WorkerDecoder, MediaError> {
    WorkerDecoder::open_at(
        Path::new(WORKER),
        Arc::new(BytesSource::new(bytes.to_vec())?),
        Arc::default(),
    )
}

fn digest(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf29ce484222325, |h, b| {
        (h ^ *b as u64).wrapping_mul(0x100000001b3)
    })
}

#[test]
fn metadata_rgba_pcm_and_delayed_frames_through_eof() {
    for (bytes, kind, video, audio) in [
        (MP4, Container::Mp4, true, true),
        (WEBM, Container::WebM, true, true),
        (SILENT, Container::Mp4, true, false),
        (OGG, Container::Ogg, false, true),
    ] {
        let mut d = open(bytes).unwrap();
        let info = d.info();
        assert_eq!(info.container, kind);
        assert_eq!(info.video.is_some(), video);
        assert_eq!(info.audio.is_some(), audio);
        assert!((info.duration - 2.).abs() < 0.02);
        if bytes == SILENT {
            assert_eq!(info.video.unwrap().display_size(), (213, 90));
        }
        let (mut pictures, mut samples, mut peak, mut previous) = (0, 0, 0f32, 0.);
        let mut hashes = Vec::new();
        while let Some(frame) = d.next_frame().unwrap() {
            match frame {
                DecodedFrame::Video(p) => {
                    assert_eq!((p.width, p.height, p.data.len()), (160, 90, 160 * 90 * 4));
                    assert!(
                        p.data
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .all(|pixel| pixel[3] == 255)
                    );
                    if pictures == 0 || pictures == 24 {
                        hashes.push(digest(&p.data));
                    }
                    assert!(p.pts >= previous);
                    previous = p.pts;
                    pictures += 1;
                }
                DecodedFrame::Audio(p) => {
                    assert_eq!((p.rate, p.channels), (48_000, 2));
                    assert_eq!(p.data.len() % 2, 0);
                    samples += p.data.len() / 2;
                    peak = p.data.into_iter().map(f32::abs).fold(peak, f32::max);
                }
            }
        }
        eprintln!("{kind:?} {pictures} pictures {samples} samples hashes {hashes:x?}");
        assert_eq!(pictures, if video { 48 } else { 0 });
        if audio {
            assert!((94_000..=98_000).contains(&samples));
            assert!(peak > 0.01);
        } else {
            assert_eq!(samples, 0);
        }
        assert!(d.next_frame().unwrap().is_none());
        if video {
            // Regression vectors for the pinned x86 Linux build. Other SIMD
            // paths must reproduce their own first image on a fresh seek.
            #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
            assert_eq!(
                hashes,
                if bytes == MP4 {
                    [0x525250cc10c5a620, 0x8b598e0c40bc85be]
                } else if bytes == WEBM {
                    [0x171ff1f6b3ab60df, 0x737f35ccee7154c1]
                } else {
                    [0xb299155626329c55, 0xcb2312ff96dd44d7]
                }
            );
            assert_ne!(hashes[0], hashes[1]);
            d.seek(0.).unwrap();
            loop {
                if let DecodedFrame::Video(p) = d.next_frame().unwrap().unwrap() {
                    assert_eq!(digest(&p.data), hashes[0]);
                    break;
                }
            }
        }
    }
}

#[test]
fn seek_discards_preroll_and_flushes_both_codecs() {
    for bytes in [MP4, WEBM, SILENT, OGG] {
        let mut d = open(bytes).unwrap();
        assert!(d.seek(f64::NAN).is_err());
        assert!(d.seek(3.).is_err());
        for target in [1.24, 0.38, 1.75, 0.0] {
            d.seek(target).unwrap();
            let (mut video, mut audio) = (d.info().video.is_none(), d.info().audio.is_none());
            while !(video && audio) {
                match d.next_frame().unwrap().unwrap() {
                    DecodedFrame::Video(p) if !video => {
                        assert!(
                            (p.pts - target).abs() <= 1. / 24. + 0.001,
                            "{:?} picture {} vs {target}",
                            d.info(),
                            p.pts
                        );
                        video = true;
                    }
                    DecodedFrame::Audio(p) if !audio => {
                        assert!(
                            (p.pts - target).abs() < 0.05,
                            "{:?} audio {} vs {target}",
                            d.info(),
                            p.pts
                        );
                        audio = true;
                    }
                    _ => {}
                }
            }
        }
    }
}

#[test]
fn corrupt_unsupported_and_truncated_sources_are_recoverable() {
    for bytes in [
        b"".as_slice(),
        b"not a video",
        include_bytes!("../../acceptance/assets/media/corrupt.mp4"),
        include_bytes!("../fixtures/tone.wav"),
        include_bytes!("../../acceptance/assets/media/unlisted.mp4"),
        &WEBM[..24],
        &OGG[..36],
    ] {
        assert!(matches!(
            open(bytes),
            Err(MediaError::Decode | MediaError::Unsupported | MediaError::Budget)
        ));
    }
    assert!(open(MP4).unwrap().next_frame().unwrap().is_some());
}

#[test]
fn cancellation_interrupts_and_reaps_a_native_session() {
    let cancel = Arc::new(AtomicBool::new(false));
    let mut d = WorkerDecoder::open_at(
        Path::new(WORKER),
        Arc::new(BytesSource::new(MP4.to_vec()).unwrap()),
        cancel.clone(),
    )
    .unwrap();
    assert!(d.next_frame().unwrap().is_some());
    cancel.store(true, Ordering::Release);
    let start = std::time::Instant::now();
    for _ in 0..1000 {
        if d.next_frame().is_err() {
            break;
        }
    }
    d.close();
    assert!(start.elapsed() < std::time::Duration::from_secs(3));
}

/// Deterministic corpus mutation for CI. Any subprocess crash / timeout is a
/// test failure, even though the browser can survive the fault.
#[test]
fn mutated_inputs_cannot_crash_or_stall_the_worker() {
    let rounds = std::env::var("LAVACAT_FUZZ_ROUNDS")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(18);
    for original in [MP4, WEBM, OGG] {
        for i in 0..rounds {
            let mut data = original.to_vec();
            let pos = i.wrapping_mul(7919) % data.len();
            match i % 3 {
                0 => data.truncate(pos),
                1 => data[pos..].iter_mut().take(16).for_each(|x| *x = 0xff),
                _ => data[pos] ^= 1 << (i % 8),
            }
            let result = (|| {
                let mut d = open(&data)?;
                for _ in 0..8 {
                    if d.next_frame()?.is_none() {
                        break;
                    }
                }
                d.seek(d.info().duration / 2.)?;
                let _ = d.next_frame()?;
                Ok(())
            })();
            assert!(
                !matches!(result, Err(MediaError::Worker | MediaError::Unavailable)),
                "worker failed on mutation {i} at {pos} of {}",
                original.len()
            );
        }
    }
}
