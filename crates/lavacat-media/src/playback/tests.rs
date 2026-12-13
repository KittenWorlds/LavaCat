use super::*;
use crate::{AudioSpec, Container, MediaSource, NoopAudioSink, VideoSpec};

fn metadata() -> MediaInfo {
    MediaInfo {
        container: Container::WebM,
        duration: 60.,
        video: Some(VideoSpec {
            width: 1,
            height: 1,
            sar: (1, 1),
        }),
        audio: Some(AudioSpec {
            rate: SAMPLE_RATE,
            channels: 2,
        }),
    }
}
fn video(pts: f64) -> DecodedFrame {
    DecodedFrame::Video(VideoFrame {
        width: 1,
        height: 1,
        pts,
        data: vec![0; 4],
    })
}
fn audio(pts: f64) -> DecodedFrame {
    DecodedFrame::Audio(AudioFrame {
        pts,
        data: vec![0.; 3200],
        rate: SAMPLE_RATE,
        channels: 2,
    })
}
fn names(update: &MediaUpdate) -> Vec<&'static str> {
    update.events.iter().map(|t| t.event).collect()
}

#[test]
fn sixty_seconds_of_virtual_stereo_playback_stay_within_a_frame() {
    let mut p = Presentation::new(|| Some(Box::new(NoopAudioSink::default())));
    let start = Instant::now();
    p.receive(Output::Metadata(0, metadata()), start);
    p.play();
    let mut worst = 0.0_f64;
    let mut updates = 0;
    for n in 0..1800 {
        let position = n as f64 / 30.;
        let now = start + Duration::from_secs_f64(position);
        p.advance(now);
        p.receive(Output::Frame(0, audio(position)), now);
        p.receive(Output::Frame(0, video(position)), now);
        let update = p.present(now);
        if n == 0 {
            assert_eq!(
                names(&update),
                [
                    "loadedmetadata",
                    "play",
                    "waiting",
                    "loadeddata",
                    "canplay",
                    "playing"
                ]
            );
        }
        updates += names(&update)
            .iter()
            .filter(|&&name| name == "timeupdate")
            .count();
        let picture = update.frame.unwrap();
        worst = worst.max((picture.pts - p.state.current_time).abs());
        assert!(update.next.is_some());
    }
    assert!(worst < 1. / 30., "{worst}");
    assert!((210..=240).contains(&updates), "{updates}");
    let now = start + Duration::from_secs(60);
    p.receive(Output::Eof(0), now);
    p.advance(now);
    let update = p.present(now);
    assert_eq!(names(&update), ["timeupdate", "pause", "ended"]);
    assert!(p.state.paused && p.state.ended);
    assert_eq!(update.next, None);
}

#[test]
fn silent_fallback_pauses_seeks_and_rejects_stale_frames() {
    let mut p = Presentation::new(|| None);
    let start = Instant::now();
    p.receive(Output::Metadata(1, metadata()), start);
    p.receive(Output::Frame(0, video(0.)), start);
    let first = p.present(start);
    assert_eq!(names(&first), ["loadedmetadata", "loadeddata", "canplay"]);
    assert_eq!(first.next, None);
    p.play();
    assert_eq!(names(&p.present(start)), ["play", "playing"]);
    let now = start + Duration::from_millis(30);
    p.pause(now);
    assert_eq!(names(&p.present(now)), ["timeupdate", "pause"]);
    p.advance(now + Duration::from_secs(5));
    assert_eq!(p.state.current_time, 0.03);
    p.seek(2.);
    p.seek(15.);
    p.receive(Output::Frame(0, video(1.)), now);
    p.receive(Output::Frame(1, video(2.)), now);
    p.receive(Output::Eof(1), now);
    assert!(p.present(now).frame.is_none());
    assert!(p.state.seeking);
    p.receive(Output::Frame(2, video(15.)), now);
    let update = p.present(now);
    assert_eq!(names(&update), ["timeupdate", "seeked", "canplay"]);
    assert_eq!(update.frame.unwrap().pts, 15.);
    assert!(!p.state.seeking);
}

#[test]
fn starvation_holds_last_image_and_late_pictures_are_skipped() {
    let mut p = Presentation::new(|| None);
    let start = Instant::now();
    p.receive(
        Output::Metadata(
            0,
            MediaInfo {
                audio: None,
                ..metadata()
            },
        ),
        start,
    );
    p.receive(Output::Frame(0, video(0.)), start);
    p.play();
    assert!(p.present(start).frame.is_some());
    p.receive(Output::Frame(0, video(0.03)), start);
    let now = start + Duration::from_millis(200);
    p.advance(now);
    let stalled = p.present(now);
    assert!(stalled.frame.is_none());
    assert_eq!(names(&stalled), ["timeupdate", "waiting"]);
    p.advance(now + Duration::from_secs(1));
    assert_eq!(p.state.current_time, 0.2);
    p.receive(Output::Frame(0, video(0.19)), now);
    let resumed = p.present(now);
    assert!(resumed.frame.is_some());
    assert_eq!(names(&resumed), ["canplay", "playing"]);
}

