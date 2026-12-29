//! Probe only private copies. No changes to the checkout, target or their parent ACLs.
#![cfg(windows)]
use lavacat_sandbox_native as sandbox;
use std::{fs, path::Path, process::Command};

// The CLI and library share a probe identity. Do not remove its temporary
// profile while the other integration test is still using it.
static PROFILE: std::sync::Mutex<()> = std::sync::Mutex::new(());

const EXE: &str = env!("CARGO_BIN_EXE_lavacat-sandbox-probe");

#[test]
fn provisioning_refuses_non_executables_directories_and_aliases() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("marker.txt");
    fs::write(&marker, b"control").unwrap();
    let alias = dir.path().join("alias.exe");
    fs::hard_link(&marker, &alias).unwrap();
    assert!(sandbox::provision(&marker).is_err());
    assert!(sandbox::provision(&alias).is_err());
    assert!(sandbox::provision(dir.path()).is_err());
    assert!(sandbox::probe_with(&marker).is_err());
    assert!(sandbox::probe_with(&dir.path().join("missing.exe")).is_err());
    assert_eq!(fs::read(&marker).unwrap(), b"control");
}

#[test]
fn enforces_app_container_and_job_limits() {
    let _profile = PROFILE.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::Builder::new()
        .prefix("LavaCat probe ")
        .tempdir()
        .unwrap();
    let target = dir.path().join("test probe.exe");
    fs::copy(EXE, &target).unwrap();
    // The parent can normally execute this exact disposable copy.
    assert!(
        Command::new(&target)
            .arg("--grandchild")
            .status()
            .unwrap()
            .success()
    );
    sandbox::provision(&target).expect("provision only the temporary executable");
    let report = sandbox::probe_with(&target).expect("run the temporary probe");
    assert!(report.enforced(), "{report:?}");
    assert!(report.read_only_section);
    println!(
        "AppContainer mapped the anonymous section for reading and Windows denied a write view"
    );
    assert!(report.terminated_handle_count > 256);
    println!(
        "AppContainer control reaped after observing {} handles (sampled limit 256)",
        report.terminated_handle_count
    );
    println!(
        "AppContainer SID, zero capabilities and Job limits verified, workspace and child creation denied, loopback non-exempt and unreachable ({} timeouts out of 2)",
        report.network_timeouts
    );
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    dir.close().unwrap();
}

#[test]
fn cli_checks_the_installed_probe_without_provisioning_its_ancestors() {
    let _profile = PROFILE.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("probe.exe");
    fs::copy(EXE, &target).unwrap();
    let provision = Command::new(EXE)
        .arg("provision")
        .arg(&target)
        .output()
        .unwrap();
    assert!(
        provision.status.success(),
        "{:?}",
        String::from_utf8_lossy(&provision.stderr)
    );
    let result = Command::new(&target)
        .current_dir(dir.path())
        .env("LAVACAT_PROBE_SENTINEL", "parent-only")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{:?}",
        String::from_utf8_lossy(&result.stderr)
    );
    let out = String::from_utf8(result.stdout).unwrap();
    assert!(
        out.contains("workspace_denied: true")
            && out.contains("child_process_denied: true")
            && out.contains("socket_denied: true")
            && out.contains("loopback_restricted: true")
            && out.contains("read_only_section: true")
            && out.contains("terminated_handle_count: ")
    );
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    dir.close().unwrap();
}

#[test]
fn explicitly_provisioned_deployment_is_read_only() {
    let _profile = PROFILE.lock().unwrap_or_else(|e| e.into_inner());
    // Optional additional manual check. The two mandatory tests above always run.
    if std::env::var_os("LAVACAT_SANDBOX_PROVISIONED").is_some() {
        let target = std::env::var_os("LAVACAT_SANDBOX_PROBE_EXE").unwrap_or_else(|| EXE.into());
        assert!(sandbox::probe_with(Path::new(&target)).unwrap().enforced());
    }
}
