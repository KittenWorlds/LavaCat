//! runner 接缝 trait：脚本编译执行入口与引擎微任务源。
//!
//! [`ScriptHost`] 由引擎适配 crate 实现（当前：`lavacat-jsrt-rquickjs`）；
//! [`JsrtRuntime`](super::JsrtRuntime) 的 `eval` / `pump` 以它驱动引擎。
//! pub API 不出现任何引擎类型（Hard Rules：依赖类型不入 pub API）——脚本求值
//! 结果 v0 不透传（inline script 的求值结果由宿主丢弃），JS 回调经
//! [`JsrtListener`](super::JsrtListener) / [`JsrtTimerCallback`](super::JsrtTimerCallback)
//! 回调面进入，引擎侧值由适配 crate 在桥接层封装。
//!
//! `gate` 参数：适配 crate 的绑定层在首次 `eval` 时装配（闭包捕获 `gate` 克隆，
//! 引擎函数对象经绑定注册表访问 DOM）；检查点执行引擎作业时同样经 `gate`
//! 短借用访问文档与泵（泵不持借用，见模块文档的借用纪律）。

use super::gate::JsrtGate;

/// 脚本执行错误：错误类别 + 消息（上抛，不 panic）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptError {
    /// 错误类别。
    pub kind: ScriptErrorKind,
    /// 引擎侧错误消息（适配 crate 负责把引擎异常转为可读文本）。
    pub message: String,
}

impl ScriptError {
    /// 构造脚本错误。
    pub fn new(kind: ScriptErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for ScriptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.message)
    }
}

impl std::error::Error for ScriptError {}

/// 脚本错误类别（HTML [script processing
/// model](https://html.spec.whatwg.org/multipage/webappapis.html#script-processing-model)
/// 的错误面简化档）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptErrorKind {
    /// 脚本编译失败（语法错误）。
    Syntax,
    /// 脚本执行中抛出异常（顶层 / 微任务 / 回调，含引擎中断）。
    Runtime,
}

/// runner 接缝 trait（引擎无关）。
///
/// 实现方约束：
/// - `eval` 同步编译并执行脚本（inline script 语义）；异常以
///   [`ScriptError`] 类别上抛，不 panic、不跨接缝携带引擎类型。
/// - `run_microtasks` 清空引擎侧微任务源（promise jobs 等）到尽；引擎回调
///   在此期间经 `gate` 绑定面访问 DOM（宿主对其不持借用）。
/// - 实现体允许持有引擎句柄（`!Send`），随宿主单线程使用。
pub trait ScriptHost {
    /// 编译并同步执行一段脚本；`name` 为脚本标识（诊断/错误消息用）。
    ///
    /// # Errors
    ///
    /// 编译失败返回 [`ScriptErrorKind::Syntax`]，执行异常返回
    /// [`ScriptErrorKind::Runtime`]。
    fn eval(&mut self, gate: &JsrtGate, source: &str, name: &str) -> Result<(), ScriptError>;

    /// Settle one pending operation on the engine thread (HTML §8.1.7).
    /// The event loop runs a microtask checkpoint immediately afterwards.
    fn complete(&mut self, _completion: HostCompletion) -> Result<(), ScriptError> {
        Err(ScriptError::new(
            ScriptErrorKind::Runtime,
            "unsupported host completion",
        ))
    }

    /// Apply an HTML §4.8.11 state update before dispatching media events.
    fn update_media(&mut self, _node: crate::NodeId, _json: &str) -> Result<(), ScriptError> {
        Ok(())
    }

    /// Serialize bounded, inert global values for same-engine recovery (HTML §8).
    fn save_globals(&mut self) -> Result<String, ScriptError> {
        Ok("{}".into())
    }

    /// Restore data into a rebuilt realm and clear any replayed host requests.
    fn restore_globals(&mut self, _payload: &str) -> Result<(), ScriptError> {
        Ok(())
    }

    /// 清空引擎微任务源到尽。
    ///
    /// # Errors
    ///
    /// 微任务执行中抛出异常时以 [`ScriptErrorKind::Runtime`] 上抛。
    fn run_microtasks(&mut self, gate: &JsrtGate) -> Result<(), ScriptError>;
}

/// Operation selected by the binding, independent of the engine and backend.
/// See WebAuthn §5.1 and HTML §4.8.11.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum HostOperation {
    /// PublicKeyCredential.[[Create]].
    CreateCredential,
    /// PublicKeyCredential.[[DiscoverFromExternalSource]].
    GetCredential,
    /// PublicKeyCredential.isUserVerifyingPlatformAuthenticatorAvailable().
    PlatformAvailable,
    /// DOM §3.3 AbortSignal, payload identifies the request in this realm.
    Abort,
    /// HTMLMediaElement command, including play().
    Media,
}

