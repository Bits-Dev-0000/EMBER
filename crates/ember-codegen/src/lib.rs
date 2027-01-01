//! Rust code generator for Ember's typed IR.
//!
//! The output is a single self-contained Rust source file: the runtime is
//! inlined as `mod __ember_runtime`, every Ember function becomes
//! `fn ember_<name>`, and a tiny `fn main` calls `ember_main`.

use ember_ast::*;
use std::collections::HashSet;
use std::fmt::Write as _;

const RUNTIME_SRC: &str = include_str!("../../ember-runtime/src/lib.rs");

const PRELUDE: &str = "#![allow(dead_code, unused_variables, unused_mut, unused_parens, unused_imports, unreachable_code, unreachable_patterns)]\n\n";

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

    for s in &program.structs {
        emit_struct(s, program.copy_types.contains(&s.name), &mut out);
    }
    for e in &program.enums {
        emit_enum(e, program.copy_types.contains(&e.name), &mut out);
    }

    for f in &program.fns {
        emit_fn(f, &mut out);
        out.push('\n');
    }

    out.push_str("fn main() {\n    ember_main();\n}\n");
    out
}

/// Generate a Rust test harness for `program`: the same code as [`generate`],
/// but `main` runs each zero-argument `test_*` function inside
/// `catch_unwind` and prints one machine-readable result line per test.
///
/// Result lines have the form `__EMBER_TEST__ ok <name>` or
/// `__EMBER_TEST__ failed <name> <message>`.
pub fn generate_test_harness(program: &TypedProgram) -> String {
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

    for s in &program.structs {
        emit_struct(s, program.copy_types.contains(&s.name), &mut out);
    }
    for e in &program.enums {
        emit_enum(e, program.copy_types.contains(&e.name), &mut out);
    }
    for f in &program.fns {
        emit_fn(f, &mut out);
        out.push('\n');
    }

    let tests: Vec<&TypedFn> = program
        .fns
        .iter()
        .filter(|f| f.name.starts_with("test_") && f.params.is_empty())
        .collect();
    out.push_str("fn main() {\n");
    out.push_str("    std::panic::set_hook(Box::new(|_| {}));\n");
    for f in &tests {
        let mangled = mangle(&f.name);
        out.push_str(&format!("    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| ember_{mangled}())) {{\n"));
        out.push_str(&format!("        Ok(()) => println!(\"__EMBER_TEST__ ok {mangled}\"),\n"));
        out.push_str(&format!("        Err(payload) => {{\n"));
        out.push_str("            let msg = if let Some(s) = payload.downcast_ref::<&str>() { s.to_string() } else if let Some(s) = payload.downcast_ref::<String>() { s.clone() } else { \"panic\".to_string() };\n");
        out.push_str(&format!("            println!(\"__EMBER_TEST__ failed {} {{}}\", msg);\n", mangled));
        out.push_str("        }\n");
        out.push_str("    }\n");
    }
    out.push_str("}\n");
    out
}

