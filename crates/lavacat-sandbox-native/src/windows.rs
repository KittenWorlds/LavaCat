//! Windows AppContainer + Job object 强制探针。
//!
//! 所有 FFI 调用集中在私有辅助函数中，公开 API 不暴露任何原生类型。
//! 探针不授予进程通用能力（空 `SECURITY_CAPABILITIES`），只给探针二进制本身
//! 追加 AppContainer SID 的读/执行 ACE；生产部署应预先给 runner 二进制配置 ACL。

use super::{CHILD_ARG, ProbeReport, SandboxError};
use std::{
    ffi::{OsStr, c_void},
    fs::File,
    io::{BufRead, BufReader, Read},
    os::windows::{ffi::OsStrExt, io::FromRawHandle},
    path::Path,
    ptr,
};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, GetLastError, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, LocalFree,
        SetHandleInformation, WAIT_OBJECT_0,
    },
    Networking::WinSock::{
        AF_INET, INVALID_SOCKET, SOCK_STREAM, WSACleanup, WSADATA, WSAStartup, closesocket, socket,
    },
    Security::{
        ACL,
        Authorization::{
            EXPLICIT_ACCESS_W, GRANT_ACCESS, GetNamedSecurityInfoW, SE_FILE_OBJECT,
            SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_SID, TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
        },
        DACL_SECURITY_INFORMATION, FreeSid, GetTokenInformation, NO_INHERITANCE, PSID,
        SECURITY_CAPABILITIES, TOKEN_QUERY, TokenElevation, TokenIsAppContainer,
    },
    Storage::FileSystem::{FILE_ACCESS_RIGHTS, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ},
    System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob,
            JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOB_OBJECT_LIMIT_PROCESS_MEMORY, JOB_OBJECT_LIMIT_PROCESS_TIME,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            QueryInformationJobObject, SetInformationJobObject,
        },
        Pipes::CreatePipe,
        Threading::{
            CREATE_NO_WINDOW, CreateProcessW, DeleteProcThreadAttributeList,
            EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, GetExitCodeProcess,
            InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST, OpenProcessToken,
            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, PROCESS_INFORMATION, STARTF_USESTDHANDLES,
            STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
        },
    },
};

const APP_CONTAINER_NAME: &str = "LavaCatPageProbe";
const PROCESS_MEMORY_LIMIT: usize = 512 * 1024 * 1024;
const ACTIVE_PROCESS_LIMIT: u32 = 2;
const PROCESS_CPU_LIMIT_100NS: i64 = 60 * 10_000_000;
const WAIT_MS: u32 = 10_000;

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
        // SAFETY: sid 来自 DeriveAppContainerSidFromAppContainerName，且仅释放一次。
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

/// `LocalFree` 管理的 Win32 本地分配指针（安全描述符或 ACL）。
struct LocalPtr(*mut c_void);

impl Drop for LocalPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: 指针来自 GetNamedSecurityInfoW 的安全描述符或 SetEntriesInAclW 的 ACL。
            unsafe { LocalFree(self.0) };
        }
    }
}

/// `InitializeProcThreadAttributeList` 分配的属性列表，按 `usize` 保证指针对齐。
struct Attributes(Vec<usize>);

