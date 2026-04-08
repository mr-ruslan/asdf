//! Abstract syntax tree types for ASDF-Lang.
//!
//! All `Display` implementations emit the "canonical" pretty-printed form of each
//! node. Indentation is tracked through the private [`FmtAt`] trait; the public
//! `Display` instances start at indent level 0.

use std::fmt;

// ---------------------------------------------------------------------------
// Internal indentation helpers
// ---------------------------------------------------------------------------

/// Write `level * 4` spaces.
fn write_indent(f: &mut fmt::Formatter<'_>, level: usize) -> fmt::Result {
    for _ in 0..level {
        write!(f, "    ")?;
    }
    Ok(())
}

/// Internal trait for indent-aware formatting.
trait FmtAt {
    fn fmt_at(&self, f: &mut fmt::Formatter<'_>, level: usize) -> fmt::Result;
}

// ---------------------------------------------------------------------------
// Top-level
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct Program {
    pub decls: Vec<TopLevelDecl>,
}

impl fmt::Display for Program {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, d) in self.decls.iter().enumerate() {
            if i > 0 {
                writeln!(f)?;
            }
            d.fmt_at(f, 0)?;
            writeln!(f)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub enum TopLevelDecl {
    Type(TypeDecl),
    Fragment(FragmentDecl),
    Model(ModelDecl),
}

impl FmtAt for TopLevelDecl {
    fn fmt_at(&self, f: &mut fmt::Formatter<'_>, level: usize) -> fmt::Result {
        match self {
            Self::Type(d) => d.fmt_at(f, level),
            Self::Fragment(d) => d.fmt_at(f, level),
            Self::Model(d) => d.fmt_at(f, level),
        }
    }
}

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct TypeDecl {
    pub name: String,
    pub ty: TypeExpr,
}

impl FmtAt for TypeDecl {
    fn fmt_at(&self, f: &mut fmt::Formatter<'_>, level: usize) -> fmt::Result {
        write_indent(f, level)?;
        write!(f, "type {} = {}", self.name, self.ty)
    }
}

#[derive(Debug, Clone)]
pub enum TypeExpr {
    Primitive(PrimitiveType),
    Record(Vec<FieldDef>),
    List(Box<TypeExpr>),
    Enum(Vec<String>),
    Named(String),
    Optional(Box<TypeExpr>),
}

impl fmt::Display for TypeExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Primitive(p) => write!(f, "{p}"),
            Self::Record(fields) => {
                writeln!(f, "{{")?;
                for fd in fields {
                    write!(f, "    {}: {}", fd.name, fd.ty)?;
                    writeln!(f)?;
                }
                write!(f, "}}")
            }
            Self::List(inner) => write!(f, "[{inner}]"),
            Self::Enum(variants) => write!(f, "enum({})", variants.join(", ")),
            Self::Named(n) => write!(f, "{n}"),
            Self::Optional(inner) => write!(f, "{inner}?"),
        }
    }
}

#[derive(Debug, Clone)]
pub enum PrimitiveType {
    Int,
    Float,
    String,
    Bool,
    Bytes,
}

