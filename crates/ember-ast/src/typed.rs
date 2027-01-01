//! Typed IR. Type checking resolves every name to a [`LocalId`], replaces
//! inferred types with concrete [`Type`]s and classifies calls. Ownership
//! analysis and code generation only ever see this representation.

use crate::syntax::{BinOp, UnaryOp};
use crate::Span;
use std::fmt;

/// Identity of a local binding inside one function. Unique per function.
pub type LocalId = u32;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Type {
    Int,
    Float,
    Bool,
    String,
    Unit,
    Array(Box<Type>),
    Tuple(Vec<Type>),
    Struct(String, Vec<Type>),
    Enum(String, Vec<Type>),
    Fn {
        params: Vec<Type>,
        ret: Box<Type>,
    },
    Channel(Box<Type>),
    Task(Box<Type>),
    /// Inference variable. Only appears inside the type checker; never in a
    /// finished [`TypedProgram`].
    Var(u32),
}

impl Type {
    pub fn is_copy(&self) -> bool {
        match self {
            Type::Int | Type::Float | Type::Bool | Type::Unit | Type::Channel(_) | Type::Fn { .. } | Type::Var(_) => true,
            Type::Tuple(elems) => elems.iter().all(Type::is_copy),
            _ => false,
        }
    }

    pub fn name(&self) -> String {
        match self {
            Type::Int => "Int".to_string(),
            Type::Float => "Float".to_string(),
            Type::Bool => "Bool".to_string(),
            Type::String => "String".to_string(),
            Type::Unit => "Unit".to_string(),
            Type::Array(elem) => format!("[{}]", elem.name()),
            Type::Tuple(elems) => {
                let parts: Vec<String> = elems.iter().map(Type::name).collect();
                format!("({})", parts.join(", "))
            }
            Type::Struct(name, args) => fmt_args(name, args),
            Type::Enum(name, args) => fmt_args(name, args),
            Type::Fn { params, ret } => {
                let ps: Vec<String> = params.iter().map(Type::name).collect();
                format!("fn({}) -> {}", ps.join(", "), ret.name())
            }
            Type::Channel(elem) => format!("Channel<{}>", elem.name()),
            Type::Task(elem) => format!("Task<{}>", elem.name()),
            Type::Var(_) => "Int".to_string(),
        }
    }

    /// Identifier-safe name used for monomorphized structs, enums and functions.
    pub fn mangled_name(&self) -> String {
        match self {
            Type::Int => "Int".to_string(),
            Type::Float => "Float".to_string(),
            Type::Bool => "Bool".to_string(),
            Type::String => "String".to_string(),
            Type::Unit => "Unit".to_string(),
            Type::Array(elem) => format!("Array__{}", elem.mangled_name()),
            Type::Tuple(elems) => {
                let mut out = "Tuple".to_string();
                for e in elems {
                    out.push_str("__");
                    out.push_str(&e.mangled_name());
                }
                out
            }
            Type::Struct(name, args) | Type::Enum(name, args) => {
                let mut out = mangle(name);
                for arg in args {
                    out.push_str("__");
                    out.push_str(&arg.mangled_name());
                }
                out
            }
            Type::Fn { .. } => "Fn".to_string(),
            Type::Channel(elem) => format!("Channel__{}", elem.mangled_name()),
            Type::Task(elem) => format!("Task__{}", elem.mangled_name()),
            Type::Var(_) => "Int".to_string(),
        }
    }

    pub fn from_name(name: &str) -> Option<Type> {
        match name {
            "Int" => Some(Type::Int),
            "Float" => Some(Type::Float),
            "Bool" => Some(Type::Bool),
            "String" => Some(Type::String),
            "Unit" => Some(Type::Unit),
            _ => None,
        }
    }
}

fn fmt_args(name: &str, args: &[Type]) -> String {
    if args.is_empty() {
        name.to_string()
    } else {
        let parts: Vec<String> = args.iter().map(Type::name).collect();
        format!("{name}<{}>", parts.join(", "))
    }
}

