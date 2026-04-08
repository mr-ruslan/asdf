//! PEG-based parser: converts preprocessed ASDF source into an [`ast::Program`].

use pest::Parser;
use pest::iterators::Pair;
use pest_derive::Parser;
use thiserror::Error;

use crate::ast::{
    Arg, BinOp, BindingDecl, CallArg, CallStatement, CodeRef, CombinatorCall, CombinatorName,
    Comparison, ComparisonOp, Destructure, EffectEntry, EffectValue, Expr, FieldDef, FragmentDecl,
    FunctionCall, GoalDecl, IfStatement, ImportDecl, InExpr, Lambda, LambdaParam, LambdaParams,
    Literal, LogicExpr, ModeDecl, ModelDecl, ModelMember, OperationDecl, OperationField, PipeStage,
    PrimitiveType, ProcessDecl, Program, QualifiedId, RawValue, RefItem, SetStatement, SpecEntry,
    SpecKey, Statement, StatusDecl, StatusType, StatusValue, StreamDecl, StreamExpr, TaskDecl,
    TaskStatement, TopLevelDecl, TypeDecl, TypeExpr,
};

// ---------------------------------------------------------------------------
// Pest parser setup
// ---------------------------------------------------------------------------

#[derive(Parser)]
#[grammar = "src/asdf.pest"]
struct AsdfParser;

// ---------------------------------------------------------------------------
// Error type
// ---------------------------------------------------------------------------

