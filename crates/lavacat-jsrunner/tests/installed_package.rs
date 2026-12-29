//! Exercise the actual catalog and private handshake on an extracted native archive.
#![cfg(feature = "controller")]

use lavacat_jsrunner::{Isolation, Mode, discover};
use std::{
    env::{self, consts::EXE_SUFFIX},
    path::PathBuf,
    time::Duration,
};

#[test]
#[ignore = "tools/package.py supplies a freshly extracted native package"]
fn installed_window_has_both_working_page_engines() {
    let root = PathBuf::from(env::var_os("LAVACAT_TEST_PACKAGE").expect("extracted package root"));
    assert!(root.join(format!("lavacat{EXE_SUFFIX}")).is_file());
    let policy = if cfg!(target_os = "linux") {
        Isolation::Required
    } else {
        Isolation::Trusted
    };
    for (mode, engine, suffix) in [
        (Mode::Interactive, "quickjs-ng", "quickjs"),
        (Mode::Economy, "boa", "boa"),
    ] {
        let catalog = discover(&root, mode).expect("discover installed packages");
        assert_eq!(catalog.len(), 2);
        let package = &catalog[0];
        assert_eq!(package.engine(), engine);
        assert_eq!(package.mode(), mode);
        assert_eq!(package.version(), env!("CARGO_PKG_VERSION"));
        assert!(
            package
                .executable()
                .ends_with(format!("lavacat-jsrunner-{suffix}{EXE_SUFFIX}"))
        );
        let mut runner = package
            .start_with_isolation(Duration::from_secs(15), policy)
            .expect("verify the executable and its hello");
        assert_eq!(runner.engine(), engine);
        assert_eq!(runner.is_isolated(), cfg!(target_os = "linux"));
        runner.create_context("<p id='m'>before</p>", "").unwrap();
        runner
            .evaluate("document.getElementById('m').textContent = 'packaged'")
            .unwrap();
        let frame = runner.layout(400.0, 300.0).unwrap();
        assert!(frame.nodes().any(|node| node.text().contains("packaged")));
        runner.heartbeat().unwrap();
        println!("verified {engine} {} from archive", package.version());
    }
}
