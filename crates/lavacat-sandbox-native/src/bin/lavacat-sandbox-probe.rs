//! 平台沙箱强制探针可执行文件。
//! 无参数：用自身作为子进程执行探针；`provision <exe>`：只预配指定文件的 ACL；
//! `<exe>`：对指定可执行文件执行探针。
fn main() {
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if args.get(1).map(|a| a.as_os_str()) == Some(std::ffi::OsStr::new("provision")) {
        let Some(target) = args.get(2) else {
            eprintln!("usage: lavacat-sandbox-probe provision <exe>");
            std::process::exit(2);
        };
        match lavacat_sandbox_native::provision(std::path::Path::new(target)) {
            Ok(()) => return,
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(2);
            }
        }
    }
    if args.get(1).is_some_and(|arg| arg == "--grandchild") {
        return;
    }
    if args
        .get(1)
        .is_some_and(|arg| arg == lavacat_sandbox_native::CHILD_ARG)
    {
        std::process::exit(i32::from(!lavacat_sandbox_native::child_self_check()));
    }
    let result = match args.get(1) {
        Some(target) => lavacat_sandbox_native::probe_with(std::path::Path::new(target)),
        None => lavacat_sandbox_native::probe(),
    };
    match result {
        Ok(report) => {
            println!("{report:?}");
            std::process::exit(i32::from(!report.enforced()));
        }
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
    }
}
