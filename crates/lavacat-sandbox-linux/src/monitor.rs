//! T5. Only the trusted supervisor observes and terminates its child.
//! Nothing from a page, including its exit code, is a resource report.
use super::{Error, field};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    io::{Errno, retry_on_intr},
    process::{
        self, Pid, PidfdFlags, Resource, Signal, WaitOptions, pidfd_open, pidfd_send_signal,
        waitpid,
    },
};
use std::{fs, io, process::ExitStatus};

const RSS_BYTES: libc::rlim_t = 1024 * 1024 * 1024;
pub(super) const BUDGETS: [(Resource, libc::rlim_t); 5] = [
    (Resource::As, 2 * 1024 * 1024 * 1024_u64 as libc::rlim_t),
    (Resource::Cpu, 60),
    (Resource::Rss, RSS_BYTES),
    (Resource::Nofile, 256),
    (Resource::Core, 0),
];
const INTERVAL: Timespec = Timespec {
    tv_sec: 0,
    tv_nsec: 100_000_000,
};

/// Fixed categories reported by the dedicated supervisor. The browser
/// never interprets a service's own exit code as one of these categories.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(i32)]
pub enum Limit {
    /// Observed resident size or high-water mark exceeded its budget.
    Resident = 121,
    /// The kernel enforced the CPU-time budget.
    Cpu = 122,
    /// Failed to measure a live page. Do not continue without monitoring.
    Unavailable = 123,
}

impl Limit {
    pub(super) fn from_supervisor(status: ExitStatus) -> Option<Self> {
        let code = status.code()?;
        [Self::Resident, Self::Cpu, Self::Unavailable]
            .into_iter()
            .find(|l| *l as i32 == code)
    }
}

// RLIMIT_RSS is recorded but not enforced by modern Linux. Use it only to
// communicate a *lower* budget from a trusted host. No page-controlled
// value can relax the launcher's fixed maximum. Keep RLIMIT_AS separately.
fn read_limit(pid: Pid, resource: Resource) -> Option<libc::rlimit> {
    let mut current = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: pid is nonzero and positive. A null new limit makes
    // this read-only. The output is a writable rlimit. Linux libc
    // uses either signed or unsigned resource numbers on this ABI.
    let result = unsafe {
        libc::prlimit(
            pid.as_raw_nonzero().get(),
            resource as _,
            std::ptr::null(),
            &mut current,
        )
    };
    (result == 0).then_some(current)
}

// The browser checks the actual kernel limits before sending any data. A
// runtime capability alone cannot vouch for a correctly configured host.
pub(super) fn bounded(pid: u32, status: &str) -> bool {
    let Some(pid) = i32::try_from(pid).ok().and_then(Pid::from_raw) else {
        return false;
    };
    BUDGETS.into_iter().all(|(resource, cap)| {
        read_limit(pid, resource).is_some_and(|limit| {
            limit.rlim_cur == limit.rlim_max
                && limit.rlim_max <= cap
                && (resource != Resource::Rss
                    || resident_bytes(status).is_some_and(|bytes| bytes <= limit.rlim_cur))
        })
    })
}

fn resident_bytes(status: &str) -> Option<libc::rlim_t> {
    let bytes = |name| {
        let mut words = field(status, name)?.split_whitespace();
        let value = words.next()?.parse::<libc::rlim_t>().ok()?;
        if words.next() != Some("kB") || words.next().is_some() {
            return None;
        }
        value.checked_mul(1024)
    };
    Some(bytes("VmRSS:")?.max(bytes("VmHWM:")?))
}

// RLIMIT_CPU uses the thread group's CPUCLOCK_PROF (user + system).
// getrusage reports adjusted scheduler time and may be below the hard
// limit even after the kernel sent SIGKILL. Take the matching sample
// before waitpid, while our sole child's PID is still reserved.
fn cpu_exhausted(child: Pid) -> bool {
    let Some(limit) = read_limit(child, Resource::Cpu) else {
        return false;
    };
    // Linux make_process_cpuclock(pid, CPUCLOCK_PROF) has three zero
    // selector bits. clock_getcpuclockid would select CPUCLOCK_SCHED.
    let clock: libc::clockid_t = (!child.as_raw_nonzero().get()) << 3;
    let mut usage = std::mem::MaybeUninit::<libc::timespec>::uninit();
    // SAFETY: clock_gettime initializes the pointed-to timespec on
    // success. This read-only call cannot affect the clock or child.
    unsafe {
        libc::clock_gettime(clock, usage.as_mut_ptr()) == 0
            && i128::from(usage.assume_init().tv_sec) >= i128::from(limit.rlim_max)
    }
}

#[derive(PartialEq, Eq, Debug)]
enum Event {
    Exited,
    Closed,
    Stop(Limit),
}

impl Event {
    fn limit(&self, signal: Option<i32>, exhausted: bool) -> Option<Limit> {
        // Linux can release the address space before reporting pidfd
        // readiness. In that window /proc has no RSS. A CPU sample taken
        // before any supervisor signal is stronger evidence than missing RSS.
        match self {
            Self::Stop(Limit::Resident) => Some(Limit::Resident),
            _ if exhausted && matches!(signal, Some(libc::SIGXCPU | libc::SIGKILL)) => {
                Some(Limit::Cpu)
            }
            Self::Stop(limit) => Some(*limit),
            _ => None,
        }
    }
}

