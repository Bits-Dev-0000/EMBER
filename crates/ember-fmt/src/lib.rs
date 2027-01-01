//! Canonical formatter for Ember source text.
//!
//! The formatter parses with the real Ember lexer and parser, then prints the
//! full syntax tree in one standard style. Comments are kept: standalone
//! comments go above the next item, trailing comments stay on their line.

use ember_ast::*;
use ember_parser::parse;

/// Parse `source` and return it in canonical form.
pub fn format(source: &str) -> Result<String, Diagnostic> {
    let program = parse(source)?;
    Ok(Formatter::new(source).format_program(&program))
}

struct Comment {
    start: u32,
    line: u32,
    trailing: bool,
    text: String,
}

struct Formatter<'a> {
    chars: Vec<char>,
    /// `lines[i]` is 1 + the number of newlines in `chars[..i]`.
    lines: Vec<u32>,
    comments: Vec<Comment>,
    ci: usize,
    _src: &'a str,
}

impl<'a> Formatter<'a> {
    fn new(source: &'a str) -> Self {
        let chars: Vec<char> = source.chars().collect();
        let mut lines = Vec::with_capacity(chars.len() + 1);
        let mut line = 1u32;
        lines.push(1);
        for &c in &chars {
            if c == '\n' {
                line += 1;
            }
            lines.push(line);
        }
        let comments = scan_comments(&chars);
        Formatter { chars, lines, comments, ci: 0, _src: source }
    }

    fn line_of(&self, offset: u32) -> u32 {
        let i = (offset as usize).min(self.chars.len());
        self.lines[i]
    }

    /// Emit every comment that starts before `pos` on its own line.
    fn pending_before(&mut self, pos: u32, indent: usize, out: &mut String) {
        while self.ci < self.comments.len() && self.comments[self.ci].start < pos {
            let text = self.comments[self.ci].text.clone();
            self.ci += 1;
            ensure_newline(out);
            out.push_str(&indent_str(indent));
            out.push_str(&text);
            out.push('\n');
        }
    }

    /// Append trailing comments that belong to source line `end_line`.
    fn trailing_after(&mut self, end_line: u32, out: &mut String) {
        while self.ci < self.comments.len() {
            let c = &self.comments[self.ci];
            if !c.trailing || c.line > end_line {
                break;
            }
            let text = c.text.clone();
            self.ci += 1;
            if out.ends_with('\n') {
                out.pop();
            }
            out.push_str("  ");
            out.push_str(&text);
            out.push('\n');
        }
    }

    fn format_program(&mut self, p: &Program) -> String {
        let mut decls: Vec<Decl> = Vec::new();
        for f in &p.items {
            decls.push(Decl::Fn(f));
        }
        for s in &p.structs {
            decls.push(Decl::Struct(s));
        }
        for e in &p.enums {
            decls.push(Decl::Enum(e));
        }
        for t in &p.traits {
            decls.push(Decl::Trait(t));
        }
        for i in &p.impls {
            decls.push(Decl::Impl(i));
        }
        for i in &p.imports {
            decls.push(Decl::Import(i));
        }
        decls.sort_by_key(|d| d.span().start);

        let mut out = String::new();
        for (i, d) in decls.iter().enumerate() {
            if i > 0 {
                ensure_newline(&mut out);
                out.push('\n');
            }
            self.pending_before(d.span().start, 0, &mut out);
            match d {
                Decl::Fn(f) => self.fn_decl(f, 0, &mut out),
                Decl::Struct(s) => self.struct_decl(s, &mut out),
                Decl::Enum(e) => self.enum_decl(e, &mut out),
                Decl::Trait(t) => self.trait_decl(t, &mut out),
                Decl::Impl(im) => self.impl_decl(im, &mut out),
                Decl::Import(imp) => self.import_decl(imp, &mut out),
            }
            self.trailing_after(self.line_of(d.span().end), &mut out);
        }
        let len = self.chars.len() as u32;
        self.pending_before(len, 0, &mut out);
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out
    }

    fn import_decl(&self, imp: &ImportDecl, out: &mut String) {
        let target = if imp.is_path { fmt_str(&imp.path) } else { imp.path.clone() };
        match &imp.alias {
            Some(a) => out.push_str(&format!("import {target} as {a}\n")),
            None => out.push_str(&format!("import {target}\n")),
        }
    }