impl fmt::Display for PrimitiveType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Int => write!(f, "Int"),
            Self::Float => write!(f, "Float"),
            Self::String => write!(f, "String"),
            Self::Bool => write!(f, "Bool"),
            Self::Bytes => write!(f, "Bytes"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct FieldDef {
    pub name: String,
    pub ty: TypeExpr,
}

// ---------------------------------------------------------------------------
// Fragments
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct FragmentDecl {
    pub name: String,
    pub backend: String,
    pub inline_ref: String,
}

impl FmtAt for FragmentDecl {
    fn fmt_at(&self, f: &mut fmt::Formatter<'_>, level: usize) -> fmt::Result {
        write_indent(f, level)?;
        write!(
            f,
            "fragment {} = {} @ {}",
            self.name, self.backend, self.inline_ref
        )
    }
}

// ---------------------------------------------------------------------------
// Models
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct ModelDecl {
    pub name: String,
    pub from: Option<String>,
    pub members: Vec<ModelMember>,
}

impl FmtAt for ModelDecl {
    fn fmt_at(&self, f: &mut fmt::Formatter<'_>, level: usize) -> fmt::Result {
        write_indent(f, level)?;
        write!(f, "model {}", self.name)?;
        if let Some(parent) = &self.from {
            write!(f, " from {parent}")?;
        }
        writeln!(f, " {{")?;
        for m in &self.members {
            m.fmt_at(f, level + 1)?;
            writeln!(f)?;
        }
        write_indent(f, level)?;
        write!(f, "}}")
    }
}

#[derive(Debug, Clone)]
pub enum ModelMember {
    Import(ImportDecl),
    Binding(BindingDecl),
    Stream(StreamDecl),
    Status(StatusDecl),
    Operation(OperationDecl),
    Goal(GoalDecl),
    Process(ProcessDecl),
    Task(TaskDecl),
    Mode(ModeDecl),
    Model(ModelDecl),
}

impl FmtAt for ModelMember {
    fn fmt_at(&self, f: &mut fmt::Formatter<'_>, level: usize) -> fmt::Result {
        match self {
            Self::Import(d) => d.fmt_at(f, level),
            Self::Binding(d) => d.fmt_at(f, level),
            Self::Stream(d) => d.fmt_at(f, level),
            Self::Status(d) => d.fmt_at(f, level),
            Self::Operation(d) => d.fmt_at(f, level),
            Self::Goal(d) => d.fmt_at(f, level),
            Self::Process(d) => d.fmt_at(f, level),
            Self::Task(d) => d.fmt_at(f, level),
            Self::Mode(d) => d.fmt_at(f, level),
            Self::Model(d) => d.fmt_at(f, level),
        }
    }
}

// ---------------------------------------------------------------------------
// Imports & bindings
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum ImportDecl {
    Regular(String),
    Template(String),
}

impl FmtAt for ImportDecl {
    fn fmt_at(&self, f: &mut fmt::Formatter<'_>, level: usize) -> fmt::Result {
        write_indent(f, level)?;
        match self {
            Self::Regular(n) => write!(f, "import {n}"),
            Self::Template(n) => write!(f, "~import {n}"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct BindingDecl {
    pub lhs: QualifiedId,
    pub rhs: QualifiedId,
}

impl FmtAt for BindingDecl {
    fn fmt_at(&self, f: &mut fmt::Formatter<'_>, level: usize) -> fmt::Result {
        write_indent(f, level)?;
        write!(f, "{} ~ {}", self.lhs, self.rhs)
    }
}

#[derive(Debug, Clone)]
pub struct QualifiedId {
    pub parts: Vec<String>,
}

impl fmt::Display for QualifiedId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.parts.join("."))
    }
}

// ---------------------------------------------------------------------------
// Streams
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct StreamDecl {
    pub name: String,
    pub ty: TypeExpr,
    pub expr: Option<StreamExpr>,
}

impl FmtAt for StreamDecl {
    fn fmt_at(&self, f: &mut fmt::Formatter<'_>, level: usize) -> fmt::Result {
        write_indent(f, level)?;
        write!(f, "stream {}: {}", self.name, self.ty)?;
        if let Some(expr) = &self.expr {
            write!(f, " =")?;
            expr.fmt_rhs(f, level + 1)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub enum StreamExpr {
    Literal(Literal),
    Ref(QualifiedId),
    Combinator(CombinatorCall),
    Call(FunctionCall),
    Pipe(Box<StreamExpr>, Vec<PipeStage>),
    Paren(Box<StreamExpr>),
}

impl StreamExpr {
    /// Format as the RHS of `= `, using newlines for pipe chains.
    fn fmt_rhs(&self, f: &mut fmt::Formatter<'_>, level: usize) -> fmt::Result {
        match self {
            Self::Pipe(base, stages) => {
                writeln!(f)?;
                write_indent(f, level)?;
                base.fmt_inline(f)?;
                for stage in stages {
                    writeln!(f)?;
                    write_indent(f, level)?;
                    write!(f, "|> {stage}")?;
                }
                Ok(())
            }
            other => {
                write!(f, " ")?;
                other.fmt_inline(f)
            }
        }
    }

    /// Format on a single line (no leading spaces).
    fn fmt_inline(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Literal(l) => write!(f, "{l}"),
            Self::Ref(q) => write!(f, "{q}"),
            Self::Combinator(c) => write!(f, "{c}"),
            Self::Call(fc) => write!(f, "{fc}"),
            Self::Pipe(base, stages) => {
                base.fmt_inline(f)?;
                for stage in stages {
                    write!(f, " |> {stage}")?;
                }
                Ok(())
            }
            Self::Paren(inner) => {
                write!(f, "(")?;
                inner.fmt_inline(f)?;
                write!(f, ")")
            }
        }
    }
}

impl fmt::Display for StreamExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.fmt_inline(f)
    }
}

#[derive(Debug, Clone)]
pub struct CombinatorCall {
    pub name: CombinatorName,
    pub args: Vec<StreamExpr>,
}

impl fmt::Display for CombinatorCall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}(", self.name)?;
        for (i, a) in self.args.iter().enumerate() {
            if i > 0 {
                write!(f, ", ")?;
            }
            a.fmt_inline(f)?;
        }
        write!(f, ")")
    }
}

