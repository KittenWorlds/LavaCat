//! FFmpeg 8 send/receive API. Drain each packet before supplying the next,
//! including delayed frames after the null packet at EOF.
use convert::{Audio, Video};
use lavacat_media::{
    AudioSpec, Container, DecodedFrame, MAX_PIXELS, MAX_SAMPLES, MediaDecoder, MediaError,
    MediaInfo, MediaSource, VideoSpec,
};
use rsmpeg::{
    avcodec::{AVCodec, AVCodecContext},
    avformat::AVFormatContextInput,
    avutil::{AVDictionary, AVFrame},
    error::RsmpegError,
    ffi,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

mod convert;

type Result<T> = std::result::Result<T, MediaError>;
fn decode_error(_: RsmpegError) -> MediaError {
    MediaError::Decode
}

struct Track {
    index: usize,
    scale: f64,
    codec: AVCodecContext,
    video: bool,
}

impl Track {
    fn select(input: &AVFormatContextInput, video: bool) -> Result<Option<Self>> {
        let kind = if video {
            ffi::AVMEDIA_TYPE_VIDEO
        } else {
            ffi::AVMEDIA_TYPE_AUDIO
        };
        let Some((index, _)) = input
            .find_best_stream(kind)
            .map_err(|_| MediaError::Unsupported)?
        else {
            return Ok(None);
        };
        let stream = &input.streams()[index];
        let p = stream.codecpar();
        // A positive ID allowlist is required even with a stripped native build.
        if !matches!(
            p.codec_id,
            ffi::AV_CODEC_ID_H264
                | ffi::AV_CODEC_ID_VP8
                | ffi::AV_CODEC_ID_VP9
                | ffi::AV_CODEC_ID_AV1
                | ffi::AV_CODEC_ID_AAC
                | ffi::AV_CODEC_ID_OPUS
                | ffi::AV_CODEC_ID_VORBIS
                | ffi::AV_CODEC_ID_MP3
                | ffi::AV_CODEC_ID_FLAC
        ) {
            return Err(MediaError::Unsupported);
        }
        let codec = AVCodec::find_decoder(p.codec_id).ok_or(MediaError::Unsupported)?;
        let mut context = AVCodecContext::new(&codec);
        context.apply_codecpar(&p).map_err(decode_error)?;
        let time = stream.time_base;
        if time.num <= 0 || time.den <= 0 {
            return Err(MediaError::Decode);
        }
        context.set_pkt_timebase(time);
        let options = AVDictionary::new(c"threads", c"2", 0)
            .set_int(c"max_pixels", MAX_PIXELS as i64, 0)
            .set_int(c"max_samples", MAX_SAMPLES as i64, 0);
        context.open(Some(options)).map_err(decode_error)?;
        Ok(Some(Self {
            index,
            scale: time.num as f64 / time.den as f64,
            codec: context,
            video,
        }))
    }

    fn receive(&mut self) -> Result<Option<AVFrame>> {
        match self.codec.receive_frame() {
            Ok(frame) => Ok(Some(frame)),
            Err(RsmpegError::DecoderDrainError | RsmpegError::DecoderFlushedError) => Ok(None),
            Err(_) => Err(MediaError::Decode),
        }
    }
}

/// Native decoder confined to the standalone worker. Only application-owned
/// buffers cross the transport (HTML §4.8.11.5–9).
pub struct FfmpegDecoder {
    input: AVFormatContextInput,
    tracks: Vec<Track>,
    info: MediaInfo,
    video: Video,
    audio: Audio,
    start: f64,
    discard_before: f64,
    drained: bool,
    cancel: Arc<AtomicBool>,
}

impl MediaDecoder for FfmpegDecoder {
    fn open(source: Arc<dyn MediaSource>, cancel: Arc<AtomicBool>) -> Result<Self> {
        if cancel.load(Ordering::Acquire) {
            return Err(MediaError::Aborted);
        }
        let input = crate::native::open_input(source)?;
        if !(1..=8).contains(&input.nb_streams) {
            return Err(MediaError::Budget);
        }
        let container = match input
            .iformat()
            .name()
            .to_bytes()
            .split(|&b| b == b',')
            .next()
        {
            Some(b"mov") => Container::Mp4,
            Some(b"matroska" | b"webm") => Container::WebM,
            Some(b"ogg") => Container::Ogg,
            _ => return Err(MediaError::Unsupported),
        };
        let mut info = MediaInfo {
            container,
            duration: input.duration as f64 / ffi::AV_TIME_BASE as f64,
            video: None,
            audio: None,
        };
        let start = if input.start_time == ffi::AV_NOPTS_VALUE {
            0.
        } else {
            input.start_time as f64 / ffi::AV_TIME_BASE as f64
        };
        let mut tracks = Vec::with_capacity(2);
        if let Some(track) = Track::select(&input, true)? {
            let codec = &track.codec;
            let mut ratio = input.streams()[track.index].sample_aspect_ratio;
            if ratio.num <= 0 || ratio.den <= 0 {
                ratio = codec.sample_aspect_ratio;
            }
            info.video = Some(VideoSpec {
                width: codec.width as u32,
                height: codec.height as u32,
                sar: if ratio.num > 0 && ratio.den > 0 {
                    (ratio.num as u32, ratio.den as u32)
                } else {
                    (1, 1)
                },
            });
            tracks.push(track);
        }
        if let Some(track) = Track::select(&input, false)? {
            info.audio = Some(AudioSpec {
                rate: track.codec.sample_rate as u32,
                channels: u16::try_from(track.codec.ch_layout.nb_channels)
                    .map_err(|_| MediaError::Budget)?,
            });
            tracks.push(track);
        }
        info.validate()?;
        Ok(Self {
            input,
            tracks,
            info,
            video: Video::default(),
            audio: Audio::default(),
            start,
            discard_before: 0.,
            drained: false,
            cancel,
        })
    }

    fn info(&self) -> MediaInfo {
        self.info
    }

    fn next_frame(&mut self) -> Result<Option<DecodedFrame>> {
        // Bound work even for malformed streams with no decodable packets.
        'packet: for _ in 0..65_536 {
            if self.cancel.load(Ordering::Acquire) {
                return Err(MediaError::Aborted);
            }
            for track in &mut self.tracks {
                let Some(frame) = track.receive()? else {
                    continue;
                };
                let timestamp = if frame.best_effort_timestamp != ffi::AV_NOPTS_VALUE {
                    frame.best_effort_timestamp
                } else {
                    frame.pts
                };
                if timestamp == ffi::AV_NOPTS_VALUE {
                    return Err(MediaError::Decode);
                }
                let pts = (timestamp as f64 * track.scale - self.start).max(0.);
                if pts > self.info.duration + 1. {
                    return Err(MediaError::Decode);
                }
                if track.video {
                    if pts + 0.00001 < self.discard_before {
                        continue 'packet;
                    }
                    let spec = self.info.video.ok_or(MediaError::Decode)?;
                    return self
                        .video
                        .rgba(&frame, spec, pts)
                        .map(|p| Some(DecodedFrame::Video(p)));
                }
                if let Some(p) = self
                    .audio
                    .convert(Some((&frame, pts)), self.discard_before)?
                {
                    return Ok(Some(DecodedFrame::Audio(p)));
                }
                continue 'packet;
            }
            if self.drained {
                return self
                    .audio
                    .convert(None, self.discard_before)
                    .map(|a| a.map(DecodedFrame::Audio));
            }
            match self.input.read_packet().map_err(decode_error)? {
                Some(packet) => {
                    if packet.size < 0 || packet.size > 16 * 1024 * 1024 {
                        return Err(MediaError::Budget);
                    }
                    if let Some(track) = self
                        .tracks
                        .iter_mut()
                        .find(|t| t.index as i32 == packet.stream_index)
                    {
                        track
                            .codec
                            .send_packet(Some(&packet))
                            .map_err(decode_error)?;
                    }
                }
                None => {
                    for track in &mut self.tracks {
                        track.codec.send_packet(None).map_err(decode_error)?;
                    }
                    self.drained = true;
                }
            }
        }
        Err(MediaError::Budget)
    }

    fn seek(&mut self, seconds: f64) -> Result<()> {
        if !(0.0..=self.info.duration).contains(&seconds) {
            return Err(MediaError::Decode);
        }
        // Seek to a preceding key frame and decode preroll without publishing it.
        let position = ((seconds + self.start) * ffi::AV_TIME_BASE as f64).floor() as i64;
        self.input
            .seek(-1, position, ffi::AVSEEK_FLAG_BACKWARD as i32)
            .map_err(decode_error)?;
        for track in &mut self.tracks {
            track.codec.flush_buffers();
        }
        self.audio = Audio::default();
        self.discard_before = seconds;
        self.drained = false;
        Ok(())
    }
}
