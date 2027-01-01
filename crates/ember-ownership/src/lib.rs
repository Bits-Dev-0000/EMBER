//! Ownership analysis for Ember's mutable value semantics (MVS).
//!
//! `String`, arrays, structs, enums and tasks are non-Copy. Using a non-Copy
//! local in a consuming position marks it moved; using it while moved is an
//! error. `print`, `print_debug`, `len`, `send`/`recv` channel handles,
//! conditions, fields/index bases and anything wrapped in a borrow context are
//! only observed. Closures capture by cloning, so capturing never moves.
//!
//! The analysis is flow-sensitive: branches merge moved sets (excluding paths
//! that returned), loops iterate to a fixpoint, and assigning to a variable
//! makes it live again.

use ember_ast::*;
use std::collections::HashSet;

/// Check `program` for use-after-move errors.
static COPY_TYPES: std::sync::LazyLock<std::sync::Mutex<HashSet<String>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(HashSet::new()));

pub fn check(program: &TypedProgram) -> Result<(), Vec<Diagnostic>> {
    if let Ok(mut guard) = COPY_TYPES.lock() {
        guard.clear();
        guard.extend(program.copy_types.clone());
    }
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
    /// The value is consumed: a non-Copy local is moved.
    Move,
    /// The value is only observed: a non-Copy local must still be live but
    /// stays live afterwards.
    Borrow,
}

fn is_copy_type(ty: &Type) -> bool {
    match ty {
        Type::Struct(name, _) | Type::Enum(name, _) => COPY_TYPES
            .lock()
            .map(|g| g.contains(name))
            .unwrap_or(false),
        _ => ty.is_copy(),
    }
}

fn moved_use(diags: &mut Vec<Diagnostic>, name: &str, span: Span) {
    diags.push(
        Diagnostic::new(
            "ownership",
            format!("use of moved value `{name}`"),
            Some(span),
        )
        .with_help("clone it first with `clone(x)`, assign a new value, or avoid the earlier move"),
    );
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
        TypedStmt::LetTuple { ids, value, .. } => {
            check_expr(value, state, Mode::Move, diags);
            for id in ids {
                state.moved.remove(id);
            }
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
        TypedStmt::Loop { body, .. } => check_loop(body, state, diags),
        TypedStmt::For { id, iter, body, .. } => check_for(*id, iter, body, state, diags),
        // Leaving the current path: `break` jumps after the loop and
        // `continue` jumps to the loop head. A value moved before either stays
        // moved; the enclosing loop analysis merges it.
        TypedStmt::Break { .. } | TypedStmt::Continue { .. } => {
            state.terminated = true;
        }
        TypedStmt::Match { scrutinee, arms, .. } => {
            let dead = state.terminated;
            check_expr(scrutinee, state, Mode::Move, diags);
            let incoming = state.clone();
            let mut merged: Option<State> = None;
            for arm in arms {
                let mut arm_state = incoming.clone();
                bind_pattern(&arm.pattern, &mut arm_state);
                check_block(&arm.body, &mut arm_state, diags);
                merged = Some(match merged {
                    None => arm_state,
                    Some(prev) => merge(prev, arm_state),
                });
            }
            *state = merged.unwrap_or(incoming);
            if dead {
                state.terminated = true;
            }
        }
        TypedStmt::Assign { target, value, .. } => {
            match target {
                AssignTarget::Local { id, .. } => {
                    check_expr(value, state, Mode::Move, diags);
                    // Assignment installs a fresh value, so the variable is live again.
                    state.moved.remove(id);
                }
                AssignTarget::Field { base, .. } => {
                    check_expr(base, state, Mode::Borrow, diags);
                    check_expr(value, state, Mode::Move, diags);
                }
                AssignTarget::Index { base, index } => {
                    check_expr(base, state, Mode::Borrow, diags);
                    check_expr(index, state, Mode::Borrow, diags);
                    check_expr(value, state, Mode::Move, diags);
                }
            }
        }
        TypedStmt::Expr(e) => check_expr(e, state, Mode::Move, diags),
    }
}