#[derive(Debug, Clone, Copy)]
pub enum CombinatorName {
    CombineLatest,
    Merge,
    Zip,
    Concat,
    SwitchMap,
    WithLatest,
}

impl fmt::Display for CombinatorName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CombineLatest => write!(f, "combineLatest"),
            Self::Merge => write!(f, "merge"),
            Self::Zip => write!(f, "zip"),
            Self::Concat => write!(f, "concat"),
            Self::SwitchMap => write!(f, "switchMap"),
            Self::WithLatest => write!(f, "withLatest"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct PipeStage {
    pub func: FunctionCall,
}

impl fmt::Display for PipeStage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.func)
    }
}

#[derive(Debug, Clone)]
pub struct FunctionCall {
    pub name: String,
    pub args: Vec<Arg>,
}

impl fmt::Display for FunctionCall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}(", self.name)?;
        for (i, a) in self.args.iter().enumerate() {
            if i > 0 {
                write!(f, ", ")?;
            }
            write!(f, "{a}")?;
        }
        write!(f, ")")
    }
}

#[derive(Debug, Clone)]
pub enum Arg {
    Lambda(Lambda),
    FieldShorthand(String),
    Stream(StreamExpr),
}

impl fmt::Display for Arg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Lambda(l) => write!(f, "{l}"),
            Self::FieldShorthand(n) => write!(f, ".{n}"),
            Self::Stream(s) => s.fmt_inline(f),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Lambda {
    pub params: LambdaParams,
    pub body: Expr,
}

impl fmt::Display for Lambda {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} => {}", self.params, self.body)
    }
}

#[derive(Debug, Clone)]
pub enum LambdaParams {
    Single(String),
    Multi(Vec<LambdaParam>),
}

impl fmt::Display for LambdaParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Single(n) => write!(f, "{n}"),
            Self::Multi(params) => {
                write!(f, "(")?;
                for (i, p) in params.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{p}")?;
                }
                write!(f, ")")
            }
        }
    }
}

#[derive(Debug, Clone)]
pub enum LambdaParam {
    Ident(String),
    Destructure(Destructure),
}

impl fmt::Display for LambdaParam {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ident(n) => write!(f, "{n}"),
            Self::Destructure(d) => write!(f, "{d}"),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Destructure {
    List(Vec<String>),
    Record(Vec<String>),
}

impl fmt::Display for Destructure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::List(ids) => write!(f, "[{}]", ids.join(", ")),
            Self::Record(ids) => write!(f, "{{{}}}", ids.join(", ")),
        }
    }
}

// ---------------------------------------------------------------------------
// Statuses
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct StatusDecl {
    pub name: String,
    pub ty: StatusType,
    pub default: Option<StreamExpr>,
}

impl FmtAt for StatusDecl {
    fn fmt_at(&self, f: &mut fmt::Formatter<'_>, level: usize) -> fmt::Result {
        write_indent(f, level)?;
        write!(f, "status {}: {}", self.name, self.ty)?;
        if let Some(d) = &self.default {
            write!(f, " = {d}")?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub enum StatusType {
    Bool,
    Enum(Vec<String>),
    Named(String),
}

impl fmt::Display for StatusType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bool => write!(f, "Bool"),
            Self::Enum(v) => write!(f, "enum({})", v.join(", ")),
            Self::Named(n) => write!(f, "{n}"),
        }
    }
}

// ---------------------------------------------------------------------------
// Operations
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct OperationDecl {
    pub name: String,
    pub fields: Vec<OperationField>,
}

impl FmtAt for OperationDecl {
    fn fmt_at(&self, f: &mut fmt::Formatter<'_>, level: usize) -> fmt::Result {
        write_indent(f, level)?;
        writeln!(f, "operation {} {{", self.name)?;
        for field in &self.fields {
            field.fmt_at(f, level + 1)?;
            writeln!(f)?;
        }
        write_indent(f, level)?;
        write!(f, "}}")
    }
}