impl Attributes {
    fn with_security_capabilities(
        capabilities: &SECURITY_CAPABILITIES,
    ) -> Result<Self, SandboxError> {
        let mut bytes = 0usize;
        // SAFETY: 首次调用仅查询所需字节数，lpAttributeList 为 NULL，计数为 1。
        let ok = unsafe { InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &mut bytes) };
        if ok != 0 || bytes == 0 {
            return Err(last_error("attr_query"));
        }
        let words = bytes.div_ceil(size_of::<usize>());
        let mut storage = vec![0usize; words];
        let list = storage.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
        // SAFETY: storage 由 Vec 分配，按 usize 对齐，大小来自上面的查询。
        let ok = unsafe { InitializeProcThreadAttributeList(list, 1, 0, &mut bytes) };
        if ok == 0 {
            return Err(last_error("attr_init"));
        }
        let attrs = Self(storage);
        // SAFETY: 列表已初始化且存活；SECURITY_CAPABILITIES 在调用期间有效，
        // 其内部 SID 由调用方持有至 CreateProcessW 结束。
        let ok = unsafe {
            UpdateProcThreadAttribute(
                attrs.0.as_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST,
                0,
                PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
                capabilities as *const SECURITY_CAPABILITIES as *const c_void,
                size_of::<SECURITY_CAPABILITIES>(),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        if ok == 0 {
            return Err(last_error("attr_update"));
        }
        Ok(attrs)
    }

    fn as_ptr(&self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.0.as_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST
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

/// 仅给指定 AppContainer SID 追加路径的读（目录遍历）/执行 ACE。
fn grant_access(path: &[u16], sid: PSID, mask: FILE_ACCESS_RIGHTS) -> Result<(), SandboxError> {
    let mut old_acl: *mut ACL = ptr::null_mut();
    let mut sd: *mut c_void = ptr::null_mut();
    // SAFETY: path 为 NUL 结尾的 UTF-16 路径；请求 DACL 及完整安全描述符，
    // 仅安全描述符指针可交给 LocalFree（DACL 是其内部偏移）。
    let status = unsafe {
        GetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut old_acl,
            ptr::null_mut(),
            &mut sd,
        )
    };
    let _sd = LocalPtr(sd);
    if status != 0 {
        return Err(SandboxError::Win32At("acl_get", status));
    }
    let entry = EXPLICIT_ACCESS_W {
        grfAccessPermissions: mask,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: NO_INHERITANCE,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: ptr::null_mut(),
            MultipleTrusteeOperation: 0,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_UNKNOWN,
            // SAFETY: TrusteeForm=TRUSTEE_IS_SID 时该字段按 PSID 解释。
            ptstrName: sid as windows_sys::core::PWSTR,
        },
    };
    let mut new_acl: *mut ACL = ptr::null_mut();
    // SAFETY: entry 与 old_acl（位于 _sd 内）有效；新 ACL 由 LocalPtr 释放。
    let status = unsafe { SetEntriesInAclW(1, &entry, old_acl, &mut new_acl) };
    let _new = LocalPtr(new_acl as *mut c_void);
    if status != 0 {
        return Err(SandboxError::Win32At("acl_merge", status));
    }
    // SAFETY: new_acl 是合法 ACL；path 为 NUL 结尾的 UTF-16 路径。
    let status = unsafe {
        SetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            new_acl,
            ptr::null_mut(),
        )
    };
    if status != 0 {
        return Err(SandboxError::Win32At(
            if path.len() < 8 {
                "acl_set_root"
            } else {
                "acl_set"
            },
            status,
        ));
    }
    Ok(())
}

struct Job {
    handle: Handle,
    limits_verified: bool,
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
            && readback.BasicLimitInformation.PerProcessUserTimeLimit >= PROCESS_CPU_LIMIT_100NS
            && readback.ProcessMemoryLimit >= PROCESS_MEMORY_LIMIT;
        Ok(Self {
            handle,
            limits_verified,
        })
    }

    fn assign(&self, process: HANDLE) -> Result<(), SandboxError> {
        // SAFETY: process 与 job 句柄均有效且存活。
        let ok = unsafe { AssignProcessToJobObject(self.handle.0, process) };
        if ok == 0 {
            return Err(last_error("job_assign"));
        }
        Ok(())
    }
}

/// 解析子进程单行自检输出；不对宿主机路径或错误文本做回显。
fn parse_report(line: &str) -> Result<(bool, bool, bool), SandboxError> {
    let parse = |key: &str| -> Option<bool> {
        line.split_whitespace()
            .find_map(|item| item.strip_prefix(key))
            .and_then(|value| match value {
                "=1" => Some(true),
                "=0" => Some(false),
                _ => None,
            })
    };
    Ok((
        parse("app_container").ok_or(SandboxError::Protocol("child_report"))?,
        parse("in_job").ok_or(SandboxError::Protocol("child_report"))?,
        parse("socket_denied").ok_or(SandboxError::Protocol("child_report"))?,
    ))
}

/// 检查当前令牌是否已提权；未提权返回明确的 `needs_elevation` 错误。
fn require_elevation() -> Result<(), SandboxError> {
    let mut token: HANDLE = ptr::null_mut();
    let process = unsafe { GetCurrentProcess() };
    // SAFETY: 当前进程伪句柄有效；输出句柄由 Handle 关闭。
    let opened = unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) };
    if opened == 0 {
        return Err(last_error("elevation_token"));
    }
    let token = Handle::new(token)?;
    let mut elevated = 0u32;
    let mut returned = 0u32;
    // SAFETY: TokenElevation 返回 DWORD 布尔值；缓冲区为 4 字节且有效。
    let ok = unsafe {
        GetTokenInformation(
            token.0,
            TokenElevation,
            &mut elevated as *mut u32 as *mut c_void,
            size_of::<u32>() as u32,
            &mut returned,
        )
    };
    if ok == 0 {
        return Err(last_error("elevation_query"));
    }
    if elevated == 0 {
        return Err(SandboxError::Win32At("needs_elevation", 5));
    }
    Ok(())
}

