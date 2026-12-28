//! `lavacat` 可执行入口：启动浏览器窗口。

fn main() {
    #[cfg(all(debug_assertions, feature = "dev-runner"))]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--lavacat-jsrunner")) {
        if lavacat_jsrunner::run_quickjs_service().is_err() {
            std::process::exit(1);
        }
        return;
    }
    if let Err(error) = lavacat_chrome::run() {
        eprintln!("lavacat: {error}");
        std::process::exit(1);
    }
}