    fn fn_decl(&mut self, f: &FnDecl, indent: usize, out: &mut String) {
        let pad = indent_str(indent);
        let ret = match &f.ret {
            Some(t) => format!(" -> {}", fmt_type(t)),
            None => String::new(),
        };
        out.push_str(&format!(
            "{pad}fn {}{}({}){ret} {{\n",
            f.name,
            fmt_generics(&f.generics),
            fmt_params(&f.params),
        ));
        self.block(&f.body, indent + 1, out);
        out.push_str(&format!("{pad}}}\n"));
    }

    fn struct_decl(&mut self, s: &StructDecl, out: &mut String) {
        let pad = indent_str(0);
        out.push_str(&format!("{pad}struct {}{} {{\n", s.name, fmt_generics(&s.generics)));
        let inner = indent_str(1);
        for f in &s.fields {
            self.pending_before(f.span.start, 1, out);
            out.push_str(&format!("{inner}{}: {},\n", f.name, fmt_type(&f.ty)));
            self.trailing_after(self.line_of(f.span.end), out);
        }
        self.pending_before(s.span.end.saturating_sub(1), 1, out);
        out.push_str(&format!("{pad}}}\n"));
    }

    fn enum_decl(&mut self, e: &EnumDecl, out: &mut String) {
        let pad = indent_str(0);
        out.push_str(&format!("{pad}enum {}{} {{\n", e.name, fmt_generics(&e.generics)));
        let inner = indent_str(1);
        for v in &e.variants {
            self.pending_before(v.span.start, 1, out);
            let fields: Vec<String> = v.fields.iter().map(fmt_type).collect();
            if fields.is_empty() {
                out.push_str(&format!("{inner}{},\n", v.name));
            } else {
                out.push_str(&format!("{inner}{}({}),\n", v.name, fields.join(", ")));
            }
            self.trailing_after(self.line_of(v.span.end), out);
        }
        self.pending_before(e.span.end.saturating_sub(1), 1, out);
        out.push_str(&format!("{pad}}}\n"));
    }

    fn trait_decl(&mut self, t: &TraitDecl, out: &mut String) {
        let pad = indent_str(0);
        out.push_str(&format!("{pad}trait {} {{\n", t.name));
        let inner = indent_str(1);
        for m in &t.methods {
            self.pending_before(m.span.start, 1, out);
            let ret = match &m.ret {
                Some(r) => format!(" -> {}", fmt_type(r)),
                None => String::new(),
            };
            out.push_str(&format!("{inner}fn {}({}){ret}\n", m.name, fmt_params(&m.params)));
            self.trailing_after(self.line_of(m.span.end), out);
        }
        self.pending_before(t.span.end.saturating_sub(1), 1, out);
        out.push_str(&format!("{pad}}}\n"));
    }

    fn impl_decl(&mut self, im: &ImplDecl, out: &mut String) {
        let pad = indent_str(0);
        let generics = if im.generics.is_empty() {
            String::new()
        } else {
            let gs: Vec<String> = im.generics.iter().map(|g| g.name.clone()).collect();
            format!("<{}>", gs.join(", "))
        };
        let type_args = if im.type_args.is_empty() {
            String::new()
        } else {
            let ts: Vec<String> = im.type_args.iter().map(fmt_type).collect();
            format!("<{}>", ts.join(", "))
        };
        match &im.trait_name {
            Some(t) => out.push_str(&format!("{pad}impl{generics} {t} for {}{type_args} {{\n", im.type_name)),
            None => out.push_str(&format!("{pad}impl{generics} {}{type_args} {{\n", im.type_name)),
        }
        for m in &im.methods {
            self.pending_before(m.span.start, 1, out);
            self.fn_decl(m, 1, out);
            self.trailing_after(self.line_of(m.span.end), out);
        }
        self.pending_before(im.span.end.saturating_sub(1), 1, out);
        out.push_str(&format!("{pad}}}\n"));
    }

    fn block(&mut self, b: &Block, indent: usize, out: &mut String) {
        for s in &b.stmts {
            self.pending_before(s.span().start, indent, out);
            self.stmt(s, indent, out);
            self.trailing_after(self.line_of(s.span().end), out);
        }
        if let Some(tail) = &b.tail {
            self.pending_before(tail.span.start, indent, out);
            out.push_str(&format!("{}{}\n", indent_str(indent), fmt_expr(tail, 0)));
            self.trailing_after(self.line_of(tail.span.end), out);
        }
        self.pending_before(b.span.end.saturating_sub(1), indent, out);
    }

