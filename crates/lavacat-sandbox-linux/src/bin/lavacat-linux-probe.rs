//! Independent exercise of the same two stages used by the actual service.
#![forbid(unsafe_code)]
#[cfg(target_os = "linux")]
fn main() {
    use lavacat_sandbox_linux::{self as sandbox, Error};
    let arg = std::env::args_os().nth(2);
    if arg.as_deref() == Some(std::ffi::OsStr::new(sandbox::SUPERVISE)) {
        if !std::fs::symlink_metadata("/proc/self/fd/64")
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            eprintln!("unexpected inherited descriptor");
            std::process::exit(3);
        }
        match sandbox::supervise() {
            Ok(sandbox::Role::Page) => {}
            Ok(sandbox::Role::Finished) => return,
            Err(e) => {
                if e == Error::Namespace {
                    eprintln!("kernel denied namespaces");
                } else {
                    eprintln!("probe failed at {e:?}");
                }
                std::process::exit(2);
            }
        }
        if std::env::var_os("LAVACAT_PROBE_SENTINEL").is_some()
            || ["HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME"]
                .iter()
                .any(|key| {
                    std::env::var_os(key).as_deref() != Some(std::ffi::OsStr::new("/nonexistent"))
                })
        {
            std::process::exit(3);
        }
        // The probe alone can request a *lower* budget for a deterministic
        // kernel test. No service or controller interprets these test flags.
        use rustix::process::{Resource, Rlimit, setrlimit};
        let mode = std::env::args().nth(3);
        if let Some(resource) = match mode.as_deref() {
            Some("--limit-cpu") => Some(Resource::Cpu),
            Some("--limit-rss") => Some(Resource::Rss),
            _ => None,
        } {
            setrlimit(
                resource,
                Rlimit {
                    current: Some(1),
                    maximum: Some(1),
                },
            )
            .expect("lower probe budget");
        }
        let Ok(capability) = sandbox::seal() else {
            std::process::exit(1);
        };
        if std::thread::Builder::new()
            .stack_size(32 * 1024 * 1024)
            .spawn(|| {
                std::fs::File::open(".")
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied)
            })
            .ok()
            .and_then(|worker| worker.join().ok())
            != Some(true)
        {
            std::process::exit(1);
        }
        if mode.as_deref() == Some("--verify-budget") {
            use std::io::Write;
            println!("{capability}");
            std::io::stdout().flush().expect("ready");
            std::thread::sleep(std::time::Duration::from_secs(5));
            return;
        }
        println!("{}", sandbox::ENFORCED);
        match mode.as_deref() {
            Some("--limit-rss") => std::thread::sleep(std::time::Duration::from_secs(4)),
            Some("--limit-cpu") => {
                let start = std::time::Instant::now();
                while start.elapsed() < std::time::Duration::from_secs(12) {
                    std::hint::spin_loop();
                }
            }
            Some("--exit-code") => std::process::exit(sandbox::Limit::Resident as i32),
            _ => {}
        }
    } else {
        use rustix::io::{FdFlags, fcntl_dupfd_cloexec, fcntl_setfd};
        use std::os::fd::AsRawFd;
        // Deliberately start with one inheritable, harmless handle. Verify
        // the production pre-exec hook removes it before namespace entry.
        let sentinel = fcntl_dupfd_cloexec(std::io::stdin(), 64).expect("probe descriptor");
        assert_eq!(sentinel.as_raw_fd(), 64);
        fcntl_setfd(&sentinel, FdFlags::empty()).expect("inheritable descriptor");
        let mut supervisor = sandbox::command(&std::env::current_exe().expect("probe path"))
            .stdout(std::process::Stdio::inherit())
            .stderr(std::process::Stdio::inherit())
            .spawn()
            .expect("probe supervisor");
        let _lease = supervisor.stdin.take();
        if !supervisor.wait().is_ok_and(|s| s.success()) {
            std::process::exit(2);
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {
    std::process::exit(2);
}
