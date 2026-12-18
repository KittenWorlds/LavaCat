#![forbid(unsafe_code)]
mod entry;

fn main() {
    entry::run(
        "quickjs-ng",
        lavacat_jsrunner::Mode::Interactive,
        lavacat_jsrunner::run_quickjs_service,
    );
}
