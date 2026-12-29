//! Type checking and Hindley–Milner-style inference for Ember.
//!
//! Function signatures are collected first so functions may call each other
//! (and themselves) in any order. Each body is then checked with a small
//! unification engine: fresh type variables are unified with operand and
//! argument types, and every resolved expression is frozen into the typed IR.

use ember_ast::*;
use std::collections::{HashMap, HashSet};

/// Type-check `program`, producing the typed IR or a list of diagnostics.
pub fn check(program: &Program) -> Result<TypedProgram, Vec<Diagnostic>> {
    let mut diags: Vec<Diagnostic> = Vec::new();
    let mut sigs: HashMap<String, FnSig> = HashMap::new();

    for f in &program.items {
        let mut params = Vec::new();
        let mut seen = HashSet::new();
        for p in &f.params {
            if !seen.insert(p.name.as_str()) {
                diags.push(diag(
                    format!("duplicate parameter `{}` in function `{}`", p.name, f.name),
                    p.span,
                ));
            }
            params.push(resolve_type_expr(&p.ty, &mut diags));
        }
        let ret = match &f.ret {
            Some(te) => resolve_type_expr(te, &mut diags),
            None => Type::Unit,
        };
        if f.name == "print" {
            diags.push(diag("cannot redefine builtin function `print`", f.name_span));
        }
        if sigs.contains_key(&f.name) {
            diags.push(diag(format!("duplicate function `{}`", f.name), f.name_span));
        } else {
            sigs.insert(f.name.clone(), FnSig { params, ret });
        }
    }

    match sigs.get("main") {
        None => diags.push(Diagnostic::new("type", "missing `main` function", None)),
        Some(sig) => {
            let span = program
                .items
                .iter()
                .find(|f| f.name == "main")
                .map(|f| f.name_span)
                .unwrap_or_default();
            if !sig.params.is_empty() {
                diags.push(diag("`main` must not take parameters", span));
            }
            if sig.ret != Type::Unit {
                diags.push(diag(
                    format!("`main` must return `Unit`, found `{}`", sig.ret),
                    span,
                ));
            }
        }
    }

    let mut fns = Vec::new();
    for f in &program.items {
        fns.push(check_fn(f, &sigs, &mut diags));
    }

    if diags.is_empty() {
        Ok(TypedProgram { fns })
    } else {
        Err(diags)
    }
}

fn diag(message: impl Into<String>, span: Span) -> Diagnostic {
    Diagnostic::new("type", message, Some(span))
}

fn resolve_type_expr(te: &TypeExpr, diags: &mut Vec<Diagnostic>) -> Type {
    Type::from_name(&te.name).unwrap_or_else(|| {
        diags.push(diag(format!("unknown type `{}`", te.name), te.span));
        Type::Unit
    })
}

#[derive(Clone)]
struct FnSig {
    params: Vec<Type>,
    ret: Type,
}

// ----- unification ---------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ty {
    Int,
    Float,
    Bool,
    String,
    Unit,
    Var(u32),
}

impl Ty {
    fn from_type(t: Type) -> Ty {
        match t {
            Type::Int => Ty::Int,
            Type::Float => Ty::Float,
            Type::Bool => Ty::Bool,
            Type::String => Ty::String,
            Type::Unit => Ty::Unit,
        }
    }
}

#[derive(Default)]
struct Infer {
    /// Substitution table: `Some(t)` means variable `i` is bound to `t`.
    vars: Vec<Option<Ty>>,
}

impl Infer {
    fn fresh(&mut self) -> Ty {
        let id = self.vars.len() as u32;
        self.vars.push(None);
        Ty::Var(id)
    }

    fn resolve(&self, t: Ty) -> Ty {
        let mut cur = t;
        while let Ty::Var(id) = cur {
            match self.vars[id as usize] {
                Some(next) => cur = next,
                None => return cur,
            }
        }
        cur
    }

