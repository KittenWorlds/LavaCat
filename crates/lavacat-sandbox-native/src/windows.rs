//! Windows AppContainer + Job object enforcement probe.
//! Only the trusted probe gets a report pipe and an inert standard input.
use super::{CHILD_ARG, ProbeReport, SandboxError};
use checks::{Checks, Controls};
use std::{
    ffi::{OsStr, c_void},
    fs::File,
    os::windows::{ffi::OsStrExt, io::AsRawHandle},
    path::Path,
    ptr,
};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, GetLastError, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
        SetHandleInformation,
    },
    Security::{FreeSid, PSID, SECURITY_CAPABILITIES},
    System::{
        JobObjects::{
            CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
            JOB_OBJECT_LIMIT_PROCESS_TIME, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
        },
        Pipes::{CreatePipe, PeekNamedPipe},
        Threading::{
            CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DETACHED_PROCESS,
            DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
            InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
            PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
            PROC_THREAD_ATTRIBUTE_JOB_LIST, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
            PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW,
            UpdateProcThreadAttribute,
        },
        WindowsProgramming::PROCESS_CREATION_CHILD_PROCESS_RESTRICTED,
    },
};

mod acl;
mod checks;
mod loopback;
mod profile;
mod token;
mod watch;
pub(super) use acl::provision;
pub(super) use checks::child_self_check;

const APP_CONTAINER_NAME: &str = "LavaCatPageProbe";
const PROCESS_MEMORY_LIMIT: usize = 512 * 1024 * 1024;
const ACTIVE_PROCESS_LIMIT: u32 = 1;
const PROCESS_CPU_LIMIT_100NS: i64 = 60 * 10_000_000;
const HANDLE_CONTROL: &str = "--handle-control";

fn last_error(stage: &'static str) -> SandboxError {
    // SAFETY: 紧接失败的 Win32 调用读取线程本地 LastError。
    SandboxError::Win32At(stage, unsafe { GetLastError() })
}

/// 由 `DeriveAppContainerSidFromAppContainerName` 派生的 SID，退出时 `FreeSid`。
struct Sid(PSID);

impl Sid {
    fn derive() -> Result<Self, SandboxError> {
        let name = wide(OsStr::new(APP_CONTAINER_NAME));
        let mut sid: PSID = ptr::null_mut();
        // SAFETY: name 是以 NUL 结尾的 UTF-16 串且在调用期间存活；
        // 输出指针有效且仅在成功时由 FreeSid 释放。
        let hr = unsafe {
            windows_sys::Win32::Security::Isolation::DeriveAppContainerSidFromAppContainerName(
                name.as_ptr(),
                &mut sid,
            )
        };
        if hr < 0 {
            return Err(SandboxError::HResult(hr));
        }
        if sid.is_null() {
            return Err(SandboxError::Protocol("null sid"));
        }
        Ok(Self(sid))
    }
}

impl Drop for Sid {
    fn drop(&mut self) {
        // SAFETY: sid 来自派生或创建 AppContainer 配置文件，且仅释放一次。
        unsafe { FreeSid(self.0) };
    }
}

/// 由 Win32 返回的句柄，退出时 `CloseHandle`。
struct Handle(HANDLE);

impl Handle {
    fn new(raw: HANDLE) -> Result<Self, SandboxError> {
        if raw.is_null() || raw == INVALID_HANDLE_VALUE {
            Err(last_error("handle"))
        } else {
            Ok(Self(raw))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: 句柄为唯一所有者，尚未关闭。
        unsafe { CloseHandle(self.0) };
    }
}

/// `InitializeProcThreadAttributeList` 分配的属性列表，按 `usize` 保证指针对齐。
struct Attributes(Vec<usize>);

impl Attributes {
    fn new() -> Result<Self, SandboxError> {
        const COUNT: u32 = 4;
        let mut bytes = 0usize;
        // SAFETY: query the size before allocating aligned storage for all four attributes.
        let ok =
            unsafe { InitializeProcThreadAttributeList(ptr::null_mut(), COUNT, 0, &mut bytes) };
        if ok != 0 || bytes == 0 {
            return Err(last_error("attr_query"));
        }
        let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        // SAFETY: storage has the size and alignment required by the preceding query.
        if unsafe {
            InitializeProcThreadAttributeList(storage.as_mut_ptr().cast(), COUNT, 0, &mut bytes)
        } == 0
        {
            return Err(last_error("attr_init"));
        }
        Ok(Self(storage))
    }

    fn as_ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.0.as_mut_ptr().cast()
    }

