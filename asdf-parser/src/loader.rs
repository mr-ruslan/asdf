//! Converts a parsed [`ast::Program`] into a map of [`ModelDef`] values
//! ready for the runtime.
//!
//! This is the bridge between the parser and `asdf-core`. It lives in the
//! parser crate because it depends on both `ast` (here) and `asdf-core`.

use std::collections::HashMap;

use tracing::warn;

use asdf_core::{
    error::RuntimeError,
    model::{GoalDef, ImportEntry, ModeDef, ModelDef, QPath, StatusDecl, StreamDecl, TaskDef},
    operation::{CmpOp, CodeRef, CondExpr, EffectEntry, OperationDef},
    process::{ProcessDef, ProcessStmt, parse_duration_ms},
    status::{StatusType, StatusValue},
    stream::StreamType,
};

use crate::ast::{
    self, ComparisonOp, EffectValue, Literal, LogicExpr, ModelMember, OperationField, Program,
    StatusValue as AstStatusValue, TaskStatement, TopLevelDecl,
};
use crate::preprocessor::InlineBlock;

// ---------------------------------------------------------------------------
// Public entry point
// ---------------------------------------------------------------------------

/// Convert an [`ast::Program`] into a map of flat [`ModelDef`] values.
///
/// Nested models are pulled out into the map using dotted names
/// (e.g. `outer.inner`). Inheritance is NOT resolved here — call
/// [`asdf_core::import::resolve_inheritance`] afterwards.
pub fn load_program(
    program: &Program,
    inline_blocks: &[InlineBlock],
) -> Result<HashMap<String, ModelDef>, RuntimeError> {
    let mut defs: HashMap<String, ModelDef> = HashMap::new();

    // Collect top-level fragment declarations, resolving their inline code.
    let mut fragments: HashMap<String, CodeRef> = HashMap::new();
    for decl in &program.decls {
        if let TopLevelDecl::Fragment(f) = decl {
            let code = f
                .inline_ref
                .strip_prefix("__inline_")
                .and_then(|s| s.parse::<usize>().ok())
                .and_then(|n| inline_blocks.get(n))
                .map(|b| b.content.clone())
                .unwrap_or_else(|| f.inline_ref.clone());
            fragments.insert(
                f.name.clone(),
                CodeRef::Inline {
                    backend: f.backend.clone(),
                    code,
                },
            );
        }
    }

    // Collect all top-level model declarations.
    let mut ast_models: HashMap<String, &ast::ModelDecl> = HashMap::new();
    for decl in &program.decls {
        if let TopLevelDecl::Model(m) = decl {
            ast_models.insert(m.name.clone(), m);
        }
    }

    // Build each top-level model.
    for (name, decl) in &ast_models {
        let model = build_model(decl, None, &ast_models, inline_blocks, &fragments)?;
        // Extract nested models into the flat map.
        collect_nested(&model, &mut defs);
        defs.insert(name.clone(), model);
    }

    Ok(defs)
}

/// Recursively extract nested models into the flat map with dotted keys.
fn collect_nested(model: &ModelDef, out: &mut HashMap<String, ModelDef>) {
    for (nested_name, nested_def) in &model.nested {
        let full_name = format!("{}.{}", model.name, nested_name);
        let mut owned = nested_def.clone();
        owned.name = full_name.clone();
        collect_nested(&owned, out);
        out.insert(full_name, owned);
    }
}

// ---------------------------------------------------------------------------
// Model building
// ---------------------------------------------------------------------------

