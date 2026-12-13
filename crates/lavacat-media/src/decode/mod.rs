//! HTML §4.8.11.5–6. The decoder sees seekable bytes and never a URL.
use serde::{Deserialize, Serialize};
use std::sync::{Arc, atomic::AtomicBool};

mod wire;
pub use wire::{WorkerDecoder, serve_decoder};

/// Maximum compressed size of a finite media resource, including HTTP 200.
pub const MAX_MEDIA_BODY_BYTES: usize = 256 * 1024 * 1024;
/// Up to one 1080p picture per frame. Portrait frames use the same pixel budget.
pub const MAX_PIXELS: usize = 1920 * 1080;
/// Longest supported finite timeline in seconds.
pub const MAX_DURATION: f64 = 6.0 * 3600.0;
/// Interleaved audio output frames per second.
pub const SAMPLE_RATE: u32 = 48_000;
/// Upper bound on one decoded stereo block, in sample frames.
pub const MAX_SAMPLES: usize = 65_536;

/// Failure classes kept distinct until mapping to HTML MediaError.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MediaError {
    /// The document or its selected source was replaced.
    Aborted,
    /// A read failed or the representation changed.
    Network,
    /// The data is malformed or truncated.
    Decode,
    /// Unsupported format, codec or source.
    Unsupported,
    /// A byte, time, pixel or sample limit was exceeded.
    Budget,
    /// Missing or unapproved native libraries or absent decoder executable.
    Unavailable,
    /// Unresponsive or misbehaving decoder.
    Worker,
}

/// A bounded random-access source (HTML §4.8.11.6). Never return more bytes
/// than the requested buffer. Zero means EOF.
pub trait MediaSource: Send + Sync {
    /// Complete representation length.
    fn len(&self) -> u64;
    /// Whether this source is empty.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Read bytes at an absolute position without changing any shared cursor.
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, MediaError>;
}

/// One bounded, already-downloaded resource.
pub struct BytesSource(Vec<u8>);

impl BytesSource {
    /// Take ownership without copying the compressed data.
    pub fn new(bytes: Vec<u8>) -> Result<Self, MediaError> {
        if bytes.len() > MAX_MEDIA_BODY_BYTES {
            return Err(MediaError::Budget);
        }
        Ok(Self(bytes))
    }
}

impl MediaSource for BytesSource {
    fn len(&self) -> u64 {
        self.0.len() as u64
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, MediaError> {
        let start = usize::try_from(offset).map_err(|_| MediaError::Decode)?;
        let data = self.0.get(start..).ok_or(MediaError::Decode)?;
        let count = data.len().min(buf.len());
        buf[..count].copy_from_slice(&data[..count]);
        Ok(count)
    }
}

/// Container whitelist applied at open and again on the browser side.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Container {
    /// ISO BMFF / MOV.
    Mp4,
    /// WebM or Matroska.
    WebM,
    /// Ogg.
    Ogg,
}

/// Coded dimensions and sample aspect ratio (SAR).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoSpec {
    /// Columns of pixels.
    pub width: u32,
    /// Rows of pixels.
    pub height: u32,
    /// Sample aspect ratio numerator and denominator.
    pub sar: (u32, u32),
}

impl VideoSpec {
    /// HTML §4.8.8 intrinsic size, corrected for non-square pixels.
    pub fn display_size(self) -> (u32, u32) {
        let width = (self.width as f64 * self.sar.0 as f64 / self.sar.1.max(1) as f64).round();
        (width.clamp(1., 32_768.) as u32, self.height)
    }

    /// Check both coded size and presentation dimensions before allocating.
    pub fn rgba_bytes(self) -> Result<usize, MediaError> {
        if self.width == 0
            || self.height == 0
            || self.width.max(self.height) > 4096
            || self.sar.0 == 0
            || self.sar.1 == 0
            || self.width as usize * self.height as usize > MAX_PIXELS
        {
            return Err(MediaError::Budget);
        }
        Ok(self.width as usize * self.height as usize * 4)
    }
}

/// Parameters of an encoded audio stream before conversion.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioSpec {
    /// Input sample rate.
    pub rate: u32,
    /// Input channel count.
    pub channels: u16,
}

/// Finite metadata, corresponding to HAVE_METADATA (HTML §4.8.11.7).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MediaInfo {
    /// Recognized demuxer family.
    pub container: Container,
    /// Duration in seconds on the normalized media timeline.
    pub duration: f64,
    /// Selected video track, if any.
    pub video: Option<VideoSpec>,
    /// Selected audio track, if any.
    pub audio: Option<AudioSpec>,
}