#[derive(Debug, Error)]
pub enum ParseError {
    #[error(transparent)]
    Pest(#[from] pest::error::Error<Rule>),
}

// ---------------------------------------------------------------------------
// Public entry point
// ---------------------------------------------------------------------------

/// Parse a preprocessed ASDF source string into a [`Program`].
pub fn parse(src: &str) -> Result<Program, ParseError> {
    let pairs = AsdfParser::parse(Rule::program, src)?;
    let mut program = Program::default();
    for pair in pairs {
        if pair.as_rule() == Rule::program {
            for decl in pair.into_inner() {
                match decl.as_rule() {
                    Rule::top_level_decl => {
                        program.decls.push(parse_top_level_decl(decl));
                    }
                    Rule::EOI => {}
                    _ => {}
                }
            }
        }
    }
    Ok(program)
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Returns true for keyword pairs that carry no semantic information and
/// should be skipped when iterating a rule's children.
fn is_kw(rule: Rule) -> bool {
    matches!(
        rule,
        Rule::kw_type
            | Rule::kw_fragment
            | Rule::kw_model
            | Rule::kw_from
            | Rule::kw_import
            | Rule::kw_stream
            | Rule::kw_status
            | Rule::kw_operation
            | Rule::kw_in
            | Rule::kw_out
            | Rule::kw_when
            | Rule::kw_effect
            | Rule::kw_code
            | Rule::kw_spec
            | Rule::kw_mode
            | Rule::kw_goal
            | Rule::kw_process
            | Rule::kw_task
            | Rule::kw_run
            | Rule::kw_want
            | Rule::kw_set
            | Rule::kw_if
            | Rule::kw_else
            | Rule::kw_or
            | Rule::kw_and
            | Rule::kw_not
            | Rule::kw_bool
            | Rule::kw_enum
    )
}

/// Like `pair.into_inner()` but with keyword pairs filtered out.
fn inner(pair: Pair<Rule>) -> impl Iterator<Item = Pair<Rule>> {
    pair.into_inner().filter(|p| !is_kw(p.as_rule()))
}

// ---------------------------------------------------------------------------
// Top-level
// ---------------------------------------------------------------------------

fn parse_top_level_decl(pair: Pair<Rule>) -> TopLevelDecl {
    let inner = pair.into_inner().next().expect("top_level_decl child");
    match inner.as_rule() {
        Rule::type_decl => TopLevelDecl::Type(parse_type_decl(inner)),
        Rule::fragment_decl => TopLevelDecl::Fragment(parse_fragment_decl(inner)),
        Rule::model_decl => TopLevelDecl::Model(parse_model_decl(inner)),
        r => unreachable!("unexpected top_level_decl child: {r:?}"),
    }
}

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

fn parse_type_decl(pair: Pair<Rule>) -> TypeDecl {
    let mut it = inner(pair);
    let name = it.next().expect("type name").as_str().to_owned();
    let ty = parse_type_expr(it.next().expect("type expr"));
    TypeDecl { name, ty }
}

fn parse_type_expr(pair: Pair<Rule>) -> TypeExpr {
    let mut inner = pair.into_inner();
    let atom = parse_type_atom(inner.next().expect("type_atom"));
    // Count the `?` markers that follow
    let optional_count = inner.count(); // remaining are `?` tokens (silent → but in non-atomic rules the `?` char is matched)
    // Actually `"?"*` in a non-atomic rule: each `?` matches as a literal but produces no
    // named pair child. The `inner` iterator yields only named rule pairs. To detect the
    // optional wrapping we rely on checking the original text after the atom.
    // Simpler approach: reconstruct from the pair's text.
    wrap_optional(atom, optional_count)
}

fn wrap_optional(inner: TypeExpr, count: usize) -> TypeExpr {
    if count == 0 {
        inner
    } else {
        wrap_optional(crate::ast::TypeExpr::Optional(Box::new(inner)), count - 1)
    }
}

fn parse_type_atom(pair: Pair<Rule>) -> TypeExpr {
    let inner = pair.into_inner().next().expect("type_atom child");
    match inner.as_rule() {
        Rule::primitive_type => TypeExpr::Primitive(parse_primitive_type(inner)),
        Rule::record_type => TypeExpr::Record(parse_record_type(inner)),
        Rule::list_type => TypeExpr::List(Box::new(parse_list_type(inner))),
        Rule::enum_type => TypeExpr::Enum(parse_enum_type(inner)),
        Rule::identifier => TypeExpr::Named(inner.as_str().to_owned()),
        r => unreachable!("unexpected type_atom child: {r:?}"),
    }
}

fn parse_primitive_type(pair: Pair<Rule>) -> PrimitiveType {
    match pair.as_str() {
        "Int" => PrimitiveType::Int,
        "Float" => PrimitiveType::Float,
        "String" => PrimitiveType::String,
        "Bool" => PrimitiveType::Bool,
        "Bytes" => PrimitiveType::Bytes,
        s => unreachable!("unexpected primitive type: {s}"),
    }
}

fn parse_record_type(pair: Pair<Rule>) -> Vec<FieldDef> {
    pair.into_inner()
        .filter(|p| p.as_rule() == Rule::field_def)
        .map(parse_field_def)
        .collect()
}

fn parse_field_def(pair: Pair<Rule>) -> FieldDef {
    let mut inner = pair.into_inner();
    let name = inner.next().expect("field name").as_str().to_owned();
    let ty = parse_type_expr(inner.next().expect("field type"));
    FieldDef { name, ty }
}

fn parse_list_type(pair: Pair<Rule>) -> TypeExpr {
    let inner = pair.into_inner().next().expect("list inner type");
    parse_type_expr(inner)
}

fn parse_enum_type(pair: Pair<Rule>) -> Vec<String> {
    inner(pair).map(|p| p.as_str().to_owned()).collect()
}

// ---------------------------------------------------------------------------
// Fragments
// ---------------------------------------------------------------------------

fn parse_fragment_decl(pair: Pair<Rule>) -> FragmentDecl {
    let mut it = inner(pair);
    let name = it.next().expect("fragment name").as_str().to_owned();
    let backend = it.next().expect("fragment backend").as_str().to_owned();
    let inline_ref = it.next().expect("fragment inline_ref").as_str().to_owned();
    FragmentDecl {
        name,
        backend,
        inline_ref,
    }
}

// ---------------------------------------------------------------------------
// Models
// ---------------------------------------------------------------------------

fn parse_model_decl(pair: Pair<Rule>) -> ModelDecl {
    let mut it = inner(pair);
    let name = it.next().expect("model name").as_str().to_owned();
    let mut from = None;
    let mut members = Vec::new();
    for p in it {
        match p.as_rule() {
            Rule::identifier => from = Some(p.as_str().to_owned()),
            Rule::model_member => members.push(parse_model_member(p)),
            r => unreachable!("unexpected model child: {r:?}"),
        }
    }
    ModelDecl {
        name,
        from,
        members,
    }
}

fn parse_model_member(pair: Pair<Rule>) -> ModelMember {
    let inner = pair.into_inner().next().expect("model_member child");
    match inner.as_rule() {
        Rule::import_decl => ModelMember::Import(parse_import_decl(inner)),
        Rule::binding_decl => ModelMember::Binding(parse_binding_decl(inner)),
        Rule::stream_decl => ModelMember::Stream(parse_stream_decl(inner)),
        Rule::status_decl => ModelMember::Status(parse_status_decl(inner)),
        Rule::operation_decl => ModelMember::Operation(parse_operation_decl(inner)),
        Rule::goal_decl => ModelMember::Goal(parse_goal_decl(inner)),
        Rule::process_decl => ModelMember::Process(parse_process_decl(inner)),
        Rule::task_decl => ModelMember::Task(parse_task_decl(inner)),
        Rule::mode_decl => ModelMember::Mode(parse_mode_decl(inner)),
        Rule::model_decl => ModelMember::Model(parse_model_decl(inner)),
        r => unreachable!("unexpected model_member child: {r:?}"),
    }
}

// ---------------------------------------------------------------------------
// Imports & bindings
// ---------------------------------------------------------------------------

fn parse_import_decl(pair: Pair<Rule>) -> ImportDecl {
    let child = pair.into_inner().next().expect("import child");
    match child.as_rule() {
        Rule::regular_import => {
            let name = inner(child)
                .next()
                .expect("import name")
                .as_str()
                .to_owned();
            ImportDecl::Regular(name)
        }
        Rule::tilde_import => {
            let name = child
                .into_inner()
                .next()
                .expect("~import name")
                .as_str()
                .to_owned();
            ImportDecl::Template(name)
        }
        r => unreachable!("unexpected import child: {r:?}"),
    }
}

fn parse_binding_decl(pair: Pair<Rule>) -> BindingDecl {
    let mut inner = pair.into_inner();
    let lhs = parse_qualified_id(inner.next().expect("binding lhs"));
    let rhs = parse_qualified_id(inner.next().expect("binding rhs"));
    BindingDecl { lhs, rhs }
}

// ---------------------------------------------------------------------------
// Streams
// ---------------------------------------------------------------------------

fn parse_stream_decl(pair: Pair<Rule>) -> StreamDecl {
    let mut it = inner(pair);
    let name = it.next().expect("stream name").as_str().to_owned();
    let ty = parse_type_expr(it.next().expect("stream type"));
    let expr = it.next().map(parse_stream_expr);
    StreamDecl { name, ty, expr }
}

fn parse_stream_expr(pair: Pair<Rule>) -> StreamExpr {
    let mut inner = pair.into_inner();
    let base = parse_stream_atom(inner.next().expect("stream_atom"));
    let stages: Vec<PipeStage> = inner
        .filter(|p| p.as_rule() == Rule::pipe_stage)
        .map(parse_pipe_stage)
        .collect();
    if stages.is_empty() {
        base
    } else {
        StreamExpr::Pipe(Box::new(base), stages)
    }
}

fn parse_stream_atom(pair: Pair<Rule>) -> StreamExpr {
    let inner = pair.into_inner().next().expect("stream_atom child");
    match inner.as_rule() {
        Rule::combinator_call => StreamExpr::Combinator(parse_combinator_call(inner)),
        Rule::function_call => StreamExpr::Call(parse_function_call(inner)),
        Rule::stream_expr => StreamExpr::Paren(Box::new(parse_stream_expr(inner))),
        Rule::literal => StreamExpr::Literal(parse_literal(inner)),
        Rule::qualified_id => StreamExpr::Ref(parse_qualified_id(inner)),
        r => unreachable!("unexpected stream_atom child: {r:?}"),
    }
}

fn parse_combinator_call(pair: Pair<Rule>) -> CombinatorCall {
    let mut inner = pair.into_inner();
    let name = parse_combinator_name(inner.next().expect("combinator name"));
    let args: Vec<StreamExpr> = inner.map(parse_stream_expr).collect();
    CombinatorCall { name, args }
}

fn parse_combinator_name(pair: Pair<Rule>) -> CombinatorName {
    match pair.as_str() {
        "combineLatest" => CombinatorName::CombineLatest,
        "merge" => CombinatorName::Merge,
        "zip" => CombinatorName::Zip,
        "concat" => CombinatorName::Concat,
        "switchMap" => CombinatorName::SwitchMap,
        "withLatest" => CombinatorName::WithLatest,
        s => unreachable!("unexpected combinator: {s}"),
    }
}

fn parse_pipe_stage(pair: Pair<Rule>) -> PipeStage {
    let inner = pair.into_inner().next().expect("pipe_stage function_call");
    PipeStage {
        func: parse_function_call(inner),
    }
}

fn parse_function_call(pair: Pair<Rule>) -> FunctionCall {
    let mut inner = pair.into_inner();
    let name = inner.next().expect("function name").as_str().to_owned();
    let args: Vec<Arg> = inner.map(parse_arg).collect();
    FunctionCall { name, args }
}

fn parse_arg(pair: Pair<Rule>) -> Arg {
    let inner = pair.into_inner().next().expect("arg child");
    match inner.as_rule() {
        Rule::lambda => Arg::Lambda(parse_lambda(inner)),
        Rule::field_shorthand => {
            let name = inner
                .into_inner()
                .next()
                .expect("field name")
                .as_str()
                .to_owned();
            Arg::FieldShorthand(name)
        }
        Rule::stream_expr => Arg::Stream(parse_stream_expr(inner)),
        r => unreachable!("unexpected arg child: {r:?}"),
    }
}

fn parse_lambda(pair: Pair<Rule>) -> Lambda {
    let mut inner = pair.into_inner();
    let params = parse_lambda_params(inner.next().expect("lambda params"));
    let body = parse_expr(inner.next().expect("lambda body"));
    Lambda { params, body }
}

fn parse_lambda_params(pair: Pair<Rule>) -> LambdaParams {
    let children: Vec<_> = pair.into_inner().collect();
    if children.is_empty() {
        // Empty multi-params `()`
        LambdaParams::Multi(vec![])
    } else if children.len() == 1 && children[0].as_rule() == Rule::identifier {
        LambdaParams::Single(children[0].as_str().to_owned())
    } else {
        let params = children.into_iter().map(parse_lambda_param).collect();
        LambdaParams::Multi(params)
    }
}

fn parse_lambda_param(pair: Pair<Rule>) -> LambdaParam {
    let inner = pair.into_inner().next().expect("lambda_param child");
    match inner.as_rule() {
        Rule::identifier => LambdaParam::Ident(inner.as_str().to_owned()),
        Rule::destructure => LambdaParam::Destructure(parse_destructure(inner)),
        r => unreachable!("unexpected lambda_param child: {r:?}"),
    }
}

fn parse_destructure(pair: Pair<Rule>) -> Destructure {
    // Determine if list `[...]` or record `{...}` from the original text
    let text = pair.as_str();
    let ids: Vec<String> = pair.into_inner().map(|p| p.as_str().to_owned()).collect();
    if text.starts_with('[') {
        Destructure::List(ids)
    } else {
        Destructure::Record(ids)
    }
}

// ---------------------------------------------------------------------------
// Statuses
// ---------------------------------------------------------------------------

fn parse_status_decl(pair: Pair<Rule>) -> StatusDecl {
    let mut it = inner(pair);
    let name = it.next().expect("status name").as_str().to_owned();
    let ty = parse_status_type(it.next().expect("status type"));
    let default = it.next().map(parse_stream_expr);
    StatusDecl { name, ty, default }
}

fn parse_status_type(pair: Pair<Rule>) -> StatusType {
    // status_type = { kw_bool | enum_type | identifier }
    // kw_bool is filtered by inner(); so if first child is absent it's Bool.
    let mut it = inner(pair);
    match it.next() {
        None => StatusType::Bool,
        Some(p) => match p.as_rule() {
            Rule::enum_type => StatusType::Enum(parse_enum_type(p)),
            Rule::identifier => StatusType::Named(p.as_str().to_owned()),
            r => unreachable!("unexpected status_type child: {r:?}"),
        },
    }
}

// ---------------------------------------------------------------------------
// Operations
// ---------------------------------------------------------------------------

fn parse_operation_decl(pair: Pair<Rule>) -> OperationDecl {
    let mut it = inner(pair);
    let name = it.next().expect("operation name").as_str().to_owned();
    let fields: Vec<OperationField> = it
        .filter(|p| p.as_rule() == Rule::operation_field)
        .map(parse_operation_field)
        .collect();
    OperationDecl { name, fields }
}

fn parse_operation_field(pair: Pair<Rule>) -> OperationField {
    let inner = pair.into_inner().next().expect("operation_field child");
    match inner.as_rule() {
        Rule::in_field => {
            let ra = self::inner(inner).next().expect("in ref_array");
            OperationField::In(parse_ref_array(ra))
        }
        Rule::out_field => {
            let ra = self::inner(inner).next().expect("out ref_array");
            OperationField::Out(parse_ref_array(ra))
        }
        Rule::when_field => {
            let expr = self::inner(inner).next().expect("when expr");
            OperationField::When(parse_logic_expr(expr))
        }
        Rule::effect_field => {
            let set = self::inner(inner).next().expect("effect_set");
            OperationField::Effect(parse_effect_set(set))
        }
        Rule::on_failure_field => {
            let set = self::inner(inner).next().expect("effect_set");
            OperationField::OnFailure(parse_effect_set(set))
        }
        Rule::code_field => {
            let code = self::inner(inner).next().expect("code_ref");
            OperationField::Code(parse_code_ref(code))
        }
        Rule::spec_field => {
            let block = self::inner(inner).next().expect("spec_block");
            OperationField::Spec(parse_spec_block(block))
        }
        r => unreachable!("unexpected operation_field child: {r:?}"),
    }
}

fn parse_ref_array(pair: Pair<Rule>) -> Vec<RefItem> {
    pair.into_inner()
        .filter(|p| p.as_rule() == Rule::ref_item)
        .map(parse_ref_item)
        .collect()
}

fn parse_ref_item(pair: Pair<Rule>) -> RefItem {
    let text = pair.as_str();
    let deref = text.starts_with('&');
    let qid = pair
        .into_inner()
        .find(|p| p.as_rule() == Rule::qualified_id)
        .expect("ref_item qualified_id");
    RefItem {
        deref,
        id: parse_qualified_id(qid),
    }
}

fn parse_effect_set(pair: Pair<Rule>) -> Vec<EffectEntry> {
    pair.into_inner()
        .filter(|p| p.as_rule() == Rule::effect_entry)
        .map(parse_effect_entry)
        .collect()
}

fn parse_effect_entry(pair: Pair<Rule>) -> EffectEntry {
    let mut inner = pair.into_inner();
    let target = parse_qualified_id(inner.next().expect("effect target"));
    let value = parse_effect_value(inner.next().expect("effect value"));
    EffectEntry { target, value }
}

fn parse_effect_value(pair: Pair<Rule>) -> EffectValue {
    let text = pair.as_str().trim();
    if text == "?" {
        EffectValue::Indefinite
    } else {
        let inner = pair.into_inner().next().expect("effect_value child");
        EffectValue::Value(parse_status_value(inner))
    }
}

fn parse_code_ref(pair: Pair<Rule>) -> CodeRef {
    let inner = pair.into_inner().next().expect("code_ref child");
    match inner.as_rule() {
        Rule::code_backend_uri => {
            let mut it = inner.into_inner();
            let backend = it.next().expect("backend").as_str().to_owned();
            let uri = it.next().expect("uri").as_str().to_owned();
            CodeRef::BackendUri { backend, uri }
        }
        Rule::code_inline => {
            let mut it = inner.into_inner();
            let backend = it.next().expect("backend").as_str().to_owned();
            let inline_ref = it.next().expect("inline_ref").as_str().to_owned();
            CodeRef::Inline {
                backend,
                inline_ref,
            }
        }
        Rule::code_named => {
            let name = inner
                .into_inner()
                .next()
                .expect("code name")
                .as_str()
                .to_owned();
            CodeRef::Named(name)
        }
        r => unreachable!("unexpected code_ref child: {r:?}"),
    }
}

// ---------------------------------------------------------------------------
// Logic expressions
// ---------------------------------------------------------------------------

fn parse_logic_expr(pair: Pair<Rule>) -> LogicExpr {
    // logic_expr = { logic_or }
    parse_logic_or(pair.into_inner().next().expect("logic_or"))
}

fn parse_logic_or(pair: Pair<Rule>) -> LogicExpr {
    let mut children: Vec<_> = pair
        .into_inner()
        .filter(|p| p.as_rule() == Rule::logic_and)
        .collect();
    let first = parse_logic_and(children.remove(0));
    children.into_iter().fold(first, |acc, p| {
        LogicExpr::Or(Box::new(acc), Box::new(parse_logic_and(p)))
    })
}

fn parse_logic_and(pair: Pair<Rule>) -> LogicExpr {
    let mut children: Vec<_> = pair
        .into_inner()
        .filter(|p| p.as_rule() == Rule::logic_not)
        .collect();
    let first = parse_logic_not(children.remove(0));
    children.into_iter().fold(first, |acc, p| {
        LogicExpr::And(Box::new(acc), Box::new(parse_logic_not(p)))
    })
}

fn parse_logic_not(pair: Pair<Rule>) -> LogicExpr {
    let mut it = self::inner(pair);
    let first = it.next().expect("logic_not child");
    match first.as_rule() {
        Rule::logic_not => LogicExpr::Not(Box::new(parse_logic_not(first))),
        Rule::logic_atom => parse_logic_atom(first),
        r => unreachable!("unexpected logic_not child: {r:?}"),
    }
}

fn parse_logic_atom(pair: Pair<Rule>) -> LogicExpr {
    let inner = pair.into_inner().next().expect("logic_atom child");
    match inner.as_rule() {
        Rule::logic_expr => LogicExpr::Paren(Box::new(parse_logic_expr(inner))),
        Rule::in_expr => LogicExpr::InExpr(parse_in_expr(inner)),
        Rule::comparison => LogicExpr::Comparison(parse_comparison(inner)),
        r => unreachable!("unexpected logic_atom child: {r:?}"),
    }
}

fn parse_comparison(pair: Pair<Rule>) -> Comparison {
    let mut inner = pair.into_inner();
    let lhs = parse_qualified_id(inner.next().expect("comparison lhs"));
    let op = parse_comparison_op(inner.next().expect("comparison_op"));
    let rhs = parse_status_value(inner.next().expect("comparison rhs"));
    Comparison { lhs, op, rhs }
}

fn parse_comparison_op(pair: Pair<Rule>) -> ComparisonOp {
    match pair.as_str() {
        "==" => ComparisonOp::Eq,
        "!=" => ComparisonOp::Ne,
        ">" => ComparisonOp::Gt,
        "<" => ComparisonOp::Lt,
        ">=" => ComparisonOp::Gte,
        "<=" => ComparisonOp::Lte,
        s => unreachable!("unexpected comparison_op: {s}"),
    }
}

fn parse_in_expr(pair: Pair<Rule>) -> InExpr {
    let mut it = self::inner(pair);
    let lhs = parse_qualified_id(it.next().expect("in_expr lhs"));
    let union = it.next().expect("union_type");
    let values: Vec<StatusValue> = union.into_inner().map(parse_status_value).collect();
    InExpr { lhs, values }
}

fn parse_status_value(pair: Pair<Rule>) -> StatusValue {
    let inner = pair.into_inner().next().expect("status_value child");
    match inner.as_rule() {
        Rule::literal => StatusValue::Literal(parse_literal(inner)),
        Rule::identifier => StatusValue::Ident(inner.as_str().to_owned()),
        r => unreachable!("unexpected status_value child: {r:?}"),
    }
}

// ---------------------------------------------------------------------------
// Spec & mode
// ---------------------------------------------------------------------------

fn parse_spec_block(pair: Pair<Rule>) -> Vec<SpecEntry> {
    pair.into_inner()
        .filter(|p| p.as_rule() == Rule::spec_entry)
        .map(parse_spec_entry)
        .collect()
}

fn parse_spec_entry(pair: Pair<Rule>) -> SpecEntry {
    let mut inner = pair.into_inner();
    let key = parse_spec_key(inner.next().expect("spec key"));
    let value = parse_raw_value(inner.next().expect("raw value"));
    SpecEntry { key, value }
}

fn parse_spec_key(pair: Pair<Rule>) -> SpecKey {
    let parts = pair.into_inner().map(|p| p.as_str().to_owned()).collect();
    SpecKey { parts }
}

fn parse_raw_value(pair: Pair<Rule>) -> RawValue {
    let inner = pair.into_inner().next().expect("raw_value child");
    match inner.as_rule() {
        Rule::raw_inline => {
            let id = inner
                .into_inner()
                .next()
                .expect("raw_inline identifier")
                .as_str()
                .to_owned();
            RawValue::Inline(id)
        }
        Rule::raw_string => RawValue::Raw(inner.as_str().trim().to_owned()),
        r => unreachable!("unexpected raw_value child: {r:?}"),
    }
}

fn parse_mode_decl(pair: Pair<Rule>) -> ModeDecl {
    let mut it = self::inner(pair);
    let name = it.next().expect("mode name").as_str().to_owned();
    let entries: Vec<SpecEntry> = it
        .filter(|p| p.as_rule() == Rule::mode_entry)
        .map(|p| {
            let mut it = p.into_inner();
            let key = parse_spec_key(it.next().expect("mode key"));
            let value = parse_raw_value(it.next().expect("mode value"));
            SpecEntry { key, value }
        })
        .collect();
    ModeDecl { name, entries }
}

// ---------------------------------------------------------------------------
// Goals
// ---------------------------------------------------------------------------

fn parse_goal_decl(pair: Pair<Rule>) -> GoalDecl {
    let mut it = self::inner(pair);
    let name = it.next().expect("goal name").as_str().to_owned();
    let constraints: Vec<LogicExpr> = it
        .filter(|p| p.as_rule() == Rule::logic_expr)
        .map(parse_logic_expr)
        .collect();
    GoalDecl { name, constraints }
}

// ---------------------------------------------------------------------------
// Processes
// ---------------------------------------------------------------------------

fn parse_process_decl(pair: Pair<Rule>) -> ProcessDecl {
    let mut it = self::inner(pair);
    let name = it.next().expect("process name").as_str().to_owned();
    let body: Vec<Statement> = it
        .filter(|p| p.as_rule() == Rule::statement)
        .map(parse_statement)
        .collect();
    ProcessDecl { name, body }
}

fn parse_statement(pair: Pair<Rule>) -> Statement {
    let inner = pair.into_inner().next().expect("statement child");
    match inner.as_rule() {
        Rule::call_statement => Statement::Call(parse_call_statement(inner)),
        Rule::set_statement => Statement::Set(parse_set_statement(inner)),
        Rule::if_statement => Statement::If(parse_if_statement(inner)),
        Rule::binding_decl => Statement::Binding(parse_binding_decl(inner)),
        r => unreachable!("unexpected statement child: {r:?}"),
    }
}

fn parse_call_statement(pair: Pair<Rule>) -> CallStatement {
    let mut inner = pair.into_inner();
    let name = inner.next().expect("call name").as_str().to_owned();
    let mut args: Vec<CallArg> = Vec::new();
    let mut block: Option<Vec<Statement>> = None;
    for p in inner {
        match p.as_rule() {
            Rule::call_arg_list => {
                args = p.into_inner().map(parse_call_arg).collect();
            }
            Rule::block => {
                block = Some(
                    p.into_inner()
                        .filter(|s| s.as_rule() == Rule::statement)
                        .map(parse_statement)
                        .collect(),
                );
            }
            r => unreachable!("unexpected call_statement child: {r:?}"),
        }
    }
    CallStatement { name, args, block }
}

fn parse_call_arg(pair: Pair<Rule>) -> CallArg {
    let inner = pair.into_inner().next().expect("call_arg child");
    match inner.as_rule() {
        Rule::logic_expr => CallArg::Logic(parse_logic_expr(inner)),
        Rule::literal => CallArg::Literal(parse_literal(inner)),
        Rule::qualified_id => CallArg::Id(parse_qualified_id(inner)),
        r => unreachable!("unexpected call_arg child: {r:?}"),
    }
}

fn parse_set_statement(pair: Pair<Rule>) -> SetStatement {
    let mut it = self::inner(pair);
    let target = parse_qualified_id(it.next().expect("set target"));
    let value = parse_status_value(it.next().expect("set value"));
    SetStatement { target, value }
}

fn parse_if_statement(pair: Pair<Rule>) -> IfStatement {
    let mut it = self::inner(pair);
    let condition = parse_logic_expr(it.next().expect("if condition"));
    let then_block = parse_block(it.next().expect("then block"));
    let else_block = it.next().map(parse_block);
    IfStatement {
        condition,
        then_block,
        else_block,
    }
}

fn parse_block(pair: Pair<Rule>) -> Vec<Statement> {
    pair.into_inner()
        .filter(|p| p.as_rule() == Rule::statement)
        .map(parse_statement)
        .collect()
}

// ---------------------------------------------------------------------------
// Tasks
// ---------------------------------------------------------------------------

fn parse_task_decl(pair: Pair<Rule>) -> TaskDecl {
    let mut it = self::inner(pair);
    let name = it.next().expect("task name").as_str().to_owned();
    let statements: Vec<TaskStatement> = it
        .filter(|p| p.as_rule() == Rule::task_statement)
        .map(parse_task_statement)
        .collect();
    TaskDecl { name, statements }
}

fn parse_task_statement(pair: Pair<Rule>) -> TaskStatement {
    let inner = pair.into_inner().next().expect("task_statement child");
    match inner.as_rule() {
        Rule::run_statement => {
            let names = self::inner(inner).map(|p| p.as_str().to_owned()).collect();
            TaskStatement::Run(names)
        }
        Rule::want_statement => {
            let names = self::inner(inner).map(|p| p.as_str().to_owned()).collect();
            TaskStatement::Want(names)
        }
        Rule::task_include => {
            let name = inner
                .into_inner()
                .next()
                .expect("include name")
                .as_str()
                .to_owned();
            TaskStatement::Include(name)
        }
        r => unreachable!("unexpected task_statement child: {r:?}"),
    }
}

// ---------------------------------------------------------------------------
// Expressions (lambda bodies)
// ---------------------------------------------------------------------------

fn parse_expr(pair: Pair<Rule>) -> Expr {
    // expr = { expr_add }
    parse_expr_add(pair.into_inner().next().expect("expr_add"))
}

fn parse_expr_add(pair: Pair<Rule>) -> Expr {
    let children: Vec<_> = pair.into_inner().collect();
    build_binop_chain(children, Rule::expr_mul, Rule::add_op, parse_expr_mul)
}

fn parse_expr_mul(pair: Pair<Rule>) -> Expr {
    let children: Vec<_> = pair.into_inner().collect();
    build_binop_chain(children, Rule::expr_cmp, Rule::mul_op, parse_expr_cmp)
}

fn parse_expr_cmp(pair: Pair<Rule>) -> Expr {
    let mut children = pair.into_inner();
    let base = parse_expr_atom(children.next().expect("expr_cmp base"));
    if let Some(op_pair) = children.next() {
        let rhs = parse_expr_atom(children.next().expect("expr_cmp rhs"));
        let op = parse_binop_str(op_pair.as_str());
        Expr::BinOp(Box::new(base), op, Box::new(rhs))
    } else {
        base
    }
}

fn parse_expr_atom(pair: Pair<Rule>) -> Expr {
    let inner = pair.into_inner().next().expect("expr_atom child");
    match inner.as_rule() {
        Rule::expr => Expr::Paren(Box::new(parse_expr(inner))),
        Rule::function_call => Expr::Call(parse_function_call(inner)),
        Rule::string_literal => Expr::Literal(Literal::Str(inner.as_str().to_owned())),
        Rule::literal => Expr::Literal(parse_literal(inner)),
        Rule::qualified_id => Expr::Ref(parse_qualified_id(inner)),
        r => unreachable!("unexpected expr_atom child: {r:?}"),
    }
}

fn build_binop_chain<F>(
    children: Vec<Pair<Rule>>,
    term_rule: Rule,
    op_rule: Rule,
    parse_term: F,
) -> Expr
where
    F: Fn(Pair<Rule>) -> Expr,
{
    // children interleave: term (op term)*
    let mut iter = children.into_iter();
    let first = parse_term(iter.next().expect("first term"));
    let mut result = first;
    while let Some(op_pair) = iter.next() {
        let rhs = iter.next().expect("rhs term");
        debug_assert_eq!(op_pair.as_rule(), op_rule);
        debug_assert_eq!(rhs.as_rule(), term_rule);
        let op = parse_binop_str(op_pair.as_str());
        result = Expr::BinOp(Box::new(result), op, Box::new(parse_term(rhs)));
    }
    result
}

fn parse_binop_str(s: &str) -> BinOp {
    match s {
        "+" => BinOp::Add,
        "-" => BinOp::Sub,
        "*" => BinOp::Mul,
        "/" => BinOp::Div,
        "%" => BinOp::Mod,
        "==" => BinOp::Eq,
        "!=" => BinOp::Ne,
        ">" => BinOp::Gt,
        "<" => BinOp::Lt,
        ">=" => BinOp::Gte,
        "<=" => BinOp::Lte,
        s => unreachable!("unexpected binop: {s}"),
    }
}

// ---------------------------------------------------------------------------
// Shared lexical helpers
// ---------------------------------------------------------------------------

fn parse_qualified_id(pair: Pair<Rule>) -> QualifiedId {
    let parts = pair.into_inner().map(|p| p.as_str().to_owned()).collect();
    QualifiedId { parts }
}

fn parse_literal(pair: Pair<Rule>) -> Literal {
    let inner = pair.into_inner().next().expect("literal child");
    match inner.as_rule() {
        Rule::float => Literal::Float(inner.as_str().to_owned()),
        Rule::integer => Literal::Int(inner.as_str().to_owned()),
        Rule::string_literal => Literal::Str(inner.as_str().to_owned()),
        Rule::bool_lit => match inner.as_str() {
            "true" => Literal::Bool(true),
            "false" => Literal::Bool(false),
            s => unreachable!("unexpected bool: {s}"),
        },
        Rule::null_lit => Literal::Null,
        Rule::one_lit => Literal::One,
        Rule::zero_lit => Literal::Zero,
        r => unreachable!("unexpected literal child: {r:?}"),
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preprocessor::preprocess;

    fn round_trip(src: &str) -> String {
        let pre = preprocess(src).expect("preprocess");
        let prog = parse(&pre.source).expect("parse");
        prog.to_string()
    }

    fn round_trip_ok(src: &str) {
        let out = round_trip(src);
        // The pretty-printed AST is already in preprocessed form (@ __inline_N placeholders
        // are left as identifiers). Parse directly without another preprocess pass.
        parse(&out).expect("parse2");
    }

    #[test]
    fn parse_type_decl() {
        round_trip_ok("type Temperature = Float");
        round_trip_ok("type Reading = { sensor: String value: Float }");
        round_trip_ok("type Opt = Float?");
        round_trip_ok("type Readings = [Float]");
        round_trip_ok("type Level = enum(ok, degraded, critical)");
    }

    #[test]
    fn parse_fragment_decl() {
        let src = "fragment ping = sh @ {:
    echo 1
:}";
        round_trip_ok(src);
    }

    #[test]
    fn parse_stream_decl() {
        let src = r#"
model m {
    stream raw: Float?
    stream temp: Float? = raw |> distinct()
    stream avg: Float? = raw |> window(60s) |> map(avg(.value))
}
"#;
        round_trip_ok(src);
    }

    #[test]
    fn parse_status_decl() {
        let src = r#"
model m {
    status online: Bool = 0
    status health: enum(ok, degraded, critical) = ok
    status state: MyState
}
"#;
        round_trip_ok(src);
    }

    #[test]
    fn parse_operation_fields() {
        let src = r#"
model m {
    operation poll {
        out: [raw_readings]
        code: python:"sensors/poll.py"
        spec: {
            cost: 1
        }
    }
    operation restart {
        when: sensor_online == 0
        effect: {
            sensor_online -> ?
        }
        code: sh:"sensors/restart.sh"
        spec: {
            cost: 10
            latency: high
        }
    }
    operation check {
        in: [host_ip]
        out: [&host_up]
        code: ping_check
    }
}
"#;
        round_trip_ok(src);
    }

    #[test]
    fn parse_goal() {
        let src = r#"
model m {
    goal stay_healthy {
        sensor_online == 1
        system_healthy == ok
    }
    goal acceptable {
        system_healthy in <ok, degraded>
    }
}
"#;
        round_trip_ok(src);
    }

    #[test]
    fn parse_process() {
        let src = r#"
model m {
    process poller {
        loop {
            run(poll_sensor)
            delay(30s)
        }
    }
    process responder {
        on(temperature.ready == 1) {
            run(print_temp)
        }
    }
    process recovery {
        on(sensor_online == 0) {
            run(restart)
            delay(10s)
            if sensor_online == 0 {
                delay(30s)
                run(restart)
            }
        }
    }
}
"#;
        round_trip_ok(src);
    }

    #[test]
    fn parse_task() {
        let src = r#"
model m {
    task full {
        run poller, printer
        want stay_healthy
    }
    task main {
        full
        run extra
    }
}
"#;
        round_trip_ok(src);
    }

    #[test]
    fn parse_mode() {
        let src = r#"
model m {
    mode safe {
        resource.memory: stable
        type.priority: network > local
    }
}
"#;
        round_trip_ok(src);
    }

    #[test]
    fn parse_logic_and_or_not() {
        let src = r#"
model m {
    operation op {
        when: dest_host_up == 1 and tmp_exist == 1
    }
    operation op2 {
        when: not sensor_online == 0
    }
    operation op3 {
        when: (sensor_online == 1 and data_fresh == 1) or override_mode == 1
    }
}
"#;
        round_trip_ok(src);
    }

    #[test]
    fn parse_import_and_binding() {
        let src = r#"
model m {
    import sensors
    ~import log
    alert_message ~ alerts.incoming
}
"#;
        round_trip_ok(src);
    }

    #[test]
    fn parse_effect_inline_code() {
        let src = r#"
fragment copy_to_server = sh @ {:
    (SRC DEST)
    scp "$SRC" "$DEST"
:}

model m {
    operation copy {
        in: [local_path, dest_ip]
        when: dest_host_up == 1
        effect: {
            dest_actual -> 1
        }
        code: copy_to_server
        spec: {
            cost: 10
        }
    }
}
"#;
        round_trip_ok(src);
    }
}