pub fn mangle(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect()
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypedProgram {
    pub fns: Vec<TypedFn>,
    pub structs: Vec<TypedStruct>,
    pub enums: Vec<TypedEnum>,
    /// Types that opted into `Copy` via `impl Copy for T`.
    pub copy_types: std::collections::HashSet<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypedStruct {
    /// Identifier-safe concrete name (generic arguments already substituted).
    pub name: String,
    pub fields: Vec<TypedField>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypedField {
    pub name: String,
    pub ty: Type,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypedEnum {
    /// Identifier-safe concrete name (generic arguments already substituted).
    pub name: String,
    pub variants: Vec<TypedVariant>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypedVariant {
    pub name: String,
    pub fields: Vec<Type>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypedFn {
    pub name: String,
    pub span: Span,
    pub params: Vec<TypedParam>,
    pub ret: Type,
    pub body: TypedBlock,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypedParam {
    pub id: LocalId,
    pub name: String,
    pub ty: Type,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypedBlock {
    pub stmts: Vec<TypedStmt>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TypedStmt {
    Let {
        id: LocalId,
        name: String,
        mutable: bool,
        value: TypedExpr,
        span: Span,
    },
    LetTuple {
        mutable: bool,
        ids: Vec<LocalId>,
        names: Vec<String>,
        value: TypedExpr,
        span: Span,
    },
    Return {
        value: Option<TypedExpr>,
        span: Span,
    },
    If(TypedIf),
    While {
        cond: TypedExpr,
        body: TypedBlock,
        span: Span,
    },
    Loop {
        body: TypedBlock,
        span: Span,
    },
    For {
        id: LocalId,
        name: String,
        iter: TypedForIter,
        body: TypedBlock,
        span: Span,
    },
    Break {
        span: Span,
    },
    Continue {
        span: Span,
    },
    Match {
        scrutinee: TypedExpr,
        arms: Vec<TypedMatchArm>,
        span: Span,
    },
    Assign {
        target: AssignTarget,
        value: TypedExpr,
        span: Span,
    },
    Expr(TypedExpr),
}

impl TypedStmt {
    pub fn span(&self) -> Span {
        match self {
            TypedStmt::Let { span, .. } => *span,
            TypedStmt::LetTuple { span, .. } => *span,
            TypedStmt::Return { span, .. } => *span,
            TypedStmt::If(if_stmt) => if_stmt.span,
            TypedStmt::While { span, .. } => *span,
            TypedStmt::Loop { span, .. } => *span,
            TypedStmt::For { span, .. } => *span,
            TypedStmt::Break { span } => *span,
            TypedStmt::Continue { span } => *span,
            TypedStmt::Match { span, .. } => *span,
            TypedStmt::Assign { span, .. } => *span,
            TypedStmt::Expr(expr) => expr.span,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum TypedForIter {
    Range { start: TypedExpr, end: TypedExpr },
    Array(TypedExpr),
}

#[derive(Debug, Clone, PartialEq)]
pub enum AssignTarget {
    Local { id: LocalId, name: String },
    Field { base: Box<TypedExpr>, name: String },
    Index { base: Box<TypedExpr>, index: Box<TypedExpr> },
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypedMatchArm {
    pub pattern: TypedPattern,
    pub body: TypedBlock,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypedPattern {
    pub kind: TypedPatternKind,
    pub ty: Type,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TypedPatternKind {
    Wildcard,
    Binding { id: LocalId, name: String },
    Variant {
        enum_name: String,
        variant: String,
        fields: Vec<TypedPattern>,
    },
    Tuple(Vec<TypedPattern>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypedIf {
    pub cond: TypedExpr,
    pub then_block: TypedBlock,
    pub else_branch: Option<TypedElse>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TypedElse {
    Block(TypedBlock),
    If(Box<TypedIf>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypedExpr {
    pub kind: TypedExprKind,
    pub ty: Type,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypedFieldInit {
    pub name: String,
    pub value: TypedExpr,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypedCapture {
    pub id: LocalId,
    pub name: String,
    pub ty: Type,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TypedExprKind {
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
    Unit,
    Local {
        id: LocalId,
        name: String,
    },
    FnRef(String),
    Closure {
        params: Vec<TypedParam>,
        ret: Type,
        body: TypedBlock,
        captures: Vec<TypedCapture>,
    },
    Call {
        callee: Callee,
        args: Vec<TypedExpr>,
    },
    Array(Vec<TypedExpr>),
    Tuple(Vec<TypedExpr>),
    StructLit {
        name: String,
        fields: Vec<TypedFieldInit>,
    },
    EnumLit {
        enum_name: String,
        variant: String,
        fields: Vec<TypedExpr>,
    },
    Field {
        base: Box<TypedExpr>,
        name: String,
    },
    Index {
        base: Box<TypedExpr>,
        index: Box<TypedExpr>,
    },
    /// Clone the value (used where a borrowed receiver/operand is passed to a
    /// function or method). Ownership treats the inner expression as borrowed.
    Borrow(Box<TypedExpr>),
    Unary {
        op: UnaryOp,
        operand: Box<TypedExpr>,
    },
    Binary {
        op: BinOp,
        lhs: Box<TypedExpr>,
        rhs: Box<TypedExpr>,
    },
    /// `base?`: match `Ok`/`Some` to a value, or return `Err`/`None` from the
    /// enclosing function. `ret_ty` is that function's return type.
    Try {
        base: Box<TypedExpr>,
        ret_ty: Type,
    },
    /// Expression-style `if` with value branches.
    If {
        cond: Box<TypedExpr>,
        then_block: TypedBlock,
        then_value: Box<TypedExpr>,
        else_block: TypedBlock,
        else_value: Box<TypedExpr>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Callee {
    Builtin(Builtin),
    User(String),
    Local { id: LocalId, name: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Builtin {
    Print,
    PrintDebug,
    Len,
    Push,
    Spawn,
    Await,
    Channel,
    Send,
    Recv,
    Close,
    TrySend,
    TryRecv,
    ChannelBounded,
    SendTimeout,
    RecvTimeout,
    Cancel,
    IsCancelled,
    IsFinished,
    AwaitTimeout,
    Detach,
    ScopeNew,
    ScopeAttach,
    ScopeWait,
    ScopeCancel,
    Str,
    ToInt,
    ToFloat,
    ParseInt,
    ParseFloat,
    FormatFloat,
    Assert,
    Clone,
    /// Standard-library native function; the index refers to [`STD_BUILTINS`].
    Std(u16),
}

/// Native functions used by the embedded `std` modules. They are ordinary
/// built-ins: they cannot be redefined, all arguments are borrowed, and
/// user code normally calls them through the `std::*` modules.
pub const STD_BUILTINS: &[&str] = &[
    "std_collections_hashmap_new",
    "std_collections_hashmap_set",
    "std_collections_hashmap_get",
    "std_collections_hashmap_remove",
    "std_collections_hashmap_contains",
    "std_collections_hashmap_len",
    "std_collections_hashmap_keys",
    "std_collections_hashmap_values",
    "std_collections_hashmap_clear",
    "std_fs_read",
    "std_fs_write",
    "std_fs_append",
    "std_fs_delete",
    "std_fs_exists",
    "std_fs_is_dir",
    "std_fs_is_file",
    "std_fs_create_dir",
    "std_fs_create_dir_all",
    "std_fs_remove_dir",
    "std_fs_remove_dir_all",
    "std_fs_list_dir",
    "std_fs_copy_file",
    "std_fs_rename",
    "std_io_read_line",
    "std_io_read_all",
    "std_io_write",
    "std_io_writeln",
    "std_io_eprintln",
    "std_str_contains",
    "std_str_starts_with",
    "std_str_ends_with",
    "std_str_split",
    "std_str_join",
    "std_str_replace",
    "std_str_trim",
    "std_str_upper",
    "std_str_lower",
    "std_str_index_of",
    "std_str_substring",
    "std_str_char_at",
    "std_str_chars",
    "std_str_repeat",
    "std_str_format",
    "std_str_buffer_new",
    "std_str_buffer_push",
    "std_str_buffer_len",
    "std_str_buffer_to_string",
    "std_str_buffer_clear",
    "std_env_get",
    "std_env_set",
    "std_env_remove",
    "std_env_vars",
    "std_env_args",
    "std_env_exit",
    "std_env_cwd",
    "std_env_set_cwd",
    "std_time_now_ms",
    "std_time_now_ns",
    "std_time_monotonic_ms",
    "std_time_sleep_ms",
    "std_process_run",
    "std_process_output",
    "std_process_pid",
    "std_net_tcp_listen",
    "std_net_tcp_accept",
    "std_net_tcp_connect",
    "std_net_tcp_send",
    "std_net_tcp_recv",
    "std_net_tcp_close",
    "std_net_tcp_addr",
    "std_net_udp_bind",
    "std_net_udp_send",
    "std_net_udp_recv",
    "std_net_udp_close",
    "std_net_resolve",
    "std_sync_mutex_new",
    "std_sync_mutex_get",
    "std_sync_mutex_set",
    "std_sync_mutex_add",
    "std_sync_atomic_new",
    "std_sync_atomic_load",
    "std_sync_atomic_store",
    "std_sync_atomic_add",
    "std_sync_atomic_sub",
    "std_sync_atomic_cas",
    "std_sync_atomic_bool_new",
    "std_sync_atomic_bool_load",
    "std_sync_atomic_bool_store",
    "std_sync_rwlock_new",
    "std_sync_rwlock_get",
    "std_sync_rwlock_set",
    "std_sync_rwlock_add",
    "std_sync_semaphore_new",
    "std_sync_semaphore_acquire",
    "std_sync_semaphore_try_acquire",
    "std_sync_semaphore_release",
    "std_sync_semaphore_available",
    "std_sync_barrier_new",
    "std_sync_barrier_wait",
    "std_task_pool_new",
    "std_task_pool_submit",
    "std_task_pool_wait",
    "std_task_pool_shutdown",
];

pub fn std_builtin_index(name: &str) -> Option<u16> {
    STD_BUILTINS.iter().position(|n| *n == name).map(|i| i as u16)
}

pub fn std_builtin_name(id: u16) -> &'static str {
    STD_BUILTINS[id as usize]
}
