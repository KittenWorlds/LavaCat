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
    NetworkManagement::WindowsFirewall::{
        NETISO_ERROR_TYPE_INTERNET_CLIENT, NETISO_ERROR_TYPE_INTERNET_CLIENT_SERVER,
        NETISO_ERROR_TYPE_NONE, NETISO_ERROR_TYPE_PRIVATE_NETWORK,
        NetworkIsolationDiagnoseConnectFailureAndGetInfo,
    },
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
    pub(super) isolation: i32,
}

impl Checks {
    pub(super) fn parse(bytes: &[u8]) -> Result<Self, SandboxError> {
        let invalid = SandboxError::Protocol("child_report");
        let line = std::str::from_utf8(bytes)
            .map_err(|_| invalid)?
            .strip_suffix('\n')
            .ok_or(invalid)?;
        let mut parts = line.split(' ');
        if parts.next() != Some("probe-v3") {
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
            isolation: i32::try_from(number()?).map_err(|_| invalid)?,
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
            self.network == WSAEACCES as u32
                || (self.network == WSAETIMEDOUT as u32
                    && matches!(
                        self.isolation,
                        NETISO_ERROR_TYPE_PRIVATE_NETWORK
                            | NETISO_ERROR_TYPE_INTERNET_CLIENT
                            | NETISO_ERROR_TYPE_INTERNET_CLIENT_SERVER
                    )),
        )
    }
}

fn error_code<T>(result: io::Result<T>) -> u32 {
    match result {
        Ok(_) => 0,
        Err(e) if e.kind() == io::ErrorKind::TimedOut => WSAETIMEDOUT as u32,
        Err(e) => e.raw_os_error().map_or(u32::MAX, |code| code as u32),
    }
}

fn isolation_reason(network: u32) -> i32 {
    if network != WSAETIMEDOUT as u32 {
        return NETISO_ERROR_TYPE_NONE;
    }
    // Some Windows hosts silently drop the TCP SYN. A timeout on its own
    // never proves confinement. Ask Windows for a missing capability on
    // the exact IP literal probed. No enumeration or firewall changes.
    let mut reason = NETISO_ERROR_TYPE_NONE;
    let host = super::wide(OsStr::new("127.0.0.1"));
    // SAFETY: the server name is NUL terminated, reason is a valid output.
    let status =
        unsafe { NetworkIsolationDiagnoseConnectFailureAndGetInfo(host.as_ptr(), &mut reason) };
    if status == 0 {
        reason
    } else {
        NETISO_ERROR_TYPE_NONE
    }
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
        isolation: isolation_reason(network),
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
        isolation,
    } = result;
    writeln!(
        io::stdout().lock(),
        "probe-v3 {file} {process} {network} {isolation}"
    )
    .is_ok()
        && result.denied() == (true, true, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn require_exact_denials_and_a_single_well_formed_report() {
        assert_eq!(
            Checks::parse(b"probe-v3 5 367 10013 0\n").unwrap().denied(),
            (true, true, true)
        );
        assert_eq!(
            Checks::parse(b"probe-v3 5 5 10060 1\n").unwrap().denied(),
            (true, true, true)
        );
        assert_eq!(
            Checks::parse(b"probe-v3 2 0 10061 1\n").unwrap().denied(),
            (false, false, false)
        );
        assert_eq!(error_code(Ok(())), 0);
        assert_eq!(
            error_code::<()>(Err(io::ErrorKind::TimedOut.into())),
            WSAETIMEDOUT as u32
        );
        for negative in [
            "probe-v3 5 367 0 1\n",
            "probe-v3 5 367 10060 0\n",
            "probe-v3 5 367 10060 4\n",
        ] {
            assert!(!Checks::parse(negative.as_bytes()).unwrap().denied().2);
        }
        for bad in [
            "",
            "probe-v3 5 367 10013 0 extra\n",
            "probe-v3 5 367 10013 0\nprobe-v3 5 367 10013 0\n",
            "probe-v2 5 367",
            "probe-v2 5 5 10013 extra\n",
            "probe-v2 5 5 10013\nprobe-v2 0 0 0\n",
        ] {
            assert!(Checks::parse(bad.as_bytes()).is_err());
        }
    }
}
