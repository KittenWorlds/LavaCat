//! Duplex stdio on a private child. Commands and replies are fixed-size-bounded
//! postcard records. Picture/PCM payloads follow the validated header directly.
use super::*;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{atomic::Ordering, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const ABI: u16 = 1;
const HEADER: usize = 128;
const MAX_READ: usize = 64 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Serialize, Deserialize, Debug, PartialEq)]
enum Message {
    Open { abi: u16, length: u64 },
    Metadata(MediaInfo),
    Next,
    Video(f64),
    Audio(f64, u32),
    Eof,
    Seek(f64),
    Ready,
    Read(u64, u32),
    Data(u32),
    Fail(MediaError),
}

fn write(out: &mut impl Write, msg: Message, data: &[u8]) -> Result<(), MediaError> {
    let mut buf = [0; HEADER];
    let bytes = postcard::to_slice(&msg, &mut buf).map_err(|_| MediaError::Worker)?;
    out.write_all(&[bytes.len() as u8])
        .and_then(|_| out.write_all(bytes))
        .and_then(|_| out.write_all(data))
        .and_then(|_| out.flush())
        .map_err(|_| MediaError::Worker)
}

fn read(input: &mut impl Read) -> Result<Message, MediaError> {
    let mut buf = [0; HEADER];
    let mut size = [0];
    input
        .read_exact(&mut size)
        .map_err(|_| MediaError::Worker)?;
    let record = buf.get_mut(..size[0] as usize).ok_or(MediaError::Worker)?;
    input.read_exact(record).map_err(|_| MediaError::Worker)?;
    let (message, rest) =
        postcard::take_from_bytes::<Message>(record).map_err(|_| MediaError::Worker)?;
    if !rest.is_empty() {
        return Err(MediaError::Worker);
    }
    match message {
        Message::Fail(e) => Err(e),
        _ => Ok(message),
    }
}

struct Remote(u64);

