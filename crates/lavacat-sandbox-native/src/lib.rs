//! 页面进程的 OS 级沙箱原语与强制探针（非 facade 层，仅限 FFI 适配面）。
//!
//! 决策见 `docs/decisions/2026-12-27-trust-boundary.md` 与
//! `docs/decisions/2026-12-27-sandbox-platform.md`。本 crate 只回答「内核是否
//! 真的执行了 AppContainer / Job object 限制」。只用合成文件和本机回环监听器。
//! 所有公开 API 均为安全函数；原生句柄与 SID 在内部构造与释放。
#![deny(unsafe_op_in_unsafe_fn)]

/// 探针子进程命令行标记（仅供本 crate 的探针可执行文件使用）。
pub const CHILD_ARG: &str = "--sandbox-child";

const HANDLE_LIMIT: u32 = 256;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

/// 探针结果。只描述这次测试，不能代替实际页面进程的启动检查。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeReport {
    /// 子进程令牌带 `TokenIsAppContainer`。
    pub app_container: bool,
    /// 子进程确实被分配给带上限的 Job object。
    pub job_assigned: bool,
    /// 同一可达回环端点的两次连接均被拒绝或均不可达。
    pub socket_denied: bool,
    /// 父进程在测试前后都确认该 SID 未获回环豁免，并核对正向连接。
    pub loopback_restricted: bool,
    /// 两次尝试中的超时次数。与 Winsock 明确拒绝分开记录。
    pub network_timeouts: u8,
    /// 无法读取本次测试在工作区新建的临时文件。
    pub workspace_denied: bool,
    /// 无法派生另一进程。
    pub child_process_denied: bool,
    /// Job object 回读的内存 / 进程数 / CPU 上限与设定一致。
    pub job_limits_verified: bool,
    /// 受限子进程可映射只读视图，写视图被 OS 明确拒绝。
    pub read_only_section: bool,
    /// 专用对照进程因句柄超限被终止时，父进程直接观测到的句柄数。
    pub terminated_handle_count: u32,
    /// 探针子进程退出码（0 表示子进程自检通过）。
    pub child_exit_code: u32,
}

impl ProbeReport {
    /// OS 强制条件和子进程自检是否全部满足。
    pub fn enforced(&self) -> bool {
        self.app_container
            && self.job_assigned
            && self.socket_denied
            && self.loopback_restricted
            && matches!(self.network_timeouts, 0 | 2)
            && self.workspace_denied
            && self.child_process_denied
            && self.job_limits_verified
            && self.read_only_section
            && self.terminated_handle_count > HANDLE_LIMIT
            && self.child_exit_code == 0
    }
}

/// 沙箱探针失败原因，不带宿主路径或系统错误文本。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxError {
    /// Win32 `GetLastError()` / `WIN32_ERROR` 代码。
    Win32(u32),
    /// 带阶段标签的 Win32 错误（仅静态阶段名，不回显路径或错误文本）。
    Win32At(&'static str, u32),
    /// `HRESULT` 负值（AppContainer SID 派生）。
    HResult(i32),
    /// 子进程输出或本地路径不可用，不回显路径。
    Protocol(&'static str),
    /// 探针拒绝项不符合预期，仅报告文件、进程与回环连接的 OS 错误码。
    ChildChecks(u32, u32, u32, u32),
    /// 当前平台尚无沙箱后端。
    UnsupportedPlatform,
}

impl std::fmt::Display for SandboxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Win32(code) => write!(f, "sandbox win32 error {code}"),
            Self::Win32At(stage, code) => write!(f, "sandbox {stage} win32 error {code}"),
            Self::HResult(code) => write!(f, "sandbox hresult {code}"),
            Self::Protocol(reason) => write!(f, "sandbox protocol failure: {reason}"),
            Self::ChildChecks(file, process, network, repeat) => write!(
                f,
                "sandbox check failed (file {file}, process {process}, network {network}, repeat {repeat})"
            ),
            Self::UnsupportedPlatform => write!(f, "sandbox backend unavailable"),
        }
    }
}

impl std::error::Error for SandboxError {}

/// 用当前可执行文件作为探针子进程运行平台沙箱检查。
///
/// 直接调用本函数时，进程自身应是由本 crate 提供的 `lavacat-sandbox-probe`
/// 可执行文件；嵌入式调用方应使用 [`probe_with`] 指向已部署的探针二进制。
pub fn probe() -> Result<ProbeReport, SandboxError> {
    let exe = std::env::current_exe().map_err(|_| SandboxError::Protocol("current_exe"))?;
    probe_with(&exe)
}

/// 用指定可执行文件作为子进程验证 OS 沙箱是否真正生效。
pub fn probe_with(executable: &std::path::Path) -> Result<ProbeReport, SandboxError> {
    #[cfg(windows)]
    {
        windows::probe_with(executable)
    }
    #[cfg(target_os = "linux")]
    {
        linux::probe_with(executable)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = executable;
        Err(SandboxError::UnsupportedPlatform)
    }
}

/// 显式为单个探针文件授予专用 SID 读取和执行权限。要求拥有该文件的写 DAC 权限。
///
/// 不更改父目录权限。沙箱探测本身不会调用此函数。
pub fn provision(executable: &std::path::Path) -> Result<(), SandboxError> {
    #[cfg(windows)]
    {
        windows::provision(executable)
    }
    #[cfg(not(windows))]
    {
        let _ = executable;
        Err(SandboxError::UnsupportedPlatform)
    }
}

/// 探针子进程入口：在已施加沙箱的进程内自检，输出单行机器可读结果。
///
/// 返回 `true` 仅表示本地自检符合预期，父进程还须独立核验网络策略与对照连接。
pub fn child_self_check() -> bool {
    #[cfg(windows)]
    {
        windows::child_self_check()
    }
    #[cfg(not(windows))]
    {
        false
    }
}