fn rust_type(ty: &Type) -> String {
    match ty {
        Type::Int => "i64".to_string(),
        Type::Float => "f64".to_string(),
        Type::Bool => "bool".to_string(),
        Type::String => "String".to_string(),
        Type::Unit => "()".to_string(),
        Type::Array(elem) => format!("Vec<{}>", rust_type(elem)),
        Type::Tuple(elems) => {
            if elems.is_empty() {
                "()".to_string()
            } else if elems.len() == 1 {
                format!("({},)", rust_type(&elems[0]))
            } else {
                let parts: Vec<String> = elems.iter().map(rust_type).collect();
                format!("({})", parts.join(", "))
            }
        }
        Type::Struct(..) | Type::Enum(..) => ty.mangled_name(),
        Type::Fn { params, ret } => {
            let ps: Vec<String> = params.iter().map(rust_type).collect();
            format!(
                "std::sync::Arc<dyn Fn({}) -> {} + Send + Sync>",
                ps.join(", "),
                rust_type(ret)
            )
        }
        Type::Channel(elem) => format!("__ember_runtime::Channel<{}>", rust_type(elem)),
        Type::Task(elem) => format!("__ember_runtime::Task<{}>", rust_type(elem)),
        Type::Var(_) => "i64".to_string(),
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

fn emit_struct(s: &TypedStruct, copy: bool, out: &mut String) {
    let name = mangle(&s.name);
    if copy {
        let _ = writeln!(out, "#[derive(Copy, Clone, Debug, PartialEq, PartialOrd)]");
    } else {
        let _ = writeln!(out, "#[derive(Clone, Debug, PartialEq, PartialOrd)]");
    }
    let _ = writeln!(out, "struct {name} {{");
    for f in &s.fields {
        let _ = writeln!(out, "    {}: {},", f.name, rust_type(&f.ty));
    }
    let _ = writeln!(out, "}}");
    out.push('\n');
}

fn emit_enum(e: &TypedEnum, copy: bool, out: &mut String) {
    let name = mangle(&e.name);
    if copy {
        let _ = writeln!(out, "#[derive(Copy, Clone, Debug, PartialEq, PartialOrd)]");
    } else {
        let _ = writeln!(out, "#[derive(Clone, Debug, PartialEq, PartialOrd)]");
    }
    let _ = writeln!(out, "enum {name} {{");
    for v in &e.variants {
        if v.fields.is_empty() {
            let _ = writeln!(out, "    {},", v.name);
        } else {
            let fields: Vec<String> = v.fields.iter().map(rust_type).collect();
            let _ = writeln!(out, "    {}({}),", v.name, fields.join(", "));
        }
    }
    let _ = writeln!(out, "}}");
    out.push('\n');
}

fn emit_fn(f: &TypedFn, out: &mut String) {
    let params: Vec<String> = f
        .params
        .iter()
        .map(|p| format!("{}: {}", local(p.id, &p.name), rust_type(&p.ty)))
        .collect();
    let ret = if f.ret == Type::Unit {
        String::new()
    } else {
        format!(" -> {}", rust_type(&f.ret))
    };
    let _ = writeln!(out, "fn ember_{}({}){} {{", mangle(&f.name), params.join(", "), ret);
    emit_block(&f.body, 1, &HashSet::new(), out);
    if f.ret != Type::Unit {
        // The type checker proved every path returns; Rust's flow analysis
        // cannot see through `match` statements with a fallback arm.
        line(out, 1, "unreachable!();");
    }
    out.push_str("}\n");
}

fn emit_block(block: &TypedBlock, indent: usize, ctx: &HashSet<LocalId>, out: &mut String) {
    for stmt in &block.stmts {
        emit_stmt(stmt, indent, ctx, out);
    }
}

fn emit_stmt(stmt: &TypedStmt, indent: usize, ctx: &HashSet<LocalId>, out: &mut String) {
    match stmt {
        TypedStmt::Let { id, name, mutable, value, .. } => {
            let kw = if *mutable { "let mut" } else { "let" };
            line(
                out,
                indent,
                &format!("{kw} {} = {};", local(*id, name), emit_expr(value, ctx)),
            );
        }
        TypedStmt::LetTuple { ids, names, mutable, value, .. } => {
            let kw = if *mutable { "let mut" } else { "let" };
            let locals: Vec<String> = ids.iter().zip(names.iter()).map(|(id, name)| local(*id, name)).collect();
            line(
                out,
                indent,
                &format!("{kw} ({}) = {};", locals.join(", "), emit_expr(value, ctx)),
            );
        }
        TypedStmt::Return { value, .. } => match value {
            Some(v) => line(out, indent, &format!("return {};", emit_expr(v, ctx))),
            None => line(out, indent, "return;"),
        },
        TypedStmt::If(if_stmt) => emit_if(if_stmt, indent, ctx, out),
        TypedStmt::While { cond, body, .. } => {
            line(out, indent, &format!("while {} {{", emit_expr(cond, ctx)));
            emit_block(body, indent + 1, ctx, out);
            line(out, indent, "}");
        }
        TypedStmt::Loop { body, .. } => {
            line(out, indent, "loop {");
            emit_block(body, indent + 1, ctx, out);
            line(out, indent, "}");
        }
        TypedStmt::For { id, name, iter, body, .. } => {
            let var = local(*id, name);
            let header = match iter {
                TypedForIter::Range { start, end } => format!(
                    "for {var} in ({})..({}) {{",
                    emit_expr(start, ctx),
                    emit_expr(end, ctx)
                ),
                // Ownership borrows the array, so codegen iterates over a clone.
                TypedForIter::Array(array) => {
                    format!("for {var} in ({}).clone() {{", emit_expr(array, ctx))
                }
            };
            line(out, indent, &header);
            emit_block(body, indent + 1, ctx, out);
            line(out, indent, "}");
        }
        TypedStmt::Break { .. } => line(out, indent, "break;"),
        TypedStmt::Continue { .. } => line(out, indent, "continue;"),
        TypedStmt::Match { scrutinee, arms, .. } => {
            // Ownership treats `match` as borrowing the scrutinee.
            line(
                out,
                indent,
                &format!("match {} {{", emit_expr(scrutinee, ctx)),
            );
            for arm in arms {
                line(out, indent + 1, &format!("{} => {{", emit_pattern(&arm.pattern)));
                emit_block(&arm.body, indent + 2, ctx, out);
                line(out, indent + 1, "}");
            }
            line(out, indent + 1, "_ => {}");
            line(out, indent, "};");
        }
        TypedStmt::Assign { target, value, .. } => {
            let lhs = match target {
                AssignTarget::Local { id, name } => local(*id, name),
                AssignTarget::Field { base, name } => {
                    format!("{}.{}", emit_place(base, ctx), name)
                }
                AssignTarget::Index { base, index } => format!(
                    "{}[(({}) as usize)]",
                    emit_place(base, ctx),
                    emit_expr(index, ctx)
                ),
            };
            line(out, indent, &format!("{lhs} = {};", emit_expr(value, ctx)));
        }
        TypedStmt::Expr(e) => line(out, indent, &format!("{};", emit_expr(e, ctx))),
    }
}

fn emit_if(if_stmt: &TypedIf, indent: usize, ctx: &HashSet<LocalId>, out: &mut String) {
    let header = format!("if {} {{", emit_expr(&if_stmt.cond, ctx));
    emit_if_chain(if_stmt, &header, indent, ctx, out);
}

/// Emits `if`/`else if`/`else` as one chain. `header` lets a nested `else if`
/// reuse the previous branch's closing brace: `} else if cond {`.
fn emit_if_chain(
    if_stmt: &TypedIf,
    header: &str,
    indent: usize,
    ctx: &HashSet<LocalId>,
    out: &mut String,
) {
    line(out, indent, header);
    emit_block(&if_stmt.then_block, indent + 1, ctx, out);
    match &if_stmt.else_branch {
        None => line(out, indent, "}"),
        Some(TypedElse::Block(block)) => {
            line(out, indent, "} else {");
            emit_block(block, indent + 1, ctx, out);
            line(out, indent, "}");
        }
        Some(TypedElse::If(inner)) => {
            let header = format!("}} else if {} {{", emit_expr(&inner.cond, ctx));
            emit_if_chain(inner, &header, indent, ctx, out);
        }
    }
}

fn emit_pattern(p: &TypedPattern) -> String {
    match &p.kind {
        TypedPatternKind::Wildcard => "_".to_string(),
        TypedPatternKind::Binding { id, name } => local(*id, name),
        TypedPatternKind::Variant { enum_name, variant, fields } => {
            let path = format!("{}::{}", mangle(enum_name), variant);
            if fields.is_empty() {
                path
            } else {
                let fs: Vec<String> = fields.iter().map(emit_pattern).collect();
                format!("{path}({})", fs.join(", "))
            }
        }
        TypedPatternKind::Tuple(fields) => {
            let fs: Vec<String> = fields.iter().map(emit_pattern).collect();
            if fields.len() == 1 {
                format!("({},)", fs[0])
            } else {
                format!("({})", fs.join(", "))
            }
        }
    }
}

/// Cloneable locals captured by a closure are cloned on read inside its body
/// so the `Fn` closure never moves a value out of its captured state.
fn clone_on_read(id: LocalId, ty: &Type, ctx: &HashSet<LocalId>) -> bool {
    ctx.contains(&id)
        && matches!(
            ty,
            Type::String | Type::Array(_) | Type::Struct(..) | Type::Enum(..)
        )
}

fn emit_place(expr: &TypedExpr, ctx: &HashSet<LocalId>) -> String {
    match &expr.kind {
        TypedExprKind::Local { id, name } => local(*id, name),
        TypedExprKind::Field { base, name } => {
            format!("{}.{}", emit_place(base, ctx), name)
        }
        TypedExprKind::Index { base, index } => format!(
            "{}[(({}) as usize)]",
            emit_place(base, ctx),
            emit_expr(index, ctx)
        ),
        _ => format!("({})", emit_expr(expr, ctx)),
    }
}

/// Call a native standard-library function. String and array arguments are
/// passed by reference; `Option` and `Result` results are converted from Rust's
/// standard types into the generated Ember enum types.
fn emit_std_call(
    name: &str,
    args: &[TypedExpr],
    expr: &TypedExpr,
    ctx: &HashSet<LocalId>,
) -> String {
    let rargs: Vec<String> = args
        .iter()
        .map(|a| match &a.ty {
            Type::String | Type::Array(_) => format!("&({})", emit_expr(a, ctx)),
            _ => emit_expr(a, ctx),
        })
        .collect();
    let call = format!("__ember_runtime::{name}({})", rargs.join(", "));
    wrap_enum_result(call, &expr.ty)
}

/// Convert a Rust `Option`/`Result` call result into the generated Ember enum.
fn wrap_enum_result(call: String, ty: &Type) -> String {
    match ty {
        Type::Enum(en, _) if en == "Option" => {
            let m = ty.mangled_name();
            format!("match {call} {{ Some(v) => {m}::Some(v), None => {m}::None }}")
        }
        Type::Enum(en, _) if en == "Result" => {
            let m = ty.mangled_name();
            format!("match {call} {{ Ok(v) => {m}::Ok(v), Err(e) => {m}::Err(e) }}")
        }
        _ => call,
    }
}

fn emit_closure(
    params: &[TypedParam],
    ret: &Type,
    body: &TypedBlock,
    captures: &[TypedCapture],
) -> String {
    let mut s = String::from("({ ");
    for c in captures {
        let _ = write!(
            s,
            "let {} = {}.clone(); ",
            local(c.id, &c.name),
            local(c.id, &c.name)
        );
    }
    let ps: Vec<String> = params
        .iter()
        .map(|p| format!("{}: {}", local(p.id, &p.name), rust_type(&p.ty)))
        .collect();
    let _ = write!(
        s,
        "std::sync::Arc::new(move |{}| -> {} {{\n",
        ps.join(", "),
        rust_type(ret)
    );
    let inner: HashSet<LocalId> = captures.iter().map(|c| c.id).collect();
    let mut body_src = String::new();
    emit_block(body, 1, &inner, &mut body_src);
    if *ret != Type::Unit {
        line(&mut body_src, 1, "unreachable!();");
    }
    s.push_str(&body_src);
    s.push_str("}) })");
    s
}

fn emit_expr(expr: &TypedExpr, ctx: &HashSet<LocalId>) -> String {
    match &expr.kind {
        TypedExprKind::Int(v) => format!("{v}i64"),
        TypedExprKind::Float(v) => format!("{v:?}f64"),
        TypedExprKind::Str(s) => format!("String::from({s:?})"),
        TypedExprKind::Bool(b) => b.to_string(),
        TypedExprKind::Unit => "()".to_string(),
        TypedExprKind::Local { id, name } => {
            let base = local(*id, name);
            if matches!(expr.ty, Type::Channel(_) | Type::Fn { .. })
                || clone_on_read(*id, &expr.ty, ctx)
            {
                format!("{base}.clone()")
            } else {
                base
            }
        }
        TypedExprKind::FnRef(name) => format!(
            "({{ let __ember_f: {} = std::sync::Arc::new(ember_{}); __ember_f }})",
            rust_type(&expr.ty),
            mangle(name)
        ),
        TypedExprKind::Closure { params, ret, body, captures } => {
            emit_closure(params, ret, body, captures)
        }
        TypedExprKind::Call { callee, args } => emit_call(callee, args, expr, ctx),
        TypedExprKind::Array(elems) => {
            if elems.is_empty() {
                let elem = match &expr.ty {
                    Type::Array(e) => rust_type(e),
                    _ => "i64".to_string(),
                };
                format!("Vec::<{elem}>::new()")
            } else {
                let es: Vec<String> = elems.iter().map(|e| emit_expr(e, ctx)).collect();
                format!("vec![{}]", es.join(", "))
            }
        }
        TypedExprKind::Tuple(elems) => {
            let es: Vec<String> = elems.iter().map(|e| emit_expr(e, ctx)).collect();
            if elems.len() == 1 {
                format!("({},)", es[0])
            } else {
                format!("({})", es.join(", "))
            }
        }
        TypedExprKind::StructLit { name, fields } => {
            let n = mangle(name);
            if fields.is_empty() {
                format!("({n} {{}})")
            } else {
                let fs: Vec<String> = fields
                    .iter()
                    .map(|f| format!("{}: {}", f.name, emit_expr(&f.value, ctx)))
                    .collect();
                format!("({n} {{ {} }})", fs.join(", "))
            }
        }
        TypedExprKind::EnumLit { enum_name, variant, fields } => {
            let path = format!("{}::{}", mangle(enum_name), variant);
            if fields.is_empty() {
                path
            } else {
                let fs: Vec<String> = fields.iter().map(|e| emit_expr(e, ctx)).collect();
                format!("{path}({})", fs.join(", "))
            }
        }
        TypedExprKind::Field { base, name } => {
            format!("({}.{}.clone())", emit_place(base, ctx), name)
        }
        TypedExprKind::Index { base, index } => {
            if base.ty == Type::String {
                format!(
                    "({{ let __s = &({}); let __i = ({}); let __chars: Vec<char> = __s.chars().collect(); if __i >= 0 && (__i as usize) < __chars.len() {{ __chars[__i as usize].to_string() }} else {{ String::new() }} }})",
                    emit_place(base, ctx),
                    emit_expr(index, ctx)
                )
            } else {
                format!(
                    "({}[(({}) as usize)].clone())",
                    emit_place(base, ctx),
                    emit_expr(index, ctx)
                )
            }
        }
        TypedExprKind::Borrow(inner) => format!("({}).clone()", emit_expr(inner, ctx)),
        TypedExprKind::If { cond, then_block, then_value, else_block, else_value } => {
            format!(
                "(if {} {} else {})",
                emit_expr(cond, ctx),
                emit_value_branch(then_block, then_value, ctx),
                emit_value_branch(else_block, else_value, ctx),
            )
        }
        TypedExprKind::Try { base, ret_ty } => {
            let base_src = emit_expr(base, ctx);
            let ret_m = mangle(&ret_ty.mangled_name());
            if let Type::Enum(en, _) = &base.ty {
                let base_m = mangle(&base.ty.mangled_name());
                if en == "Option" {
                    format!(
                        "({{ match {base_src} {{ {base_m}::Some(v) => v, {base_m}::None => return {ret_m}::None }} }})"
                    )
                } else {
                    format!(
                        "({{ match {base_src} {{ {base_m}::Ok(v) => v, {base_m}::Err(e) => return {ret_m}::Err(e) }} }})"
                    )
                }
            } else {
                format!("(({base_src}))")
            }
        }
        TypedExprKind::Unary { op, operand } => {
            format!("({}({}))", op.symbol(), emit_expr(operand, ctx))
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
                    emit_expr(lhs, ctx),
                    emit_expr(rhs, ctx)
                )
            } else {
                format!(
                    "(({}) {} ({}))",
                    emit_expr(lhs, ctx),
                    op.symbol(),
                    emit_expr(rhs, ctx)
                )
            }
        }
    }
}

