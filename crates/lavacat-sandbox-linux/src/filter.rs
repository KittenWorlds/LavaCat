//! Positive syscall policy for the non-JIT engines after bootstrap. Every
//! instruction below is native to the ABI checked before loading the number.
use super::Error;
use std::{ffi::CStr, fs, mem::offset_of};

#[cfg(target_arch = "x86_64")]
const ARCH: u32 = 0xc000_003e;
#[cfg(target_arch = "aarch64")]
const ARCH: u32 = 0xc000_00b7;

const LOAD: u32 = libc::BPF_LD | libc::BPF_W | libc::BPF_ABS;
const EQUAL: u32 = libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K;
const MASK: u32 = libc::BPF_ALU | libc::BPF_AND | libc::BPF_K;
const RET: u32 = libc::BPF_RET | libc::BPF_K;
const ALLOW: u32 = libc::SECCOMP_RET_ALLOW;
const DENY: u32 = libc::SECCOMP_RET_ERRNO | libc::EPERM as u32;

fn op(code: u32, jt: u8, jf: u8, k: u32) -> libc::sock_filter {
    libc::sock_filter {
        code: code as u16,
        jt,
        jf,
        k,
    }
}

// Match the low 32 bits of integer syscall arguments (little-endian ABIs).
// Each argument test terminates with a denial on a mismatch. The only
// fallthrough is a syscall number mismatch, preserving the accumulator.
fn guarded(program: &mut Vec<libc::sock_filter>, nr: libc::c_long, checks: &[(u32, u32, u32)]) {
    program.push(op(EQUAL, 0, (4 * checks.len() + 1) as u8, nr as u32));
    for (index, mask, expected) in checks {
        program.extend([
            op(
                LOAD,
                0,
                0,
                offset_of!(libc::seccomp_data, args) as u32 + index * 8,
            ),
            op(MASK, 0, 0, *mask),
            op(EQUAL, 1, 0, *expected),
            op(RET, 0, 0, DENY),
        ]);
    }
    program.push(op(RET, 0, 0, ALLOW));
}

fn program() -> Vec<libc::sock_filter> {
    let mut code = vec![
        op(LOAD, 0, 0, offset_of!(libc::seccomp_data, arch) as u32),
        op(EQUAL, 1, 0, ARCH),
        op(RET, 0, 0, libc::SECCOMP_RET_KILL_PROCESS),
        op(LOAD, 0, 0, offset_of!(libc::seccomp_data, nr) as u32),
    ];
    for nr in [
        // Existing channels and anonymous IPC mappings. No pathname opens.
        libc::SYS_read,
        libc::SYS_write,
        libc::SYS_readv,
        libc::SYS_writev,
        libc::SYS_close,
        libc::SYS_fstat,
        libc::SYS_lseek,
        libc::SYS_dup,
        libc::SYS_fcntl,
        libc::SYS_ftruncate,
        libc::SYS_sendmsg,
        libc::SYS_recvmsg,
        libc::SYS_getsockopt,
        libc::SYS_ppoll,
        #[cfg(target_arch = "x86_64")]
        libc::SYS_poll,
        // Rust allocator, worker threads and signal machinery.
        libc::SYS_brk,
        libc::SYS_munmap,
        libc::SYS_mremap,
        libc::SYS_madvise,
        libc::SYS_futex,
        libc::SYS_set_robust_list,
        libc::SYS_rseq,
        libc::SYS_rt_sigaction,
        libc::SYS_rt_sigprocmask,
        libc::SYS_rt_sigreturn,
        libc::SYS_sigaltstack,
        libc::SYS_restart_syscall,
        libc::SYS_sched_yield,
        libc::SYS_sched_getaffinity,
        libc::SYS_getpid,
        libc::SYS_gettid,
        libc::SYS_getrandom,
        libc::SYS_clock_gettime,
        libc::SYS_gettimeofday,
        libc::SYS_nanosleep,
        libc::SYS_clock_nanosleep,
        libc::SYS_exit,
        libc::SYS_exit_group,
    ] {
        code.extend([op(EQUAL, 0, 1, nr as u32), op(RET, 0, 0, ALLOW)]);
    }
    // clone3 takes a pointer which classic BPF cannot inspect. Ask libc
    // to use clone for pthreads, then require the exact shared-thread mask.
    code.extend([
        op(EQUAL, 0, 1, libc::SYS_clone3 as u32),
        op(RET, 0, 0, libc::SECCOMP_RET_ERRNO | libc::ENOSYS as u32),
    ]);
    let threads = libc::CLONE_VM
        | libc::CLONE_FS
        | libc::CLONE_FILES
        | libc::CLONE_SIGHAND
        | libc::CLONE_THREAD;
    let optional = libc::CLONE_SYSVSEM
        | libc::CLONE_SETTLS
        | libc::CLONE_PARENT_SETTID
        | libc::CLONE_CHILD_CLEARTID
        | libc::CLONE_CHILD_SETTID
        | libc::CLONE_DETACHED;
    guarded(
        &mut code,
        libc::SYS_clone,
        &[(0, !(optional as u32), threads as u32)],
    );
    // ipc-channel fragments large transfers over anonymous seqpacket pairs.
    // No socket(2), connect(2), bind(2), or listening endpoint can be opened.
    guarded(
        &mut code,
        libc::SYS_socketpair,
        &[
            (0, u32::MAX, libc::AF_UNIX as u32),
            (
                1,
                u32::MAX,
                (libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC) as u32,
            ),
            (2, u32::MAX, 0),
        ],
    );
    guarded(
        &mut code,
        libc::SYS_memfd_create,
        &[(1, u32::MAX, libc::MFD_CLOEXEC)],
    );
    guarded(
        &mut code,
        libc::SYS_prctl,
        &[(0, u32::MAX, libc::PR_SET_NAME as u32)],
    );
    for nr in [libc::SYS_mmap, libc::SYS_mprotect] {
        guarded(&mut code, nr, &[(2, libc::PROT_EXEC as u32, 0)]);
    }
    code.push(op(RET, 0, 0, DENY));
    code
}

