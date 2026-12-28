//! Linux page isolation. Only a dedicated, trusted service process may
//! enter the namespaces. The browser never changes its own privileges.
#![cfg(target_os = "linux")]
#![deny(unsafe_op_in_unsafe_fn)]

use std::{
    fs, io,
    os::{
        fd::AsRawFd,
        unix::{fs::OpenOptionsExt, process::CommandExt},
    },
    process::{Child, Command, Stdio},
};

#[cfg(all(
    target_pointer_width = "64",
    target_endian = "little",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod filter;

/// Request a disposable supervisor. Browser-supplied, never an HTML option.
pub const SUPERVISE: &str = "--linux-sandbox";
/// Private second stage, created only by the supervisor.
pub const PAGE: &str = "--linux-page-init";
/// Runtime-only capability. An installed manifest is not proof of enforcement.
pub const ENFORCED: &str = "linux-isolated-v1";

/// Categorical errors only. No host paths, page bytes or environment data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Required OS primitive unavailable.
    Unsupported,
    /// The kernel refused a namespace request.
    Namespace,
    /// The procfs link was unavailable. Record only the category and errno.
    NamespaceRead {
        /// Fixed kernel namespace type.
        kind: &'static str,
        /// Whether unshare had already succeeded.
        after: bool,
        /// Numeric OS error, zero when unavailable.
        errno: i32,
    },
    /// The link did not identify a fresh namespace of the expected type.
    NamespaceIdentity(&'static str),
    /// Process identity or a live confinement check failed.
    Verification,
    /// A hard or soft limit could not be enforced.
    Limits,
    /// Could not pin the running image before the namespace transition.
    Image(i32),
    /// Child setup or execution failed before the application entry point.
    Spawn(i32),
    /// The isolated page stopped before successful completion.
    ChildExit(Option<i32>),
    /// Could not supervise or reap the child.
    Launch,
    /// Installation or a live negative check failed.
    Filter,
}

const NAMESPACES: [&str; 3] = ["user", "mnt", "net"];

// namespaces(7) exposes these as e.g. mnt:[4026531841]. Read the
// kernel's identifier directly, without following the link into nsfs.
fn namespace_id(kind: &'static str, link: &std::path::Path) -> Result<u64, Error> {
    link.to_str()
        .and_then(|s| s.strip_prefix(kind))
        .and_then(|s| s.strip_prefix(":["))
        .and_then(|s| s.strip_suffix(']'))
        .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse().ok())
        .filter(|&id| id != 0)
        .ok_or(Error::NamespaceIdentity(kind))
}

fn namespace_ids(after: bool) -> Result<[u64; 3], Error> {
    let mut ids = [0; 3];
    for (id, kind) in ids.iter_mut().zip(NAMESPACES) {
        let link =
            fs::read_link(format!("/proc/self/ns/{kind}")).map_err(|err| Error::NamespaceRead {
                kind,
                after,
                errno: err.raw_os_error().unwrap_or(0),
            })?;
        *id = namespace_id(kind, &link)?;
    }
    Ok(ids)
}

/// Build the browser's command without inheriting secrets or user profiles.
/// The installed path must already have been verified by the controller.
pub fn command(path: &std::path::Path) -> Command {
    let mut cmd = Command::new(path);
    cmd.args(["--lavacat-jsrunner", SUPERVISE])
        .env_clear()
        // EOF tells the supervisor to kill and reap even a stuck page.
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    cmd
}

