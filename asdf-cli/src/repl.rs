//! Interactive REPL for the ASDF CLI.
//!
//! Commands are prefixed with `/`. Plain text input is treated as a no-op with
//! a hint. Use `rustyline` for readline editing, history, and completion.

use anyhow::Context;
use rustyline::DefaultEditor;
use rustyline::error::ReadlineError;

use asdf_api::AppState;
use asdf_core::status::StatusValue;
use asdf_core::stream::StreamValue;

const PROMPT: &str = "asdf> ";

const HELP: &str = r#"ASDF REPL commands:
  /models                     list all models and their running status
  /start <model> [task]       activate a task on a model (default task: default)
  /stop  <model>              stop a running model instance
  /get   <model> <key>        get a status or stream value
  /set   <model> <key> <val>  set a status value (true/false or variant name)
  /goal  <model> <goal>       show goal definition and satisfaction
  /task  <model> <task>       show task definition
  /help                       show this message
  /quit | /exit | Ctrl-C      exit"#;

pub async fn run_repl(state: AppState) -> anyhow::Result<()> {
    let mut rl = DefaultEditor::new().context("failed to init readline")?;
    println!("{}", HELP);

    loop {
        match rl.readline(PROMPT) {
            Ok(line) => {
                let line = line.trim().to_owned();
                if line.is_empty() {
                    continue;
                }
                let _ = rl.add_history_entry(&line);
                if handle_command(&line, &state).await {
                    return Ok(());
                }
            }
            Err(ReadlineError::Interrupted | ReadlineError::Eof) => {
                println!("Bye.");
                return Ok(());
            }
            Err(e) => return Err(e.into()),
        }
    }
}

/// Returns `true` when the user requests exit.
async fn handle_command(line: &str, state: &AppState) -> bool {
    if !line.starts_with('/') {
        println!("hint: commands start with /  — try /help");
        return false;
    }
    let parts: Vec<&str> = line.splitn(4, ' ').collect();
    let cmd = parts[0];

    match cmd {
        "/quit" | "/exit" => {
            println!("Bye.");
            return true;
        }
        "/help" => println!("{HELP}"),
        "/models" => cmd_models(state).await,
        "/start" => {
            let model = parts.get(1).copied().unwrap_or_default();
            let task = parts.get(2).copied().unwrap_or("default");
            cmd_start(state, model, task).await;
        }
        "/stop" => {
            let model = parts.get(1).copied().unwrap_or_default();
            cmd_stop(state, model).await;
        }
        "/get" => {
            let model = parts.get(1).copied().unwrap_or_default();
            let key = parts.get(2).copied().unwrap_or_default();
            cmd_get(state, model, key).await;
        }
        "/set" => {
            let model = parts.get(1).copied().unwrap_or_default();
            let key = parts.get(2).copied().unwrap_or_default();
            let val = parts.get(3).copied().unwrap_or_default();
            cmd_set(state, model, key, val).await;
        }
        "/goal" => {
            let model = parts.get(1).copied().unwrap_or_default();
            let goal = parts.get(2).copied().unwrap_or_default();
            cmd_goal(state, model, goal).await;
        }
        "/task" => {
            let model = parts.get(1).copied().unwrap_or_default();
            let task = parts.get(2).copied().unwrap_or_default();
            cmd_task(state, model, task).await;
        }
        other => println!("unknown command: {other}  — try /help"),
    }
    false
}

async fn cmd_models(state: &AppState) {
    let interp = state.interpreter.read().await;
    let running: Vec<&str> = interp.running_models().collect();
    let defs: Vec<_> = interp.definitions().collect();
    if defs.is_empty() {
        println!("(no models loaded)");
        return;
    }
    println!("{:<24} {:<10} TASKS", "MODEL", "STATUS");
    println!("{}", "-".repeat(52));
    for (name, def) in &defs {
        let status = if running.contains(name) {
            "running"
        } else {
            "stopped"
        };
        let tasks: Vec<String> = def.tasks.keys().cloned().collect();
        println!("{:<24} {:<10} {}", name, status, tasks.join(", "));
    }
}

