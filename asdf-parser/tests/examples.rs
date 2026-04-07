use asdf_parser::{parser, preprocessor};

fn parse_file(path: &str) {
    let src = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {path}: {e}"));
    let pre = preprocessor::preprocess(&src).unwrap_or_else(|e| panic!("preprocess {path}: {e}"));
    let prog = parser::parse(&pre.source).unwrap_or_else(|e| panic!("parse {path}: {e}"));
    // Verify pretty-printed output is also parseable.
    let out = prog.to_string();
    parser::parse(&out).unwrap_or_else(|e| panic!("re-parse {path}: {e}"));
}

#[test]
fn example_02_simple_monitor() {
    parse_file("../examples/02_simple_monitor.asdf");
}

#[test]
fn example_03_adaptive_monitor() {
    parse_file("../examples/03_adaptive_monitor.asdf");
}

#[test]
fn example_05_file_backup() {
    parse_file("../examples/05_file_backup.asdf");
}