    /// Unify two types. No occurs check is needed: types are flat (no
    /// constructors), so a variable can only ever be bound to a concrete type
    /// or another variable.
    fn unify(&mut self, a: Ty, b: Ty) -> bool {
        match (self.resolve(a), self.resolve(b)) {
            (Ty::Var(x), Ty::Var(y)) if x == y => true,
            (Ty::Var(x), t) => {
                self.vars[x as usize] = Some(t);
                true
            }
            (t, Ty::Var(y)) => {
                self.vars[y as usize] = Some(t);
                true
            }
            (x, y) => x == y,
        }
    }

    /// Freeze a type into a concrete one. An unconstrained variable defaults
    /// to `Int`.
    fn concrete(&self, t: Ty) -> Type {
        match self.resolve(t) {
            Ty::Int => Type::Int,
            Ty::Float => Type::Float,
            Ty::Bool => Type::Bool,
            Ty::String => Type::String,
            Ty::Unit => Type::Unit,
            Ty::Var(_) => Type::Int,
        }
    }
}

// ----- function bodies -----------------------------------------------------

struct LocalInfo {
    id: LocalId,
    ty: Ty,
    mutable: bool,
}

struct FnChecker<'a> {
    sigs: &'a HashMap<String, FnSig>,
    infer: Infer,
    scopes: Vec<HashMap<String, LocalInfo>>,
    diags: &'a mut Vec<Diagnostic>,
    next_id: LocalId,
    ret_ty: Ty,
}

fn check_fn(f: &FnDecl, sigs: &HashMap<String, FnSig>, diags: &mut Vec<Diagnostic>) -> TypedFn {
    let sig = sigs
        .get(&f.name)
        .cloned()
        .unwrap_or(FnSig { params: Vec::new(), ret: Type::Unit });
    let mut fc = FnChecker {
        sigs,
        infer: Infer::default(),
        scopes: vec![HashMap::new()],
        diags,
        next_id: 0,
        ret_ty: Ty::from_type(sig.ret),
    };

    let mut params = Vec::new();
    for (p, pty) in f.params.iter().zip(sig.params.iter().copied()) {
        let id = fc.fresh_id();
        fc.scopes[0].insert(
            p.name.clone(),
            LocalInfo { id, ty: Ty::from_type(pty), mutable: false },
        );
        params.push(TypedParam { id, name: p.name.clone(), ty: pty, span: p.span });
    }

    let body = fc.check_block(&f.body);
    if sig.ret != Type::Unit && !block_returns(&f.body) {
        fc.diags.push(diag(
            format!(
                "function `{}` with return type `{}` may finish without returning a value",
                f.name, sig.ret
            ),
            f.span,
        ));
    }

    TypedFn { name: f.name.clone(), span: f.span, params, ret: sig.ret, body }
}

