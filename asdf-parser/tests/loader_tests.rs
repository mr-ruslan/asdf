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
    // Bool indefinite → [false, true]
    assert_eq!(op.effects[0].possible_values.len(), 2);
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
