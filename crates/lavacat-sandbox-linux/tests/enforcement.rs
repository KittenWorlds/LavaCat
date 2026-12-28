#![cfg(all(
    target_os = "linux",
    target_endian = "little",
    target_pointer_width = "64",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
use lavacat_sandbox_linux::{self as sandbox, Limit};
use std::process::{Command, Output, Stdio};

const PROBE: &str = env!("CARGO_BIN_EXE_lavacat-linux-probe");

fn refused_on_optional_host(output: &Output) -> bool {
    if !output.status.success()
        && std::env::var_os("LAVACAT_REQUIRE_LINUX_SANDBOX").is_none()
        && output.stderr == b"kernel denied namespaces\n"
    {
        eprintln!("kernel explicitly refused namespaces. Strict CI requires enforcement.");
        return true;
    }
    false
}

#[test]
fn enforces_limits_in_the_actual_namespaced_child() {
    let output = Command::new(PROBE)
        .env("LAVACAT_PROBE_SENTINEL", "ignored")
        .env("HOME", "/unused-profile")
        .output()
        .expect("start test probe");
    if refused_on_optional_host(&output) {
        return;
    }
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"linux-isolated-v2\n");
}

fn supervised(mode: &str) -> Output {
    let mut supervisor = sandbox::command(std::path::Path::new(PROBE))
        .arg(mode)
        .stderr(Stdio::piped())
        .spawn()
        .expect("start supervisor");
    let _lease = supervisor.stdin.take();
    supervisor.wait_with_output().expect("supervisor exit")
}

#[test]
fn distinguishes_real_limit_exits_from_a_pages_own_exit_code() {
    for (mode, expected) in [
        ("--limit-rss", Limit::Resident),
        ("--limit-cpu", Limit::Cpu),
    ] {
        let output = supervised(mode);
        if refused_on_optional_host(&output) {
            return;
        }
        assert_eq!(
            output.status.code(),
            Some(expected as i32),
            "{mode} {:?}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let rejected = supervised("--exit-code");
    assert_eq!(rejected.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("ChildExit(Some(121))"));
}

#[test]
fn verifies_a_live_budget_and_rejects_the_previous_runtime_contract() {
    use std::io::{BufRead, BufReader};
    let mut child = sandbox::command(std::path::Path::new(PROBE))
        .arg("--verify-budget")
        .stderr(Stdio::piped())
        .spawn()
        .expect("start supervisor");
    let mut ready = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    if ready.is_empty() {
        let output = child.wait_with_output().unwrap();
        if refused_on_optional_host(&output) {
            return;
        }
        panic!(
            "probe not ready {:?}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let capability = ready.trim().to_owned();
    let old = capability.replace("linux-isolated-v2:", "linux-isolated-v1:");
    let stale = sandbox::verified_pid(child.id(), &[old]);
    let current = sandbox::verified_pid(child.id(), &[capability]);
    let stopped = sandbox::stop(&mut child);
    assert_eq!(stale, Err(sandbox::Error::Verification));
    assert_ne!(current.unwrap(), child.id());
    assert_eq!(stopped, None);
    assert!(child.wait().unwrap().success());
}