async fn cmd_start(state: &AppState, model: &str, task: &str) {
    if model.is_empty() {
        println!("usage: /start <model> [task]");
        return;
    }
    let mut interp = state.interpreter.write().await;
    match interp.start(model, task).await {
        Ok(_) => println!("started {model} / {task}"),
        Err(e) => println!("error: {e}"),
    }
}

async fn cmd_stop(state: &AppState, model: &str) {
    if model.is_empty() {
        println!("usage: /stop <model>");
        return;
    }
    let interp = state.interpreter.read().await;
    match interp.instance(model) {
        Some(inst) => {
            inst.stop();
            println!("stopped {model}");
        }
        None => println!("model not running: {model}"),
    }
}

async fn cmd_get(state: &AppState, model: &str, key: &str) {
    if model.is_empty() || key.is_empty() {
        println!("usage: /get <model> <key>");
        return;
    }
    let interp = state.interpreter.read().await;
    if let Some(v) = interp.get_status(model, key) {
        println!("{key} (status) = {v}");
        return;
    }
    if let Some(v) = interp.get_stream(model, key) {
        println!("{key} (stream) = {v:?}");
        return;
    }
    println!("key not found: {key} in model {model}");
}

async fn cmd_set(state: &AppState, model: &str, key: &str, raw: &str) {
    if model.is_empty() || key.is_empty() || raw.is_empty() {
        println!("usage: /set <model> <key> <value>");
        return;
    }
    let interp = state.interpreter.read().await;
    // Determine type from definition
    let Some(def) = interp.definition(model) else {
        println!("model not found: {model}");
        return;
    };
    if let Some(status_decl) = def.statuses.get(key) {
        let val = match &status_decl.ty {
            asdf_core::status::StatusType::Bool => {
                StatusValue::Bool(matches!(raw, "true" | "1" | "yes"))
            }
            asdf_core::status::StatusType::Enum(_) => StatusValue::Variant(raw.to_owned()),
        };
        match interp.set_status(model, key, val) {
            Ok(()) => println!("{key} = {raw}"),
            Err(e) => println!("error: {e}"),
        }
        return;
    }
    // Try setting stream as raw string value
    match interp.set_stream(model, key, StreamValue::Str(raw.to_owned())) {
        Ok(()) => println!("{key} (stream) = {raw:?}"),
        Err(e) => println!("error: {e}"),
    }
}

async fn cmd_goal(state: &AppState, model: &str, goal: &str) {
    if model.is_empty() || goal.is_empty() {
        println!("usage: /goal <model> <goal>");
        return;
    }
    let interp = state.interpreter.read().await;
    let Some(def) = interp.definition(model) else {
        println!("model not found: {model}");
        return;
    };
    let Some(g) = def.goals.get(goal) else {
        println!("goal not found: {goal}");
        return;
    };
    println!("goal {}", g.name);
    for c in &g.constraints {
        println!("  constraint: {c:?}");
    }
    if let Some(inst) = interp.instance(model) {
        let snap = inst.status.snapshot();
        let satisfied = g.is_satisfied(&snap);
        println!("  satisfied: {satisfied}");
    } else {
        println!("  (model not running)");
    }
}

async fn cmd_task(state: &AppState, model: &str, task: &str) {
    if model.is_empty() || task.is_empty() {
        println!("usage: /task <model> <task>");
        return;
    }
    let interp = state.interpreter.read().await;
    let Some(def) = interp.definition(model) else {
        println!("model not found: {model}");
        return;
    };
    let Some(t) = def.tasks.get(task) else {
        println!("task not found: {task}");
        return;
    };
    println!("task {}", t.name);
    println!("  processes: {}", t.processes.join(", "));
    println!("  goals: {}", t.goals.join(", "));
}