fn bind_pattern(pattern: &TypedPattern, state: &mut State) {
    match &pattern.kind {
        TypedPatternKind::Wildcard => {}
        TypedPatternKind::Binding { id, .. } => {
            state.moved.remove(id);
        }
        TypedPatternKind::Variant { fields, .. } => {
            for field in fields {
                bind_pattern(field, state);
            }
        }
        TypedPatternKind::Tuple(fields) => {
            for field in fields {
                bind_pattern(field, state);
            }
        }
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

fn check_loop(body: &TypedBlock, state: &mut State, diags: &mut Vec<Diagnostic>) {
    let base = state.moved.clone();
    let mut head = base.clone();
    loop {
        let mut pass_diags = Vec::new();
        let mut pass_state = State { moved: head.clone(), terminated: false };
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

/// A `for` loop observes its range bounds or array once, then binds a fresh
/// loop variable on every iteration.
fn check_for(
    id: LocalId,
    iter: &TypedForIter,
    body: &TypedBlock,
    state: &mut State,
    diags: &mut Vec<Diagnostic>,
) {
    match iter {
        TypedForIter::Range { start, end } => {
            check_expr(start, state, Mode::Borrow, diags);
            check_expr(end, state, Mode::Borrow, diags);
        }
        TypedForIter::Array(array) => check_expr(array, state, Mode::Borrow, diags),
    }
    let base = state.moved.clone();
    let mut head = base.clone();
    loop {
        let mut pass_diags = Vec::new();
        let mut pass_state = State { moved: head.clone(), terminated: false };
        pass_state.moved.remove(&id);
        check_block(body, &mut pass_state, &mut pass_diags);
        let mut next = base.clone();
        if !pass_state.terminated {
            next.extend(pass_state.moved.iter().copied().filter(|m| *m != id));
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

/// Mark the root local of a place expression as moved (when the value read
/// out of it is non-Copy).
fn move_place_root(expr: &TypedExpr, state: &mut State) {
    match &expr.kind {
        TypedExprKind::Local { id, .. } => {
            state.moved.insert(*id);
        }
        TypedExprKind::Field { base, .. } => move_place_root(base, state),
        TypedExprKind::Index { base, .. } => move_place_root(base, state),
        _ => {}
    }
}

fn check_closure(
    params: &[TypedParam],
    body: &TypedBlock,
    captures: &[TypedCapture],
    state: &State,
    span: Span,
    diags: &mut Vec<Diagnostic>,
) {
    // Captures clone; the outer binding must merely still be live.
    for cap in captures {
        if state.moved.contains(&cap.id) {
            moved_use(diags, &cap.name, span);
        }
    }
    let mut inner = State::default();
    for p in params {
        inner.moved.remove(&p.id);
    }
    check_block(body, &mut inner, diags);
}

fn check_expr(expr: &TypedExpr, state: &mut State, mode: Mode, diags: &mut Vec<Diagnostic>) {
    match &expr.kind {
        TypedExprKind::Int(_)
        | TypedExprKind::Float(_)
        | TypedExprKind::Str(_)
        | TypedExprKind::Bool(_)
        | TypedExprKind::Unit
        | TypedExprKind::FnRef(_) => {}

        TypedExprKind::Local { id, name } => {
            if state.moved.contains(id) {
                moved_use(diags, name, expr.span);
            } else if mode == Mode::Move && !is_copy_type(&expr.ty) {
                state.moved.insert(*id);
            }
        }

        TypedExprKind::Closure { params, body, captures, .. } => {
            check_closure(params, body, captures, state, expr.span, diags);
        }

        TypedExprKind::Call { callee, args } => match callee {
            // Read-only builtins borrow their arguments.
            Callee::Builtin(Builtin::Print)
            | Callee::Builtin(Builtin::PrintDebug)
            | Callee::Builtin(Builtin::Len)
            | Callee::Builtin(Builtin::Close)
            | Callee::Builtin(Builtin::Str)
            | Callee::Builtin(Builtin::ToInt)
            | Callee::Builtin(Builtin::ToFloat)
            | Callee::Builtin(Builtin::ParseInt)
            | Callee::Builtin(Builtin::ParseFloat)
            | Callee::Builtin(Builtin::FormatFloat)
            | Callee::Builtin(Builtin::Assert)
            | Callee::Builtin(Builtin::Clone)
            | Callee::Builtin(Builtin::Cancel)
            | Callee::Builtin(Builtin::IsCancelled)
            | Callee::Builtin(Builtin::IsFinished)
            | Callee::Builtin(Builtin::ChannelBounded)
            | Callee::Builtin(Builtin::TryRecv)
            | Callee::Builtin(Builtin::RecvTimeout)
            | Callee::Builtin(Builtin::ScopeNew)
            | Callee::Builtin(Builtin::ScopeWait)
            | Callee::Builtin(Builtin::ScopeCancel)
            | Callee::Builtin(Builtin::Std(_)) => {
                for arg in args {
                    check_expr(arg, state, Mode::Borrow, diags);
                }
            }
            // `push` borrows the array and moves the pushed element.
            Callee::Builtin(Builtin::Push) => {
                if let Some((first, rest)) = args.split_first() {
                    check_expr(first, state, Mode::Borrow, diags);
                    for arg in rest {
                        check_expr(arg, state, Mode::Move, diags);
                    }
                }
            }
            // `spawn` moves the closure handle and every argument.
            Callee::Builtin(Builtin::Spawn)
            | Callee::Builtin(Builtin::Await)
            | Callee::Builtin(Builtin::AwaitTimeout)
            | Callee::Builtin(Builtin::Detach)
            | Callee::Builtin(Builtin::Channel) => {
                for arg in args {
                    check_expr(arg, state, Mode::Move, diags);
                }
            }
            // `send` and `recv` borrow the channel; `send` moves the value.
            Callee::Builtin(Builtin::Send)
            | Callee::Builtin(Builtin::TrySend)
            | Callee::Builtin(Builtin::SendTimeout) => {
                if let Some((first, rest)) = args.split_first() {
                    check_expr(first, state, Mode::Borrow, diags);
                    for arg in rest {
                        check_expr(arg, state, Mode::Move, diags);
                    }
                }
            }
            Callee::Builtin(Builtin::Recv) => {
                for arg in args {
                    check_expr(arg, state, Mode::Borrow, diags);
                }
            }
            // `scope_attach` borrows the scope handle and moves the task.
            Callee::Builtin(Builtin::ScopeAttach) => {
                if let Some((first, rest)) = args.split_first() {
                    check_expr(first, state, Mode::Borrow, diags);
                    for arg in rest {
                        check_expr(arg, state, Mode::Move, diags);
                    }
                }
            }
            // Passing a value to a function consumes it.
            Callee::User(_) => {
                for arg in args {
                    check_expr(arg, state, Mode::Move, diags);
                }
            }
            // Calling a closure local: the handle is Copy, arguments move.
            Callee::Local { id, name } => {
                if state.moved.contains(id) {
                    moved_use(diags, name, expr.span);
                }
                for arg in args {
                    check_expr(arg, state, Mode::Move, diags);
                }
            }
        },

        TypedExprKind::Array(items) => {
            for item in items {
                check_expr(item, state, Mode::Move, diags);
            }
        }
        TypedExprKind::Tuple(items) => {
            for item in items {
                check_expr(item, state, Mode::Move, diags);
            }
        }
        TypedExprKind::StructLit { fields, .. } => {
            for field in fields {
                check_expr(&field.value, state, Mode::Move, diags);
            }
        }
        TypedExprKind::EnumLit { fields, .. } => {
            for field in fields {
                check_expr(field, state, Mode::Move, diags);
            }
        }
        // Field and index reads borrow the place; consuming a non-Copy value
        // out of it moves the whole root binding.
        TypedExprKind::Field { base, .. } => {
            check_expr(base, state, Mode::Borrow, diags);
            if mode == Mode::Move && !is_copy_type(&expr.ty) {
                move_place_root(base, state);
            }
        }
        TypedExprKind::Index { base, index } => {
            check_expr(base, state, Mode::Borrow, diags);
            check_expr(index, state, Mode::Borrow, diags);
            if mode == Mode::Move && !is_copy_type(&expr.ty) {
                move_place_root(base, state);
            }
        }
        // A `Borrow` node clones the value; its inner expression is observed.
        TypedExprKind::Borrow(inner) => {
            check_expr(inner, state, Mode::Borrow, diags);
        }

        // Expression `if`: both branches start from the same state; the
        // result state is their merge.
        TypedExprKind::If { cond, then_block, then_value, else_block, else_value } => {
            check_expr(cond, state, Mode::Borrow, diags);
            let dead = state.terminated;
            let incoming = state.clone();
            let mut then_state = State { moved: incoming.moved.clone(), terminated: false };
            check_block(then_block, &mut then_state, diags);
            check_expr(then_value, &mut then_state, mode, diags);
            let mut else_state = State { moved: incoming.moved, terminated: false };
            check_block(else_block, &mut else_state, diags);
            check_expr(else_value, &mut else_state, mode, diags);
            *state = merge(then_state, else_state);
            if dead {
                state.terminated = true;
            }
        }

        // `base?` consumes the `Result`/`Option` and yields a fresh value.
        TypedExprKind::Try { base, .. } => {
            check_expr(base, state, Mode::Move, diags);
        }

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

    // ----- composite types, closures and concurrency ------------------------

    #[test]
    fn arrays_move_and_push_borrows_array_but_moves_element() {
        assert_error(
            r#"
fn main() {
    var xs = [1, 2]
    let ys = xs
    print(len(ys))
    push(xs, 3)
}
"#,
            "use of moved value `xs`",
        );
        assert_error(
            r#"
fn main() {
    let s = "a"
    var xs = ["x"]
    push(xs, s)
    print(s)
}
"#,
            "use of moved value `s`",
        );
        check_src(
            r#"
fn main() {
    var xs = [1]
    push(xs, 2)
    push(xs, 3)
    xs[0] = 4
    print(xs[0])
}
"#,
        )
        .unwrap();
    }

    #[test]
    fn structs_and_enums_are_non_copy() {
        assert_error(
            r#"
struct P { x: Int, name: String }
fn main() {
    let p = P { x: 1, name: "a" }
    let q = p
    print(q.x)
    print(p.x)
}
"#,
            "use of moved value `p`",
        );
        assert_error(
            r#"
struct P { x: Int, name: String }
fn main() {
    let p = P { x: 1, name: "a" }
    let n = p.name
    print(n)
    print(p.x)
}
"#,
            "use of moved value `p`",
        );
        check_src(
            r#"
struct P { x: Int, name: String }
fn main() {
    var p = P { x: 1, name: "a" }
    print(p.x)
    p.x = 2
    print(p.name)
}
"#,
        )
        .unwrap();
    }

    #[test]
    fn match_borrows_scrutinee_and_bindings_are_live() {
        check_src(
            r#"
enum Opt { Some(String), None }
fn main() {
    let o = Some("hi")
    match clone(o) {
        Some(v) => {
            print(v)
        }
        None => {}
    }
    match o {
        Some(v) => {
            print(v)
        }
        None => {}
    }
}
"#,
        )
        .unwrap();
        assert_error(
            r#"
enum Opt { Some(String), None }
fn take(s: String) {}
fn main() {
    let o = Some("hi")
    match o {
        Some(v) => {
            take(v)
            take(v)
        }
        None => {}
    }
}
"#,
            "use of moved value `v`",
        );
    }

    #[test]
    fn closures_clone_captures_and_detect_moved_captures() {
        check_src(
            r#"
fn main() {
    let base = "b"
    let f = || -> String {
        return base + "!"
    }
    print(f())
    print(base)
}
"#,
        )
        .unwrap();
        assert_error(
            r#"
fn main() {
    let base = "b"
    let moved = base + "?"
    let f = || -> String {
        return base
    }
    print(moved)
    print(f())
}
"#,
            "use of moved value `base`",
        );
    }

    #[test]
    fn tasks_move_and_channels_are_copy_handles() {
        assert_error(
            r#"
fn work(n: Int) -> Int {
    return n * 2
}
fn main() {
    let t = spawn(work, 21)
    let u = t
    print(await(u))
    print(await(t))
}
"#,
            "use of moved value `t`",
        );
        check_src(
            r#"
fn work(n: Int) -> Int {
    return n * 2
}
fn main() {
    let ch = channel()
    let t = spawn(work, 21)
    send(ch, 1)
    send(ch, 2)
    print(await(t))
    print(recv(ch))
    print(recv(ch))
}
"#,
        )
        .unwrap();
    }
}

