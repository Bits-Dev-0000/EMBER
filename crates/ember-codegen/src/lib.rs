//! Rust code generator for Ember's typed IR.
//!
//! The output is a single self-contained Rust source file: the runtime is
//! inlined as `mod __ember_runtime`, every Ember function becomes
//! `fn ember_<name>`, and a tiny `fn main` calls `ember_main`.

use ember_ast::*;
use std::fmt::Write as _;

const RUNTIME_SRC: &str = include_str!("../../ember-runtime/src/lib.rs");

const PRELUDE: &str = "#![allow(dead_code, unused_variables, unused_mut, unused_parens, unused_imports, unreachable_code)]\n\n";

/// Translate a type-checked, ownership-checked program into Rust source.
pub fn generate(program: &TypedProgram) -> String {
    let mut out = String::new();
    out.push_str(PRELUDE);
    out.push_str("mod __ember_runtime {\n");
    for line in RUNTIME_SRC.lines() {
        if line.is_empty() {
            out.push('\n');
        } else {
            out.push_str("    ");
            out.push_str(line);
            out.push('\n');
        }
    }
    out.push_str("}\n\n");

    for f in &program.fns {
        emit_fn(f, &mut out);
        out.push('\n');
    }

    out.push_str("fn main() {\n    ember_main();\n}\n");
    out
}

fn rust_type(ty: Type) -> &'static str {
    match ty {
        Type::Int => "i64",
        Type::Float => "f64",
        Type::Bool => "bool",
        Type::String => "String",
        Type::Unit => "()",
    }
}

fn local(id: LocalId, name: &str) -> String {
    format!("v_{name}_{id}")
}

fn line(out: &mut String, indent: usize, text: &str) {
    for _ in 0..indent {
        out.push_str("    ");
    }
    out.push_str(text);
    out.push('\n');
}

fn emit_fn(f: &TypedFn, out: &mut String) {
    let params: Vec<String> = f
        .params
        .iter()
        .map(|p| format!("{}: {}", local(p.id, &p.name), rust_type(p.ty)))
        .collect();
    let ret = if f.ret == Type::Unit {
        String::new()
    } else {
        format!(" -> {}", rust_type(f.ret))
    };
    let _ = writeln!(out, "fn ember_{}({}){} {{", f.name, params.join(", "), ret);
    emit_block(&f.body, 1, out);
    out.push_str("}\n");
}

fn emit_block(block: &TypedBlock, indent: usize, out: &mut String) {
    for stmt in &block.stmts {
        emit_stmt(stmt, indent, out);
    }
}

fn emit_stmt(stmt: &TypedStmt, indent: usize, out: &mut String) {
    match stmt {
        TypedStmt::Let { id, name, mutable, value, .. } => {
            let kw = if *mutable { "let mut" } else { "let" };
            line(out, indent, &format!("{kw} {} = {};", local(*id, name), emit_expr(value)));
        }
        TypedStmt::Return { value, .. } => match value {
            Some(v) => line(out, indent, &format!("return {};", emit_expr(v))),
            None => line(out, indent, "return;"),
        },
        TypedStmt::If(if_stmt) => emit_if(if_stmt, indent, out),
        TypedStmt::While { cond, body, .. } => {
            line(out, indent, &format!("while {} {{", emit_expr(cond)));
            emit_block(body, indent + 1, out);
            line(out, indent, "}");
        }
        TypedStmt::Assign { target, name, value, .. } => {
            line(out, indent, &format!("{} = {};", local(*target, name), emit_expr(value)));
        }
        TypedStmt::Expr(e) => line(out, indent, &format!("{};", emit_expr(e))),
    }
}

fn emit_if(if_stmt: &TypedIf, indent: usize, out: &mut String) {
    let header = format!("if {} {{", emit_expr(&if_stmt.cond));
    emit_if_chain(if_stmt, &header, indent, out);
}

/// Emits `if`/`else if`/`else` as one chain. `header` lets a nested `else if`
/// reuse the previous branch's closing brace: `} else if cond {`.
fn emit_if_chain(if_stmt: &TypedIf, header: &str, indent: usize, out: &mut String) {
    line(out, indent, header);
    emit_block(&if_stmt.then_block, indent + 1, out);
    match &if_stmt.else_branch {
        None => line(out, indent, "}"),
        Some(TypedElse::Block(block)) => {
            line(out, indent, "} else {");
            emit_block(block, indent + 1, out);
            line(out, indent, "}");
        }
        Some(TypedElse::If(inner)) => {
            let header = format!("}} else if {} {{", emit_expr(&inner.cond));
            emit_if_chain(inner, &header, indent, out);
        }
    }
}