/// Realm-local nonzero correlation ID. Navigation discards the entire realm.
pub type HostRequestId = u32;

/// An HTML task source request. Only owned data may be sent to I/O workers.
/// Payloads can contain credentials and must never be logged.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct HostRequest {
    /// Correlates one result with a pending operation in the same realm.
    pub id: HostRequestId,
    /// Web platform operation.
    pub operation: HostOperation,
    /// Bounded JSON. Untrusted even when produced by a built-in binding.
    pub payload: String,
    /// Set by the host during native input dispatch (HTML §6.4).
    pub user_activation: bool,
}

/// Error names at the Web IDL exception boundary (WebAuthn §5.1, HTML §4.8.11).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum HostError {
    /// Untrustworthy origin or invalid RP.
    SecurityError,
    /// User or policy declined the operation.
    NotAllowedError,
    /// The operation was cancelled.
    AbortError,
    /// The deadline expired.
    TimeoutError,
    /// No supported algorithm or source.
    NotSupportedError,
    /// An excluded credential already exists.
    InvalidStateError,
    /// Device capabilities cannot meet the request.
    ConstraintError,
    /// Invalid input length.
    DataError,
    /// Malformed Web IDL input.
    TypeError,
    /// Device or malformed response error.
    UnknownError,
}

/// A single Promise settlement. JSON is passed as data, never as source code.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct HostCompletion {
    /// Original request ID.
    pub id: HostRequestId,
    /// JSON success payload or Web IDL exception category.
    pub result: Result<String, HostError>,
}

pub(super) const MAX_MESSAGE: usize = 128 * 1024;
const MAX_PENDING: usize = 64;
const MAX_BUFFERED: usize = 1024 * 1024;

/// The queue belongs to exactly one document. The host owns the return path,
/// so realm-local identifiers are never shared across navigations.
#[derive(Default)]
pub(super) struct Requests {
    next: u32,
    bytes: usize,
    pending: std::collections::HashSet<HostRequestId>,
    outgoing: Vec<HostRequest>,
    incoming: std::collections::VecDeque<HostCompletion>,
    pub(super) active: bool,
    pub(super) secure: bool,
}

impl Requests {
    pub(super) fn submit(
        &mut self,
        operation: HostOperation,
        payload: String,
    ) -> Result<HostRequestId, HostError> {
        if payload.len() > MAX_MESSAGE
            || self.bytes + payload.len() > MAX_BUFFERED
            || self.pending.len() + self.incoming.len() >= MAX_PENDING
        {
            return Err(HostError::NotAllowedError);
        }
        loop {
            self.next = self.next.wrapping_add(1).max(1);
            if self.pending.insert(self.next) {
                break;
            }
        }
        self.bytes += payload.len();
        self.outgoing.push(HostRequest {
            id: self.next,
            operation,
            payload,
            user_activation: self.active,
        });
        Ok(self.next)
    }

    pub(super) fn discard_replay(&mut self) {
        self.bytes = 0;
        self.outgoing.clear();
        self.incoming.clear();
        self.pending.clear();
    }

    pub(super) fn drain(&mut self) -> Vec<HostRequest> {
        self.bytes = 0;
        std::mem::take(&mut self.outgoing)
    }

    pub(super) fn complete(&mut self, mut reply: HostCompletion) -> bool {
        if !self.pending.remove(&reply.id) {
            return false;
        }
        if reply
            .result
            .as_ref()
            .is_ok_and(|value| value.len() > MAX_MESSAGE)
        {
            reply.result = Err(HostError::UnknownError);
        }
        self.incoming.push_back(reply);
        true
    }

    pub(super) fn pop(&mut self) -> Option<HostCompletion> {
        self.incoming.pop_front()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_unique_and_exactly_once() {
        let mut q = Requests {
            next: u32::MAX,
            ..Default::default()
        };
        let op = HostOperation::Media;
        assert!(q.submit(op, "x".repeat(MAX_MESSAGE + 1)).is_err());
        for id in 1..=8 {
            assert_eq!(q.submit(op, "x".repeat(MAX_MESSAGE)), Ok(id));
        }
        assert!(q.submit(op, "x".into()).is_err());
        assert_eq!(q.drain().len(), 8);
        for _ in 8..MAX_PENDING {
            q.submit(op, String::new()).unwrap();
        }
        assert!(q.submit(op, String::new()).is_err());
        assert!(q.complete(HostCompletion {
            id: 3,
            result: Ok("a".repeat(MAX_MESSAGE + 1))
        }));
        assert!(!q.complete(HostCompletion {
            id: 3,
            result: Ok("null".into())
        }));
        assert_eq!(q.pop().unwrap().result, Err(HostError::UnknownError));
        assert!(q.submit(op, "x".into()).is_ok());
    }
}
