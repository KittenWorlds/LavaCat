# Device and audio clock (#23)

[HTML §4.8.11.8](https://html.spec.whatwg.org/multipage/media.html#playing-the-media-resource)
associates playback, pausing, starvation and seeking with the media timeline.
The audio callback gives a sample clock independent of redraw scheduling.

- **CPAL 0.18.2** (Apache-2.0, MSRV 1.85) supplies ALSA, Core Audio and
  WASAPI devices. Its maintained API accepts interleaved PCM and reports
  disconnects. A higher-level player like rodio would add independent decoding,
  queueing and format policy. Device FFI remains inside CPAL and its platform
  crates. The local facade exposes no stream or native handle. No optional
  JACK, ASIO, PipeWire or scheduling extensions are needed.
- **ringbuf 0.6** (MIT/Apache-2.0) supplies the single-producer/single-consumer
  lock-free queue. A Mutex or a blocking channel would let rendering stall
  the device callback. This maintained library encapsulates unsafe shared
  storage and atomic indices. Use only safe split producer/consumer methods.
  The callback performs no allocation or logging.

swresample already provides stereo 48 kHz samples. Support device output in
f32, signed 16 or 32 bit, or unsigned 16 bit at that rate. Use a monotonic
silent clock when no compatible device exists. Keep two seconds of stereo
pairs at most, including per-pair generation and sample position. Flush by
advancing the generation. A stale callback cannot publish across a seek.
A muted device consumes frames normally. When the queue starves the callback
writes zeros and stops advancing its cursor. The headless sink accepts explicit
instants so a 60 s test need not wait on actual speakers.

The reference is the callback's consumed sample count. Device and OS output
latency must still be evaluated on hardware. CI exercises the ALSA null PCM
device in addition to explicit clock tests. The null device cannot establish
audibility or calibrate physical A/V sync.