fn build_model(
    decl: &ast::ModelDecl,
    _prefix: Option<&str>,
    _all: &HashMap<String, &ast::ModelDecl>,
    inline_blocks: &[InlineBlock],
    fragments: &HashMap<String, CodeRef>,
) -> Result<ModelDef, RuntimeError> {
    let mut def = ModelDef {
        name: decl.name.clone(),
        parent: decl.from.clone(),
        ..Default::default()
    };

    // Collect status types first so we can resolve `-> ?` effects.
    let mut status_types: HashMap<String, StatusType> = HashMap::new();
    for member in &decl.members {
        if let ModelMember::Status(s) = member {
            status_types.insert(s.name.clone(), build_status_type(&s.ty));
        }
    }

    for member in &decl.members {
        match member {
            ModelMember::Import(imp) => {
                let entry = match imp {
                    ast::ImportDecl::Regular(name) => ImportEntry {
                        name: name.clone(),
                        template: false,
                    },
                    ast::ImportDecl::Template(name) => ImportEntry {
                        name: name.clone(),
                        template: true,
                    },
                };
                def.imports.push(entry);
            }

            ModelMember::Binding(b) => {
                def.bindings
                    .push((b.lhs.parts.clone(), b.rhs.parts.clone()));
            }

            ModelMember::Stream(s) => {
                // Check for pipe-derived streams (e.g. `bar |> distinct()`) and
                // record them in distinct_bindings so the runtime can wire them up.
                if let Some(ast::StreamExpr::Pipe(base, stages)) = &s.expr
                    && let ast::StreamExpr::Ref(src_id) = base.as_ref()
                    && stages.len() == 1
                    && stages[0].func.name == "distinct"
                    && stages[0].func.args.is_empty()
                {
                    def.distinct_bindings
                        .push((vec![s.name.clone()], src_id.parts.clone()));
                }

                let decl_s = StreamDecl {
                    name: s.name.clone(),
                    ty: build_stream_type(&s.ty),
                    expr: s.expr.as_ref().map(|e| format!("{e}")),
                };
                def.streams.insert(s.name.clone(), decl_s);
            }

            ModelMember::Status(s) => {
                let ty = build_status_type(&s.ty);
                let default = s.default.as_ref().and_then(stream_expr_to_status_value);
                let sdecl = StatusDecl {
                    name: s.name.clone(),
                    ty,
                    default,
                };
                def.statuses.insert(s.name.clone(), sdecl);
            }

            ModelMember::Operation(op) => {
                let op_def = build_operation(op, &status_types, inline_blocks, fragments)?;
                def.operations.insert(op.name.clone(), op_def);
            }

            ModelMember::Goal(g) => {
                let goal = build_goal(g)?;
                def.goals.insert(g.name.clone(), goal);
            }

            ModelMember::Process(p) => {
                let proc = build_process(p)?;
                def.processes.insert(p.name.clone(), proc);
            }

            ModelMember::Task(t) => {
                let task = build_task(t, &def.tasks)?;
                def.tasks.insert(t.name.clone(), task);
            }

            ModelMember::Mode(m) => {
                let mode = build_mode(m);
                def.modes.insert(m.name.clone(), mode);
            }

            ModelMember::Model(nested) => {
                let nested_def =
                    build_model(nested, Some(&decl.name), _all, inline_blocks, fragments)?;
                def.nested.insert(nested.name.clone(), nested_def);
            }
        }
    }

    // Auto-declare `<stream>.ready` and `<stream>.null` for every stream.
    for sname in def.streams.keys().cloned().collect::<Vec<_>>() {
        let ready_name = format!("{sname}.ready");
        def.statuses.insert(
            ready_name.clone(),
            asdf_core::model::StatusDecl {
                name: ready_name,
                ty: StatusType::Bool,
                default: Some(StatusValue::Bool(false)),
            },
        );
        let null_name = format!("{sname}.null");
        def.statuses.insert(
            null_name.clone(),
            asdf_core::model::StatusDecl {
                name: null_name,
                ty: StatusType::Bool,
                default: Some(StatusValue::Bool(true)),
            },
        );
    }

    Ok(def)
}

// ---------------------------------------------------------------------------
// StreamType
// ---------------------------------------------------------------------------

