#![forbid(unsafe_code)]
mod entry;

fn main() {
    entry::run(lavacat_jsrunner::run_quickjs_service);
}
