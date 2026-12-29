//! Platform-independent acceptance contract for OS probes.
use lavacat_sandbox_native::ProbeReport;

#[test]
fn all_os_checks_and_a_clean_exit_are_required() {
    let report = ProbeReport {
        app_container: true,
        job_assigned: true,
        job_limits_verified: true,
        read_only_section: true,
        terminated_handle_count: 257,
        socket_denied: true,
        loopback_restricted: true,
        network_timeouts: 2,
        workspace_denied: true,
        child_process_denied: true,
        child_exit_code: 0,
    };
    assert!(report.enforced());
    for missing in [
        ProbeReport {
            read_only_section: false,
            ..report
        },
        ProbeReport {
            terminated_handle_count: 0,
            ..report
        },
        ProbeReport {
            terminated_handle_count: 256,
            ..report
        },
        ProbeReport {
            app_container: false,
            ..report
        },
        ProbeReport {
            job_assigned: false,
            ..report
        },
        ProbeReport {
            job_limits_verified: false,
            ..report
        },
        ProbeReport {
            socket_denied: false,
            ..report
        },
        ProbeReport {
            loopback_restricted: false,
            ..report
        },
        ProbeReport {
            network_timeouts: 1,
            ..report
        },
        ProbeReport {
            workspace_denied: false,
            ..report
        },
        ProbeReport {
            child_process_denied: false,
            ..report
        },
        ProbeReport {
            child_exit_code: 1,
            ..report
        },
    ] {
        assert!(!missing.enforced());
    }
}

#[cfg(not(windows))]
#[test]
fn unavailable_windows_probe_does_not_report_enforcement() {
    use lavacat_sandbox_native::{SandboxError, child_self_check, probe, provision};
    assert_eq!(probe(), Err(SandboxError::UnsupportedPlatform));
    assert_eq!(
        provision(std::path::Path::new("probe.exe")),
        Err(SandboxError::UnsupportedPlatform)
    );
    assert!(!child_self_check());
}