fn build_stream_type(ty: &ast::TypeExpr) -> StreamType {
    match ty {
        ast::TypeExpr::Primitive(p) => match p {
            ast::PrimitiveType::Int => StreamType::Int,
            ast::PrimitiveType::Float => StreamType::Float,
            ast::PrimitiveType::String => StreamType::String,
            ast::PrimitiveType::Bool => StreamType::Bool,
            ast::PrimitiveType::Bytes => StreamType::Bytes,
        },
        ast::TypeExpr::Record(fields) => StreamType::Record(
            fields
                .iter()
                .map(|f| (f.name.clone(), build_stream_type(&f.ty)))
                .collect(),
        ),
        ast::TypeExpr::List(inner) => StreamType::List(Box::new(build_stream_type(inner))),
        ast::TypeExpr::Enum(variants) => StreamType::Enum(variants.clone()),
        ast::TypeExpr::Named(n) => StreamType::Named(n.clone()),
        ast::TypeExpr::Optional(inner) => StreamType::Optional(Box::new(build_stream_type(inner))),
    }
}

// ---------------------------------------------------------------------------
// StatusType
// ---------------------------------------------------------------------------

fn build_status_type(ty: &ast::StatusType) -> StatusType {
    match ty {
        ast::StatusType::Bool => StatusType::Bool,
        ast::StatusType::Enum(variants) => StatusType::Enum(variants.clone()),
        ast::StatusType::Named(n) => {
            warn!(
                name = n,
                "named status type not resolvable — defaulting to Bool"
            );
            StatusType::Bool
        }
    }
}

// ---------------------------------------------------------------------------
// OperationDef
// ---------------------------------------------------------------------------

fn build_operation(
    decl: &ast::OperationDecl,
    status_types: &HashMap<String, StatusType>,
    inline_blocks: &[InlineBlock],
    fragments: &HashMap<String, CodeRef>,
) -> Result<OperationDef, RuntimeError> {
    let mut inputs: Vec<QPath> = Vec::new();
    let mut outputs: Vec<QPath> = Vec::new();
    let mut status_outputs: Vec<QPath> = Vec::new();
    let mut condition: Option<CondExpr> = None;
    let mut effects: Vec<EffectEntry> = Vec::new();
    let mut code: Option<CodeRef> = None;
    let mut spec: HashMap<String, String> = HashMap::new();

    let mut on_failure: Vec<EffectEntry> = Vec::new();

    for field in &decl.fields {
        match field {
            OperationField::In(refs) => {
                inputs = refs.iter().map(|r| r.id.parts.clone()).collect();
            }
            OperationField::Out(refs) => {
                for r in refs {
                    if r.deref {
                        status_outputs.push(r.id.parts.clone());
                    } else {
                        outputs.push(r.id.parts.clone());
                    }
                }
            }
            OperationField::When(expr) => {
                condition = Some(build_cond_expr(expr)?);
            }
            OperationField::Effect(entries) | OperationField::OnFailure(entries) => {
                let is_failure = matches!(field, OperationField::OnFailure(_));
                let mut built: Vec<EffectEntry> = Vec::new();
                for e in entries {
                    let target = e.target.parts.clone();
                    let target_name = e.target.parts.join(".");
                    let possible_values = match &e.value {
                        EffectValue::Indefinite => {
                            // Prepend Undefined so that:
                            //   - apply_effects (runtime) uses first() = Undefined, setting the
                            //     status back to undefined and requiring a probe to re-determine it.
                            //   - The planner still explores all_values() branches optimistically.
                            let type_vals = if let Some(ty) = status_types.get(&target_name) {
                                ty.all_values()
                            } else {
                                warn!(target = %target_name, "unknown status type for indefinite effect — using Bool");
                                StatusType::Bool.all_values()
                            };
                            let mut vals = vec![StatusValue::Undefined];
                            vals.extend(type_vals);
                            vals
                        }
                        EffectValue::Value(v) => vec![build_status_value(v)],
                    };
                    built.push(EffectEntry {
                        target,
                        possible_values,
                    });
                }
                if is_failure {
                    on_failure.extend(built);
                } else {
                    effects.extend(built);
                }
            }
            OperationField::Code(c) => {
                code = Some(build_code_ref(c, inline_blocks, fragments));
            }
            OperationField::Spec(entries) => {
                for e in entries {
                    spec.insert(e.key.parts.join("."), format!("{}", e.value));
                }
            }
        }
    }

    // Status outputs act as indefinite effects for the planner
    for path in &status_outputs {
        let target_name = path.join(".");
        let possible_values = if let Some(ty) = status_types.get(&target_name) {
            ty.all_values()
        } else {
            StatusType::Bool.all_values()
        };
        effects.push(EffectEntry {
            target: path.clone(),
            possible_values,
        });
    }

    Ok(OperationDef {
        name: vec![decl.name.clone()],
        inputs,
        outputs,
        status_outputs,
        condition,
        effects,
        on_failure,
        code,
        spec,
    })
}