struct Fake {
    at: u32,
    dropped: std::sync::mpsc::Sender<()>,
    panic: bool,
}
impl Drop for Fake {
    fn drop(&mut self) {
        let _ = self.dropped.send(());
    }
}
impl MediaDecoder for Fake {
    fn open(_: Arc<dyn MediaSource>, _: Arc<AtomicBool>) -> Result<Self, MediaError> {
        unreachable!()
    }
    fn info(&self) -> MediaInfo {
        MediaInfo {
            audio: None,
            ..metadata()
        }
    }
    fn next_frame(&mut self) -> Result<Option<DecodedFrame>, MediaError> {
        assert!(!self.panic, "decoder fault injection");
        if self.at == 1800 {
            return Ok(None);
        }
        let frame = video(self.at as f64 / 30.);
        self.at += 1;
        Ok(Some(frame))
    }
    fn seek(&mut self, t: f64) -> Result<(), MediaError> {
        self.at = (t * 30.) as u32;
        Ok(())
    }
}

fn until(session: &mut MediaSession, predicate: impl Fn(&MediaUpdate) -> bool) {
    let start = Instant::now();
    loop {
        let update = session.poll(Instant::now());
        if predicate(&update) {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "timed out: {:?}",
            session.state()
        );
        std::thread::yield_now();
    }
}

#[test]
fn threaded_pause_seek_cancellation_and_panic_cleanup() {
    for panic in [false, true] {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut session = MediaSession::start(
            move |_| {
                Ok((
                    1,
                    Fake {
                        at: 0,
                        dropped: tx,
                        panic,
                    },
                ))
            },
            || None,
        )
        .unwrap();
        if panic {
            until(&mut session, |u| names(u).contains(&"error"));
            assert_eq!(session.state().error, Some(MediaError::Worker));
        } else {
            until(&mut session, |u| u.frame.is_some());
            session.play();
            until(&mut session, |u| names(u).contains(&"playing"));
            session.pause(Instant::now());
            for n in 1..25 {
                session.seek(n as f64);
            }
            until(&mut session, |u| {
                u.frame.as_ref().is_some_and(|p| p.pts == 24.)
            });
            assert!(session.state().paused);
            session.play();
        }
        drop(session);
        rx.recv_timeout(Duration::from_secs(2))
            .expect("decoder not released");
    }
}

#[test]
fn audio_only_end_replay_and_backpressure() {
    let mut p = Presentation::new(|| Some(Box::new(NoopAudioSink::default())));
    let t = Instant::now();
    p.receive(
        Output::Metadata(
            0,
            MediaInfo {
                duration: 1.,
                video: None,
                ..metadata()
            },
        ),
        t,
    );
    p.receive(Output::Frame(0, audio(0.)), t);
    assert_eq!(
        names(&p.present(t)),
        ["loadedmetadata", "loadeddata", "canplay"]
    );
    p.play();
    p.present(t);
    for n in 1..30 {
        p.receive(Output::Frame(0, audio(n as f64 / 30.)), t);
    }
    p.receive(Output::Eof(0), t);
    let end = t + Duration::from_secs(1);
    p.advance(end);
    assert_eq!(names(&p.present(end)), ["timeupdate", "pause", "ended"]);
    p.seek(0.);
    p.play();
    p.receive(Output::Frame(1, audio(0.)), end);
    assert!(names(&p.present(end)).contains(&"playing"));
    assert!(!p.state.ended);
    p.receive(Output::Frame(1, audio(2.)), end);
    assert!(!p.capacity());
    p.seek(0.8);
    assert!(p.capacity());
}

#[test]
fn seeking_before_metadata_clamps_at_end_and_bad_input_emits_one_error() {
    let now = Instant::now();
    let mut p = Presentation::new(|| None);
    p.seek(600.);
    p.receive(Output::Metadata(0, metadata()), now);
    p.receive(Output::Eof(1), now);
    let update = p.present(now);
    assert!(names(&update).contains(&"seeked"));
    assert!(p.state.ended && !p.state.seeking);
    assert_eq!(p.state.current_time, 60.);
    let mut p = Presentation::new(|| None);
    p.receive(Output::Metadata(0, metadata()), now);
    p.receive(Output::Eof(0), now);
    assert_eq!(names(&p.present(now)), ["loadedmetadata", "error"]);
    assert_eq!(p.state.error, Some(MediaError::Decode));
    assert!(p.present(now).events.is_empty());
}

#[test]
fn looping_rewinds_without_pausing_or_firing_ended() {
    let mut p = Presentation::new(|| None);
    p.looped = true;
    let start = Instant::now();
    p.receive(Output::Metadata(0, metadata()), start);
    p.receive(Output::Frame(0, video(0.)), start);
    p.play();
    p.present(start);
    let end = start + Duration::from_secs(60);
    p.receive(Output::Eof(0), end);
    p.advance(end);
    let update = p.present(end);
    assert!(names(&update).contains(&"seeking"));
    assert!(!names(&update).contains(&"ended"));
    assert!(!names(&update).contains(&"pause"));
    assert!(p.state.seeking && !p.state.paused);
    assert_eq!(p.generation, 1);
    assert_eq!(p.state.current_time, 0.);
    assert!(update.next.is_some());
}
