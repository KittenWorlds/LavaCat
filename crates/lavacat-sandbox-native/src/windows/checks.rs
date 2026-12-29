//! A disposable workspace file and a local-only listener are the controls.
//! The helper sends a fixed protocol with OS codes, never paths or content.
use super::{HANDLE_CONTROL, SandboxError, Sid, section, token};
use crate::HANDLE_LIMIT;
use std::{
    ffi::OsStr,
    fs::File,
    io::{self, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    os::windows::{
        io::{AsHandle, AsRawHandle},
        process::CommandExt,
    },
    path::Path,
    process::Command,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{ERROR_ACCESS_DENIED, ERROR_CHILD_PROCESS_BLOCKED},
    Networking::WinSock::{WSAEACCES, WSAETIMEDOUT},
    System::Threading::{CREATE_NO_WINDOW, GetCurrentProcess},
};

const TIMEOUT: Duration = Duration::from_secs(2);

pub(super) struct Controls {
    pub(super) file: tempfile::NamedTempFile,
    listener: TcpListener,
    pub(super) port: u16,
}

impl Controls {
    pub(super) fn new() -> io::Result<Self> {
        let file = tempfile::NamedTempFile::new_in(std::env::current_dir()?)?;
        File::open(file.path())?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let controls = Self {
            file,
            listener,
            port: address.port(),
        };
        controls.verify()?;
        Ok(controls)
    }

    // Reject any queued connection from the child, and prove that the
    // same local endpoint is still reachable from the parent afterwards.
    pub(super) fn verify(&self) -> io::Result<()> {
        if !self
            .listener
            .accept()
            .is_err_and(|e| e.kind() == io::ErrorKind::WouldBlock)
        {
            return Err(io::Error::other("unexpected pending connection"));
        }
        let client = TcpStream::connect_timeout(&self.listener.local_addr()?, TIMEOUT)?;
        let (_, peer) = self.listener.accept()?;
        if peer != client.local_addr()? {
            return Err(io::Error::other("wrong control peer"));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Checks {
    pub(super) file: u32,
    pub(super) process: u32,
    pub(super) network: u32,
    pub(super) repeat: u32,
}

impl Checks {
    pub(super) fn parse(bytes: &[u8]) -> Result<Self, SandboxError> {
        let invalid = SandboxError::Protocol("child_report");
        let line = std::str::from_utf8(bytes)
            .map_err(|_| invalid)?
            .strip_suffix('\n')
            .ok_or(invalid)?;
        let mut parts = line.split(' ');
        if parts.next() != Some("probe-v5") || parts.next() != Some("ro") {
            return Err(invalid);
        }
        let mut number = || {
            parts
                .next()
                .and_then(|word| word.parse().ok())
                .ok_or(invalid)
        };
        let result = Self {
            file: number()?,
            process: number()?,
            network: number()?,
            repeat: number()?,
        };
        if parts.next().is_some() {
            return Err(invalid);
        }
        Ok(result)
    }

    // These are measurements only. The caller must also verify the actual
    // token, read back the loopback policy twice and test the listening peer.
    pub(super) fn observations(self) -> (bool, bool, bool) {
        (
            self.file == ERROR_ACCESS_DENIED,
            matches!(
                self.process,
                ERROR_ACCESS_DENIED | ERROR_CHILD_PROCESS_BLOCKED
            ),
            self.network == self.repeat
                && (self.network == WSAEACCES as u32 || self.network == WSAETIMEDOUT as u32),
        )
    }

    pub(super) fn timeouts(self) -> u8 {
        u8::from(self.network == WSAETIMEDOUT as u32) + u8::from(self.repeat == WSAETIMEDOUT as u32)
    }
}

fn error_code<T>(result: io::Result<T>) -> u32 {
    match result {
        Ok(_) => 0,
        Err(e) if e.kind() == io::ErrorKind::TimedOut => WSAETIMEDOUT as u32,
        Err(e) => e.raw_os_error().map_or(u32::MAX, |code| code as u32),
    }
}

// A separate, bounded control process holds duplicates of its existing
// report writer. It must be stopped by the parent long before this returns.
fn handle_control() -> io::Result<()> {
    let output = io::stdout();
    let mut handles = Vec::new();
    for _ in 0..=HANDLE_LIMIT {
        handles.push(output.as_handle().try_clone_to_owned()?);
    }
    std::thread::sleep(Duration::from_secs(3));
    Ok(())
}

fn check(file: &OsStr, port: u16) -> Option<Checks> {
    let sid = Sid::derive().ok()?;
    // SAFETY: GetCurrentProcess returns the process's borrowed pseudo-handle.
    token::verify(unsafe { GetCurrentProcess() }, &sid).ok()?;
    if std::env::var_os("LAVACAT_PROBE_SENTINEL").is_some() {
        return None;
    }
    // Only the trusted probe's dedicated stdin carries this inherited handle.
    section::verify(io::stdin().as_raw_handle()).ok()?;
    let file = error_code(File::open(Path::new(file)));
    let spawn = Command::new(std::env::current_exe().ok()?)
        .arg("--grandchild")
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
    let process = match spawn {
        Ok(mut child) => {
            let _ = child.kill();
            let _ = child.wait();
            0
        }
        Err(error) => error.raw_os_error().unwrap_or_default() as u32,
    };
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let network = error_code(TcpStream::connect_timeout(&address, TIMEOUT));
    Some(Checks {
        file,
        process,
        network,
        repeat: error_code(TcpStream::connect_timeout(&address, TIMEOUT)),
    })
}

pub(crate) fn child_self_check() -> bool {
    let mut args = std::env::args_os().skip(2);
    let Some(file) = args.next() else {
        return false;
    };
    if file == HANDLE_CONTROL && args.next().is_none() {
        let Ok(sid) = Sid::derive() else { return false };
        // SAFETY: the pseudo-handle refers only to the calling process.
        if token::verify(unsafe { GetCurrentProcess() }, &sid).is_ok() {
            let _ = handle_control();
        }
        return false;
    }
    let Some(port) = args.next().and_then(|n| n.to_str()?.parse().ok()) else {
        return false;
    };
    if args.next().is_some() || port == 0 {
        return false;
    }
    let Some(result) = check(&file, port) else {
        return false;
    };
    let Checks {
        file,
        process,
        network,
        repeat,
    } = result;
    writeln!(
        io::stdout().lock(),
        "probe-v5 ro {file} {process} {network} {repeat}"
    )
    .is_ok()
        && result.observations() == (true, true, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_consistent_observations_are_required() {
        for (code, count) in [(10060, 2), (10013, 0)] {
            let report =
                Checks::parse(format!("probe-v5 ro 5 367 {code} {code}\n").as_bytes()).unwrap();
            assert_eq!(report.observations(), (true, true, true));
            assert_eq!(report.timeouts(), count);
        }
        assert_eq!(error_code(Ok(())), 0);
        assert_eq!(
            error_code::<()>(Err(io::ErrorKind::TimedOut.into())),
            WSAETIMEDOUT as u32
        );
        for negative in [
            "probe-v5 ro 5 367 0 0\n",
            "probe-v5 ro 5 367 10060 0\n",
            "probe-v5 ro 5 367 10060 10013\n",
            "probe-v5 ro 5 367 10061 10061\n",
        ] {
            assert!(!Checks::parse(negative.as_bytes()).unwrap().observations().2);
        }
        assert_eq!(
            Checks::parse(b"probe-v5 ro 2 0 10061 1\n")
                .unwrap()
                .observations(),
            (false, false, false)
        );
        for bad in [
            "",
            "probe-v4 5 367 10060 10060\n",
            "probe-v5 5 367 10060 10060\n",
            "probe-v5 rw 5 367 10060 10060\n",
            "probe-v5 ro 5 367",
            "probe-v5 ro 5 5 10013 10013 extra\n",
            "probe-v5 ro 5 5 10013 10013\nprobe-v5 ro 0 0 0 0\n",
        ] {
            assert!(Checks::parse(bad.as_bytes()).is_err());
        }
    }

    #[test]
    fn any_connection_pending_from_another_client_invalidates_the_control() {
        let control = Controls::new().unwrap();
        let _peer =
            TcpStream::connect_timeout(&control.listener.local_addr().unwrap(), TIMEOUT).unwrap();
        assert!(control.verify().is_err());
    }
}