fn build_code_ref(
    c: &ast::CodeRef,
    inline_blocks: &[InlineBlock],
    fragments: &HashMap<String, CodeRef>,
) -> CodeRef {
    match c {
        ast::CodeRef::BackendUri { backend, uri } => CodeRef::BackendUri {
            backend: backend.clone(),
            uri: uri.clone(),
        },
        ast::CodeRef::Inline {
            backend,
            inline_ref,
        } => {
            // Resolve __inline_N placeholder to the actual code content.
            let code = inline_ref
                .strip_prefix("__inline_")
                .and_then(|s| s.parse::<usize>().ok())
                .and_then(|n| inline_blocks.get(n))
                .map(|b| b.content.clone())
                .unwrap_or_else(|| inline_ref.clone());
            CodeRef::Inline {
                backend: backend.clone(),
                code,
            }
        }
        ast::CodeRef::Named(n) => fragments.get(n).cloned().unwrap_or_else(|| {
            warn!(fragment = %n, "named fragment not found — keeping as Named");
            CodeRef::Named(n.clone())
        }),
    }
}

// ---------------------------------------------------------------------------
// GoalDef
// ---------------------------------------------------------------------------

fn build_goal(decl: &ast::GoalDecl) -> Result<GoalDef, RuntimeError> {
    let constraints = decl
        .constraints
        .iter()
        .map(build_cond_expr)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(GoalDef {
        name: decl.name.clone(),
        constraints,
    })
}

// ---------------------------------------------------------------------------
// ProcessDef
// ---------------------------------------------------------------------------

fn build_process(decl: &ast::ProcessDecl) -> Result<ProcessDef, RuntimeError> {
    let body = build_stmts(&decl.body)?;
    Ok(ProcessDef {
        name: decl.name.clone(),
        body,
    })
}

fn build_stmts(stmts: &[ast::Statement]) -> Result<Vec<ProcessStmt>, RuntimeError> {
    stmts.iter().map(build_stmt).collect()
}

fn build_stmt(stmt: &ast::Statement) -> Result<ProcessStmt, RuntimeError> {
    match stmt {
        ast::Statement::Call(call) => build_call_stmt(call),
        ast::Statement::Set(s) => Ok(ProcessStmt::Set {
            target: s.target.parts.clone(),
            value: build_status_value_from_sv(&s.value),
        }),
        ast::Statement::If(i) => {
            let cond = build_cond_expr(&i.condition)?;
            let then = build_stmts(&i.then_block)?;
            let else_ = i.else_block.as_ref().map(|b| build_stmts(b)).transpose()?;
            Ok(ProcessStmt::If { cond, then, else_ })
        }
        ast::Statement::Binding(b) => {
            warn!("binding in process body not supported — ignoring {}", b.lhs);
            Ok(ProcessStmt::Delay(0))
        }
    }
}