    fn stmt(&mut self, s: &Stmt, indent: usize, out: &mut String) {
        let pad = indent_str(indent);
        match s {
            Stmt::Let { mutable, name, ty, value, .. } => {
                let kw = if *mutable { "var" } else { "let" };
                let ty = match ty {
                    Some(t) => format!(": {}", fmt_type(t)),
                    None => String::new(),
                };
                out.push_str(&format!("{pad}{kw} {name}{ty} = {}\n", fmt_expr(value, 0)));
            }
            Stmt::LetTuple { mutable, names, ty, value, .. } => {
                let kw = if *mutable { "var" } else { "let" };
                let ty = match ty {
                    Some(t) => format!(": {}", fmt_type(t)),
                    None => String::new(),
                };
                out.push_str(&format!(
                    "{pad}{kw} ({}){ty} = {}\n",
                    names.join(", "),
                    fmt_expr(value, 0)
                ));
            }
            Stmt::Return { value, .. } => match value {
                Some(v) => out.push_str(&format!("{pad}return {}\n", fmt_expr(v, 0))),
                None => out.push_str(&format!("{pad}return\n")),
            },
            Stmt::If(ifs) => self.if_stmt(ifs, indent, out),
            Stmt::While { cond, body, .. } => {
                out.push_str(&format!("{pad}while {} {{\n", fmt_expr(cond, 0)));
                self.block(body, indent + 1, out);
                out.push_str(&format!("{pad}}}\n"));
            }
            Stmt::Loop { body, .. } => {
                out.push_str(&format!("{pad}loop {{\n"));
                self.block(body, indent + 1, out);
                out.push_str(&format!("{pad}}}\n"));
            }
            Stmt::For { var, iter, body, .. } => {
                let it = fmt_for_iter(iter);
                out.push_str(&format!("{pad}for {var} in {it} {{\n"));
                self.block(body, indent + 1, out);
                out.push_str(&format!("{pad}}}\n"));
            }
            Stmt::Break { .. } => out.push_str(&format!("{pad}break\n")),
            Stmt::Continue { .. } => out.push_str(&format!("{pad}continue\n")),
            Stmt::Match { scrutinee, arms, span } => {
                out.push_str(&format!("{pad}match {} {{\n", fmt_expr(scrutinee, 0)));
                let inner = indent_str(indent + 1);
                for arm in arms {
                    self.pending_before(arm.span.start, indent + 1, out);
                    if arm.body.stmts.is_empty() {
                        out.push_str(&format!("{inner}{} => {{ }}\n", fmt_pattern(&arm.pattern)));
                    } else {
                        out.push_str(&format!("{inner}{} => {{\n", fmt_pattern(&arm.pattern)));
                        self.block(&arm.body, indent + 2, out);
                        out.push_str(&format!("{inner}}}\n"));
                    }
                    self.trailing_after(self.line_of(arm.span.end), out);
                }
                self.pending_before(span.end.saturating_sub(1), indent + 1, out);
                out.push_str(&format!("{pad}}}\n"));
            }
            Stmt::Assign { target, value, .. } => {
                out.push_str(&format!(
                    "{pad}{} = {}\n",
                    fmt_expr(target, 9),
                    fmt_expr(value, 0)
                ));
            }
            Stmt::Expr(e) => out.push_str(&format!("{pad}{}\n", fmt_expr(e, 0))),
        }
    }

    fn if_stmt(&mut self, ifs: &IfStmt, indent: usize, out: &mut String) {
        let pad = indent_str(indent);
        out.push_str(&format!("{pad}if {} {{\n", fmt_expr(&ifs.cond, 0)));
        self.block(&ifs.then_block, indent + 1, out);
        match &ifs.else_branch {
            None => out.push_str(&format!("{pad}}}\n")),
            Some(ElseBranch::Block(b)) => {
                out.push_str(&format!("{pad}}} else {{\n"));
                self.block(b, indent + 1, out);
                out.push_str(&format!("{pad}}}\n"));
            }
            Some(ElseBranch::If(inner)) => {
                out.push_str(&format!("{pad}}} else "));
                let mut nested = String::new();
                self.if_stmt(inner, indent, &mut nested);
                out.push_str(nested.strip_prefix(&pad).unwrap_or(&nested));
            }
        }
    }
}