fn limits() -> Result<(), Error> {
    // Includes read-only mapped fonts, engine arenas, worker stacks and IPC
    // frames. Address space is a hard bound, not a measurement of resident RAM.
    for (resource, cap) in [
        (libc::RLIMIT_AS, 2 * 1024 * 1024 * 1024_u64 as libc::rlim_t),
        (libc::RLIMIT_CPU, 60),
        (libc::RLIMIT_NOFILE, 256),
        (libc::RLIMIT_CORE, 0),
    ] {
        let mut actual = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: all pointers reference live stack values. Only lower the
        // disposable launcher's limits. Read back both before starting a page.
        unsafe {
            if libc::getrlimit(resource, &mut actual) != 0 {
                return Err(Error::Limits);
            }
            let cap = cap.min(actual.rlim_cur).min(actual.rlim_max);
            let wanted = libc::rlimit {
                rlim_cur: cap,
                rlim_max: cap,
            };
            if libc::setrlimit(resource, &wanted) != 0
                || libc::getrlimit(resource, &mut actual) != 0
                || actual.rlim_cur != cap
                || actual.rlim_max != cap
            {
                return Err(Error::Limits);
            }
        }
    }
    Ok(())
}

/// Run in a fresh single-threaded **supervisor** before IPC bootstrap. Linux
/// unshare(2) applies CLONE_NEWPID only to the first child, hence the re-exec.
/// No host mount, UID map or system setting is changed. The controller
/// keeps the stdin pipe open for the service lifetime.
///
/// # Errors
/// Any failed isolation step, launch failure or unsuccessful exit is fatal.
pub fn supervise() -> Result<(), Error> {
    // Pin the exact image while still in the original mount namespace.
    // O_PATH holds no read capability. The descriptor closes on successful
    // exec. No pathname lookup or second installation check in the child.
    let image = fs::File::options()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_CLOEXEC)
        .open("/proc/self/exe")
        .map_err(|err| Error::Image(err.raw_os_error().unwrap_or(0)))?;
    let before = namespace_ids(false)?;
    let flags = libc::CLONE_NEWUSER | libc::CLONE_NEWNS | libc::CLONE_NEWPID | libc::CLONE_NEWNET;
    // SAFETY: unshare takes only flags and affects this disposable process.
    // The kernel requires a single thread for CLONE_NEWUSER.
    if unsafe { libc::unshare(flags) } != 0 {
        return Err(Error::Namespace);
    }
    let after = namespace_ids(true)?;
    for ((old, new), kind) in before.into_iter().zip(after).zip(NAMESPACES) {
        if old == new {
            return Err(Error::NamespaceIdentity(kind));
        }
    }
    limits()?;
    let stage = std::ffi::CString::new(PAGE).map_err(|_| Error::Launch)?;
    // Command supplies the stdio setup, exec-error channel and Child reaper.
    // The pre-exec hook always replaces the image or returns an error. There
    // is no fallback to the nominal path or to a less restricted service.
    let mut cmd = Command::new("/proc/self/exe");
    cmd.env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::null());
    // SAFETY: after fork, perform only direct system calls and capture errno.
    // CLOEXEC preserves Rust's exec error pipe until exec and removes all other
    // inherited non-stdio handles before the trusted page entry runs.
    unsafe {
        cmd.pre_exec(move || {
            if libc::syscall(
                libc::SYS_close_range,
                3_u32,
                u32::MAX,
                libc::CLOSE_RANGE_CLOEXEC,
            ) != 0
                || libc::prctl(
                    libc::PR_SET_PDEATHSIG,
                    libc::SIGKILL as libc::c_ulong,
                    0_usize,
                    0_usize,
                    0_usize,
                ) != 0
                || libc::prctl(
                    libc::PR_SET_NO_NEW_PRIVS,
                    1_usize,
                    0_usize,
                    0_usize,
                    0_usize,
                ) != 0
            {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: image and stage are owned by the closure. Both pointer
            // vectors contain live NUL-terminated strings, followed by NULL.
            // Linux checks execute permission on the pinned ELF file and
            // closes all CLOEXEC descriptors when installing the new image.
            let args = [
                c"lavacat-page".as_ptr(),
                c"--lavacat-jsrunner".as_ptr(),
                stage.as_ptr(),
                std::ptr::null(),
            ];
            let env = [
                c"HOME=/nonexistent".as_ptr(),
                c"XDG_CONFIG_HOME=/nonexistent".as_ptr(),
                c"XDG_DATA_HOME=/nonexistent".as_ptr(),
                c"XDG_CACHE_HOME=/nonexistent".as_ptr(),
                std::ptr::null(),
            ];
            libc::syscall(
                libc::SYS_execveat,
                image.as_raw_fd(),
                c"".as_ptr(),
                args.as_ptr(),
                env.as_ptr(),
                libc::AT_EMPTY_PATH,
            );
            Err(io::Error::last_os_error())
        });
    }
    let mut child = cmd
        .spawn()
        .map_err(|err| Error::Spawn(err.raw_os_error().unwrap_or(0)))?;
    drop(cmd);
    let result = wait_for_page(&mut child);
    // Reap the PID-namespace init ourselves. A host container's PID 1
    // might never reap orphans. The page has no copy of this control pipe.
    let _ = child.kill();
    child.wait().map_err(|_| Error::Launch)?;
    result
}

