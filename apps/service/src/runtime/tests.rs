//! Integration and authorization tests for `ServiceRuntime`.

use std::time::Duration;

use optimizer_common::AppPaths;
use optimizer_core::{PriorityClass, ProcessRule, WatchdogMetric, WatchdogRule};
use optimizer_ipc::{ClientIdentity, IpcClient, IpcCommand, IpcHandler, IpcRequest};
use serde_json::{json, Value};
use tokio::sync::watch;

use super::authorization::AuthPolicy;
use super::ServiceRuntime;

#[test]
fn runtime_enforces_ipc_authorization_and_audits_denials() {
    let tmp_dir = std::env::temp_dir().join(format!("rso_srv_auth_{}", std::process::id()));
    let paths = AppPaths::from_root(&tmp_dir);
    let runtime = ServiceRuntime::initialize_with_policy(
        paths,
        None,
        AuthPolicy::for_test(true),
    )
    .expect("init runtime");

    let std_user = ClientIdentity {
        pid: std::process::id(),
        session_id: 1,
        username: Some("HOST\\standard_user".into()),
        user_sid: Some("S-1-5-21-1000-2000".into()),
        is_elevated: false,
        exe_path: Some("C:\\Users\\Public\\untrusted.exe".into()),
    };
    let admin_user = ClientIdentity {
        pid: std::process::id(),
        session_id: 1,
        username: Some("HOST\\admin".into()),
        user_sid: Some("S-1-5-21-1000-500".into()),
        is_elevated: true,
        exe_path: Some("C:\\Program Files\\RustSystemOptimizer\\SystemOptimizer.exe".into()),
    };

    // 1. Standard user is denied UpsertRule (global mutation) and denial is audited in SQLite
    let mut rule = ProcessRule::new("Auth Test Rule", "sample_encoder.exe");
    rule.priority = Some(PriorityClass::BelowNormal);
    let deny_resp = runtime.handle_request(
        &std_user,
        IpcRequest::new(IpcCommand::UpsertRule, serde_json::to_value(&rule).unwrap()),
    );
    assert!(!deny_resp.success);
    assert_eq!(
        deny_resp.error.as_ref().map(|e| e.code.as_str()),
        Some("ACCESS_DENIED")
    );

    // 2. Untrusted non-elevated binary cannot spoof ReportForegroundPid, and repeated bursts
    //    are all denied while coalescing duplicate SQLite audit rows within 60s.
    for _ in 0..3 {
        let fg_deny = runtime.handle_request(
            &std_user,
            IpcRequest::new(
                IpcCommand::ReportForegroundPid,
                json!({ "pid": std::process::id() }),
            ),
        );
        assert!(!fg_deny.success);
        assert_eq!(
            fg_deny.error.as_ref().map(|e| e.code.as_str()),
            Some("ACCESS_DENIED")
        );
    }

    // 3. Elevated administrator succeeds on UpsertRule & WatchdogRule
    let allow_resp = runtime.handle_request(
        &admin_user,
        IpcRequest::new(IpcCommand::UpsertRule, serde_json::to_value(&rule).unwrap()),
    );
    assert!(allow_resp.success);

    let wd = WatchdogRule::new(
        "Auth Test Watchdog",
        "chrome.exe",
        WatchdogMetric::WorkingSetMb,
        4096.0,
        optimizer_core::WatchdogAction::NotifyOnly,
    );
    let wd_resp = runtime.handle_request(
        &admin_user,
        IpcRequest::new(
            IpcCommand::UpsertWatchdogRule,
            serde_json::to_value(&wd).unwrap(),
        ),
    );
    assert!(wd_resp.success);

    // 4. Verify authorization denials were audited (exactly 2 rows: UpsertRule + coalesced ReportForegroundPid)
    let logs = runtime
        .storage
        .query_operation_logs(Some("ipc"), None, Some("authorization_denied"), 20)
        .expect("query audit logs");
    assert_eq!(logs.len(), 2);

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[tokio::test]
async fn end_to_end_service_runtime_over_secured_named_pipe() {
    let tmp_dir = std::env::temp_dir().join(format!("rso_srv_e2e_{}", std::process::id()));
    let paths = AppPaths::from_root(&tmp_dir);
    let pipe_name = format!(r"\\.\pipe\RustSystemOptimizer_E2E_{}", std::process::id());

    // Disable exe-path pinning in test harness since test binary is cargo's test runner, not SystemOptimizer.exe.
    let runtime = ServiceRuntime::initialize_with_policy(
        paths,
        Some(pipe_name.clone()),
        AuthPolicy::for_test(false),
    )
    .expect("init runtime");
    let (tx, rx) = watch::channel(false);
    let srv_handle = tokio::spawn(async move {
        runtime
            .run_until_shutdown(rx)
            .await
            .expect("service runtime exit cleanly");
    });

    tokio::time::sleep(Duration::from_millis(150)).await;

    let client = IpcClient::new(pipe_name, Duration::from_secs(5));

    // 1. Ping & Service Status (read-only allowed for both standard user and admin)
    let status = client
        .send_command(IpcCommand::GetServiceStatus, Value::Null)
        .await
        .expect("GetServiceStatus");
    assert_eq!(status["connected_to_service"], json!(true));
    assert_eq!(status["mode"], json!("service"));
    assert_eq!(status["monitor_healthy"], json!(true));

    // 2. System snapshot & Process list
    let snap = client
        .send_command(IpcCommand::GetSystemSnapshot, Value::Null)
        .await
        .expect("GetSystemSnapshot");
    assert!(snap["process_count"].as_u64().unwrap_or(0) > 0);
    assert!(snap["memory"]["total_physical_bytes"].as_u64().unwrap_or(0) > 0);
    assert_eq!(snap["cpu_metric_healthy"], json!(true));

    let procs = client
        .send_command(IpcCommand::GetProcessList, Value::Null)
        .await
        .expect("GetProcessList");
    assert!(procs.as_array().map(|a| !a.is_empty()).unwrap_or(false));

    // 3. Report interactive foreground PID for our own live process (same session) -> accepted!
    let fg_ack = client
        .send_command(
            IpcCommand::ReportForegroundPid,
            json!({ "pid": std::process::id() }),
        )
        .await
        .expect("ReportForegroundPid");
    assert_eq!(fg_ack["accepted"], json!(true));

    // Reporting System PID 4 must be rejected cleanly
    let bad_fg = client
        .send_command(IpcCommand::ReportForegroundPid, json!({ "pid": 4 }))
        .await;
    assert!(bad_fg.is_err());

    let status2 = client
        .send_command(IpcCommand::GetServiceStatus, Value::Null)
        .await
        .expect("GetServiceStatus after fg report");
    assert_eq!(status2["foreground_pid_synced"], json!(true));

    // 4. Operation logs & CSV export
    let logs = client
        .send_command(IpcCommand::GetOperationLogs, json!({ "limit": 20 }))
        .await
        .expect("GetOperationLogs");
    assert!(logs.as_array().map(|a| !a.is_empty()).unwrap_or(false));

    let csv_resp = client
        .send_command(IpcCommand::ExportLogsCsv, json!({ "limit": 50 }))
        .await
        .expect("ExportLogsCsv");
    assert!(csv_resp["csv"]
        .as_str()
        .unwrap_or("")
        .contains("category,action"));

    // 5. Global admin mutation respects actual elevation of the test runner process
    let mut rule = ProcessRule::new("E2E Encoder Rule", "sample_encoder.exe");
    rule.priority = Some(PriorityClass::BelowNormal);
    let rule_res = client
        .send_command(IpcCommand::UpsertRule, serde_json::to_value(&rule).unwrap())
        .await;
    if optimizer_windows::process::control::is_current_process_elevated() {
        assert!(rule_res.is_ok(), "elevated test runner should be authorized");
    } else {
        assert!(
            rule_res.is_err(),
            "non-elevated test runner must be denied global UpsertRule"
        );
    }

    // 6. Clean shutdown
    let _ = tx.send(true);
    let _ = srv_handle.await;
    let _ = std::fs::remove_dir_all(&tmp_dir);
}