fn emit_expr(expr: &TypedExpr) -> String {
    match &expr.kind {
        TypedExprKind::Int(v) => format!("{v}i64"),
        TypedExprKind::Float(v) => format!("{v:?}f64"),
        TypedExprKind::Str(s) => format!("String::from({s:?})"),
        TypedExprKind::Bool(b) => b.to_string(),
        TypedExprKind::Local { id, name } => local(*id, name),
        TypedExprKind::Call { callee, args } => match callee {
            Callee::Builtin(Builtin::Print) => {
                format!("__ember_runtime::print(&({}))", emit_expr(&args[0]))
            }
            Callee::User(name) => {
                let args: Vec<String> = args.iter().map(emit_expr).collect();
                format!("ember_{}({})", name, args.join(", "))
            }
        },
        TypedExprKind::Unary { op, operand } => {
            format!("({}({}))", op.symbol(), emit_expr(operand))
        }
        TypedExprKind::Binary { op, lhs, rhs } => {
            if *op == BinOp::Add && expr.ty == Type::String {
                // Borrow both sides so codegen never depends on whether the
                // ownership pass decided to move them.
                format!(
                    "({{ let mut __ember_s = String::new(); \
                     __ember_s.push_str((&({})).as_str()); \
                     __ember_s.push_str((&({})).as_str()); \
                     __ember_s }})",
                    emit_expr(lhs),
                    emit_expr(rhs)
                )
            } else {
                format!("(({}) {} ({}))", emit_expr(lhs), op.symbol(), emit_expr(rhs))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ember_parser::parse;

    fn gen(src: &str) -> String {
        let program = parse(src).expect("parse failed");
        let typed = ember_typeck::check(&program).expect("typeck failed");
        generate(&typed)
    }

    #[test]
    fn generates_hello_program_shape() {
        let rust = gen(
            r#"
fn greet(name: String) -> String {
    return "Hello, " + name
}

fn main() {
    let user = "Developer"
    print(greet(user))
}
"#,
        );
        assert!(rust.contains("mod __ember_runtime {"));
        assert!(rust.contains("pub fn print<T: Display>(value: T)"));
        assert!(rust.contains("fn ember_greet(v_name_0: String) -> String {"));
        assert!(rust.contains("return ({ let mut __ember_s = String::new();"));
        assert!(rust.contains("__ember_runtime::print(&(ember_greet(v_user_0)));"));
        assert!(rust.ends_with("fn main() {\n    ember_main();\n}\n"));
    }

    #[test]
    fn generates_control_flow_and_bindings() {
        let rust = gen(
            r#"
fn main() {
    var total = 0
    var i = 0
    while i < 3 {
        if i == 1 {
            total = total + 10
        } else if i == 2 {
            total = total + 20
        } else {
            total = total + 1
        }
        i = i + 1
    }
    print(total)
}
"#,
        );
        assert!(rust.contains("let mut v_total_0 = 0i64;"));
        assert!(rust.contains("while ((v_i_1) < (3i64)) {"));
        assert!(rust.contains("} else if ((v_i_1) == (2i64)) {"));
        assert!(rust.contains("} else {"));
        assert!(rust.contains("if ((v_i_1) == (0i64)) {") || rust.contains("if ((v_i_1) == (1i64)) {"));
    }

    #[test]
    fn generates_all_literal_and_operator_forms() {
        let rust = gen(
            r#"
fn main() {
    let a = 1
    let b = 2.5
    let c = true && false || !true
    let d = -a + a * 2 / 1 % 2
    let e = a != 2 || a <= 2 && a >= 1 && a > 0 && a < 3
    let s = "q"
    print(a)
    print(b)
    print(c)
    print(d)
    print(e)
    print(s)
}
"#,
        );
        assert!(rust.contains("let v_a_0 = 1i64;"));
        assert!(rust.contains("let v_b_1 = 2.5f64;"));
        assert!(rust.contains("(!(true))"));
        assert!(rust.contains("(-(v_a_0))"));
        assert!(rust.contains("String::from(\"q\")"));
    }

    #[test]
    fn generates_unit_return_and_early_return() {
        let rust = gen(
            r#"
fn stop() {
    return
}

fn main() {
    stop()
}
"#,
        );
        assert!(rust.contains("fn ember_stop() {\n    return;\n}"));
    }
}