fn wait_for_page(child: &mut Child) -> Result<(), Error> {
    let mut control = libc::pollfd {
        fd: libc::STDIN_FILENO,
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        if let Some(status) = child.try_wait().map_err(|_| Error::Launch)? {
            return status
                .success()
                .then_some(())
                .ok_or(Error::ChildExit(status.code()));
        }
        // SAFETY: one live pollfd. Any input, EOF or hang-up closes the
        // controller's lease. Periodically check for an early page exit too.
        match unsafe { libc::poll(&mut control, 1, 200) } {
            0 => continue,
            -1 if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted => continue,
            -1 => return Err(Error::Launch),
            _ => return Ok(()),
        }
    }
}

/// Close the page lease. Give the supervisor a bounded opportunity to reap
/// the page before falling back to killing the supervisor (PR_SET_PDEATHSIG).
pub fn stop(supervisor: &mut Child) {
    supervisor.stdin.take();
    let end = std::time::Instant::now() + std::time::Duration::from_millis(500);
    while std::time::Instant::now() < end {
        match supervisor.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(2)),
            Err(_) => break,
        }
    }
    let _ = supervisor.kill();
    let _ = supervisor.wait();
}

/// Irreversibly seal the **page process** before its first service thread.
/// Bootstrap IPC and the system font cache must already exist. The returned
/// capability contains only a PID hint for independent browser verification.
///
/// # Errors
/// Refuse to send the controller a ready signal if any check fails.
#[cfg(all(
    target_pointer_width = "64",
    target_endian = "little",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub fn seal() -> Result<String, Error> {
    limits()?;
    // The host-visible pid is a lookup hint. Linux need not enable
    // CONFIG_CHECKPOINT_RESTORE or expose /proc/.../task/.../children.
    let status = fs::read_to_string("/proc/self/status").map_err(|_| Error::Verification)?;
    let pid: u32 = field(&status, "NSpid:")
        .and_then(|s| s.split_whitespace().next())
        .and_then(|s| s.parse().ok())
        .ok_or(Error::Verification)?;
    filter::seal()?;
    Ok(format!("{ENFORCED}:{pid}"))
}

/// Unsupported ABIs fail closed.
#[cfg(not(all(
    target_pointer_width = "64",
    target_endian = "little",
    any(target_arch = "x86_64", target_arch = "aarch64")
)))]
pub fn seal() -> Result<String, Error> {
    Err(Error::Unsupported)
}

/// Verify the supervised page PID and kernel state from the browser's procfs.
/// The service must still be alive when this is called.
///
/// # Errors
/// Missing or ambiguous child identity and incomplete confinement fail closed.
pub fn verified_pid(supervisor: u32, capabilities: &[String]) -> Result<u32, Error> {
    let mut hints = capabilities.iter().filter_map(|c| c.strip_prefix(ENFORCED));
    let pid: u32 = hints
        .next()
        .and_then(|s| s.strip_prefix(':'))
        .and_then(|s| s.parse().ok())
        .ok_or(Error::Verification)?;
    if pid == 0 || pid == supervisor || hints.next().is_some() {
        return Err(Error::Verification);
    }
    let status =
        fs::read_to_string(format!("/proc/{pid}/status")).map_err(|_| Error::Verification)?;
    let parent = fs::read_to_string(format!("/proc/{supervisor}/status"))
        .map_err(|_| Error::Verification)?;
    let inherited = filters(&parent).ok_or(Error::Verification)?;
    if !confined(&status, pid, supervisor, inherited) {
        return Err(Error::Verification);
    }
    Ok(pid)
}

