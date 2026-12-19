#![forbid(unsafe_code)]
mod entry;

fn main() {
    entry::run(
        "boa",
        lavacat_jsrunner::Mode::Economy,
        lavacat_jsrunner::run_boa_service,
    );
}