#[derive(Debug, Clone)]
pub enum OperationField {
    In(Vec<RefItem>),
    Out(Vec<RefItem>),
    When(LogicExpr),
    Effect(Vec<EffectEntry>),
    OnFailure(Vec<EffectEntry>),
    Code(CodeRef),
    Spec(Vec<SpecEntry>),
}

impl FmtAt for OperationField {
    fn fmt_at(&self, f: &mut fmt::Formatter<'_>, level: usize) -> fmt::Result {
        write_indent(f, level)?;
        match self {
            Self::In(refs) => write!(f, "in: [{}]", fmt_ref_items(refs)),
            Self::Out(refs) => write!(f, "out: [{}]", fmt_ref_items(refs)),
            Self::When(expr) => write!(f, "when: {expr}"),
            Self::Effect(entries) => {
                writeln!(f, "effect: {{")?;
                for e in entries {
                    write_indent(f, level + 1)?;
                    writeln!(f, "{e}")?;
                }
                write_indent(f, level)?;
                write!(f, "}}")
            }
            Self::OnFailure(entries) => {
                writeln!(f, "on_failure: {{")?;
                for e in entries {
                    write_indent(f, level + 1)?;
                    writeln!(f, "{e}")?;
                }
                write_indent(f, level)?;
                write!(f, "}}")
            }
            Self::Code(c) => write!(f, "code: {c}"),
            Self::Spec(entries) => {
                writeln!(f, "spec: {{")?;
                for e in entries {
                    write_indent(f, level + 1)?;
                    writeln!(f, "{e}")?;
                }
                write_indent(f, level)?;
                write!(f, "}}")
            }
        }
    }
}

fn fmt_ref_items(refs: &[RefItem]) -> String {
    refs.iter()
        .map(|r| r.to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

#[derive(Debug, Clone)]
pub struct RefItem {
    pub deref: bool,
    pub id: QualifiedId,
}

impl fmt::Display for RefItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.deref {
            write!(f, "&")?;
        }
        write!(f, "{}", self.id)
    }
}

#[derive(Debug, Clone)]
pub enum CodeRef {
    BackendUri { backend: String, uri: String },
    Inline { backend: String, inline_ref: String },
    Named(String),
}

impl fmt::Display for CodeRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BackendUri { backend, uri } => write!(f, "{backend}:{uri}"),
            Self::Inline {
                backend,
                inline_ref,
            } => write!(f, "{backend} @ {inline_ref}"),
            Self::Named(n) => write!(f, "{n}"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct EffectEntry {
    pub target: QualifiedId,
    pub value: EffectValue,
}

impl fmt::Display for EffectEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} -> {}", self.target, self.value)
    }
}

#[derive(Debug, Clone)]
pub enum EffectValue {
    Indefinite,
    Value(StatusValue),
}

impl fmt::Display for EffectValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Indefinite => write!(f, "?"),
            Self::Value(v) => write!(f, "{v}"),
        }
    }
}

// ---------------------------------------------------------------------------
// Logic expressions
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum LogicExpr {
    Comparison(Comparison),
    InExpr(InExpr),
    Not(Box<LogicExpr>),
    And(Box<LogicExpr>, Box<LogicExpr>),
    Or(Box<LogicExpr>, Box<LogicExpr>),
    Paren(Box<LogicExpr>),
}

impl fmt::Display for LogicExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Comparison(c) => write!(f, "{c}"),
            Self::InExpr(e) => write!(f, "{e}"),
            Self::Not(inner) => write!(f, "not {inner}"),
            Self::And(l, r) => write!(f, "{l} and {r}"),
            Self::Or(l, r) => write!(f, "{l} or {r}"),
            Self::Paren(inner) => write!(f, "({inner})"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Comparison {
    pub lhs: QualifiedId,
    pub op: ComparisonOp,
    pub rhs: StatusValue,
}

impl fmt::Display for Comparison {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {} {}", self.lhs, self.op, self.rhs)
    }
}

#[derive(Debug, Clone)]
pub struct InExpr {
    pub lhs: QualifiedId,
    pub values: Vec<StatusValue>,
}

impl fmt::Display for InExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} in <{}>", self.lhs, fmt_list(&self.values))
    }
}

