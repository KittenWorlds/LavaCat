//! 实机探针：未预配时必须 fail-closed；预配后必须验证 OS 强制执行。
#[cfg(windows)]
#[test]
fn enforces_app_container_and_job_limits() {
    let target = std::env::var_os("LAVACAT_SANDBOX_PROBE_EXE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(env!("CARGO_BIN_EXE_lavacat-sandbox-probe")));
    let result = lavacat_sandbox_native::probe_with(&target);
    if std::env::var_os("LAVACAT_SANDBOX_PROVISIONED").is_none() {
        assert!(
            !result.is_ok_and(|report| report.enforced()),
            "sandbox must not report enforced without ACL provisioning"
        );
        return;
    }
    let report = result.expect("provisioned probe should run");
    assert!(report.app_container, "AppContainer token missing");
    assert!(report.job_assigned, "child not assigned to job");
    assert!(report.socket_denied, "AppContainer socket was not denied");
    assert!(report.job_limits_verified, "job limits not enforced");
    assert_eq!(report.child_exit_code, 0);
    assert!(report.enforced());
}