impl MediaInfo {
    /// Refuse unsupported or unbounded resources before decoding.
    pub fn validate(&self) -> Result<(), MediaError> {
        if self.video.is_none() && self.audio.is_none() {
            return Err(MediaError::Unsupported);
        }
        if !self.duration.is_finite() || self.duration <= 0. || self.duration > MAX_DURATION {
            return Err(MediaError::Budget);
        }
        if let Some(spec) = self.video {
            spec.rgba_bytes()?;
        }
        if let Some(spec) = self.audio
            && (!(8000..=192_000).contains(&spec.rate) || !(1..=8).contains(&spec.channels))
        {
            return Err(MediaError::Budget);
        }
        Ok(())
    }
}

/// A non-premultiplied RGBA8 image in presentation order.
#[derive(Debug)]
pub struct VideoFrame {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Presentation timestamp in seconds.
    pub pts: f64,
    /// Exactly width × height × 4 bytes. Moved into paint by the embedder.
    pub data: Vec<u8>,
}

/// Interleaved stereo PCM on the media timeline.
#[derive(Debug)]
pub struct AudioFrame {
    /// First sample timestamp in seconds.
    pub pts: f64,
    /// Samples per channel per second (48 kHz).
    pub rate: u32,
    /// Number of channels (2).
    pub channels: u16,
    /// Packed L, R samples.
    pub data: Vec<f32>,
}

/// A single interleaved demux cursor avoids unbounded queues when a track stalls.
#[derive(Debug)]
pub enum DecodedFrame {
    /// One picture.
    Video(VideoFrame),
    /// One block of samples.
    Audio(AudioFrame),
}

/// Pull-based decoder for HTML §4.8.11.5–9. Construct and drop on one worker.
pub trait MediaDecoder: Sized {
    /// Probe and select at most one audio and one video stream.
    fn open(source: Arc<dyn MediaSource>, cancel: Arc<AtomicBool>) -> Result<Self, MediaError>;
    /// Validated metadata for the opened source.
    fn info(&self) -> MediaInfo;
    /// Return the next audio or video frame, draining both codecs before EOF.
    fn next_frame(&mut self) -> Result<Option<DecodedFrame>, MediaError>;
    /// Seek to seconds, flushing old decoder state and discarding preroll.
    fn seek(&mut self, seconds: f64) -> Result<(), MediaError>;
    /// Close the source and release native objects. Drop has the same semantics.
    fn close(self) {
        drop(self);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_are_seekable_and_short_at_end() {
        let source = BytesSource::new(vec![0, 1, 2, 3]).unwrap();
        let mut dst = [0; 8];
        assert_eq!(source.read_at(2, &mut dst), Ok(2));
        assert_eq!(&dst[..2], &[2, 3]);
        assert_eq!(source.read_at(4, &mut dst), Ok(0));
        assert_eq!(source.read_at(u64::MAX, &mut dst), Err(MediaError::Decode));
        assert_eq!(source.read_at(0, &mut dst), Ok(4));
    }

    #[test]
    fn budgets_reject_untrusted_metadata_before_allocation() {
        let spec = VideoSpec {
            width: 160,
            height: 90,
            sar: (4, 3),
        };
        assert_eq!(spec.display_size(), (213, 90));
        let mut info = MediaInfo {
            container: Container::Mp4,
            duration: 2.,
            video: Some(spec),
            audio: None,
        };
        assert_eq!(info.validate(), Ok(()));
        for invalid in [f64::NAN, f64::INFINITY, -1., 0., MAX_DURATION + 1.] {
            assert!(
                MediaInfo {
                    duration: invalid,
                    ..info
                }
                .validate()
                .is_err()
            );
        }
        for (width, height) in [(u32::MAX, 1), (0, 15), (1920, 1081), (1, 5000)] {
            assert_eq!(
                VideoSpec {
                    width,
                    height,
                    ..spec
                }
                .rgba_bytes(),
                Err(MediaError::Budget)
            );
        }
        info.video = None;
        assert_eq!(info.validate(), Err(MediaError::Unsupported));
        for (rate, channels) in [(48_000, 0), (48_000, 9), (0, 2), (384_000, 2)] {
            info.audio = Some(AudioSpec { rate, channels });
            assert_eq!(info.validate(), Err(MediaError::Budget));
        }
    }
}
