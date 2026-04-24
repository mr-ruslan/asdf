//! Integration tests for `asdf_parser::loader` — AST → ModelDef conversion.

use asdf_parser::{loader, parser, preprocessor};

fn load_str(src: &str) -> asdf_core::model::ModelDef {
    let pre = preprocessor::preprocess(src).unwrap();
    let prog = parser::parse(&pre.source).unwrap();
    let mut defs = loader::load_program(&prog, &pre.inline_blocks).unwrap();
    assert!(!defs.is_empty(), "expected at least one model");
    defs.drain().next().unwrap().1
}

#[test]
fn test_load_simple_monitor() {
    let src = std::fs::read_to_string("../examples/02_simple_monitor.asdf").unwrap();
    let pre = preprocessor::preprocess(&src).unwrap();
    let prog = parser::parse(&pre.source).unwrap();
    let defs = loader::load_program(&prog, &pre.inline_blocks).unwrap();

    let model = &defs["temperature_monitor"];
    assert_eq!(model.name, "temperature_monitor");
    assert!(model.streams.contains_key("raw_temperature"));
    assert!(model.streams.contains_key("temperature"));
    assert!(model.operations.contains_key("poll_temperature"));
    assert!(model.operations.contains_key("print_temperature"));
    assert!(model.processes.contains_key("poller"));
    assert!(model.processes.contains_key("printer"));
    assert!(model.tasks.contains_key("main"));

    // Verify inline code is resolved to actual content, not placeholder.
    use asdf_core::operation::CodeRef;
    let poll_op = &model.operations["poll_temperature"];
    if let Some(CodeRef::Inline { backend, code }) = &poll_op.code {
        assert_eq!(backend, "python");
        assert!(
            !code.starts_with("__inline_"),
            "inline code was not resolved: {code:?}"
        );
        assert!(code.contains("random"), "unexpected code content: {code:?}");
    } else {
        panic!("expected Inline CodeRef for poll_temperature");
    }
}

#[test]
fn test_load_adaptive_monitor() {
    let src = std::fs::read_to_string("../examples/03_adaptive_monitor.asdf").unwrap();
    let pre = preprocessor::preprocess(&src).unwrap();
    let prog = parser::parse(&pre.source).unwrap();
    let defs = loader::load_program(&prog, &pre.inline_blocks).unwrap();

    let model = &defs["adaptive_monitor"];
    assert!(model.statuses.contains_key("monitor_up"));
    assert!(model.goals.contains_key("monitor_running"));
    assert!(model.tasks.contains_key("main"));
    assert!(model.tasks.contains_key("doctor"));
    assert!(model.tasks.contains_key("log_all"));
}

#[test]
fn test_load_effect_definite_single_value() {
    let model = load_str(
        r#"
        model m {
            status up: Bool = 0
            operation fix {
                effect: { up -> 1 }
                code: python @ {: pass :}
            }
        }
        "#,
    );

    let op = &model.operations["fix"];
    assert_eq!(op.effects.len(), 1);
    assert_eq!(op.effects[0].possible_values.len(), 1);
    assert_eq!(
        op.effects[0].possible_values[0],
        asdf_core::status::StatusValue::Bool(true)
    );
}

#[test]
fn test_load_effect_indefinite_all_values() {
    let model = load_str(
        r#"
        model m {
            status up: Bool = 0
            operation maybe_fix {
                effect: { up -> ? }
                code: python @ {: pass :}
            }
        }
        "#,
    );

    let op = &model.operations["maybe_fix"];
    assert_eq!(op.effects.len(), 1);
    // Bool indefinite → [Undefined, false, true]
    assert_eq!(op.effects[0].possible_values.len(), 3);
    assert_eq!(
        op.effects[0].possible_values[0],
        asdf_core::status::StatusValue::Undefined
    );
}

#[test]
fn test_load_process_delay_seconds() {
    use asdf_core::process::ProcessStmt;

    let model = load_str(
        r#"
        model m {
            process p {
                loop {
                    delay(5s)
                }
            }
        }
        "#,
    );

    let proc = &model.processes["p"];
    if let ProcessStmt::Loop(body) = &proc.body[0] {
        if let ProcessStmt::Delay(ms) = &body[0] {
            assert_eq!(*ms, 5_000);
        } else {
            panic!("expected Delay in loop body");
        }
    } else {
        panic!("expected Loop");
    }
}

#[test]
fn test_load_task_processes_and_goals() {
    let model = load_str(
        r#"
        model m {
            status s: Bool = 0
            goal g { s == 1 }
            process p { delay(1s) }
            task main {
                run p
                want g
            }
        }
        "#,
    );

    let task = model.tasks.get("main").unwrap();
    assert!(task.processes.contains(&"p".to_owned()));
    assert!(task.goals.contains(&"g".to_owned()));
}

#[test]
fn test_load_fragment_resolves_named_code_ref() {
    use asdf_core::operation::CodeRef;

    let pre = preprocessor::preprocess(
        r#"
        fragment ping = sh @ {:
            (IP)
            ping -c1 "$IP" > /dev/null && echo 1 || echo 0
        :}

        model net {
            stream host_ip: String = "1.2.3.4"
            status host_up: Bool = 0

            operation check_host {
                in: [host_ip]
                out: [&host_up]
                code: ping
            }
        }
        "#,
    )
    .unwrap();
    let prog = parser::parse(&pre.source).unwrap();
    let defs = loader::load_program(&prog, &pre.inline_blocks).unwrap();

    let op = defs["net"].operations.get("check_host").unwrap();
    match &op.code {
        Some(CodeRef::Inline { backend, code }) => {
            assert_eq!(backend, "sh");
            assert!(code.contains("ping"), "expected ping body, got: {code}");
        }
        other => panic!("expected Inline CodeRef, got: {other:?}"),
    }
}

#[test]
fn test_load_file_backup_example() {
    let src = std::fs::read_to_string("../examples/05_file_backup.asdf").unwrap();
    let pre = preprocessor::preprocess(&src).unwrap();
    let prog = parser::parse(&pre.source).unwrap();
    let defs = loader::load_program(&prog, &pre.inline_blocks).unwrap();

    let model = &defs["file_backup"];

    // check_dest_host uses `code: ping_check` (named fragment → resolved to Inline)
    let check_dest = model.operations.get("check_dest_host").unwrap();
    assert!(
        matches!(&check_dest.code, Some(asdf_core::operation::CodeRef::Inline { backend, .. }) if backend == "sh"),
        "check_dest_host should resolve to sh inline code"
    );

    // copy_direct uses `code: copy_to_server` (named fragment)
    let copy_direct = model.operations.get("copy_direct").unwrap();
    assert!(
        matches!(&copy_direct.code, Some(asdf_core::operation::CodeRef::Inline { backend, .. }) if backend == "sh"),
        "copy_direct should resolve to sh inline code"
    );
}
