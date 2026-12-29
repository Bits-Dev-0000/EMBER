//! Typed IR. Type checking resolves every name to a [`LocalId`], replaces
//! inferred types with concrete [`Type`]s and classifies calls. Ownership
//! analysis and code generation only ever see this representation.

use crate::syntax::{BinOp, UnaryOp};
use crate::Span;
use std::fmt;

/// Identity of a local binding inside one function. Unique per function.
pub type LocalId = u32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Type {
    Int,
    Float,
    Bool,
    String,
    Unit,
}

impl Type {
    pub fn is_copy(self) -> bool {
        !matches!(self, Type::String)
    }

    pub fn name(self) -> &'static str {
        match self {
            Type::Int => "Int",
            Type::Float => "Float",
            Type::Bool => "Bool",
            Type::String => "String",
            Type::Unit => "Unit",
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

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypedProgram {
    pub fns: Vec<TypedFn>,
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
    Assign {
        target: LocalId,
        name: String,
        value: TypedExpr,
        span: Span,
    },
    Expr(TypedExpr),
}

impl TypedStmt {
    pub fn span(&self) -> Span {
        match self {
            TypedStmt::Let { span, .. } => *span,
            TypedStmt::Return { span, .. } => *span,
            TypedStmt::If(if_stmt) => if_stmt.span,
            TypedStmt::While { span, .. } => *span,
            TypedStmt::Assign { span, .. } => *span,
            TypedStmt::Expr(expr) => expr.span,
        }
    }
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
pub enum TypedExprKind {
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
    Local {
        id: LocalId,
        name: String,
    },
    Call {
        callee: Callee,
        args: Vec<TypedExpr>,
    },
    Unary {
        op: UnaryOp,
        operand: Box<TypedExpr>,
    },
    Binary {
        op: BinOp,
        lhs: Box<TypedExpr>,
        rhs: Box<TypedExpr>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Callee {
    Builtin(Builtin),
    User(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Builtin {
    Print,
}