enum Decl<'a> {
    Fn(&'a FnDecl),
    Struct(&'a StructDecl),
    Enum(&'a EnumDecl),
    Trait(&'a TraitDecl),
    Impl(&'a ImplDecl),
    Import(&'a ImportDecl),
}

impl Decl<'_> {
    fn span(&self) -> Span {
        match self {
            Decl::Fn(f) => f.span,
            Decl::Struct(s) => s.span,
            Decl::Enum(e) => e.span,
            Decl::Trait(t) => t.span,
            Decl::Impl(i) => i.span,
            Decl::Import(i) => i.span,
        }
    }
}

fn indent_str(level: usize) -> String {
    "    ".repeat(level)
}

fn ensure_newline(out: &mut String) {
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
}

/// Scan `chars` for `//` and `/* */` comments outside string literals.
fn scan_comments(chars: &[char]) -> Vec<Comment> {
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut line = 1u32;
    let mut code_on_line = false;
    while i < chars.len() {
        let c = chars[i];
        if c == '\n' {
            line += 1;
            code_on_line = false;
            i += 1;
            continue;
        }
        if c == '"' {
            code_on_line = true;
            i += 1;
            while i < chars.len() {
                match chars[i] {
                    '\\' => i += 2,
                    '"' => {
                        i += 1;
                        break;
                    }
                    '\n' => {
                        line += 1;
                        i += 1;
                    }
                    _ => i += 1,
                }
            }
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            let start = i;
            let start_line = line;
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            let text: String = chars[start..i].iter().collect();
            out.push(Comment {
                start: start as u32,
                line: start_line,
                trailing: code_on_line,
                text: text.trim_end().to_string(),
            });
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            let start = i;
            let start_line = line;
            i += 2;
            while i < chars.len() {
                if chars[i] == '*' && i + 1 < chars.len() && chars[i + 1] == '/' {
                    i += 2;
                    break;
                }
                if chars[i] == '\n' {
                    line += 1;
                }
                i += 1;
            }
            let text: String = chars[start..i].iter().collect();
            out.push(Comment {
                start: start as u32,
                line: start_line,
                trailing: code_on_line,
                text: text.trim_end().to_string(),
            });
            continue;
        }
        if !c.is_whitespace() {
            code_on_line = true;
        }
        i += 1;
    }
    out
}

fn fmt_generics(generics: &[GenericParam]) -> String {
    if generics.is_empty() {
        return String::new();
    }
    let parts: Vec<String> = generics
        .iter()
        .map(|g| {
            if g.bounds.is_empty() {
                g.name.clone()
            } else {
                format!("{}: {}", g.name, g.bounds.join(" + "))
            }
        })
        .collect();
    format!("<{}>", parts.join(", "))
}

fn fmt_params(params: &[Param]) -> String {
    let parts: Vec<String> = params
        .iter()
        .map(|p| {
            let bare_self = p.name == "self"
                && p.ty.name == "Self"
                && p.ty.args.is_empty()
                && p.ty.ret.is_none();
            let base = if bare_self {
                "self".to_string()
            } else {
                format!("{}: {}", p.name, fmt_type(&p.ty))
            };
            match &p.default {
                Some(default) => format!("{base} = {}", fmt_expr(default, 0)),
                None => base,
            }
        })
        .collect();
    parts.join(", ")
}

fn fmt_type(t: &TypeExpr) -> String {
    if t.name == "Fn" {
        let args: Vec<String> = t.args.iter().map(fmt_type).collect();
        let mut s = format!("fn({})", args.join(", "));
        if let Some(r) = &t.ret {
            s.push_str(&format!(" -> {}", fmt_type(r)));
        }
        return s;
    }
    if t.name == "Array" && t.args.len() == 1 && t.ret.is_none() {
        return format!("[{}]", fmt_type(&t.args[0]));
    }
    if t.name == "Tuple" && t.ret.is_none() {
        let args: Vec<String> = t.args.iter().map(fmt_type).collect();
        return format!("({})", args.join(", "));
    }
    let mut s = t.name.clone();
    if !t.args.is_empty() {
        let args: Vec<String> = t.args.iter().map(fmt_type).collect();
        s.push_str(&format!("<{}>", args.join(", ")));
    }
    s
}

fn fmt_pattern(p: &Pattern) -> String {
    match &p.kind {
        PatternKind::Wildcard => "_".to_string(),
        PatternKind::Binding(name) => name.clone(),
        PatternKind::Variant { name, fields } => {
            if fields.is_empty() {
                name.clone()
            } else {
                let fields: Vec<String> = fields.iter().map(fmt_pattern).collect();
                format!("{name}({})", fields.join(", "))
            }
        }
        PatternKind::Tuple(fields) => {
            let fields: Vec<String> = fields.iter().map(fmt_pattern).collect();
            format!("({})", fields.join(", "))
        }
    }
}

fn bin_prec(op: BinOp) -> u8 {
    match op {
        BinOp::Or => 1,
        BinOp::And => 2,
        BinOp::Eq | BinOp::Ne => 3,
        BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge => 4,
        BinOp::Add | BinOp::Sub => 5,
        BinOp::Mul | BinOp::Div | BinOp::Rem => 6,
    }
}

fn fmt_args(args: &[Expr]) -> String {
    let parts: Vec<String> = args.iter().map(|a| fmt_expr(a, 0)).collect();
    parts.join(", ")
}

fn fmt_float(v: f64) -> String {
    let s = format!("{v}");
    if s.contains('.') {
        s
    } else {
        format!("{s}.0")
    }
}

fn fmt_str(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\0"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

fn fmt_block_inline(b: &Block) -> String {
    let mut parts: Vec<String> = b.stmts.iter().map(fmt_stmt_inline).collect();
    if let Some(tail) = &b.tail {
        parts.push(fmt_expr(tail, 0));
    }
    if parts.is_empty() {
        return "{ }".to_string();
    }
    format!("{{ {} }}", parts.join("; "))
}

fn fmt_stmt_inline(s: &Stmt) -> String {
    match s {
        Stmt::Let { mutable, name, ty, value, .. } => {
            let kw = if *mutable { "var" } else { "let" };
            let ty = match ty {
                Some(t) => format!(": {}", fmt_type(t)),
                None => String::new(),
            };
            format!("{kw} {name}{ty} = {}", fmt_expr(value, 0))
        }
        Stmt::LetTuple { mutable, names, ty, value, .. } => {
            let kw = if *mutable { "var" } else { "let" };
            let ty = match ty {
                Some(t) => format!(": {}", fmt_type(t)),
                None => String::new(),
            };
            format!("{kw} ({}){ty} = {}", names.join(", "), fmt_expr(value, 0))
        }
        Stmt::Return { value, .. } => match value {
            Some(v) => format!("return {}", fmt_expr(v, 0)),
            None => "return".to_string(),
        },
        Stmt::If(ifs) => fmt_if_inline(ifs),
        Stmt::While { cond, body, .. } => {
            format!("while {} {}", fmt_expr(cond, 0), fmt_block_inline(body))
        }
        Stmt::Loop { body, .. } => format!("loop {}", fmt_block_inline(body)),
        Stmt::For { var, iter, body, .. } => {
            format!("for {var} in {} {}", fmt_for_iter(iter), fmt_block_inline(body))
        }
        Stmt::Break { .. } => "break".to_string(),
        Stmt::Continue { .. } => "continue".to_string(),
        Stmt::Match { scrutinee, arms, .. } => {
            let arms: Vec<String> = arms
                .iter()
                .map(|a| format!("{} => {}", fmt_pattern(&a.pattern), fmt_block_inline(&a.body)))
                .collect();
            format!("match {} {{ {} }}", fmt_expr(scrutinee, 0), arms.join(", "))
        }
        Stmt::Assign { target, value, .. } => {
            format!("{} = {}", fmt_expr(target, 9), fmt_expr(value, 0))
        }
        Stmt::Expr(e) => fmt_expr(e, 0),
    }
}

fn fmt_for_iter(iter: &ForIter) -> String {
    match iter {
        ForIter::Range { start, end } => format!("{}..{}", fmt_expr(start, 0), fmt_expr(end, 0)),
        ForIter::Array(a) => fmt_expr(a, 0),
    }
}

fn fmt_if_inline(ifs: &IfStmt) -> String {
    let mut s = format!("if {} {}", fmt_expr(&ifs.cond, 0), fmt_block_inline(&ifs.then_block));
    match &ifs.else_branch {
        None => {}
        Some(ElseBranch::Block(b)) => s.push_str(&format!(" else {}", fmt_block_inline(b))),
        Some(ElseBranch::If(inner)) => s.push_str(&format!(" else {}", fmt_if_inline(inner))),
    }
    s
}

fn fmt_if_expr_inline(ie: &IfExpr) -> String {
    let mut s = format!("if {} {}", fmt_expr(&ie.cond, 0), fmt_block_inline(&ie.then_block));
    match &ie.else_branch {
        None => {}
        Some(ElseExprBranch::Block(b)) => s.push_str(&format!(" else {}", fmt_block_inline(b))),
        Some(ElseExprBranch::If(inner)) => {
            s.push_str(&format!(" else {}", fmt_if_expr_inline(inner)))
        }
    }
    s
}

/// `parent` is the precedence of the enclosing context; 0 means top level.
fn fmt_expr(e: &Expr, parent: u8) -> String {
    match &e.kind {
        ExprKind::Int(v) => v.to_string(),
        ExprKind::Float(v) => fmt_float(*v),
        ExprKind::Str(s) => fmt_str(s),
        ExprKind::Bool(b) => b.to_string(),
        ExprKind::Var { name, type_args } => {
            if type_args.is_empty() {
                name.clone()
            } else {
                let ts: Vec<String> = type_args.iter().map(fmt_type).collect();
                format!("{name}::<{}>", ts.join(", "))
            }
        }
        ExprKind::Call { name, args, type_args, .. } => {
            if type_args.is_empty() {
                format!("{name}({})", fmt_args(args))
            } else {
                let ts: Vec<String> = type_args.iter().map(fmt_type).collect();
                format!("{name}::<{}>({})", ts.join(", "), fmt_args(args))
            }
        }
        ExprKind::Array(elems) => format!("[{}]", fmt_args(elems)),
        ExprKind::Tuple(elems) => {
            let inner: Vec<String> = elems.iter().map(|e| fmt_expr(e, 0)).collect();
            if elems.len() == 1 {
                format!("({},)", inner[0])
            } else {
                format!("({})", inner.join(", "))
            }
        }
        ExprKind::StructLit { name, fields, .. } => {
            let fields: Vec<String> = fields
                .iter()
                .map(|f| format!("{}: {}", f.name, fmt_expr(&f.value, 0)))
                .collect();
            format!("{name} {{ {} }}", fields.join(", "))
        }
        ExprKind::Field { base, name, .. } => format!("{}.{name}", fmt_expr(base, 9)),
        ExprKind::Index { base, index } => {
            format!("{}[{}]", fmt_expr(base, 9), fmt_expr(index, 0))
        }
        ExprKind::MethodCall { receiver, name, args, .. } => {
            format!("{}.{name}({})", fmt_expr(receiver, 9), fmt_args(args))
        }
        ExprKind::Closure { params, ret, body } => {
            let head = if params.is_empty() {
                "||".to_string()
            } else {
                format!("|{}|", fmt_params(params))
            };
            let ret = match ret {
                Some(r) => format!(" -> {}", fmt_type(r)),
                None => String::new(),
            };
            format!("{head}{ret} {}", fmt_block_inline(body))
        }
        ExprKind::Unary { op, operand } => {
            let s = format!("{}{}", op.symbol(), fmt_expr(operand, 8));
            if parent > 8 {
                format!("({s})")
            } else {
                s
            }
        }
        ExprKind::Binary { op, lhs, rhs } => {
            let p = bin_prec(*op);
            let s = format!(
                "{} {} {}",
                fmt_expr(lhs, p),
                op.symbol(),
                fmt_expr(rhs, p + 1)
            );
            if parent > p {
                format!("({s})")
            } else {
                s
            }
        }
        ExprKind::Try { base } => format!("{}?", fmt_expr(base, 9)),
        ExprKind::If(ie) => fmt_if_expr_inline(ie),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_types_and_structs() {
        let src = r#"// Doc.
struct Pair {
    left: Int,
    right: Int,
}

fn take(text: String) -> String {
    return "got " + text
}

fn main() {
    let n = 5
    let m = n
    print(n + m)  // 10
    var pair = Pair { left: 1, right: 2 }
    print(pair.left + pair.right)
    var xs = [1, 2, 3]
    push(xs, 4)
    print(xs[0])
}
"#;
        let out = format(src).unwrap();
        assert_eq!(out, src);
    }

    #[test]
    fn keeps_comments_and_normalizes_spacing() {
        let src = "// top\nfn main(){let x=1+2 // sum\nprint(x)}\n";
        let out = format(src).unwrap();
        assert_eq!(
            out,
            "// top\nfn main() {\n    let x = 1 + 2  // sum\n    print(x)\n}\n"
        );
    }

    #[test]
    fn formats_traits_impls_match_and_closures() {
        let src = "\
trait Show {
    fn show(self) -> String
}

impl Show for Point {
    fn show(self) -> String {
        return \"point\"
    }
}

fn main() {
    var name = \"\"
    match d {
        Direction::North => {
            name = \"north\"
        }
        Direction::None => { }
    }
    let f = |n: Int| -> Int { return n + 1 }
}
";
        let out = format(src).unwrap();
        assert_eq!(out, src);
    }
}