/// 为可执行文件与其全部祖先目录追加 AppContainer SID 的读/遍历 ACE。
pub fn provision(executable: &Path) -> Result<(), SandboxError> {
    require_elevation()?;
    let sid = Sid::derive()?;
    for dir in executable.ancestors().skip(1) {
        if !dir.as_os_str().is_empty() {
            grant_access(&wide(dir.as_os_str()), sid.0, FILE_GENERIC_READ)?;
        }
    }
    grant_access(
        &wide(executable.as_os_str()),
        sid.0,
        FILE_GENERIC_READ | FILE_GENERIC_EXECUTE,
    )
}

/// 在指定可执行文件上执行 AppContainer + Job object 强制探针。
pub fn probe_with(executable: &Path) -> Result<ProbeReport, SandboxError> {
    let exe_wide = wide(executable.as_os_str());
    let sid = Sid::derive()?;
    // 祖先目录 ACL 属于部署预配职责；此处仅尝试，不因无写 DAC 权限而误判通过，
    // 真正的判定来自 CreateProcessW 与子进程的三项 OS 自检。
    for dir in executable.ancestors().skip(1) {
        if !dir.as_os_str().is_empty() {
            let _ = grant_access(&wide(dir.as_os_str()), sid.0, FILE_GENERIC_READ);
        }
    }
    grant_access(&exe_wide, sid.0, FILE_GENERIC_READ | FILE_GENERIC_EXECUTE)?;
    let capabilities = SECURITY_CAPABILITIES {
        AppContainerSid: sid.0,
        Capabilities: ptr::null_mut(),
        CapabilityCount: 0,
        Reserved: 0,
    };
    let attrs = Attributes::with_security_capabilities(&capabilities)?;

    let mut cmdline: Vec<u16> = vec![b'"' as u16];
    cmdline.extend(executable.as_os_str().encode_wide());
    cmdline.extend(wide(OsStr::new(&format!("\" {CHILD_ARG}"))));

    let secattr = windows_sys::Win32::Security::SECURITY_ATTRIBUTES {
        nLength: size_of::<windows_sys::Win32::Security::SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: ptr::null_mut(),
        bInheritHandle: 1,
    };
    let mut read_raw: HANDLE = ptr::null_mut();
    let mut write_raw: HANDLE = ptr::null_mut();
    // SAFETY: secattr 有效，read/write 指针有效；写端可继承以便子进程标准输出。
    let ok = unsafe { CreatePipe(&mut read_raw, &mut write_raw, &secattr, 0) };
    if ok == 0 {
        return Err(last_error("pipe"));
    }
    let read_handle = Handle::new(read_raw)?;
    let write_handle = Handle::new(write_raw)?;
    // SAFETY: 仅读端禁止继承，防止孙进程持有读端造成 EOF 等待。
    let ok = unsafe { SetHandleInformation(read_handle.0, HANDLE_FLAG_INHERIT, 0) };
    if ok == 0 {
        return Err(last_error("pipe_inherit"));
    }

    let job = Job::create()?;
    let mut startup: STARTUPINFOEXW = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdOutput = write_handle.0;
    startup.StartupInfo.hStdError = write_handle.0;
    startup.StartupInfo.hStdInput = ptr::null_mut();
    startup.lpAttributeList = attrs.as_ptr();

    let mut process_info = PROCESS_INFORMATION::default();
    // SAFETY: lpApplicationName 与 lpCommandLine 均为 NUL 结尾的可写 UTF-16 缓冲；
    // 子进程继承管道写端，并携带 AppContainer 安全能力属性。
    let ok = unsafe {
        CreateProcessW(
            exe_wide.as_ptr(),
            cmdline.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            1,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW,
            ptr::null(),
            ptr::null(),
            &startup.StartupInfo,
            &mut process_info,
        )
    };
    if ok == 0 {
        return Err(last_error("create_process"));
    }
    let child_process = Handle::new(process_info.hProcess)?;
    // SAFETY: 子线程句柄不再使用，立即关闭。
    unsafe { CloseHandle(process_info.hThread) };
    job.assign(child_process.0)?;
    drop(write_handle);

    // SAFETY: 读端句柄已在父进程关闭继承；转移所有权给读线程内的 File，
    // 故此处 forget 避免 Handle::drop 提前关闭。读线程有界读取 4096 字节，
    // 子进程超时被 TerminateProcess 后必然 EOF。
    let read_bits = read_handle.0 as usize;
    std::mem::forget(read_handle);
    let reader = std::thread::spawn(move || {
        let file = unsafe { File::from_raw_handle(read_bits as _) };
        let mut out = String::new();
        let _ = BufReader::new(file.take(4096)).read_line(&mut out);
        out
    });

    // SAFETY: WAIT_OBJECT_0 表示子进程已退出，否则超时终止。
    let wait = unsafe { WaitForSingleObject(child_process.0, WAIT_MS) };
    if wait != WAIT_OBJECT_0 {
        // SAFETY: 超时子进程句柄仍有效，强制终止以解除读线程阻塞。
        unsafe { TerminateProcess(child_process.0, 99) };
        let _ = reader.join();
        return Err(SandboxError::Protocol("child_timeout"));
    }
    let mut exit_code = 0u32;
    // SAFETY: 子进程已退出，句柄有效。
    let ok = unsafe { GetExitCodeProcess(child_process.0, &mut exit_code) };
    if ok == 0 {
        return Err(last_error("exit_code"));
    }
    let line = reader
        .join()
        .map_err(|_| SandboxError::Protocol("child_reader"))?;
    let (app_container, job_assigned, socket_denied) = parse_report(line.trim())?;
    Ok(ProbeReport {
        app_container,
        job_assigned,
        socket_denied,
        job_limits_verified: job.limits_verified,
        child_exit_code: exit_code,
    })
}

