//! LavaCat 浏览器外壳：窗口、输入、导航与自绘 UI。
//!
//! 上游：`winit`（窗口与输入）+ `wgpu`（呈现 surface）。`vello_cpu` 的
//! `Pixmap` 经纹理上传复用同一呈现路径；`vello_hybrid`（GPU 光栅）待接入时
//! 共用本层的 surface（决策见 `docs/decisions/2026-10-01-crate-selection.md`）。
//!
//! 本层把各下层串成一条导航管线，并持有渲染隔离线程与 `catch_unwind` 兜底
//! （见 AGENTS.md 硬规则「渲染隔离」）。模块分工：
//!
//! - [`pipeline`]：HTML 字符串 → 级联 → 布局 → 片段树 → paint 显示列表；
//! - [`resources`]：子资源（外链 CSS + 图片 + @font-face 字体 + 外链脚本）清单解析、并发抓取与解码编排；
//! - [`script`]：页面脚本编排（K5 T3）：ScriptHost 装配、注入钩子（querySelector /
//!   getComputedStyle 经 lavacat-css）、事件间隙任务泵、DOM 变更重排触发；
//! - [`render`]：渲染隔离线程（panic 兜底，线程存活可继续服务）；
//! - [`ui`]：自绘工具带状态机（纯逻辑，可测试）；
//! - [`scrollbar`]：滚动几何与拖拽状态机（纯逻辑，可测试）；
//! - [`selection`]：页面文本选区状态机（纯逻辑，可测试）；
//! - [`history`]：会话历史栈（纯逻辑，可测试）；
//! - [`runner`]：运行进程控制器并接收不可变排版快照；
//! - [`media`] / [`webauthn`]：浏览器持有的媒体会话、认证器和可信提示；
//! - `app`（私有）：winit 事件循环、输入转译与 wgpu 呈现。
//!
//! 单独启用 `window` 可构建不链接 JS 引擎的浏览器。页面 DOM、脚本和排版
//! 归子进程。默认的 `script` 用于无头调用，`dev-runner` 让调试版在未安装
//! 独立发行包时也能通过子进程打开网页。

#![forbid(unsafe_code)]

#[cfg(feature = "pipeline")]
pub mod bench;
#[cfg(feature = "history")]
pub mod history;
#[cfg(feature = "media")]
pub mod media;
#[cfg(feature = "pipeline")]
pub use lavacat_page::pipeline;
#[cfg(feature = "render")]
pub mod render;
#[cfg(feature = "resources")]
pub use lavacat_page::resources;
#[cfg(feature = "runner")]
pub mod runner;
#[cfg(feature = "script")]
pub use lavacat_page::script;
#[cfg(feature = "scrollbar")]
pub mod scrollbar;
#[cfg(feature = "selection")]
pub mod selection;
#[cfg(feature = "ui")]
pub mod ui;
#[cfg(feature = "webauthn")]
pub mod webauthn;

#[cfg(feature = "window")]
mod app;

/// 启动浏览器窗口（阻塞至关闭）。
///
/// # Errors
///
/// 事件循环或 GPU 初始化失败时返回错误。
#[cfg(feature = "window")]
pub fn run() -> Result<(), crate::app::AppError> {
    crate::app::run()
}
