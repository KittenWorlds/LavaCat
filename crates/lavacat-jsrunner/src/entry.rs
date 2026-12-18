pub(crate) fn run(
    engine: &str,
    mode: lavacat_jsrunner::Mode,
    service: fn() -> Result<(), lavacat_jsrunner::RunnerError>,
) {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--manifest")) {
        match lavacat_jsrunner::manifest(engine, mode) {
            Ok(data) => println!("{data}"),
            Err(err) => {
                eprintln!("{err}");
                std::process::exit(1);
            }
        }
        return;
    }
    // Windows' default main-thread stack is too small for the supported 512 DOM
    // levels. Construct all !Send DOM/engine state inside this bounded worker.
    let result = std::thread::Builder::new()
        .name("jsrunner-main".into())
        .stack_size(32 * 1024 * 1024)
        .spawn(service)
        .expect("start runner thread")
        .join();
    match result {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
        Err(_) => std::process::exit(1),
    }
}