fn fmt_list<T: fmt::Display>(items: &[T]) -> String {
    items
        .iter()
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

#[derive(Debug, Clone, Copy)]
pub enum ComparisonOp {
    Eq,
    Ne,
    Gt,
    Lt,
    Gte,
    Lte,
}

impl fmt::Display for ComparisonOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Eq => write!(f, "=="),
            Self::Ne => write!(f, "!="),
            Self::Gt => write!(f, ">"),
            Self::Lt => write!(f, "<"),
            Self::Gte => write!(f, ">="),
            Self::Lte => write!(f, "<="),
        }
    }
}

#[derive(Debug, Clone)]
pub enum StatusValue {
    Literal(Literal),
    Ident(String),
}

impl fmt::Display for StatusValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Literal(l) => write!(f, "{l}"),
            Self::Ident(n) => write!(f, "{n}"),
        }
    }
}

// ---------------------------------------------------------------------------
// Spec & mode entries
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct SpecEntry {
    pub key: SpecKey,
    pub value: RawValue,
}

impl fmt::Display for SpecEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.key, self.value)
    }
}

#[derive(Debug, Clone)]
pub struct SpecKey {
    pub parts: Vec<String>,
}

impl fmt::Display for SpecKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.parts.join("."))
    }
}

#[derive(Debug, Clone)]
pub enum RawValue {
    Raw(String),
    Inline(String),
}

impl fmt::Display for RawValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Raw(s) => write!(f, "{s}"),
            Self::Inline(id) => write!(f, "@ {id}"),
        }
    }
}

// ---------------------------------------------------------------------------
// Goals
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct GoalDecl {
    pub name: String,
    pub constraints: Vec<LogicExpr>,
}

impl FmtAt for GoalDecl {
    fn fmt_at(&self, f: &mut fmt::Formatter<'_>, level: usize) -> fmt::Result {
        write_indent(f, level)?;
        writeln!(f, "goal {} {{", self.name)?;
        for c in &self.constraints {
            write_indent(f, level + 1)?;
            writeln!(f, "{c}")?;
        }
        write_indent(f, level)?;
        write!(f, "}}")
    }
}

// ---------------------------------------------------------------------------
// Processes
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct ProcessDecl {
    pub name: String,
    pub body: Vec<Statement>,
}

impl FmtAt for ProcessDecl {
    fn fmt_at(&self, f: &mut fmt::Formatter<'_>, level: usize) -> fmt::Result {
        write_indent(f, level)?;
        writeln!(f, "process {} {{", self.name)?;
        for s in &self.body {
            s.fmt_at(f, level + 1)?;
            writeln!(f)?;
        }
        write_indent(f, level)?;
        write!(f, "}}")
    }
}

#[derive(Debug, Clone)]
pub enum Statement {
    Call(CallStatement),
    Set(SetStatement),
    If(IfStatement),
    Binding(BindingDecl),
}

impl FmtAt for Statement {
    fn fmt_at(&self, f: &mut fmt::Formatter<'_>, level: usize) -> fmt::Result {
        match self {
            Self::Call(s) => s.fmt_at(f, level),
            Self::Set(s) => s.fmt_at(f, level),
            Self::If(s) => s.fmt_at(f, level),
            Self::Binding(s) => s.fmt_at(f, level),
        }
    }
}

#[derive(Debug, Clone)]
pub struct CallStatement {
    pub name: String,
    pub args: Vec<CallArg>,
    pub block: Option<Vec<Statement>>,
}