impl<'a> FnChecker<'a> {
    fn fresh_id(&mut self) -> LocalId {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn lookup(&self, name: &str) -> Option<&LocalInfo> {
        self.scopes.iter().rev().find_map(|scope| scope.get(name))
    }

    fn expr(&self, kind: TypedExprKind, ty: Ty, span: Span) -> TypedExpr {
        TypedExpr { kind, ty: self.infer.concrete(ty), span }
    }

    fn poison(&self, span: Span) -> TypedExpr {
        TypedExpr {
            kind: TypedExprKind::Local { id: u32::MAX, name: String::new() },
            ty: Type::Unit,
            span,
        }
    }

    fn check_block(&mut self, block: &Block) -> TypedBlock {
        self.scopes.push(HashMap::new());
        let stmts = block.stmts.iter().map(|s| self.check_stmt(s)).collect();
        self.scopes.pop();
        TypedBlock { stmts, span: block.span }
    }

    fn check_stmt(&mut self, stmt: &Stmt) -> TypedStmt {
        match stmt {
            Stmt::Let { mutable, name, ty, value, span, .. } => {
                let value = self.check_expr(value);
                let value_ty = Ty::from_type(value.ty);
                let mut binding_ty = value_ty;
                if let Some(te) = ty {
                    match Type::from_name(&te.name) {
                        Some(t) => {
                            let declared = Ty::from_type(t);
                            if !self.infer.unify(declared, value_ty) {
                                self.diags.push(diag(
                                    format!(
                                        "mismatched types in `let {name}`: expected `{}`, found `{}`",
                                        self.infer.concrete(declared),
                                        self.infer.concrete(value_ty)
                                    ),
                                    *span,
                                ));
                            }
                            binding_ty = declared;
                        }
                        None => {
                            self.diags.push(diag(format!("unknown type `{}`", te.name), te.span))
                        }
                    }
                }
                let concrete = self.infer.concrete(binding_ty);
                let id = self.fresh_id();
                self.scopes.last_mut().unwrap().insert(
                    name.clone(),
                    LocalInfo { id, ty: Ty::from_type(concrete), mutable: *mutable },
                );
                TypedStmt::Let { id, name: name.clone(), mutable: *mutable, value, span: *span }
            }

            Stmt::Return { value, span } => {
                let value = value.as_ref().map(|v| self.check_expr(v));
                let found = value.as_ref().map(|e| Ty::from_type(e.ty)).unwrap_or(Ty::Unit);
                if !self.infer.unify(self.ret_ty, found) {
                    self.diags.push(diag(
                        format!(
                            "mismatched types in return: expected `{}`, found `{}`",
                            self.infer.concrete(self.ret_ty),
                            self.infer.concrete(found)
                        ),
                        *span,
                    ));
                }
                TypedStmt::Return { value, span: *span }
            }

            Stmt::If(if_stmt) => TypedStmt::If(self.check_if(if_stmt)),

            Stmt::While { cond, body, span } => {
                let cond = self.check_expr(cond);
                self.expect_bool(Ty::from_type(cond.ty), cond.span, "`while` condition");
                let body = self.check_block(body);
                TypedStmt::While { cond, body, span: *span }
            }

            Stmt::Assign { target, value, span } => {
                let value = self.check_expr(value);
                let value_ty = Ty::from_type(value.ty);
                let name = match &target.kind {
                    ExprKind::Var(name) => name.clone(),
                    _ => {
                        self.diags.push(diag(
                            "invalid assignment target: only variables can be assigned",
                            target.span,
                        ));
                        return TypedStmt::Expr(self.poison(*span));
                    }
                };
                let Some(info) = self.lookup(&name) else {
                    self.diags.push(diag(
                        format!("undefined variable `{name}`"),
                        target.span,
                    ));
                    return TypedStmt::Expr(self.poison(*span));
                };
                let info = LocalInfo { id: info.id, ty: info.ty, mutable: info.mutable };
                if !info.mutable {
                    self.diags.push(diag(
                        format!("cannot assign to immutable variable `{name}`; declare it with `var`"),
                        target.span,
                    ));
                }
                if !self.infer.unify(info.ty, value_ty) {
                    self.diags.push(diag(
                        format!(
                            "mismatched types in assignment to `{name}`: expected `{}`, found `{}`",
                            self.infer.concrete(info.ty),
                            self.infer.concrete(value_ty)
                        ),
                        *span,
                    ));
                }
                TypedStmt::Assign { target: info.id, name, value, span: *span }
            }

            Stmt::Expr(expr) => TypedStmt::Expr(self.check_expr(expr)),
        }
    }

    fn expect_bool(&mut self, ty: Ty, span: Span, what: &str) {
        if !self.infer.unify(ty, Ty::Bool) {
            self.diags.push(diag(
                format!("{what} must be `Bool`, found `{}`", self.infer.concrete(ty)),
                span,
            ));
        }
    }

    fn check_if(&mut self, if_stmt: &IfStmt) -> TypedIf {
        let cond = self.check_expr(&if_stmt.cond);
        self.expect_bool(Ty::from_type(cond.ty), cond.span, "`if` condition");
        let then_block = self.check_block(&if_stmt.then_block);
        let else_branch = if_stmt.else_branch.as_ref().map(|branch| match branch {
            ElseBranch::Block(block) => TypedElse::Block(self.check_block(block)),
            ElseBranch::If(inner) => TypedElse::If(Box::new(self.check_if(inner))),
        });
        TypedIf { cond, then_block, else_branch, span: if_stmt.span }
    }

    fn check_expr(&mut self, expr: &Expr) -> TypedExpr {
        let span = expr.span;
        match &expr.kind {
            ExprKind::Int(v) => self.expr(TypedExprKind::Int(*v), Ty::Int, span),
            ExprKind::Float(v) => self.expr(TypedExprKind::Float(*v), Ty::Float, span),
            ExprKind::Str(v) => self.expr(TypedExprKind::Str(v.clone()), Ty::String, span),
            ExprKind::Bool(v) => self.expr(TypedExprKind::Bool(*v), Ty::Bool, span),

            ExprKind::Var(name) => match self.lookup(name) {
                Some(info) => {
                    let (id, ty) = (info.id, info.ty);
                    self.expr(
                        TypedExprKind::Local { id, name: name.clone() },
                        ty,
                        span,
                    )
                }
                None => {
                    self.diags.push(diag(format!("undefined variable `{name}`"), span));
                    self.poison(span)
                }
            },

            ExprKind::Call { name, name_span, args } => {
                self.check_call(name, *name_span, args, span)
            }

            ExprKind::Unary { op, operand } => {
                let operand = self.check_expr(operand);
                let operand_ty = Ty::from_type(operand.ty);
                let result = match op {
                    UnaryOp::Neg => {
                        if !matches!(operand_ty, Ty::Int | Ty::Float) {
                            self.diags.push(diag(
                                format!(
                                    "unary `-` expects `Int` or `Float`, found `{}`",
                                    self.infer.concrete(operand_ty)
                                ),
                                span,
                            ));
                        }
                        operand_ty
                    }
                    UnaryOp::Not => {
                        self.expect_bool(operand_ty, span, "operand of `!`");
                        Ty::Bool
                    }
                };
                self.expr(
                    TypedExprKind::Unary { op: *op, operand: Box::new(operand) },
                    result,
                    span,
                )
            }

            ExprKind::Binary { op, lhs, rhs } => {
                let lhs = self.check_expr(lhs);
                let rhs = self.check_expr(rhs);
                let lt = Ty::from_type(lhs.ty);
                let rt = Ty::from_type(rhs.ty);

                // Both operands share one fresh type variable.
                let operand = self.infer.fresh();
                let unified = self.infer.unify(operand, lt) && self.infer.unify(operand, rt);
                let operand_ty = self.infer.resolve(operand);
                let sym = op.symbol();
                let mismatch = |this: &FnChecker<'_>| {
                    diag(
                        format!(
                            "mismatched operand types for `{sym}`: `{}` and `{}`",
                            this.infer.concrete(lt),
                            this.infer.concrete(rt)
                        ),
                        span,
                    )
                };
                let not_defined = |this: &FnChecker<'_>| {
                    diag(
                        format!(
                            "operator `{sym}` is not defined for `{}`",
                            this.infer.concrete(operand_ty)
                        ),
                        span,
                    )
                };

                let result = match op {
                    BinOp::And | BinOp::Or => {
                        if !unified {
                            self.diags.push(mismatch(self));
                        } else if operand_ty != Ty::Bool {
                            self.diags.push(not_defined(self));
                        }
                        Ty::Bool
                    }
                    BinOp::Eq | BinOp::Ne => {
                        if !unified {
                            self.diags.push(mismatch(self));
                        }
                        Ty::Bool
                    }
                    BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge => {
                        if !unified {
                            self.diags.push(mismatch(self));
                        } else if !matches!(operand_ty, Ty::Int | Ty::Float | Ty::String) {
                            self.diags.push(not_defined(self));
                        }
                        Ty::Bool
                    }
                    BinOp::Add => {
                        if !unified {
                            self.diags.push(mismatch(self));
                        } else if !matches!(operand_ty, Ty::Int | Ty::Float | Ty::String) {
                            self.diags.push(not_defined(self));
                        }
                        operand_ty
                    }
                    BinOp::Sub | BinOp::Mul | BinOp::Div => {
                        if !unified {
                            self.diags.push(mismatch(self));
                        } else if !matches!(operand_ty, Ty::Int | Ty::Float) {
                            self.diags.push(not_defined(self));
                        }
                        operand_ty
                    }
                    BinOp::Rem => {
                        if !unified {
                            self.diags.push(mismatch(self));
                        } else if operand_ty != Ty::Int {
                            self.diags.push(not_defined(self));
                        }
                        operand_ty
                    }
                };

                self.expr(
                    TypedExprKind::Binary {
                        op: *op,
                        lhs: Box::new(lhs),
                        rhs: Box::new(rhs),
                    },
                    result,
                    span,
                )
            }
        }
    }

    fn check_call(&mut self, name: &str, name_span: Span, args: &[Expr], span: Span) -> TypedExpr {
        let args: Vec<TypedExpr> = args.iter().map(|a| self.check_expr(a)).collect();

        if name == "print" {
            if args.len() != 1 {
                self.diags.push(diag(
                    format!("`print` expects 1 argument, found {}", args.len()),
                    span,
                ));
            } else if args[0].ty == Type::Unit {
                self.diags.push(diag(
                    "`print` cannot print a `Unit` value",
                    args[0].span,
                ));
            }
            return self.expr(
                TypedExprKind::Call { callee: Callee::Builtin(Builtin::Print), args },
                Ty::Unit,
                span,
            );
        }

        let Some(sig) = self.sigs.get(name).cloned() else {
            self.diags.push(diag(format!("undefined function `{name}`"), name_span));
            return TypedExpr {
                kind: TypedExprKind::Call { callee: Callee::User(name.to_string()), args },
                ty: Type::Unit,
                span,
            };
        };

        if args.len() != sig.params.len() {
            self.diags.push(diag(
                format!(
                    "function `{name}` expects {} argument{}, found {}",
                    sig.params.len(),
                    if sig.params.len() == 1 { "" } else { "s" },
                    args.len()
                ),
                span,
            ));
        }
        for (i, (arg, param_ty)) in args.iter().zip(sig.params.iter()).enumerate() {
            let expected = Ty::from_type(*param_ty);
            let found = Ty::from_type(arg.ty);
            if !self.infer.unify(expected, found) {
                self.diags.push(diag(
                    format!(
                        "mismatched types in argument {} of `{name}`: expected `{}`, found `{}`",
                        i + 1,
                        self.infer.concrete(expected),
                        self.infer.concrete(found)
                    ),
                    arg.span,
                ));
            }
        }

        self.expr(
            TypedExprKind::Call { callee: Callee::User(name.to_string()), args },
            Ty::from_type(sig.ret),
            span,
        )
    }
}