fn field<'a>(status: &'a str, name: &str) -> Option<&'a str> {
    status
        .lines()
        .find_map(|line| line.strip_prefix(name))
        .map(str::trim)
}

fn filters(status: &str) -> Option<u32> {
    field(status, "Seccomp_filters:")?.parse().ok()
}

fn confined(status: &str, pid: u32, supervisor: u32, inherited: u32) -> bool {
    let field = |name: &str| field(status, name);
    field("PPid:").and_then(|s| s.parse::<u32>().ok()) == Some(supervisor)
        && field("NSpid:").is_some_and(|s| {
            let mut names = s.split_whitespace();
            names.next().and_then(|id| id.parse::<u32>().ok()) == Some(pid)
                && names.next_back() == Some("1")
        })
        && field("Seccomp:") == Some("2")
        && field("NoNewPrivs:") == Some("1")
        && filters(status).is_some_and(|count| count > inherited)
        && ["CapEff:", "CapPrm:", "CapAmb:"]
            .iter()
            .all(|name| field(name).and_then(|s| u64::from_str_radix(s, 16).ok()) == Some(0))
}
#[cfg(test)]
mod tests {
    use super::{Error, confined, verified_pid};

    #[test]
    fn accepts_only_kernel_namespace_links_of_the_expected_type() {
        use std::path::Path;
        let id = |link: &str| super::namespace_id("mnt", Path::new(link));
        assert_eq!(id("mnt:[4026531841]"), Ok(4026531841));
        for s in [
            "",
            "mnt:[]",
            "mnt:[0]",
            "mnt:[+42]",
            "user:[42]",
            "mnt:[42]/x",
            "mnt:[18446744073709551616]",
        ] {
            assert_eq!(id(s), Err(Error::NamespaceIdentity("mnt")));
        }
    }

    #[test]
    fn refuses_empty_ambiguous_and_stale_pid_claims() {
        for claims in [
            vec![],
            vec!["linux-isolated-v1"],
            vec!["linux-isolated-v1:0"],
            vec!["linux-isolated-v1:10"],
            vec!["linux-isolated-v1:../../self"],
            vec!["linux-isolated-v1:20", "linux-isolated-v1:21"],
            vec!["linux-isolated-v1:4294967295"],
        ] {
            let claims: Vec<_> = claims.iter().map(|s| s.to_string()).collect();
            assert_eq!(verified_pid(10, &claims), Err(Error::Verification));
        }
    }

    #[test]
    fn rejects_missing_kernel_evidence_and_mismatched_identity() {
        let status = "PPid:\t200\nNSpid:\t301 1\nSeccomp:\t2\nNoNewPrivs:\t1\nCapEff:\t0000000000000000\nCapPrm:\t0\nCapAmb:\t0\nSeccomp_filters:\t3\n";
        assert!(confined(status, 301, 200, 2));
        assert!(!confined(status, 301, 200, 3));
        assert!(!confined(status, 302, 200, 2));
        assert!(!confined(status, 301, 201, 2));
        for line in status.lines() {
            assert!(!confined(&status.replace(line, ""), 301, 200, 2));
        }
        for (old, new) in [
            ("301 1", "301"),
            ("301 1", "301 2"),
            ("0000", "0001"),
            ("Seccomp:\t2", "Seccomp:\t0"),
            ("NoNewPrivs:\t1", "NoNewPrivs:\t0"),
        ] {
            assert!(!confined(&status.replace(old, new), 301, 200, 2));
        }
    }
}
