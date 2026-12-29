//! Ownership analysis for Ember's mutable value semantics (MVS).
//!
//! `String` is the only non-Copy type. Using a `String` local in a consuming
//! position marks it moved; using it while moved is an error. `print` and
//! comparisons borrow their operands instead, as does everything appearing in
//! a borrow context (conditions, operands of comparisons and other operators).
//!
//! The analysis is flow-sensitive: branches merge moved sets (excluding paths
//! that returned), loops iterate to a fixpoint, and assigning to a variable
//! makes it live again.

use ember_ast::*;
use std::collections::HashSet;

/// Check `program` for use-after-move errors.
pub fn check(program: &TypedProgram) -> Result<(), Vec<Diagnostic>> {
    let mut diags = Vec::new();
    for f in &program.fns {
        let mut state = State::default();
        check_block(&f.body, &mut state, &mut diags);
    }
    if diags.is_empty() {
        Ok(())
    } else {
        Err(diags)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct State {
    moved: HashSet<LocalId>,
    /// True on paths that cannot fall through (they executed `return`).
    terminated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// The value is consumed: a `String` local is moved.
    Move,
    /// The value is only observed: a `String` local must still be live but
    /// stays live afterwards.
    Borrow,
}

fn moved_use(diags: &mut Vec<Diagnostic>, name: &str, span: Span) {
    diags.push(Diagnostic::new(
        "ownership",
        format!("use of moved value `{name}`"),
        Some(span),
    ));
}

fn check_block(block: &TypedBlock, state: &mut State, diags: &mut Vec<Diagnostic>) {
    for stmt in &block.stmts {
        check_stmt(stmt, state, diags);
    }
}

fn check_stmt(stmt: &TypedStmt, state: &mut State, diags: &mut Vec<Diagnostic>) {
    match stmt {
        TypedStmt::Let { id, value, .. } => {
            check_expr(value, state, Mode::Move, diags);
            state.moved.remove(id);
        }
        TypedStmt::Return { value, .. } => {
            if let Some(value) = value {
                check_expr(value, state, Mode::Move, diags);
            }
            state.terminated = true;
        }
        TypedStmt::If(if_stmt) => {
            let dead = state.terminated;
            check_if(if_stmt, state, diags);
            if dead {
                state.terminated = true;
            }
        }
        TypedStmt::While { cond, body, .. } => check_while(cond, body, state, diags),
        TypedStmt::Assign { target, value, .. } => {
            check_expr(value, state, Mode::Move, diags);
            // Assignment installs a fresh value, so the variable is live again.
            state.moved.remove(target);
        }
        TypedStmt::Expr(e) => check_expr(e, state, Mode::Move, diags),
    }
}

fn check_if(if_stmt: &TypedIf, state: &mut State, diags: &mut Vec<Diagnostic>) {
    check_expr(&if_stmt.cond, state, Mode::Borrow, diags);
    let incoming = state.clone();
    let dead = incoming.terminated;

    let mut then_state = State { moved: incoming.moved.clone(), terminated: false };
    check_block(&if_stmt.then_block, &mut then_state, diags);

    let mut else_state = State { moved: incoming.moved, terminated: false };
    match &if_stmt.else_branch {
        Some(TypedElse::Block(b)) => check_block(b, &mut else_state, diags),
        Some(TypedElse::If(inner)) => check_if(inner, &mut else_state, diags),
        None => {}
    }

    *state = merge(then_state, else_state);
    if dead {
        state.terminated = true;
    }
}

/// Combine the states at the end of two branches. A branch that always
/// returned does not contribute to the merged moved set.
fn merge(a: State, b: State) -> State {
    match (a.terminated, b.terminated) {
        (true, true) => State {
            moved: a.moved.intersection(&b.moved).copied().collect(),
            terminated: true,
        },
        (true, false) => b,
        (false, true) => a,
        (false, false) => State {
            moved: a.moved.union(&b.moved).copied().collect(),
            terminated: false,
        },
    }
}

/// A loop body may run many times. Iterate the loop-head moved set (which is
/// the entry state plus whatever a normal exit of the body leaves moved)
/// until it stops growing; only the final pass's diagnostics are kept, and a
/// body that always returns has no back edge at all.
fn check_while(
    cond: &TypedExpr,
    body: &TypedBlock,
    state: &mut State,
    diags: &mut Vec<Diagnostic>,
) {
    let base = state.moved.clone();
    let mut head = base.clone();
    loop {
        let mut pass_diags = Vec::new();
        let mut pass_state = State { moved: head.clone(), terminated: false };
        check_expr(cond, &mut pass_state, Mode::Borrow, &mut pass_diags);
        check_block(body, &mut pass_state, &mut pass_diags);

        let mut next = base.clone();
        if !pass_state.terminated {
            next.extend(pass_state.moved.iter().copied());
        }
        if next == head {
            diags.extend(pass_diags);
            break;
        }
        head = next;
    }
    state.moved = head;
}

/// True when a `String`-typed value is consumed by `+` (concatenation).
fn consumes_strings(expr: &TypedExpr, mode: Mode) -> bool {
    mode == Mode::Move
        && expr.ty == Type::String
        && matches!(&expr.kind, TypedExprKind::Binary { op: BinOp::Add, .. })
}

fn check_expr(expr: &TypedExpr, state: &mut State, mode: Mode, diags: &mut Vec<Diagnostic>) {
    match &expr.kind {
        TypedExprKind::Int(_)
        | TypedExprKind::Float(_)
        | TypedExprKind::Str(_)
        | TypedExprKind::Bool(_) => {}

        TypedExprKind::Local { id, name } => {
            if state.moved.contains(id) {
                moved_use(diags, name, expr.span);
            } else if mode == Mode::Move && !expr.ty.is_copy() {
                state.moved.insert(*id);
            }
        }

        TypedExprKind::Call { callee, args } => match callee {
            // `print` only reads its argument.
            Callee::Builtin(Builtin::Print) => {
                for arg in args {
                    check_expr(arg, state, Mode::Borrow, diags);
                }
            }
            // Passing a value to a function consumes it.
            Callee::User(_) => {
                for arg in args {
                    check_expr(arg, state, Mode::Move, diags);
                }
            }
        },

        TypedExprKind::Unary { operand, .. } => {
            check_expr(operand, state, Mode::Borrow, diags);
        }

        TypedExprKind::Binary { lhs, rhs, .. } => {
            // Only string concatenation in a consuming position moves its
            // operands. Comparisons and every other operator read them, and
            // a concatenation that is itself only borrowed borrows too.
            let operand_mode = if consumes_strings(expr, mode) { Mode::Move } else { Mode::Borrow };
            check_expr(lhs, state, operand_mode, diags);
            check_expr(rhs, state, operand_mode, diags);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ember_parser::parse;

    fn check_src(src: &str) -> Result<(), Vec<Diagnostic>> {
        let program = parse(src).expect("parse failed");
        let typed = ember_typeck::check(&program).expect("typeck failed");
        check(&typed)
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
    fn hello_example_is_ok() {
        check_src(
            r#"
fn greet(name: String) -> String {
    return "Hello, " + name
}

fn main() {
    let user = "Developer"
    print(greet(user))
}
"#,
        )
        .unwrap();
    }

    #[test]
    fn reports_use_after_call_moves_string() {
        assert_error(
            r#"
fn greet(name: String) -> String {
    return "Hello, " + name
}

fn main() {
    let user = "Developer"
    let a = greet(user)
    let b = greet(user)
    print(a)
    print(b)
}
"#,
            "use of moved value `user`",
        );
    }

    #[test]
    fn copy_types_are_always_reusable() {
        check_src(
            r#"
fn main() {
    let a = 1
    let b = a
    print(a + b)
    let f = 1.5
    let g = f
    print(f + g)
    let t = true
    let u = t
    print(t && u)
}
"#,
        )
        .unwrap();
    }

    #[test]
    fn print_and_comparisons_borrow() {
        check_src(
            r#"
fn main() {
    let s = "hi"
    print(s)
    print(s == "hi")
    print(s < "zz")
    print(s)
}
"#,
        )
        .unwrap();
    }

    #[test]
    fn concat_in_consuming_position_moves_both_operands() {
        assert_error(
            r#"
fn main() {
    let a = "x"
    let b = "y"
    let c = a + b
    print(c)
    print(a)
}
"#,
            "use of moved value `a`",
        );
    }

    #[test]
    fn concat_inside_print_borrows_operands() {
        check_src(
            r#"
fn main() {
    let a = "x"
    let b = "y"
    print(a + b)
    print(a)
    print(b)
}
"#,
        )
        .unwrap();
    }

    #[test]
    fn call_argument_moves_even_inside_print() {
        assert_error(
            r#"
fn greet(name: String) -> String {
    return "Hello, " + name
}

fn main() {
    let user = "Developer"
    print(greet(user))
    print(user)
}
"#,
            "use of moved value `user`",
        );
    }

    #[test]
    fn assignment_reinitializes_moved_string() {
        check_src(
            r#"
fn take(s: String) {}

fn main() {
    var s = "a"
    let t = s
    s = "b"
    print(t)
    print(s)
}
"#,
        )
        .unwrap();
    }

    #[test]
    fn self_append_assignment_is_ok() {
        check_src(
            r#"
fn main() {
    var s = "a"
    s = s + "!"
    print(s)
}
"#,
        )
        .unwrap();
    }

    #[test]
    fn branch_that_moves_poisons_following_code() {
        assert_error(
            r#"
fn take(s: String) {}

fn main() {
    let c = 1 < 2
    let s = "a"
    if c {
        take(s)
    }
    print(s)
}
"#,
            "use of moved value `s`",
        );
    }

    #[test]
    fn moving_in_both_branches_then_reassigning_is_ok() {
        check_src(
            r#"
fn take(s: String) {}

fn main() {
    let c = 1 < 2
    var s = "a"
    if c {
        take(s)
    } else {
        take(s)
    }
    s = "fresh"
    print(s)
}
"#,
        )
        .unwrap();
    }

    #[test]
    fn early_return_branch_does_not_poison_other_path() {
        check_src(
            r#"
fn f(c: Bool, s: String) -> String {
    if c {
        return s
    }
    return s
}

fn main() {
    print(f(true, "x"))
}
"#,
        )
        .unwrap();
    }

    #[test]
    fn loop_that_moves_reports_on_next_iteration_and_after_loop() {
        let errs = errors(
            r#"
fn take(s: String) {}

fn main() {
    var s = "a"
    let c = 1 < 2
    while c {
        take(s)
    }
    print(s)
}
"#,
        );
        assert!(
            errs.iter().all(|m| m.contains("use of moved value `s`")),
            "unexpected errors: {errs:?}"
        );
        assert!(errs.len() >= 2, "expected iteration and post-loop errors, got {errs:?}");
    }

    #[test]
    fn loop_reassigning_string_is_ok() {
        check_src(
            r#"
fn main() {
    var s = "a"
    var i = 0
    while i < 3 {
        s = s + "!"
        i = i + 1
    }
    print(s)
}
"#,
        )
        .unwrap();
    }

    #[test]
    fn loop_with_return_has_no_back_edge() {
        check_src(
            r#"
fn f(c: Bool, x: String) -> String {
    while c {
        return x
    }
    return x
}

fn main() {
    print(f(true, "x"))
}
"#,
        )
        .unwrap();
    }

    #[test]
    fn returning_a_parameter_is_ok() {
        check_src(
            r#"
fn identity(s: String) -> String {
    return s
}

fn main() {
    print(identity("x"))
}
"#,
        )
        .unwrap();
    }
}