impl FmtAt for CallStatement {
    fn fmt_at(&self, f: &mut fmt::Formatter<'_>, level: usize) -> fmt::Result {
        write_indent(f, level)?;
        write!(f, "{}", self.name)?;
        if !self.args.is_empty() {
            write!(f, "(")?;
            for (i, a) in self.args.iter().enumerate() {
                if i > 0 {
                    write!(f, ", ")?;
                }
                write!(f, "{a}")?;
            }
            write!(f, ")")?;
        }
        if let Some(block) = &self.block {
            writeln!(f, " {{")?;
            for s in block {
                s.fmt_at(f, level + 1)?;
                writeln!(f)?;
            }
            write_indent(f, level)?;
            write!(f, "}}")?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub enum CallArg {
    Logic(LogicExpr),
    Literal(Literal),
    Id(QualifiedId),
}

impl fmt::Display for CallArg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Logic(e) => write!(f, "{e}"),
            Self::Literal(l) => write!(f, "{l}"),
            Self::Id(q) => write!(f, "{q}"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct SetStatement {
    pub target: QualifiedId,
    pub value: StatusValue,
}

impl FmtAt for SetStatement {
    fn fmt_at(&self, f: &mut fmt::Formatter<'_>, level: usize) -> fmt::Result {
        write_indent(f, level)?;
        write!(f, "set({}, {})", self.target, self.value)
    }
}

#[derive(Debug, Clone)]
pub struct IfStatement {
    pub condition: LogicExpr,
    pub then_block: Vec<Statement>,
    pub else_block: Option<Vec<Statement>>,
}

impl FmtAt for IfStatement {
    fn fmt_at(&self, f: &mut fmt::Formatter<'_>, level: usize) -> fmt::Result {
        write_indent(f, level)?;
        writeln!(f, "if {} {{", self.condition)?;
        for s in &self.then_block {
            s.fmt_at(f, level + 1)?;
            writeln!(f)?;
        }
        write_indent(f, level)?;
        write!(f, "}}")?;
        if let Some(else_block) = &self.else_block {
            writeln!(f, " else {{")?;
            for s in else_block {
                s.fmt_at(f, level + 1)?;
                writeln!(f)?;
            }
            write_indent(f, level)?;
            write!(f, "}}")?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Tasks
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct TaskDecl {
    pub name: String,
    pub statements: Vec<TaskStatement>,
}

impl FmtAt for TaskDecl {
    fn fmt_at(&self, f: &mut fmt::Formatter<'_>, level: usize) -> fmt::Result {
        write_indent(f, level)?;
        writeln!(f, "task {} {{", self.name)?;
        for s in &self.statements {
            write_indent(f, level + 1)?;
            writeln!(f, "{s}")?;
        }
        write_indent(f, level)?;
        write!(f, "}}")
    }
}

#[derive(Debug, Clone)]
pub enum TaskStatement {
    Run(Vec<String>),
    Want(Vec<String>),
    Include(String),
}

impl fmt::Display for TaskStatement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Run(names) => write!(f, "run {}", names.join(", ")),
            Self::Want(names) => write!(f, "want {}", names.join(", ")),
            Self::Include(n) => write!(f, "{n}"),
        }
    }
}

// ---------------------------------------------------------------------------
// Modes
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct ModeDecl {
    pub name: String,
    pub entries: Vec<SpecEntry>,
}

impl FmtAt for ModeDecl {
    fn fmt_at(&self, f: &mut fmt::Formatter<'_>, level: usize) -> fmt::Result {
        write_indent(f, level)?;
        writeln!(f, "mode {} {{", self.name)?;
        for e in &self.entries {
            write_indent(f, level + 1)?;
            writeln!(f, "{e}")?;
        }
        write_indent(f, level)?;
        write!(f, "}}")
    }
}

// ---------------------------------------------------------------------------
// Literals & expressions
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum Literal {
    Int(String),
    Float(String),
    Str(String),
    Bool(bool),
    Null,
    One,
    Zero,
}

impl fmt::Display for Literal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Int(s) => write!(f, "{s}"),
            Self::Float(s) => write!(f, "{s}"),
            Self::Str(s) => write!(f, "{s}"),
            Self::Bool(b) => write!(f, "{b}"),
            Self::Null => write!(f, "null"),
            Self::One => write!(f, "1"),
            Self::Zero => write!(f, "0"),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Expr {
    Literal(Literal),
    Ref(QualifiedId),
    BinOp(Box<Expr>, BinOp, Box<Expr>),
    Paren(Box<Expr>),
    Call(FunctionCall),
}

impl fmt::Display for Expr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Literal(l) => write!(f, "{l}"),
            Self::Ref(q) => write!(f, "{q}"),
            Self::BinOp(l, op, r) => write!(f, "{l} {op} {r}"),
            Self::Paren(inner) => write!(f, "({inner})"),
            Self::Call(c) => write!(f, "{c}"),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Eq,
    Ne,
    Gt,
    Lt,
    Gte,
    Lte,
}

impl fmt::Display for BinOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Add => write!(f, "+"),
            Self::Sub => write!(f, "-"),
            Self::Mul => write!(f, "*"),
            Self::Div => write!(f, "/"),
            Self::Mod => write!(f, "%"),
            Self::Eq => write!(f, "=="),
            Self::Ne => write!(f, "!="),
            Self::Gt => write!(f, ">"),
            Self::Lt => write!(f, "<"),
            Self::Gte => write!(f, ">="),
            Self::Lte => write!(f, "<="),
        }
    }
}
