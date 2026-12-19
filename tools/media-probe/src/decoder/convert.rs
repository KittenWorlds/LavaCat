//! Output owned packed RGBA8 and interleaved 48 kHz f32 samples.
use super::{Result, decode_error};
use lavacat_media::{AudioFrame, MAX_SAMPLES, MediaError, SAMPLE_RATE, VideoFrame, VideoSpec};
use rsmpeg::{
    avutil::{AVChannelLayout, AVFrame},
    ffi,
    swresample::SwrContext,
    swscale::SwsContext,
};

#[derive(Default)]
pub(super) struct Video {
    scaler: Option<(i32, SwsContext, AVFrame)>,
}

impl Video {
    pub(super) fn rgba(
        &mut self,
        frame: &AVFrame,
        spec: VideoSpec,
        pts: f64,
    ) -> Result<VideoFrame> {
        let (width, height) = (frame.width, frame.height);
        if width as u32 != spec.width || height as u32 != spec.height || !frame.is_allocated() {
            return Err(MediaError::Decode);
        }
        let size = spec.rgba_bytes()?;
        if self
            .scaler
            .as_ref()
            .is_none_or(|(format, _, _)| *format != frame.format)
        {
            let scaler = SwsContext::get_context(
                width,
                height,
                frame.format,
                width,
                height,
                ffi::AV_PIX_FMT_RGBA,
                ffi::SWS_BILINEAR | ffi::SWS_BITEXACT | ffi::SWS_ACCURATE_RND,
                None,
                None,
                None,
            )
            .ok_or(MediaError::Unsupported)?;
            let mut out = AVFrame::new();
            out.set_format(ffi::AV_PIX_FMT_RGBA);
            out.set_width(width);
            out.set_height(height);
            out.alloc_buffer().map_err(decode_error)?;
            self.scaler = Some((frame.format, scaler, out));
        }
        let (_, scaler, out) = self.scaler.as_mut().ok_or(MediaError::Decode)?;
        scaler
            .scale_frame(frame, 0, height, out)
            .map_err(decode_error)?;
        let mut data = vec![0; size];
        if out
            .image_copy_to_buffer(&mut data, 1)
            .map_err(decode_error)?
            != size
        {
            return Err(MediaError::Decode);
        }
        Ok(VideoFrame {
            width: spec.width,
            height: spec.height,
            pts,
            data,
        })
    }
}

#[derive(Default)]
pub(super) struct Audio {
    resampler: Option<SwrContext>,
    next: f64,
}

impl Audio {
    pub(super) fn convert(
        &mut self,
        input: Option<(&AVFrame, f64)>,
        target: f64,
    ) -> Result<Option<AudioFrame>> {
        if let Some((frame, pts)) = input {
            if !(1..=8).contains(&frame.ch_layout.nb_channels)
                || !(8_000..=192_000).contains(&frame.sample_rate)
                || !(1..=MAX_SAMPLES as i32).contains(&frame.nb_samples)
                || !frame.is_allocated()
            {
                return Err(MediaError::Budget);
            }
            if self.resampler.is_none() {
                let mut swr = SwrContext::new(
                    &AVChannelLayout::from_nb_channels(2),
                    ffi::AV_SAMPLE_FMT_FLT,
                    SAMPLE_RATE as i32,
                    &frame.ch_layout,
                    frame.format,
                    frame.sample_rate,
                )
                .map_err(decode_error)?;
                swr.init().map_err(decode_error)?;
                self.resampler = Some(swr);
                self.next = pts;
            }
            // Small discontinuities are time-base rounding. Real gaps must not
            // advance the video clock early.
            if (pts - self.next).abs() > 0.05 {
                self.next = pts;
            }
        }
        let Some(swr) = &self.resampler else {
            return Ok(None);
        };
        let capacity = swr.get_out_samples(input.map_or(0, |(frame, _)| frame.nb_samples));
        if !(0..=MAX_SAMPLES as i32).contains(&capacity) {
            return Err(MediaError::Budget);
        }
        if capacity == 0 {
            return Ok(None);
        }
        let mut output = AVFrame::new();
        output.set_format(ffi::AV_SAMPLE_FMT_FLT);
        output.set_ch_layout(AVChannelLayout::from_nb_channels(2).into_inner());
        output.set_sample_rate(SAMPLE_RATE as i32);
        output.set_nb_samples(capacity);
        output.alloc_buffer().map_err(decode_error)?;
        swr.convert_frame(input.map(|(frame, _)| frame), &mut output)
            .map_err(decode_error)?;
        let count = output.nb_samples;
        if count < 0 || count > capacity {
            return Err(MediaError::Decode);
        }
        let pts = self.next;
        self.next += count as f64 / SAMPLE_RATE as f64;
        let skip = ((target - pts).max(0.) * SAMPLE_RATE as f64).round() as usize;
        if skip >= count as usize {
            return Ok(None);
        }
        let data = pcm(&output, skip)?;
        Ok(Some(AudioFrame {
            pts: pts + skip as f64 / SAMPLE_RATE as f64,
            data,
            rate: SAMPLE_RATE,
            channels: 2,
        }))
    }
}

// rsmpeg 0.18 exposes image_copy_to_buffer for pictures but no corresponding
// read-only sample slice. Keep the one raw read in the non-facade executable.
#[allow(unsafe_code)]
fn pcm(frame: &AVFrame, skip: usize) -> Result<Vec<f32>> {
    let count = usize::try_from(frame.nb_samples).map_err(|_| MediaError::Budget)?;
    if count > MAX_SAMPLES
        || skip >= count
        || frame.format != ffi::AV_SAMPLE_FMT_FLT
        || frame.ch_layout.nb_channels != 2
        || frame.data[0].is_null()
        || frame.linesize[0] < (count * 2 * size_of::<f32>()) as i32
        || !frame.data[0].cast::<f32>().is_aligned()
    {
        return Err(MediaError::Decode);
    }
    // SAFETY: the caller owns this live, freshly allocated interleaved FLT
    // output frame. swr_convert_frame initialized exactly nb_samples pairs.
    // The non-null, aligned first plane contains that many bytes as checked
    // above. No mutable access occurs until the copy is complete.
    let samples = unsafe { std::slice::from_raw_parts(frame.data[0].cast::<f32>(), count * 2) };
    Ok(samples[skip * 2..].to_vec())
}
