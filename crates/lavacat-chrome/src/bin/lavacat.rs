//! `lavacat` 可执行入口：启动浏览器窗口。

fn main() {
    #[cfg(all(debug_assertions, feature = "dev-runner"))]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--lavacat-jsrunner")) {
        let result = std::thread::Builder::new()
            .name("jsrunner-dev".into())
            .stack_size(32 * 1024 * 1024)
            .spawn(lavacat_jsrunner::run_quickjs_service)
            .expect("start development runner")
            .join();
        if !matches!(result, Ok(Ok(()))) {
            std::process::exit(1);
        }
        return;
    }
    if let Err(error) = lavacat_chrome::run() {
        eprintln!("lavacat: {error}");
        std::process::exit(1);
    }
}