fn observe(child: Pid, page: &rustix::fd::OwnedFd) -> Result<Event, Error> {
    let lease = io::stdin();
    let mut fds = [
        PollFd::new(page, PollFlags::IN),
        PollFd::new(&lease, PollFlags::IN),
    ];
    let path = format!("/proc/{}/status", child.as_raw_nonzero());
    loop {
        let count = retry_on_intr(|| poll(&mut fds, Some(&INTERVAL))).map_err(|_| Error::Launch)?;
        if !fds[0].revents().is_empty() {
            return Ok(Event::Exited);
        }
        if count != 0 {
            return Ok(Event::Closed);
        }
        let rss = fs::read_to_string(&path)
            .ok()
            .and_then(|s| resident_bytes(&s));
        match (rss, read_limit(child, Resource::Rss)) {
            (Some(bytes), Some(limit)) if bytes <= RSS_BYTES.min(limit.rlim_cur) => continue,
            (Some(_), Some(_)) => return Ok(Event::Stop(Limit::Resident)),
            _ => {
                // A zombie no longer has VmRSS. Check the pidfd again to
                // distinguish a normal concurrent exit from lost monitoring.
                if retry_on_intr(|| poll(&mut fds[..1], Some(&Timespec::default())))
                    .map_err(|_| Error::Launch)?
                    != 0
                {
                    return Ok(Event::Exited);
                }
                return Ok(Event::Stop(Limit::Unavailable));
            }
        }
    }
}

pub(super) fn wait_for_page(child: Pid) -> Result<Option<Limit>, Error> {
    let Ok(page) = pidfd_open(child, PidfdFlags::empty()) else {
        // Only this thread can reap the child, and SIGCHLD was reset above.
        // This cleanup cannot signal a recycled PID. Never continue without a pidfd.
        let _ = process::kill_process(child, Signal::KILL);
        let _ = retry_on_intr(|| waitpid(Some(child), WaitOptions::empty()));
        return Err(Error::Launch);
    };
    let event = observe(child, &page);
    let exhausted = cpu_exhausted(child);
    if event != Ok(Event::Exited) {
        match pidfd_send_signal(&page, Signal::KILL) {
            Ok(()) | Err(Errno::SRCH) => {}
            Err(_) => return Err(Error::Launch),
        }
    }
    let (_, status) = retry_on_intr(|| waitpid(Some(child), WaitOptions::empty()))
        .map_err(|_| Error::Launch)?
        .ok_or(Error::Launch)?;
    let event = event?;
    if let Some(limit) = event.limit(status.terminating_signal(), exhausted) {
        return Ok(Some(limit));
    }
    if event == Event::Closed || status.exit_status() == Some(0) {
        Ok(None)
    } else {
        Err(Error::ChildExit(status.exit_status()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loss_of_rss_during_cpu_exit_does_not_hide_confirmed_exhaustion() {
        let missing = Event::Stop(Limit::Unavailable);
        let killed = Some(libc::SIGKILL);
        assert_eq!(missing.limit(killed, true), Some(Limit::Cpu));
        assert_eq!(missing.limit(Some(libc::SIGXCPU), true), Some(Limit::Cpu));
        assert_eq!(missing.limit(killed, false), Some(Limit::Unavailable));
        assert_eq!(missing.limit(None, true), Some(Limit::Unavailable));
        assert_eq!(
            missing.limit(Some(libc::SIGTERM), true),
            Some(Limit::Unavailable)
        );
        assert_eq!(
            Event::Stop(Limit::Resident).limit(killed, true),
            Some(Limit::Resident)
        );
        assert_eq!(Event::Exited.limit(killed, false), None);
        assert_eq!(Event::Closed.limit(killed, false), None);
    }

    #[test]
    fn reads_high_water_in_bytes_and_rejects_missing_or_ambiguous_evidence() {
        assert_eq!(
            resident_bytes("VmRSS: 10 kB\nVmHWM: 21 kB"),
            Some(21 * 1024)
        );
        assert_eq!(resident_bytes("VmRSS: 14 kB\nVmHWM: 9 kB"), Some(14 * 1024));
        for line in [
            "",
            "VmRSS: -8 kB",
            "VmRSS: 1 MB",
            "VmRSS: 47 kB extra",
            "VmRSS: 18446744073709551615 kB",
        ] {
            assert_eq!(resident_bytes(&format!("VmHWM: 15 kB\n{line}")), None);
        }
        assert_eq!(resident_bytes("VmRSS: 10 kB"), None);
    }

    #[test]
    fn only_the_supervisors_reserved_statuses_are_classified() {
        use std::os::unix::process::ExitStatusExt;
        for kind in [Limit::Resident, Limit::Cpu, Limit::Unavailable] {
            let status = ExitStatus::from_raw((kind as i32) << 8);
            assert_eq!(Limit::from_supervisor(status), Some(kind));
        }
        for raw in [0, 1 << 8, libc::SIGKILL, libc::SIGXCPU] {
            assert_eq!(Limit::from_supervisor(ExitStatus::from_raw(raw)), None);
        }
    }
}