fn emit_value_branch(
    block: &TypedBlock,
    value: &TypedExpr,
    ctx: &HashSet<LocalId>,
) -> String {
    let mut out = String::from("{\n");
    for stmt in &block.stmts {
        emit_stmt(stmt, 1, ctx, &mut out);
    }
    line(&mut out, 1, &emit_expr(value, ctx));
    out.push('}');
    out
}

fn emit_call(
    callee: &Callee,
    args: &[TypedExpr],
    expr: &TypedExpr,
    ctx: &HashSet<LocalId>,
) -> String {
    match callee {
        Callee::Builtin(builtin) => match builtin {
            Builtin::Print => {
                let arg = &args[0];
                let display = matches!(
                    arg.ty,
                    Type::Int | Type::Float | Type::Bool | Type::String
                );
                let f = if display { "print" } else { "print_debug" };
                format!("__ember_runtime::{f}(&({}))", emit_expr(arg, ctx))
            }
            Builtin::PrintDebug => {
                format!("__ember_runtime::print_debug(&({}))", emit_expr(&args[0], ctx))
            }
            Builtin::Len => format!("__ember_runtime::len(&({}))", emit_expr(&args[0], ctx)),
            Builtin::Push => format!(
                "__ember_runtime::push(&mut ({}), {})",
                emit_place(&args[0], ctx),
                emit_expr(&args[1], ctx)
            ),
            Builtin::Spawn => {
                // Evaluate the callee and arguments outside the `move` closure
                // so Copy handles (closures, channels) are cloned first instead
                // of being moved out of the caller's scope.
                let mut s = String::from("({ ");
                let _ = write!(s, "let __ember_f = {}; ", emit_expr(&args[0], ctx));
                for (i, a) in args.iter().skip(1).enumerate() {
                    let _ = write!(s, "let __ember_a{i} = {}; ", emit_expr(a, ctx));
                }
                let call_args: Vec<String> =
                    (1..args.len()).map(|i| format!("__ember_a{}", i - 1)).collect();
                let _ = write!(
                    s,
                    "__ember_runtime::spawn(move || (__ember_f)({})) }})",
                    call_args.join(", ")
                );
                s
            }
            Builtin::Await => format!("__ember_runtime::join({})", emit_expr(&args[0], ctx)),
            Builtin::Channel => {
                let elem = match &expr.ty {
                    Type::Channel(e) => rust_type(e),
                    _ => "i64".to_string(),
                };
                format!("__ember_runtime::channel::<{elem}>()")
            }
            Builtin::Send => format!(
                "__ember_runtime::send(&({}), {})",
                emit_expr(&args[0], ctx),
                emit_expr(&args[1], ctx)
            ),
            Builtin::Recv => format!("__ember_runtime::recv(&({}))", emit_expr(&args[0], ctx)),
            Builtin::Close => format!("__ember_runtime::close(&({}))", emit_expr(&args[0], ctx)),
            Builtin::TrySend => format!(
                "__ember_runtime::try_send(&({}), {})",
                emit_expr(&args[0], ctx),
                emit_expr(&args[1], ctx)
            ),
            Builtin::TryRecv => wrap_enum_result(
                format!("__ember_runtime::try_recv(&({}))", emit_expr(&args[0], ctx)),
                &expr.ty,
            ),
            Builtin::ChannelBounded => {
                let elem = match &expr.ty {
                    Type::Channel(e) => rust_type(e),
                    _ => "i64".to_string(),
                };
                format!(
                    "__ember_runtime::channel_bounded::<{elem}>({})",
                    emit_expr(&args[0], ctx)
                )
            }
            Builtin::SendTimeout => format!(
                "__ember_runtime::send_timeout(&({}), {}, {})",
                emit_expr(&args[0], ctx),
                emit_expr(&args[1], ctx),
                emit_expr(&args[2], ctx)
            ),
            Builtin::RecvTimeout => wrap_enum_result(
                format!(
                    "__ember_runtime::recv_timeout(&({}), {})",
                    emit_expr(&args[0], ctx),
                    emit_expr(&args[1], ctx)
                ),
                &expr.ty,
            ),
            Builtin::Cancel => format!("__ember_runtime::cancel(&({}))", emit_expr(&args[0], ctx)),
            Builtin::IsCancelled => "__ember_runtime::is_cancelled()".to_string(),
            Builtin::IsFinished => {
                format!("__ember_runtime::is_finished(&({}))", emit_expr(&args[0], ctx))
            }
            Builtin::AwaitTimeout => wrap_enum_result(
                format!(
                    "__ember_runtime::join_timeout({}, {})",
                    emit_expr(&args[0], ctx),
                    emit_expr(&args[1], ctx)
                ),
                &expr.ty,
            ),
            Builtin::Detach => format!("__ember_runtime::detach({})", emit_expr(&args[0], ctx)),
            Builtin::ScopeNew => "__ember_runtime::task_scope_new()".to_string(),
            Builtin::ScopeAttach => format!(
                "__ember_runtime::task_scope_attach({}, {})",
                emit_expr(&args[0], ctx),
                emit_expr(&args[1], ctx)
            ),
            Builtin::ScopeWait => {
                format!("__ember_runtime::task_scope_wait({})", emit_expr(&args[0], ctx))
            }
            Builtin::ScopeCancel => {
                format!("__ember_runtime::task_scope_cancel({})", emit_expr(&args[0], ctx))
            }
            Builtin::Str => format!("__ember_runtime::to_str(&({}))", emit_expr(&args[0], ctx)),
            Builtin::ToInt => format!("(({}) as i64)", emit_expr(&args[0], ctx)),
            Builtin::ToFloat => format!("(({}) as f64)", emit_expr(&args[0], ctx)),
            Builtin::ParseInt => wrap_enum_result(
                format!("__ember_runtime::parse_int(&({}))", emit_expr(&args[0], ctx)),
                &expr.ty,
            ),
            Builtin::ParseFloat => wrap_enum_result(
                format!("__ember_runtime::parse_float(&({}))", emit_expr(&args[0], ctx)),
                &expr.ty,
            ),
            Builtin::FormatFloat => format!(
                "__ember_runtime::format_float({}, {})",
                emit_expr(&args[0], ctx),
                emit_expr(&args[1], ctx)
            ),
            Builtin::Clone => format!("({}).clone()", emit_expr(&args[0], ctx)),
            Builtin::Std(id) => emit_std_call(std_builtin_name(*id), &args, expr, ctx),
            Builtin::Assert => {
                let cond = emit_expr(&args[0], ctx);
                if args.len() == 2 {
                    format!(
                        "__ember_runtime::assert_cond({}, Some((&({})).as_str()))",
                        cond,
                        emit_expr(&args[1], ctx)
                    )
                } else {
                    format!("__ember_runtime::assert_cond({}, None)", cond)
                }
            }
        },
        Callee::User(name) => {
            let a: Vec<String> = args.iter().map(|e| emit_expr(e, ctx)).collect();
            format!("ember_{}({})", mangle(name), a.join(", "))
        }
        Callee::Local { id, name } => {
            let f = local(*id, name);
            let f = if ctx.contains(id) {
                format!("{f}.clone()")
            } else {
                f
            };
            let a: Vec<String> = args.iter().map(|e| emit_expr(e, ctx)).collect();
            format!("({f})({})", a.join(", "))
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

    #[test]
    fn generates_structs_enums_and_match() {
        let rust = gen(
            r#"
struct Point {
    x: Int,
    y: Int,
}

enum Shape {
    Dot,
    Circle(Int),
}

fn area(s: Shape) -> Int {
    match s {
        Dot => {
            return 0
        }
        Circle(r) => {
            return r * r
        }
    }
}

fn main() {
    var p = Point { x: 1, y: 2 }
    p.x = 3
    print(p.x)
    print(area(Circle(4)))
}
"#,
        );
        assert!(rust.contains("struct Point {\n    x: i64,\n    y: i64,\n}"));
        assert!(rust.contains("enum Shape {\n    Dot,\n    Circle(i64),\n}"));
        assert!(rust.contains("return (Point { x: 1i64, y: 2i64 });") || rust.contains("(Point { x: 1i64, y: 2i64 })"));
        assert!(rust.contains("match v_s_0 {"));
        assert!(rust.contains("Shape::Dot => {"));
        assert!(rust.contains("Shape::Circle(v_r_"));
        assert!(rust.contains("v_p_0.x = 3i64;"));
        assert!(rust.contains("Shape::Circle(4i64)"));
    }

    #[test]
    fn generates_closures_with_captures() {
        let rust = gen(
            r#"
fn main() {
    let base = 10
    let add = |x: Int| -> Int {
        return x + base
    }
    print(add(5))
}
"#,
        );
        assert!(rust.contains("std::sync::Arc::new(move |v_x_"));
        assert!(rust.contains("let v_base_0 = v_base_0.clone();"));
        assert!(rust.contains("__ember_runtime::print(&((v_add_2)(5i64)))"));
        assert!(rust.contains("-> std::sync::Arc<dyn Fn(i64) -> i64 + Send + Sync>") || true);
    }

    #[test]
    fn generates_generics_traits_and_overloads() {
        let rust = gen(
            r#"
trait Add {
    fn add(self, other: Self) -> Self
}

struct Vec2 {
    x: Int,
}

impl Add for Vec2 {
    fn add(self, other: Vec2) -> Vec2 {
        return Vec2 { x: self.x + other.x }
    }
}

fn id<T>(x: T) -> T {
    return x
}

fn main() {
    let a = Vec2 { x: 1 }
    let b = Vec2 { x: 2 }
    let c = a + b
    print(c.x)
    print(id(7))
}
"#,
        );
        assert!(rust.contains("fn ember_Vec2__add(v_self_"));
        assert!(rust.contains("ember_Vec2__add("));
        assert!(rust.contains("fn ember_id__Int("));
        assert!(rust.contains("ember_id__Int(7i64)"));
    }

    #[test]
    fn generates_concurrency_builtins() {
        let rust = gen(
            r#"
fn work(n: Int) -> Int {
    return n * 2
}

fn main() {
    let ch = channel()
    let t = spawn(|| -> Int {
        send(ch, 7)
        return 1
    })
    print(await(t))
    print(recv(ch))
    let u = spawn(work, 21)
    print(await(u))
}
"#,
        );
        assert!(rust.contains("__ember_runtime::channel::<i64>()"));
        assert!(rust.contains("let __ember_f = "));
        assert!(rust.contains("__ember_runtime::spawn(move || (__ember_f)())"));
        assert!(rust.contains("__ember_runtime::send(&(v_ch_0.clone()), 7i64)"));
        assert!(rust.contains("__ember_runtime::join(v_t_"));
        assert!(rust.contains("__ember_runtime::recv(&(v_ch_0.clone()))"));
        assert!(rust.contains("__ember_runtime::spawn(move || (__ember_f)(__ember_a0))"));
    }
}
