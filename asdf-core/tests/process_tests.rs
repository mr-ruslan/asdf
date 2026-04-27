//! Tests for `asdf_core::process` — duration parsing, process execution.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use asdf_core::process::{
    MockExecutor, ProcessContext, ProcessDef, ProcessPhase, ProcessStmt, parse_duration_ms,
};
use asdf_core::scope::Scope;
use asdf_core::status::{StatusNode, StatusState, StatusType, StatusValue};

// ---------------------------------------------------------------------------
// Duration parsing
// ---------------------------------------------------------------------------

#[test]
fn test_parse_duration_ms_seconds() {
    assert_eq!(parse_duration_ms("5s").unwrap(), 5_000);
}

#[test]
fn test_parse_duration_ms_millis() {
    assert_eq!(parse_duration_ms("100ms").unwrap(), 100);
}

#[test]
fn test_parse_duration_ms_hours() {
    assert_eq!(parse_duration_ms("2h").unwrap(), 7_200_000);
}

#[test]
fn test_parse_duration_ms_bare_int() {
    assert_eq!(parse_duration_ms("30").unwrap(), 30);
}

#[test]
fn test_parse_duration_ms_minutes() {
    assert_eq!(parse_duration_ms("3m").unwrap(), 180_000);
}

#[test]
fn test_parse_duration_ms_invalid() {
    assert!(parse_duration_ms("abc").is_err());
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn make_state(pairs: &[(&str, bool)]) -> Arc<StatusState> {
    let nodes: HashMap<_, _> = pairs
        .iter()
        .map(|(name, val)| {
            let node = Arc::new(StatusNode::new(
                vec![name.to_string()],
                StatusType::Bool,
                StatusValue::Bool(*val),
            ));
            (name.to_string(), node)
        })
        .collect();
    Arc::new(StatusState::new(nodes))
}

fn make_ctx(status: Arc<StatusState>) -> ProcessContext {
    ProcessContext {
        scope: Arc::new(Scope::new(None)),
        status,
        executor: Arc::new(MockExecutor),
        stopped: Arc::new(AtomicBool::new(false)),
        stop_notify: Arc::new(tokio::sync::Notify::new()),
        output_log: Arc::new(tokio::sync::Mutex::new(std::collections::VecDeque::new())),
        phase_tx: Arc::new(tokio::sync::watch::channel(ProcessPhase::Idle).0),
        stream_seq: Arc::new(tokio::sync::watch::channel(0u64).0),
        process_seq: Arc::new(tokio::sync::watch::channel(0u64).0),
        output_seq: Arc::new(tokio::sync::watch::channel(0u64).0),
        cached_outputs: Arc::new(tokio::sync::RwLock::new(std::collections::HashMap::new())),
        model_name: "test".to_owned(),
    }
}

// ---------------------------------------------------------------------------
// Process execution
// ---------------------------------------------------------------------------

#[test]
fn test_process_set_status() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let status = make_state(&[("flag", false)]);
        let ctx = make_ctx(Arc::clone(&status));

        let def = Arc::new(ProcessDef {
            name: "test".into(),
            body: vec![ProcessStmt::Set {
                target: vec!["flag".into()],
                value: StatusValue::Bool(true),
            }],
        });

        asdf_core::process::execute_process(def, ctx).await;

        assert_eq!(status.get("flag"), Some(StatusValue::Bool(true)));
    });
}

#[test]
fn test_process_if_branch() {
    use asdf_core::operation::{CmpOp, CondExpr};

    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let status = make_state(&[("x", true), ("y", false)]);
        let ctx = make_ctx(Arc::clone(&status));

        let def = Arc::new(ProcessDef {
            name: "test".into(),
            body: vec![ProcessStmt::If {
                cond: CondExpr::Cmp {
                    lhs: vec!["x".into()],
                    op: CmpOp::Eq,
                    rhs: StatusValue::Bool(true),
                },
                then: vec![ProcessStmt::Set {
                    target: vec!["y".into()],
                    value: StatusValue::Bool(true),
                }],
                else_: None,
            }],
        });

        asdf_core::process::execute_process(def, ctx).await;

        assert_eq!(status.get("y"), Some(StatusValue::Bool(true)));
    });
}

#[test]
fn test_process_delay() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let status = make_state(&[("done", false)]);
        let ctx = make_ctx(Arc::clone(&status));

        let def = Arc::new(ProcessDef {
            name: "test".into(),
            body: vec![
                ProcessStmt::Delay(100), // 100 ms
                ProcessStmt::Set {
                    target: vec!["done".into()],
                    value: StatusValue::Bool(true),
                },
            ],
        });

        let start = Instant::now();
        asdf_core::process::execute_process(def, ctx).await;
        let elapsed = start.elapsed();

        assert_eq!(status.get("done"), Some(StatusValue::Bool(true)));
        assert!(
            elapsed >= Duration::from_millis(90),
            "elapsed too short: {elapsed:?}"
        );
    });
}

#[test]
fn test_process_stops_on_flag() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let status = make_state(&[("flag", false)]);
        let stopped = Arc::new(AtomicBool::new(false));
        let ctx = ProcessContext {
            scope: Arc::new(Scope::new(None)),
            status: Arc::clone(&status),
            executor: Arc::new(MockExecutor),
            stopped: Arc::clone(&stopped),
            stop_notify: Arc::new(tokio::sync::Notify::new()),
            output_log: Arc::new(tokio::sync::Mutex::new(std::collections::VecDeque::new())),
            phase_tx: Arc::new(tokio::sync::watch::channel(ProcessPhase::Idle).0),
            stream_seq: Arc::new(tokio::sync::watch::channel(0u64).0),
            process_seq: Arc::new(tokio::sync::watch::channel(0u64).0),
            output_seq: Arc::new(tokio::sync::watch::channel(0u64).0),
            cached_outputs: Arc::new(tokio::sync::RwLock::new(std::collections::HashMap::new())),
            model_name: "test".to_owned(),
        };

        // Loop with a delay. Stop flag set externally should abort the loop quickly.
        let stopped_clone = Arc::clone(&stopped);
        let def = Arc::new(ProcessDef {
            name: "test".into(),
            body: vec![ProcessStmt::Loop(vec![ProcessStmt::Delay(10)])],
        });

        tokio::spawn(async move {
            tokio::time::sleep(tokio::time::Duration::from_millis(50)).await;
            stopped_clone.store(true, Ordering::Release);
        });

        // Should complete (stop flag halts the loop).
        tokio::time::timeout(
            tokio::time::Duration::from_millis(500),
            asdf_core::process::execute_process(def, ctx),
        )
        .await
        .expect("process did not stop within timeout");
    });
}