    // SAFETY: the caller pairs each attribute with its required type and
    // keeps all values (including pointees) alive until after this list drops.
    unsafe fn set<T>(
        &mut self,
        attribute: u32,
        value: &T,
        stage: &'static str,
    ) -> Result<(), SandboxError> {
        // SAFETY: initialized storage, no duplicates and caller-provided lifetime.
        let ok = unsafe {
            UpdateProcThreadAttribute(
                self.as_ptr(),
                0,
                attribute as usize,
                ptr::from_ref(value).cast(),
                size_of::<T>(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(last_error(stage));
        }
        Ok(())
    }
}
impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: 列表已初始化且只清理一次。
        unsafe { DeleteProcThreadAttributeList(self.as_ptr()) };
    }
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

struct Job {
    handle: Handle,
}

impl Job {
    fn create() -> Result<Self, SandboxError> {
        // SAFETY: 无属性、无名称，创建一个私有 Job object。
        let raw = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
        let handle = Handle::new(raw)?;
        let flags = JOB_OBJECT_LIMIT_PROCESS_MEMORY
            | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
            | JOB_OBJECT_LIMIT_PROCESS_TIME
            | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = flags;
        info.BasicLimitInformation.ActiveProcessLimit = ACTIVE_PROCESS_LIMIT;
        info.BasicLimitInformation.PerProcessUserTimeLimit = PROCESS_CPU_LIMIT_100NS;
        info.ProcessMemoryLimit = PROCESS_MEMORY_LIMIT;
        // SAFETY: info 与结构体大小匹配 JobObjectExtendedLimitInformation。
        let ok = unsafe {
            SetInformationJobObject(
                handle.0,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const c_void,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            return Err(last_error("job_set"));
        }
        let mut readback = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        let mut returned = 0u32;
        // SAFETY: readback 与长度有效，回读同一 Job object 的生效上限。
        let ok = unsafe {
            QueryInformationJobObject(
                handle.0,
                JobObjectExtendedLimitInformation,
                &mut readback as *mut _ as *mut c_void,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                &mut returned,
            )
        };
        if ok == 0 {
            return Err(last_error("job_query"));
        }
        let limits_verified = returned as usize
            >= size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>()
            && (readback.BasicLimitInformation.LimitFlags & flags) == flags
            && readback.BasicLimitInformation.ActiveProcessLimit == ACTIVE_PROCESS_LIMIT
            && readback.BasicLimitInformation.PerProcessUserTimeLimit == PROCESS_CPU_LIMIT_100NS
            && readback.ProcessMemoryLimit == PROCESS_MEMORY_LIMIT;
        if !limits_verified {
            return Err(SandboxError::Protocol("job_limits"));
        }
        Ok(Self { handle })
    }

    fn verify(&self, process: HANDLE) -> Result<(), SandboxError> {
        let mut assigned = 0;
        // SAFETY: both handles are live. Query our own job, not an inherited CI job.
        if unsafe { IsProcessInJob(process, self.handle.0, &mut assigned) } == 0 {
            return Err(last_error("job_membership"));
        }
        if assigned == 0 {
            return Err(SandboxError::Protocol("job_mismatch"));
        }
        Ok(())
    }
}

fn report_pipe() -> Result<(Handle, Handle), SandboxError> {
    let mut read = ptr::null_mut();
    let mut write = ptr::null_mut();
    // SAFETY: only the write end will be made inheritable.
    if unsafe { CreatePipe(&mut read, &mut write, ptr::null(), 4096) } == 0 {
        return Err(last_error("pipe"));
    }
    Ok((Handle::new(read)?, Handle::new(write)?))
}

fn read_checks(pipe: &Handle) -> Result<Checks, SandboxError> {
    let mut report = [0u8; 96];
    let mut copied = 0;
    let mut total = 0;
    // SAFETY: the process has exited. Peek into a bounded buffer without
    // waiting for EOF on any other handles inherited by concurrent programs.
    if unsafe {
        PeekNamedPipe(
            pipe.0,
            report.as_mut_ptr().cast(),
            report.len() as u32,
            &mut copied,
            &mut total,
            ptr::null_mut(),
        )
    } == 0
    {
        return Err(last_error("report_read"));
    }
    if total != copied || copied == 0 || copied as usize > report.len() {
        return Err(SandboxError::Protocol("report_size"));
    }
    Checks::parse(&report[..copied as usize])
}

/// Run the dedicated probe without touching file or directory ACLs.
pub fn probe_with(executable: &Path) -> Result<ProbeReport, SandboxError> {
    let executable =
        std::path::absolute(executable).map_err(|_| SandboxError::Protocol("executable"))?;
    if !executable.is_file()
        || !executable
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        return Err(SandboxError::Protocol("executable"));
    }
    let controls = Controls::new().map_err(|e| {
        SandboxError::Win32At("controls", e.raw_os_error().unwrap_or_default() as u32)
    })?;
    let mut profile = profile::Profile::open()?;
    let result = run(&profile.sid, &executable, &controls);
    profile.close()?;
    result
}

fn run(sid: &Sid, executable: &Path, controls: &Controls) -> Result<ProbeReport, SandboxError> {
    let exe_wide = wide(executable.as_os_str());
    let mut cmdline = vec![b'"' as u16];
    cmdline.extend(executable.as_os_str().encode_wide());
    cmdline.extend(format!("\" {CHILD_ARG} ").encode_utf16());
    let mut control = cmdline.clone();
    control.extend(wide(OsStr::new(HANDLE_CONTROL)));
    let (watch::Outcome::HandleLimit(terminated_handle_count), _) =
        launch(sid, &exe_wide, &mut control)?
    else {
        return Err(SandboxError::Protocol("handle_control"));
    };

    cmdline.push(b'"' as u16);
    cmdline.extend(controls.file.path().as_os_str().encode_wide());
    cmdline.extend(wide(OsStr::new(&format!("\" {}", controls.port))));
    let (watch::Outcome::Exited(code), read) = launch(sid, &exe_wide, &mut cmdline)? else {
        return Err(SandboxError::Protocol("child_handle_limit"));
    };
    let checks =
        read_checks(&read).map_err(|_| SandboxError::Win32At("child_report_exit", code))?;
    loopback::require_restricted(sid)?;
    controls
        .verify()
        .map_err(|_| SandboxError::Protocol("control_connection"))?;
    let (workspace_denied, child_process_denied, socket_denied) = checks.observations();
    if !(workspace_denied && child_process_denied && socket_denied) {
        return Err(SandboxError::ChildChecks(
            checks.file,
            checks.process,
            checks.network,
            checks.repeat,
        ));
    }
    Ok(ProbeReport {
        app_container: true,
        job_assigned: true,
        job_limits_verified: true,
        terminated_handle_count,
        workspace_denied,
        child_process_denied,
        socket_denied,
        loopback_restricted: true,
        network_timeouts: checks.timeouts(),
        child_exit_code: code,
    })
}

fn launch(
    sid: &Sid,
    exe_wide: &[u16],
    cmdline: &mut [u16],
) -> Result<(watch::Outcome, Handle), SandboxError> {
    let capabilities = SECURITY_CAPABILITIES {
        AppContainerSid: sid.0,
        Capabilities: ptr::null_mut(),
        CapabilityCount: 0,
        Reserved: 0,
    };
    let (read, write) = report_pipe()?;
    let input = File::open("NUL").map_err(|e| {
        SandboxError::Win32At("null_input", e.raw_os_error().unwrap_or_default() as u32)
    })?;
    let handles = [write.0, input.as_raw_handle()];
    for h in handles {
        // SAFETY: the report writer and NUL input are private handles owned above.
        if unsafe { SetHandleInformation(h, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0 {
            return Err(last_error("inherit"));
        }
    }
    let job = Job::create()?;
    let jobs = [job.handle.0];
    let policy = PROCESS_CREATION_CHILD_PROCESS_RESTRICTED;
    let mut attrs = Attributes::new()?;
    // SAFETY: matching Win32 types, all values and handles precede attrs.
    // The job is applied atomically, including on an already job-bound host.
    unsafe {
        attrs.set(
            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
            &capabilities,
            "attr_sid",
        )?;
        attrs.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &handles, "attr_handles")?;
        attrs.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs, "attr_job")?;
        attrs.set(
            PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY,
            &policy,
            "attr_child",
        )?;
    }
    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdOutput = write.0;
    startup.StartupInfo.hStdError = write.0;
    startup.StartupInfo.hStdInput = input.as_raw_handle();
    startup.lpAttributeList = attrs.as_ptr();
    let env = profile::environment(sid)?;
    // The probe uses only the explicit stdio handles. Do not start a hidden
    // console alongside the sole permitted process in this job.
    let mut info = PROCESS_INFORMATION::default();
    // SAFETY: UTF-16 buffers are NUL-terminated, environment is double-NUL,
    // the extended startup structure and its attribute list remain alive.
    let ok = unsafe {
        CreateProcessW(
            exe_wide.as_ptr(),
            cmdline.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            1,
            EXTENDED_STARTUPINFO_PRESENT
                | DETACHED_PROCESS
                | CREATE_UNICODE_ENVIRONMENT
                | CREATE_SUSPENDED,
            env.as_ptr().cast(),
            ptr::null(),
            &startup.StartupInfo,
            &mut info,
        )
    };
    if ok == 0 {
        return Err(last_error("create_process"));
    }
    let process = Handle::new(info.hProcess)?;
    let thread = Handle::new(info.hThread)?;
    drop(attrs);
    drop(write);
    drop(input);
    // The private kill-on-close job cleans up even on a failed verification.
    job.verify(process.0)?;
    token::verify(process.0, sid)?;
    if !matches!(watch::count(&process)?, 1..=crate::HANDLE_LIMIT) {
        return Err(SandboxError::Protocol("initial_handles"));
    }
    loopback::require_restricted(sid)?;
    // SAFETY: the only primary thread is suspended from creation.
    if unsafe { ResumeThread(thread.0) } != 1 {
        return Err(last_error("resume"));
    }
    Ok((watch::wait(&job, &process)?, read))
}
