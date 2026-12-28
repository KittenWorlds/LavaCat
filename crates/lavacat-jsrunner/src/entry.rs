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
    if let Err(error) = service() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