/// 子进程侧自检：AppContainer 令牌、Job 归属与 socket 拒绝。
pub fn child_self_check() -> bool {
    let mut token: HANDLE = ptr::null_mut();
    let process = unsafe { GetCurrentProcess() };
    // SAFETY: 当前进程伪句柄无需关闭，OpenProcessToken 输出由 Handle 关闭。
    let opened = unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) };
    if opened == 0 {
        return false;
    }
    let token = Handle::new(token).expect("token handle");
    let mut is_ac = 0u32;
    let mut returned = 0u32;
    // SAFETY: TokenIsAppContainer 返回 DWORD 布尔值；缓冲区为 4 字节且有效。
    let ok = unsafe {
        GetTokenInformation(
            token.0,
            TokenIsAppContainer,
            &mut is_ac as *mut u32 as *mut c_void,
            size_of::<u32>() as u32,
            &mut returned,
        )
    };
    let app_container = ok != 0 && returned >= size_of::<u32>() as u32 && is_ac != 0;

    let mut in_job = 0i32;
    // SAFETY: 当前进程伪句柄有效；NULL job 表示查询是否属于任意 Job。
    let ok = unsafe { IsProcessInJob(process, ptr::null_mut(), &mut in_job) };
    let job_assigned = ok != 0 && in_job != 0;

    let mut wsa = WSADATA::default();
    // SAFETY: Winsock 2.2 初始化，结构体有效。
    let socket_denied = if unsafe { WSAStartup(0x0202, &mut wsa) } == 0 {
        // SAFETY: AF_INET/SOCK_STREAM 为合法参数；AppContainer 内应返回 INVALID_SOCKET。
        let sock = unsafe { socket(AF_INET as i32, SOCK_STREAM, 0) };
        let denied = sock == INVALID_SOCKET;
        if !denied {
            // SAFETY: socket 创建成功，按 Winsock 规则关闭。
            unsafe { closesocket(sock) };
        }
        // SAFETY: 与上面的 WSAStartup 成对。
        unsafe { WSACleanup() };
        denied
    } else {
        false
    };

    println!(
        "app_container={} in_job={} socket_denied={}",
        u8::from(app_container),
        u8::from(job_assigned),
        u8::from(socket_denied)
    );
    app_container && job_assigned && socket_denied
}

#[cfg(test)]
mod tests {
    use super::parse_report;

    #[test]
    fn parses_child_report() {
        assert_eq!(
            parse_report("app_container=1 in_job=1 socket_denied=1").unwrap(),
            (true, true, true)
        );
        assert_eq!(
            parse_report("app_container=0 in_job=1 socket_denied=1").unwrap(),
            (false, true, true)
        );
        assert!(parse_report("garbage").is_err());
    }
}