fn build_call_stmt(call: &ast::CallStatement) -> Result<ProcessStmt, RuntimeError> {
    match call.name.as_str() {
        "loop" => {
            let body = call
                .block
                .as_ref()
                .map(|b| build_stmts(b))
                .transpose()?
                .unwrap_or_default();
            Ok(ProcessStmt::Loop(body))
        }
        "on" => {
            let cond = match call.args.first() {
                Some(ast::CallArg::Logic(e)) => build_cond_expr(e)?,
                Some(ast::CallArg::Id(q)) => {
                    // Bare qualified id as condition — treat as `id == true`.
                    CondExpr::Cmp {
                        lhs: q.parts.clone(),
                        op: CmpOp::Eq,
                        rhs: StatusValue::Bool(true),
                    }
                }
                _ => {
                    return Err(RuntimeError::InvalidCondition(format!(
                        "on() requires a condition argument: {:?}",
                        call.args
                    )));
                }
            };
            let body = call
                .block
                .as_ref()
                .map(|b| build_stmts(b))
                .transpose()?
                .unwrap_or_default();
            Ok(ProcessStmt::On { cond, body })
        }
        "delay" => match call.args.first() {
            Some(ast::CallArg::Literal(Literal::Int(s))) => {
                Ok(ProcessStmt::Delay(parse_duration_ms(s)?))
            }
            Some(ast::CallArg::Literal(Literal::Float(s))) => {
                Ok(ProcessStmt::Delay(parse_duration_ms(s)?))
            }
            Some(ast::CallArg::Id(q)) => Ok(ProcessStmt::DelayStream(q.parts.clone())),
            Some(a) => Err(RuntimeError::InvalidDuration(format!("{a:?}"))),
            None => Ok(ProcessStmt::Delay(0)),
        },
        "run" => {
            let path = match call.args.first() {
                Some(ast::CallArg::Id(q)) => q.parts.clone(),
                Some(ast::CallArg::Literal(Literal::Str(s))) => vec![s.clone()],
                _ => {
                    return Err(RuntimeError::OperationNotFound(
                        "run() requires an identifier argument".to_owned(),
                    ));
                }
            };
            Ok(ProcessStmt::Run(path))
        }
        "set" => {
            // set(target, value) — also handled by ast::Statement::Set but just in case.
            let target = match call.args.first() {
                Some(ast::CallArg::Id(q)) => q.parts.clone(),
                _ => {
                    return Err(RuntimeError::StatusNotFound(
                        "set() missing target".to_owned(),
                    ));
                }
            };
            let value = match call.args.get(1) {
                Some(ast::CallArg::Literal(l)) => status_value_from_literal(l),
                Some(ast::CallArg::Id(q)) => StatusValue::Variant(q.parts.join(".")),
                _ => StatusValue::Bool(true),
            };
            Ok(ProcessStmt::Set { target, value })
        }
        other => {
            warn!(
                name = other,
                "unknown process call — treating as no-op delay(0)"
            );
            Ok(ProcessStmt::Delay(0))
        }
    }
}

// ---------------------------------------------------------------------------
// TaskDef
// ---------------------------------------------------------------------------

fn build_task(
    decl: &ast::TaskDecl,
    existing_tasks: &indexmap::IndexMap<String, TaskDef>,
) -> Result<TaskDef, RuntimeError> {
    let mut processes: Vec<String> = Vec::new();
    let mut goals: Vec<String> = Vec::new();

    for stmt in &decl.statements {
        match stmt {
            TaskStatement::Run(names) => processes.extend(names.iter().cloned()),
            TaskStatement::Want(names) => goals.extend(names.iter().cloned()),
            TaskStatement::Include(name) => {
                // Expand included task inline.
                if let Some(included) = existing_tasks.get(name) {
                    processes.extend(included.processes.iter().cloned());
                    goals.extend(included.goals.iter().cloned());
                } else {
                    warn!(
                        task = name,
                        "included task not yet defined — will be missing"
                    );
                }
            }
        }
    }

    Ok(TaskDef {
        name: decl.name.clone(),
        processes,
        goals,
    })
}