impl MediaSource for Remote {
    fn len(&self) -> u64 {
        self.0
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, MediaError> {
        if offset == self.len() || buf.is_empty() {
            return Ok(0);
        }
        let length = MAX_READ
            .min(buf.len())
            .min(self.len().checked_sub(offset).ok_or(MediaError::Decode)? as usize);
        let mut input = io::stdin().lock();
        write(
            &mut io::stdout().lock(),
            Message::Read(offset, length as u32),
            &[],
        )?;
        let Message::Data(n) = read(&mut input)? else {
            return Err(MediaError::Worker);
        };
        if n as usize > length {
            return Err(MediaError::Worker);
        }
        input
            .read_exact(&mut buf[..n as usize])
            .map_err(|_| MediaError::Worker)?;
        Ok(n as usize)
    }
}

/// Entry point for the trusted sibling executable. The browser provides a
/// read-only, bounded source, never a path, URL, device or native pointer.
pub fn serve_decoder<D: MediaDecoder>() {
    let send = |m, data: &[u8]| write(&mut io::stdout().lock(), m, data);
    let run = || {
        let Message::Open { abi: ABI, length } = read(&mut io::stdin().lock())? else {
            return Err(MediaError::Worker);
        };
        if length == 0 || length > MAX_MEDIA_BODY_BYTES as u64 {
            return Err(MediaError::Budget);
        }
        let mut decoder = D::open(Arc::new(Remote(length)), Arc::default())?;
        decoder.info().validate()?;
        send(Message::Metadata(decoder.info()), &[])?;
        loop {
            let command = read(&mut io::stdin().lock())?;
            match command {
                Message::Next => match decoder.next_frame()? {
                    Some(DecodedFrame::Video(p)) => send(Message::Video(p.pts), &p.data)?,
                    Some(DecodedFrame::Audio(p)) => send(
                        Message::Audio(p.pts, p.data.len() as u32),
                        bytemuck::cast_slice(&p.data),
                    )?,
                    None => send(Message::Eof, &[])?,
                },
                Message::Seek(t) => {
                    decoder.seek(t)?;
                    send(Message::Ready, &[])?;
                }
                _ => return Err(MediaError::Worker),
            }
        }
    };
    let Err(error): Result<(), _> = run() else {
        return;
    };
    let _ = send(Message::Fail(error), &[]);
}

// A separate owner can terminate a stalled native call even while the
// decoder thread is blocked in read_exact. Paused decoders have no deadline.
struct Watch {
    active: Option<mpsc::Sender<bool>>,
    join: Option<JoinHandle<()>>,
}

fn reap(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

impl Watch {
    fn new(child: Child, cancel: Arc<AtomicBool>) -> Result<Self, MediaError> {
        let (tx, rx) = mpsc::channel::<bool>();
        // On thread creation failure, dropping the task must also reap the child.
        struct Owned(Child);
        impl Drop for Owned {
            fn drop(&mut self) {
                reap(&mut self.0);
            }
        }
        let child = Owned(child);
        let join = thread::Builder::new()
            .name("media-guard".into())
            .spawn(move || {
                let mut child = child;
                let mut since: Option<Instant> = None;
                while !cancel.load(Ordering::Acquire)
                    && since.is_none_or(|t| t.elapsed() < REQUEST_TIMEOUT)
                {
                    match rx.recv_timeout(Duration::from_millis(50)) {
                        Ok(active) => since = active.then(Instant::now),
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            if !matches!(child.0.try_wait(), Ok(None)) {
                                break;
                            }
                        }
                    }
                }
            })
            .map_err(|_| MediaError::Worker)?;
        Ok(Self {
            active: Some(tx),
            join: Some(join),
        })
    }

    fn arm(&self, armed: bool) -> Result<(), MediaError> {
        self.active
            .as_ref()
            .ok_or(MediaError::Worker)?
            .send(armed)
            .map_err(|_| MediaError::Worker)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.active.take();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

/// Default decoder client. The executable is selected by the embedder from
/// its installation directory. The document cannot choose a path or arguments.
pub struct WorkerDecoder {
    watch: Watch,
    source: Arc<dyn MediaSource>,
    input: ChildStdout,
    output: ChildStdin,
    info: Option<MediaInfo>,
}

impl WorkerDecoder {
    /// Use a trusted installation path. For ordinary playback use `open`.
    pub fn open_at(
        path: &Path,
        source: Arc<dyn MediaSource>,
        cancel: Arc<AtomicBool>,
    ) -> Result<Self, MediaError> {
        let length = source.len();
        if cancel.load(Ordering::Acquire) {
            return Err(MediaError::Aborted);
        }
        if length == 0 {
            return Err(MediaError::Decode);
        }
        if length > MAX_MEDIA_BODY_BYTES as u64 {
            return Err(MediaError::Budget);
        }
        let mut command = Command::new(path);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| MediaError::Unavailable)?;
        let (Some(input), Some(output)) = (child.stdout.take(), child.stdin.take()) else {
            reap(&mut child);
            return Err(MediaError::Worker);
        };
        let mut client = Self {
            watch: Watch::new(child, cancel)?,
            source,
            input,
            output,
            info: None,
        };
        let Message::Metadata(info) = client.request(Message::Open { abi: ABI, length })? else {
            return Err(MediaError::Worker);
        };
        info.validate()?;
        client.info = Some(info);
        client.watch.arm(false)?;
        Ok(client)
    }

    fn request(&mut self, msg: Message) -> Result<Message, MediaError> {
        self.watch.arm(true)?;
        write(&mut self.output, msg, &[])?;
        let mut buf = [0; MAX_READ];
        // Limit native byte requests independently of the wall-clock watchdog.
        for _ in 0..4096 {
            match read(&mut self.input)? {
                Message::Read(offset, n) => {
                    if n == 0
                        || n as usize > MAX_READ
                        || offset >= self.source.len()
                        || n as u64 > self.source.len() - offset
                    {
                        return Err(MediaError::Worker);
                    }
                    let count = self.source.read_at(offset, &mut buf[..n as usize])?;
                    if count == 0 || count > n as usize {
                        return Err(MediaError::Network);
                    }
                    write(&mut self.output, Message::Data(count as u32), &buf[..count])?;
                }
                other => return Ok(other),
            }
        }
        Err(MediaError::Budget)
    }
}

impl MediaDecoder for WorkerDecoder {
    fn open(source: Arc<dyn MediaSource>, cancel: Arc<AtomicBool>) -> Result<Self, MediaError> {
        let path = std::env::current_exe()
            .map_err(|_| MediaError::Unavailable)?
            .with_file_name(format!(
                "lavacat-media-decoder{}",
                std::env::consts::EXE_SUFFIX
            ));
        Self::open_at(&path, source, cancel)
    }

    fn info(&self) -> MediaInfo {
        self.info
            .expect("metadata validated before returning from open")
    }

    fn next_frame(&mut self) -> Result<Option<DecodedFrame>, MediaError> {
        let info = self.info();
        let result = match self.request(Message::Next)? {
            Message::Eof => None,
            Message::Video(pts) if (0.0..=info.duration + 1.).contains(&pts) => {
                let spec = info.video.ok_or(MediaError::Worker)?;
                let mut data = vec![0; spec.rgba_bytes()?];
                self.input
                    .read_exact(&mut data)
                    .map_err(|_| MediaError::Worker)?;
                Some(DecodedFrame::Video(VideoFrame {
                    width: spec.width,
                    height: spec.height,
                    pts,
                    data,
                }))
            }
            Message::Audio(pts, n)
                if (0.0..=info.duration + 1.).contains(&pts)
                    && info.audio.is_some()
                    && n > 0
                    && n % 2 == 0
                    && n as usize <= MAX_SAMPLES * 2 =>
            {
                let mut data = vec![0f32; n as usize];
                self.input
                    .read_exact(bytemuck::cast_slice_mut(&mut data))
                    .map_err(|_| MediaError::Worker)?;
                for sample in &mut data {
                    *sample = if sample.is_finite() {
                        sample.clamp(-1., 1.)
                    } else {
                        0.
                    };
                }
                Some(DecodedFrame::Audio(AudioFrame {
                    pts,
                    data,
                    rate: SAMPLE_RATE,
                    channels: 2,
                }))
            }
            _ => return Err(MediaError::Worker),
        };
        self.watch.arm(false)?;
        Ok(result)
    }

    fn seek(&mut self, seconds: f64) -> Result<(), MediaError> {
        if !(0.0..=self.info().duration).contains(&seconds) {
            return Err(MediaError::Decode);
        }
        if self.request(Message::Seek(seconds))? != Message::Ready {
            return Err(MediaError::Worker);
        }
        self.watch.arm(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn malformed_headers_and_trailing_data_fail_closed() {
        for bytes in [&[255][..], &[], &[0], &[2, 2, 0], &[1, 254]] {
            assert_eq!(read(&mut &*bytes), Err(MediaError::Worker));
        }
        let mut data = Vec::new();
        write(&mut data, Message::Read(100, 5), &[7]).unwrap();
        let mut input = &data[..];
        assert_eq!(read(&mut input), Ok(Message::Read(100, 5)));
        assert_eq!(input, &[7]);
    }

    #[test]
    fn absent_worker_and_cancel_are_recoverable() {
        let src = Arc::new(BytesSource::new(vec![1]).unwrap());
        let path = Path::new("/invalid/lavacat-missing-decoder");
        assert_eq!(
            WorkerDecoder::open_at(path, src.clone(), Arc::default()).err(),
            Some(MediaError::Unavailable)
        );
        assert_eq!(
            WorkerDecoder::open_at(path, src, Arc::new(AtomicBool::new(true))).err(),
            Some(MediaError::Aborted)
        );
    }
}
