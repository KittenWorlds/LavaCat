//! Job objects have no general handle-count quota. Check the process we
//! created, independently of any child report, and confirm termination.
use super::{Handle, Job, SandboxError, last_error};
use crate::HANDLE_LIMIT;
use std::time::{Duration, Instant};
use windows_sys::Win32::{
    Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        JobObjects::TerminateJobObject,
        Threading::{GetExitCodeProcess, GetProcessHandleCount, WaitForSingleObject},
    },
};

const SAMPLE: Duration = Duration::from_millis(50);
const TIMEOUT: Duration = Duration::from_secs(10);
const LIMIT_EXIT: u32 = 0x4c43_0001;

pub(super) enum Outcome {
    Exited(u32),
    HandleLimit(u32),
}

pub(super) fn count(process: &Handle) -> Result<u32, SandboxError> {
    let mut n = 0;
    // SAFETY: CreateProcessW supplied this live, queryable handle. n is writable.
    if unsafe { GetProcessHandleCount(process.0, &mut n) } == 0 {
        return Err(last_error("handle_count"));
    }
    Ok(n)
}

fn signaled(process: &Handle, ms: u32) -> Result<bool, SandboxError> {
    // SAFETY: the supervisor owns the process handle throughout the bounded wait.
    match unsafe { WaitForSingleObject(process.0, ms) } {
        WAIT_OBJECT_0 => Ok(true),
        WAIT_TIMEOUT => Ok(false),
        _ => Err(last_error("wait_child")),
    }
}

fn exit_code(process: &Handle) -> Result<u32, SandboxError> {
    let mut code = 0;
    // SAFETY: the process has signaled and code is writable.
    if unsafe { GetExitCodeProcess(process.0, &mut code) } == 0 {
        return Err(last_error("exit_code"));
    }
    Ok(code)
}

pub(super) fn wait(job: &Job, process: &Handle) -> Result<Outcome, SandboxError> {
    let start = Instant::now();
    loop {
        let remaining = TIMEOUT.saturating_sub(start.elapsed());
        if signaled(process, remaining.min(SAMPLE).as_millis() as u32)? {
            return exit_code(process).map(Outcome::Exited);
        }
        if start.elapsed() >= TIMEOUT {
            return Err(SandboxError::Protocol("child_timeout"));
        }
        let n = match count(process) {
            Ok(n) => n,
            // An exit at the sampling boundary may invalidate a count query.
            Err(_) if signaled(process, 0)? => return exit_code(process).map(Outcome::Exited),
            Err(e) => return Err(e),
        };
        if n > HANDLE_LIMIT {
            // SAFETY: this private kill-on-close job contains only the verified
            // process. Do not trust a reported count or a self-reported exit.
            if unsafe { TerminateJobObject(job.handle.0, LIMIT_EXIT) } == 0 {
                return Err(last_error("terminate_job"));
            }
            if !signaled(process, 2_000)? || exit_code(process)? != LIMIT_EXIT {
                return Err(SandboxError::Protocol("handle_limit_exit"));
            }
            return Ok(Outcome::HandleLimit(n));
        }
    }
}
