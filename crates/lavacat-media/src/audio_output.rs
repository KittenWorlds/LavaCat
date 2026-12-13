//! CPAL device. A single-producer/single-consumer ring separates the
//! presentation thread from the realtime device callback.
use crate::{AudioFrame, AudioSink, MediaError, SAMPLE_RATE, audio::samples};
use cpal::{
    FromSample, SampleFormat, SizedSample,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use ringbuf::{
    HeapCons, HeapProd, HeapRb,
    traits::{Consumer, Observer, Producer, Split},
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    time::Instant,
};

#[derive(Clone, Copy)]
struct Pair {
    generation: u32,
    pts: u32,
    data: [f32; 2],
}

#[derive(Default)]
struct State {
    // Upper 32 bits identify a seek. Lower 32 hold the consumed sample index.
    // Even the six-hour budget fits in 31 bits.
    cursor: AtomicU64,
    gain: AtomicU32,
    active: AtomicBool,
    failed: AtomicBool,
}

/// Cross-platform default stereo device (HTML §4.8.11.8).
pub struct CpalAudioSink {
    producer: HeapProd<Pair>,
    state: Arc<State>,
    _stream: cpal::Stream,
}

fn fill<T: SizedSample + FromSample<f32>>(out: &mut [T], rx: &mut HeapCons<Pair>, s: &State) {
    let cursor = s.cursor.load(Ordering::Acquire);
    let generation = (cursor >> 32) as u32;
    let mut position = cursor as u32;
    let gain = f32::from_bits(s.gain.load(Ordering::Relaxed));
    let active = s.active.load(Ordering::Acquire);
    // A concurrent flush must not allow an old callback to drop new samples.
    while rx.first().is_some_and(|item| item.generation != generation)
        && s.cursor.load(Ordering::Acquire) == cursor
    {
        rx.try_pop();
    }
    for pair in out.as_chunks_mut::<2>().0 {
        let mut data = [0.; 2];
        if active
            && let Some(front) = rx.first()
            && front.generation == generation
        {
            // Gaps are real media time. Empty queues are starvation, which
            // freezes the master clock until the next block arrives.
            if front.pts <= position.saturating_add(1)
                && let Some(item) = rx.try_pop()
            {
                data = item.data;
            }
            position = position.saturating_add(1);
        }
        *pair = [
            T::from_sample(data[0] * gain),
            T::from_sample(data[1] * gain),
        ];
    }
    let next = ((generation as u64) << 32) | position as u64;
    let _ = s
        .cursor
        .compare_exchange(cursor, next, Ordering::Release, Ordering::Relaxed);
}

fn device_stream<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut rx: HeapCons<Pair>,
    state: Arc<State>,
) -> Result<cpal::Stream, MediaError> {
    let err = state.clone();
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _| fill(data, &mut rx, &state),
            move |e| {
                if e.kind() != cpal::ErrorKind::Xrun {
                    err.failed.store(true, Ordering::Release);
                }
            },
            None,
        )
        .map_err(|_| MediaError::Unavailable)
}

