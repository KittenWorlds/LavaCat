//! Browser clipboard access and the page's DOM Selection state machine.
pub use lavacat_page::selection::{CLICK_SLOP, Selection, is_click};

/// 把文本写入系统剪贴板。
///
/// 失败只返回错误信息（调用方记录，不 panic）：剪贴板不可用时复制静默降级，
/// 不影响页面渲染与选择交互。仅支持纯文本（图片/HTML 格式不在本轮范围）。
///
/// # Errors
///
/// 剪贴板后端初始化或写入失败时返回用户可读错误。
pub fn write_clipboard(text: &str) -> Result<(), String> {
    let mut clipboard = arboard::Clipboard::new().map_err(|error| error.to_string())?;
    clipboard.set_text(text).map_err(|error| error.to_string())
}