// ---------------------------------------------------------------------------
// ModeDef
// ---------------------------------------------------------------------------

fn build_mode(decl: &ast::ModeDecl) -> ModeDef {
    let entries = decl
        .entries
        .iter()
        .map(|e| (e.key.parts.join("."), format!("{}", e.value)))
        .collect();
    ModeDef {
        name: decl.name.clone(),
        entries,
    }
}

// ---------------------------------------------------------------------------
// CondExpr
// ---------------------------------------------------------------------------

fn build_cond_expr(expr: &LogicExpr) -> Result<CondExpr, RuntimeError> {
    match expr {
        LogicExpr::Comparison(c) => Ok(CondExpr::Cmp {
            lhs: c.lhs.parts.clone(),
            op: build_cmp_op(c.op),
            rhs: build_status_value(&c.rhs),
        }),
        LogicExpr::InExpr(i) => Ok(CondExpr::In {
            lhs: i.lhs.parts.clone(),
            values: i.values.iter().map(build_status_value).collect(),
        }),
        LogicExpr::Not(inner) => Ok(CondExpr::Not(Box::new(build_cond_expr(inner)?))),
        LogicExpr::And(l, r) => Ok(CondExpr::And(
            Box::new(build_cond_expr(l)?),
            Box::new(build_cond_expr(r)?),
        )),
        LogicExpr::Or(l, r) => Ok(CondExpr::Or(
            Box::new(build_cond_expr(l)?),
            Box::new(build_cond_expr(r)?),
        )),
        LogicExpr::Paren(inner) => build_cond_expr(inner),
    }
}

fn build_cmp_op(op: ComparisonOp) -> CmpOp {
    match op {
        ComparisonOp::Eq => CmpOp::Eq,
        ComparisonOp::Ne => CmpOp::Ne,
        ComparisonOp::Gt => CmpOp::Gt,
        ComparisonOp::Lt => CmpOp::Lt,
        ComparisonOp::Gte => CmpOp::Gte,
        ComparisonOp::Lte => CmpOp::Lte,
    }
}

// ---------------------------------------------------------------------------
// StatusValue helpers
// ---------------------------------------------------------------------------

fn build_status_value(v: &AstStatusValue) -> StatusValue {
    match v {
        AstStatusValue::Literal(l) => status_value_from_literal(l),
        AstStatusValue::Ident(s) => StatusValue::Variant(s.clone()),
    }
}

fn build_status_value_from_sv(v: &ast::StatusValue) -> StatusValue {
    build_status_value(v)
}

fn status_value_from_literal(l: &Literal) -> StatusValue {
    match l {
        Literal::Bool(b) => StatusValue::Bool(*b),
        Literal::One => StatusValue::Bool(true),
        Literal::Zero => StatusValue::Bool(false),
        Literal::Int(s) => {
            // Treat "0" as false, "1" as true for Bool-like contexts.
            match s.as_str() {
                "0" => StatusValue::Bool(false),
                "1" => StatusValue::Bool(true),
                other => StatusValue::Variant(other.to_owned()),
            }
        }
        Literal::Str(s) => StatusValue::Variant(s.trim_matches('"').to_owned()),
        Literal::Float(s) => StatusValue::Variant(s.clone()),
        Literal::Null => StatusValue::Variant("null".to_owned()),
    }
}

/// Try to extract a `StatusValue` from a stream expression used as a status default.
fn stream_expr_to_status_value(expr: &ast::StreamExpr) -> Option<StatusValue> {
    match expr {
        ast::StreamExpr::Literal(l) => Some(status_value_from_literal(l)),
        _ => None,
    }
}
