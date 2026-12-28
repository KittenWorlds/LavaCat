#![cfg(all(
    target_os = "linux",
    target_endian = "little",
    target_pointer_width = "64",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
use std::process::Command;

#[test]
fn enforces_limits_in_the_actual_namespaced_child() {
    let executable = env!("CARGO_BIN_EXE_lavacat-linux-probe");
    let output = Command::new(executable)
        .env("LAVACAT_PROBE_SENTINEL", "ignored")
        .env("HOME", "/unused-profile")
        .output()
        .expect("start test probe");
    if !output.status.success()
        && std::env::var_os("LAVACAT_REQUIRE_LINUX_SANDBOX").is_none()
        && output.stderr == b"kernel denied namespaces\n"
    {
        eprintln!("kernel explicitly refused namespaces. Strict CI requires enforcement.");
        return;
    }
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"linux-isolated-v1\n");
}