// ----- return-path analysis ------------------------------------------------

fn block_returns(block: &Block) -> bool {
    block.stmts.iter().any(stmt_returns)
}

fn stmt_returns(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Return { .. } => true,
        Stmt::If(if_stmt) => if_returns(if_stmt),
        _ => false,
    }
}

fn if_returns(if_stmt: &IfStmt) -> bool {
    let else_returns = match &if_stmt.else_branch {
        Some(ElseBranch::Block(block)) => block_returns(block),
        Some(ElseBranch::If(inner)) => if_returns(inner),
        None => false,
    };
    else_returns && block_returns(&if_stmt.then_block)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ember_parser::parse;

    fn check_src(src: &str) -> Result<TypedProgram, Vec<Diagnostic>> {
        check(&parse(src).unwrap())
    }

    fn errors(src: &str) -> Vec<String> {
        check_src(src).unwrap_err().into_iter().map(|d| d.message).collect()
    }

    fn assert_error(src: &str, needle: &str) {
        let errs = errors(src);
        assert!(
            errs.iter().any(|m| m.contains(needle)),
            "expected error containing {needle:?}, got {errs:?}"
        );
    }

    #[test]
    fn checks_hello_example() {
        let src = r#"
fn greet(name: String) -> String {
    return "Hello, " + name
}

fn main() {
    let user = "Developer"
    print(greet(user))
}
"#;
        let typed = check_src(src).unwrap();
        assert_eq!(typed.fns.len(), 2);
        assert_eq!(typed.fns[0].ret, Type::String);
        let main = &typed.fns[1];
        assert_eq!(main.ret, Type::Unit);
        match &main.body.stmts[1] {
            TypedStmt::Expr(e) => {
                assert_eq!(e.ty, Type::Unit);
                match &e.kind {
                    TypedExprKind::Call { callee: Callee::Builtin(Builtin::Print), args } => {
                        assert_eq!(args[0].ty, Type::String);
                        match &args[0].kind {
                            TypedExprKind::Call { callee: Callee::User(name), .. } => assert_eq!(name, "greet"),
                            other => panic!("unexpected arg: {other:?}"),
                        }
                    }
                    other => panic!("unexpected expr: {other:?}"),
                }
            }
            other => panic!("unexpected stmt: {other:?}"),
        }
    }

    #[test]
    fn infers_types_without_annotations() {
        let typed = check_src(
            "fn main() {\n    let a = 1 + 2\n    var b = 1.5\n    b = b * 2.0\n    let c = a < 4\n    let s = \"x\" + \"y\"\n    print(b)\n    print(c)\n    print(s)\n}",
        )
        .unwrap();
        let stmts = &typed.fns[0].body.stmts;
        let ty_of = |i: usize| match &stmts[i] {
            TypedStmt::Let { value, .. } => value.ty,
            other => panic!("unexpected stmt {other:?}"),
        };
        assert_eq!(ty_of(0), Type::Int);
        assert_eq!(ty_of(1), Type::Float);
        assert_eq!(ty_of(3), Type::Bool);
        assert_eq!(ty_of(4), Type::String);
    }

    #[test]
    fn recursion_and_forward_references_work() {
        let typed = check_src(
            "fn main() {\n    print(even(4))\n}\nfn even(n: Int) -> Bool {\n    if n == 0 {\n        return true\n    }\n    return odd(n - 1)\n}\nfn odd(n: Int) -> Bool {\n    if n == 0 {\n        return false\n    }\n    return even(n - 1)\n}",
        )
        .unwrap();
        assert_eq!(typed.fns.len(), 3);
    }

    #[test]
    fn reports_undefined_variable() {
        assert_error("fn main() {\n    print(missing)\n}", "undefined variable `missing`");
    }

    #[test]
    fn reports_undefined_function() {
        assert_error("fn main() {\n    nope()\n}", "undefined function `nope`");
    }

    #[test]
    fn reports_unknown_type() {
        assert_error("fn main() {\n    let x: Widget = 1\n    print(x)\n}", "unknown type `Widget`");
    }

    #[test]
    fn reports_return_type_mismatch() {
        assert_error("fn f() -> Int {\n    return \"no\"\n}\nfn main() {}", "mismatched types in return: expected `Int`, found `String`");
    }

    #[test]
    fn reports_missing_return_value() {
        assert_error("fn f() -> Int {\n    return\n}\nfn main() {}", "mismatched types in return: expected `Int`, found `Unit`");
    }

    #[test]
    fn reports_missing_return_path() {
        assert_error("fn f(c: Bool) -> Int {\n    if c {\n        return 1\n    }\n}\nfn main() {}", "may finish without returning a value");
    }

    #[test]
    fn accepts_return_path_with_else() {
        let res = check_src("fn f(c: Bool) -> Int {\n    if c {\n        return 1\n    } else {\n        return 2\n    }\n}\nfn main() {}");
        let res = res.unwrap_or_else(|d| panic!("{d:?}"));
        assert_eq!(res.fns.len(), 2);
    }

    #[test]
    fn reports_let_annotation_mismatch() {
        assert_error("fn main() {\n    let x: Int = \"a\"\n    print(x)\n}", "mismatched types in `let x`: expected `Int`, found `String`");
    }

    #[test]
    fn reports_argument_type_mismatch() {
        assert_error(
            "fn f(n: Int) {}\nfn main() {\n    f(\"a\")\n}",
            "mismatched types in argument 1 of `f`: expected `Int`, found `String`",
        );
    }

    #[test]
    fn reports_argument_count_mismatch() {
        assert_error("fn f(n: Int) {}\nfn main() {\n    f(1, 2)\n}", "function `f` expects 1 argument, found 2");
    }

    #[test]
    fn reports_print_without_args() {
        assert_error("fn main() {\n    print()\n}", "`print` expects 1 argument, found 0");
    }

    #[test]
    fn reports_print_of_unit() {
        assert_error("fn nothing() {}\nfn main() {\n    print(nothing())\n}", "`print` cannot print a `Unit` value");
    }

    #[test]
    fn reports_condition_not_bool() {
        assert_error("fn main() {\n    if 1 {\n        print(1)\n    }\n}", "`if` condition must be `Bool`, found `Int`");
        assert_error("fn main() {\n    while 1 {\n        print(1)\n    }\n}", "`while` condition must be `Bool`, found `Int`");
    }

    #[test]
    fn reports_mixed_operand_types() {
        assert_error("fn main() {\n    print(1 + \"a\")\n}", "mismatched operand types for `+`: `Int` and `String`");
        assert_error("fn main() {\n    print(1 == true)\n}", "mismatched operand types for `==`: `Int` and `Bool`");
    }

    #[test]
    fn reports_undefined_operator_for_type() {
        assert_error("fn main() {\n    print(\"a\" - \"b\")\n}", "operator `-` is not defined for `String`");
        assert_error("fn main() {\n    print(\"a\" % \"b\")\n}", "operator `%` is not defined for `String`");
        assert_error("fn main() {\n    print(!1)\n}", "operand of `!` must be `Bool`, found `Int`");
        assert_error("fn main() {\n    print(-true)\n}", "unary `-` expects `Int` or `Float`, found `Bool`");
    }

    #[test]
    fn reports_immutable_assignment() {
        assert_error("fn main() {\n    let x = 1\n    x = 2\n}", "cannot assign to immutable variable `x`; declare it with `var`");
    }

    #[test]
    fn reports_assignment_type_mismatch() {
        assert_error("fn main() {\n    var x = 1\n    x = \"a\"\n}", "mismatched types in assignment to `x`: expected `Int`, found `String`");
    }

    #[test]
    fn reports_invalid_assignment_target() {
        assert_error("fn main() {\n    1 = 2\n}", "invalid assignment target");
    }

    #[test]
    fn reports_missing_main() {
        let errs = errors("fn helper() {}");
        assert!(errs.iter().any(|m| m == "missing `main` function"), "{errs:?}");
    }

    #[test]
    fn reports_bad_main_signature() {
        assert_error("fn main(x: Int) {\n    print(x)\n}", "`main` must not take parameters");
        assert_error("fn main() -> Int {\n    return 0\n}", "`main` must return `Unit`, found `Int`");
    }

    #[test]
    fn reports_duplicate_function_and_param() {
        assert_error("fn f() {}\nfn f() {}\nfn main() {}", "duplicate function `f`");
        assert_error("fn f(a: Int, a: Int) {}\nfn main() {}", "duplicate parameter `a` in function `f`");
    }

    #[test]
    fn reports_redefined_print() {
        assert_error("fn print() {}\nfn main() {}", "cannot redefine builtin function `print`");
    }

    #[test]
    fn shadowing_is_allowed() {
        check_src("fn main() {\n    let x = 1\n    let x = \"now a string\"\n    print(x)\n}").unwrap();
    }

    #[test]
    fn reports_void_call_used_as_value() {
        assert_error("fn nothing() {}\nfn main() {\n    let x = nothing() + 1\n    print(x)\n}", "mismatched operand types for `+`: `Unit` and `Int`");
    }
}
