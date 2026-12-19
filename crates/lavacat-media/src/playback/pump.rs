//! One owner per decoder. No blocking receives or joins on the window thread.
use crate::{DecodedFrame, MediaDecoder, MediaError, MediaInfo};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread::{self, JoinHandle},
};

const MAX_WORKERS: usize = 8;
static WORKERS: AtomicUsize = AtomicUsize::new(0);

struct Permit;
impl Drop for Permit {
    fn drop(&mut self) {
        WORKERS.fetch_sub(1, Ordering::Release);
    }
}

pub(super) enum Output {
    Metadata(usize, MediaInfo),
    Frame(u64, DecodedFrame),
    Eof(u64),
    Failed(MediaError),
}

#[derive(Default, Clone, Copy)]
struct Command {
    playing: bool,
    generation: u64,
    target: f64,
}

pub(super) struct Pump {
    rx: Option<Receiver<Output>>,
    command: Arc<Mutex<Command>>,
    cancel: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Pump {
    pub fn start<D, F>(open: F) -> Result<Self, MediaError>
    where
        D: MediaDecoder,
        F: FnOnce(Arc<AtomicBool>) -> Result<(usize, D), MediaError> + Send + 'static,
    {
        let issued = WORKERS.fetch_add(1, Ordering::AcqRel);
        let permit = Permit;
        if issued >= MAX_WORKERS {
            return Err(MediaError::Budget);
        }
        let (tx, rx) = mpsc::sync_channel(3);
        let command = Arc::<Mutex<Command>>::default();
        let cancel = Arc::<AtomicBool>::default();
        let (control, stop) = (command.clone(), cancel.clone());
        let worker = thread::Builder::new()
            .name("media-demux".into())
            .spawn(move || {
                let _permit = permit;
                let run = || {
                    let (index, mut decoder) = open(stop.clone())?;
                    decoder.info().validate()?;
                    tx.send(Output::Metadata(index, decoder.info()))
                        .map_err(|_| MediaError::Aborted)?;
                    pump(&mut decoder, &tx, &control, &stop)
                };
                if let Err(error) =
                    catch_unwind(AssertUnwindSafe(run)).unwrap_or(Err(MediaError::Worker))
                {
                    let _ = tx.send(Output::Failed(error));
                }
            })
            .map_err(|_| MediaError::Worker)?;
        Ok(Self {
            rx: Some(rx),
            command,
            cancel,
            worker: Some(worker),
        })
    }

    pub fn update(&self, playing: bool, generation: u64, target: f64) {
        if let Ok(mut cmd) = self.command.lock() {
            *cmd = Command {
                playing,
                generation,
                target,
            };
        }
        if let Some(worker) = &self.worker {
            worker.thread().unpark();
        }
    }

    pub fn try_recv(&self) -> Option<Output> {
        match self.rx.as_ref()?.try_recv() {
            Ok(m) => Some(m),
            Err(mpsc::TryRecvError::Disconnected) => Some(Output::Failed(MediaError::Worker)),
            Err(mpsc::TryRecvError::Empty) => None,
        }
    }
}

impl Drop for Pump {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        self.rx.take(); // release a sender blocked by the three-frame cap
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            if worker.is_finished() {
                let _ = worker.join();
            }
            // A blocked read is bounded by the transport deadline. Its permit
            // stays charged until the thread and its child have actually exited.
        }
    }
}

fn pump<D: MediaDecoder>(
    decoder: &mut D,
    tx: &SyncSender<Output>,
    control: &Mutex<Command>,
    cancel: &AtomicBool,
) -> Result<(), MediaError> {
    let info = decoder.info();
    let (mut generation, mut eof, mut primed) = (0, false, false);
    loop {
        let cmd = *control.lock().map_err(|_| MediaError::Worker)?;
        if cancel.load(Ordering::Acquire) {
            return Ok(());
        }
        if generation != cmd.generation {
            generation = cmd.generation;
            decoder.seek(cmd.target.min(info.duration))?;
            primed = false;
            eof = false;
        }
        if eof || (!cmd.playing && primed) {
            thread::park();
            continue;
        }
        let output = match decoder.next_frame()? {
            Some(frame) => {
                if info.video.is_none() || matches!(frame, DecodedFrame::Video(_)) {
                    primed = true;
                }
                Output::Frame(generation, frame)
            }
            None => {
                eof = true;
                Output::Eof(generation)
            }
        };
        if tx.send(output).is_err() {
            return Ok(());
        }
    }
}