impl AudioSink for CpalAudioSink {
    fn open() -> Result<Self, MediaError> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or(MediaError::Unavailable)?;
        let config = device
            .supported_output_configs()
            .map_err(|_| MediaError::Unavailable)?
            .filter(|c| c.channels() == 2)
            .filter_map(|c| c.try_with_sample_rate(SAMPLE_RATE))
            .min_by_key(|c| match c.sample_format() {
                SampleFormat::F32 => 0,
                SampleFormat::I16 => 1,
                SampleFormat::I32 => 2,
                SampleFormat::U16 => 3,
                _ => 4,
            })
            .ok_or(MediaError::Unavailable)?;
        let state = Arc::new(State::default());
        state.gain.store(1f32.to_bits(), Ordering::Relaxed);
        let (producer, rx) = HeapRb::<Pair>::new(SAMPLE_RATE as usize * 2).split();
        let stream = match config.sample_format() {
            SampleFormat::F32 => device_stream::<f32>,
            SampleFormat::I16 => device_stream::<i16>,
            SampleFormat::I32 => device_stream::<i32>,
            SampleFormat::U16 => device_stream::<u16>,
            _ => return Err(MediaError::Unavailable),
        }(&device, config.config(), rx, state.clone())?;
        stream.play().map_err(|_| MediaError::Unavailable)?;
        Ok(Self {
            producer,
            state,
            _stream: stream,
        })
    }
    fn queue(&mut self, frame: &AudioFrame) -> bool {
        let (pairs, tail) = frame.data.as_chunks::<2>();
        if !tail.is_empty() || pairs.len() > self.producer.vacant_len() {
            return false;
        }
        let generation = (self.state.cursor.load(Ordering::Acquire) >> 32) as u32;
        let start = samples(frame.pts);
        self.producer
            .push_iter(pairs.iter().enumerate().map(|(i, &data)| Pair {
                generation,
                pts: start.saturating_add(i as u32),
                data,
            }))
            == pairs.len()
    }
    fn clock(&mut self, _now: Instant) -> f64 {
        (self.state.cursor.load(Ordering::Acquire) as u32) as f64 / SAMPLE_RATE as f64
    }
    fn flush(&mut self, position: f64) {
        self.state.active.store(false, Ordering::Release);
        let generation = (self.state.cursor.load(Ordering::Acquire) >> 32).wrapping_add(1);
        self.state.cursor.store(
            (generation << 32) | samples(position) as u64,
            Ordering::Release,
        );
    }
    fn set_running(&mut self, running: bool, _now: Instant) {
        self.state.active.store(running, Ordering::Release);
    }
    fn set_gain(&mut self, gain: f32) {
        let value = if gain.is_finite() {
            gain.clamp(0., 1.)
        } else {
            0.
        };
        self.state.gain.store(value.to_bits(), Ordering::Relaxed);
    }
    fn failed(&self) -> bool {
        self.state.failed.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mute_underrun_and_seek_are_sample_accurate() {
        let s = State::default();
        let (mut tx, mut rx) = HeapRb::new(16).split();
        let send = |generation, pts| Pair {
            generation,
            pts,
            data: [0.8, -0.8],
        };
        assert!(tx.try_push(send(0, 0)).is_ok());
        let mut out = [1f32; 4];
        fill(&mut out, &mut rx, &s);
        assert_eq!(out, [0.; 4]);
        assert_eq!(rx.occupied_len(), 1);
        s.active.store(true, Ordering::Release);
        s.gain.store(0.5f32.to_bits(), Ordering::Relaxed);
        fill(&mut out, &mut rx, &s);
        assert_eq!(out, [0.4, -0.4, 0., 0.]);
        assert_eq!(s.cursor.load(Ordering::Acquire), 1);
        assert!(tx.try_push(send(0, 1)).is_ok());
        assert!(tx.try_push(send(1, 8000)).is_ok());
        s.cursor.store((1 << 32) | 8000, Ordering::Release);
        s.gain.store(0, Ordering::Relaxed);
        fill(&mut out, &mut rx, &s);
        assert_eq!(out, [0.; 4]);
        assert_eq!(s.cursor.load(Ordering::Acquire), (1 << 32) | 8001);
        assert_eq!(rx.occupied_len(), 0);
    }

    #[test]
    #[ignore = "requires a real or configured null audio output"]
    fn device_consumes_pcm_and_freezes_on_underflow() {
        let mut sink = CpalAudioSink::open().unwrap();
        let f = AudioFrame {
            pts: 0.,
            rate: SAMPLE_RATE,
            channels: 2,
            data: vec![0.; 9600],
        };
        assert!(sink.queue(&f));
        let start = Instant::now();
        sink.set_running(true, start);
        while sink.clock(Instant::now()) < 0.1 && start.elapsed().as_secs() < 3 {
            std::thread::yield_now();
        }
        assert_eq!(sink.clock(Instant::now()), 0.1);
        sink.flush(5.);
        assert_eq!(sink.clock(Instant::now()), 5.);
    }
}