fn install() -> Result<(), Error> {
    let mut code = program();
    let filter = libc::sock_fprog {
        len: code.len().try_into().map_err(|_| Error::Filter)?,
        filter: code.as_mut_ptr(),
    };
    // SAFETY: no pointer arguments for these prctl operations. The kernel
    // copies the BPF instructions synchronously from the live local vector.
    // TSYNC must return exactly zero, not a positive unsynchronized TID.
    unsafe {
        if libc::prctl(
            libc::PR_GET_NO_NEW_PRIVS,
            0_usize,
            0_usize,
            0_usize,
            0_usize,
        ) != 1
            || libc::syscall(
                libc::SYS_seccomp,
                libc::SECCOMP_SET_MODE_FILTER,
                libc::SECCOMP_FILTER_FLAG_TSYNC,
                &filter,
            ) != 0
        {
            return Err(Error::Filter);
        }
    }
    Ok(())
}

fn denied(result: libc::c_long) -> bool {
    result == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

fn open_blocked(path: &CStr) -> bool {
    // SAFETY: NUL-terminated live path. O_RDONLY takes no mode argument.
    let fd = unsafe { libc::openat(libc::AT_FDCWD, path.as_ptr(), libc::O_RDONLY) };
    if fd >= 0 {
        // SAFETY: close only the descriptor just returned by openat.
        unsafe { libc::close(fd) };
        return false;
    }
    denied(fd.into())
}

fn fork_blocked() -> bool {
    // SAFETY: SIGCHLD alone requests a fork-like copy on both supported
    // ABIs. No shared VM, stack, TLS or child TID pointer. If a broken
    // policy allows it, the child exits without running any Rust destructors.
    let pid = unsafe {
        libc::syscall(
            libc::SYS_clone,
            libc::SIGCHLD as libc::c_ulong,
            0_usize,
            0_usize,
            0_usize,
            0_usize,
        )
    };
    if pid == 0 {
        // SAFETY: terminate only the newly created test child, without unwind.
        unsafe { libc::_exit(1) }
    }
    denied(pid)
}

fn sockets_blocked() -> bool {
    [libc::AF_INET, libc::AF_INET6, libc::AF_UNIX]
        .into_iter()
        .all(|domain| {
            // SAFETY: socket takes integers. No connection or transmission.
            let fd = unsafe { libc::socket(domain, libc::SOCK_STREAM, 0) };
            if fd >= 0 {
                // SAFETY: only the descriptor just returned by socket.
                unsafe { libc::close(fd) };
                return false;
            }
            denied(fd.into())
        })
}

pub(super) fn seal() -> Result<(), Error> {
    // SAFETY: getpid has no arguments and does not touch userspace buffers.
    if unsafe { libc::getpid() } != 1 {
        return Err(Error::Verification);
    }
    // Use an existing, readable file as a positive control. Also require
    // EPERM for the workspace path, even when the package runs elsewhere.
    // Never open a file selected by the launch directory before sealing.
    fs::File::open("/proc/self/status").map_err(|_| Error::Verification)?;
    install()?;
    if !open_blocked(c"/proc/self/status")
        || !open_blocked(c"/proc/self/exe")
        || !open_blocked(c"Cargo.toml")
        || !open_blocked(c".")
        || !fork_blocked()
        || !sockets_blocked()
    {
        return Err(Error::Verification);
    }
    Ok(())
}
