//! 页面进程的 OS 级沙箱原语与强制探针（非 facade 层，仅限 FFI 适配面）。
//!
//! 决策见 `docs/decisions/2026-12-27-trust-boundary.md` 与
//! `docs/decisions/2026-12-27-sandbox-platform.md`。本 crate 只回答「内核是否
//! 真的执行了 AppContainer / Job object 限制」，不解析内容、不发网络请求。
//! 所有公开 API 均为安全函数；原生句柄与 SID 在内部构造与释放。
#![deny(unsafe_op_in_unsafe_fn)]

/// 探针子进程命令行标记（仅供本 crate 的探针可执行文件使用）。
pub const CHILD_ARG: &str = "--sandbox-child";

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

/// 探针结果：四项全部为 true 才允许加载不可信内容。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeReport {
    /// 子进程令牌带 `TokenIsAppContainer`。
    pub app_container: bool,
    /// 子进程确实被分配给带上限的 Job object。
    pub job_assigned: bool,
    /// AppContainer 内创建 TCP socket 被拒绝。
    pub socket_denied: bool,
    /// Job object 回读的内存 / 进程数 / CPU 上限与设定一致。
    pub job_limits_verified: bool,
    /// 探针子进程退出码（0 表示子进程自检通过）。
    pub child_exit_code: u32,
}

impl ProbeReport {
    /// 四项 OS 强制条件是否全部满足。
    pub fn enforced(&self) -> bool {
        self.app_container
            && self.job_assigned
            && self.socket_denied
            && self.job_limits_verified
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

/// 为指定可执行文件预配 AppContainer 祖先目录与文件 ACL（需管理员提权）。
///
/// 生产部署在安装阶段调用；沙箱探测本身不修改系统目录 ACL。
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
/// 返回 `true` 表示三项自检全部通过；调用方应据返回值设置退出码。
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
