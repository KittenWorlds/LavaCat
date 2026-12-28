//! A disposable workspace file and a local-only listener are the controls.
//! The helper sends a fixed protocol with OS codes, never paths or content.
use super::{SandboxError, Sid, token};
use std::{
    ffi::OsStr,
    fs::File,
    io::{self, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    os::windows::process::CommandExt,
    path::Path,
    process::Command,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{ERROR_ACCESS_DENIED, ERROR_CHILD_PROCESS_BLOCKED},
    Networking::WinSock::WSAEACCES,
    System::Threading::{CREATE_NO_WINDOW, GetCurrentProcess},
};

const TIMEOUT: Duration = Duration::from_secs(2);

pub(super) struct Controls {
    pub(super) file: tempfile::NamedTempFile,
    _listener: TcpListener,
    pub(super) port: u16,
}

impl Controls {
    pub(super) fn new() -> io::Result<Self> {
        let file = tempfile::NamedTempFile::new_in(std::env::current_dir()?)?;
        File::open(file.path())?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let connection = TcpStream::connect_timeout(&address, TIMEOUT)?;
        listener.accept()?;
        drop(connection);
        Ok(Self {
            file,
            _listener: listener,
            port: address.port(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Checks {
    pub(super) file: u32,
    pub(super) process: u32,
    pub(super) network: u32,
}

impl Checks {
    pub(super) fn parse(bytes: &[u8]) -> Result<Self, SandboxError> {
        let invalid = SandboxError::Protocol("child_report");
        let line = std::str::from_utf8(bytes)
            .map_err(|_| invalid)?
            .strip_suffix('\n')
            .ok_or(invalid)?;
        let mut parts = line.split(' ');
        if parts.next() != Some("probe-v2") {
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
        };
        if parts.next().is_some() {
            return Err(invalid);
        }
        Ok(result)
    }

    pub(super) fn denied(self) -> (bool, bool, bool) {
        (
            self.file == ERROR_ACCESS_DENIED,
            matches!(
                self.process,
                ERROR_ACCESS_DENIED | ERROR_CHILD_PROCESS_BLOCKED
            ),
            self.network == WSAEACCES as u32,
        )
    }
}

fn error_code<T>(result: io::Result<T>) -> u32 {
    result
        .err()
        .and_then(|err| err.raw_os_error())
        .unwrap_or_default() as u32
}

fn check(file: &OsStr, port: u16) -> Option<Checks> {
    let sid = Sid::derive().ok()?;
    // SAFETY: GetCurrentProcess returns the process's borrowed pseudo-handle.
    token::verify(unsafe { GetCurrentProcess() }, &sid).ok()?;
    if std::env::var_os("LAVACAT_PROBE_SENTINEL").is_some() {
        return None;
    }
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
    })
}

pub(crate) fn child_self_check() -> bool {
    let mut args = std::env::args_os().skip(2);
    let Some(file) = args.next() else {
        return false;
    };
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
    } = result;
    writeln!(io::stdout().lock(), "probe-v2 {file} {process} {network}").is_ok()
        && result.denied() == (true, true, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn require_exact_denials_and_a_single_well_formed_report() {
        assert_eq!(
            Checks::parse(b"probe-v2 5 367 10013\n").unwrap().denied(),
            (true, true, true)
        );
        assert_eq!(
            Checks::parse(b"probe-v2 5 5 10013\n").unwrap().denied(),
            (true, true, true)
        );
        assert_eq!(
            Checks::parse(b"probe-v2 2 0 10061\n").unwrap().denied(),
            (false, false, false)
        );
        for bad in [
            "",
            "probe-v2 5 367",
            "probe-v2 5 5 10013 extra\n",
            "probe-v2 5 5 10013\nprobe-v2 0 0 0\n",
        ] {
            assert!(Checks::parse(bad.as_bytes()).is_err());
        }
    }
}
