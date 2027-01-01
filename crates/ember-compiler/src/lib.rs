//! Compiler driver for Ember: runs the full pipeline
//! (lex → parse → type check → ownership → Rust codegen → `rustc`) and
//! exposes each stage for the `emberc` CLI and library users.
//!
//! Multi-file programs are flattened before type checking: every imported
//! module's top-level declarations are prefixed with the alias it was imported
//! under (`std::vec::push`-style names) and references inside each module are
//! rewritten to match. Imports resolve relative to the importing file:
//! `import "lib/math.emb" as m` loads `lib/math.emb`, and `import geo::vec`
//! loads `geo/vec.emb` (optionally `as alias`). Each file is loaded once.

mod std_lib;

use ember_ast::{
    Block, Diagnostic, ElseBranch, ElseExprBranch, EnumDecl, Expr, ExprKind, FnDecl, ForIter,
    IfExpr, IfStmt, ImplDecl,
    ImportDecl, Pattern, PatternKind, Program, Span, Stmt, StructDecl, TraitDecl, TypeExpr,
    TypedProgram,
};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug)]
pub enum EmberError {
    /// The front end rejected the program. Each diagnostic is already
    /// formatted with its phase and source location.
    Diagnostics(Vec<Diagnostic>),
    /// A file or process could not be read, written or spawned.
    Io(String),
    /// `rustc` ran but failed to compile the generated Rust.
    Backend(String),
}

impl EmberError {
    /// Render the error with ANSI colors when `color` is true. Plain output
    /// (the [`fmt::Display`] form) is used when `color` is false.
    pub fn render_colored(&self, color: bool) -> String {
        if !color {
            return self.to_string();
        }
        match self {
            EmberError::Diagnostics(diags) => diags
                .iter()
                .map(|d| d.render_colored(true))
                .collect::<Vec<_>>()
                .join("\n"),
            other => format!("\x1b[1;31m{}\x1b[0m", other),
        }
    }
}

impl fmt::Display for EmberError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EmberError::Diagnostics(diags) => {
                for (i, d) in diags.iter().enumerate() {
                    if i > 0 {
                        writeln!(f)?;
                    }
                    write!(f, "{d}")?;
                }
                Ok(())
            }
            EmberError::Io(msg) => write!(f, "error: {msg}"),
            EmberError::Backend(stderr) => {
                write!(f, "error: Rust backend failed:\n{}", stderr.trim_end())
            }
        }
    }
}

impl std::error::Error for EmberError {}

/// Lex and parse `source` into the surface syntax tree.
pub fn parse(source: &str) -> Result<Program, EmberError> {
    let tokens = ember_lexer::lex(source).map_err(|d| EmberError::Diagnostics(vec![d]))?;
    ember_parser::parse_tokens(&tokens).map_err(|d| EmberError::Diagnostics(vec![d]))
}

/// Run the front end on `source`, resolving imports relative to the current
/// directory: parse, load imports, type-check and ownership-check.
pub fn check(source: &str) -> Result<TypedProgram, EmberError> {
    let dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    check_program(load_source(source, &dir)?)
}

/// Like [`check`], for a program file. Imports resolve relative to the file.
pub fn check_file(path: &Path) -> Result<TypedProgram, EmberError> {
    check_file_with_warnings(path).0
}

fn check_program(program: Program) -> Result<TypedProgram, EmberError> {
    check_program_with_warnings(program).0
}

fn check_program_with_warnings(
    program: Program,
) -> (Result<TypedProgram, EmberError>, Vec<Diagnostic>) {
    let (typed, warnings) = ember_typeck::check_with_warnings(&program);
    let typed = match typed {
        Ok(t) => t,
        Err(diags) => return (Err(EmberError::Diagnostics(diags)), warnings),
    };
    match ember_ownership::check(&typed) {
        Ok(()) => (Ok(typed), warnings),
        Err(diags) => (Err(EmberError::Diagnostics(diags)), warnings),
    }
}

fn tag_file(err: EmberError, path: &Path) -> EmberError {
    let file = path.display().to_string().replace('\\', "/");
    match err {
        EmberError::Diagnostics(diags) => EmberError::Diagnostics(tag_diags(diags, &file)),
        other => other,
    }
}

fn tag_diags(diags: Vec<Diagnostic>, file: &str) -> Vec<Diagnostic> {
    diags
        .into_iter()
        .map(|d| {
            if d.file.is_none() {
                d.with_file(file.to_string())
            } else {
                d
            }
        })
        .collect()
}

/// Like [`check_file`], and also return non-fatal warnings.
pub fn check_file_with_warnings(
    path: &Path,
) -> (Result<TypedProgram, EmberError>, Vec<Diagnostic>) {
    let file = path.display().to_string().replace('\\', "/");
    let (result, warnings) = match load_file(path) {
        Ok(program) => check_program_with_warnings(program),
        Err(err) => (Err(err), Vec::new()),
    };
    let result = match result {
        Ok(t) => Ok(t),
        Err(EmberError::Diagnostics(diags)) => {
            Err(EmberError::Diagnostics(tag_diags(diags, &file)))
        }
        Err(other) => Err(other),
    };
    (result, tag_diags(warnings, &file))
}

/// Build a Rust test harness for `path` at `output`: `main` runs every
/// zero-argument top-level `test_*` function with a panic catcher.
pub fn build_test_harness_file(path: &Path, output: &Path) -> Result<(), EmberError> {
    let mut program = load_file(path).map_err(|e| tag_file(e, path))?;
    // Test files do not need a `main`; the harness provides its own.
    if !program.items.iter().any(|f| f.name == "main") {
        program.items.push(FnDecl {
            name: "main".to_string(),
            name_span: Span::default(),
            generics: Vec::new(),
            params: Vec::new(),
            ret: None,
            body: Block { stmts: Vec::new(), tail: None, span: Span::default() },
            span: Span::default(),
        });
    }
    let typed = check_program(program).map_err(|e| tag_file(e, path))?;
    let rust = ember_codegen::generate_test_harness(&typed);
    compile_rust(&rust, output)
}

/// Parse `path` with the real Ember parser and return markdown documentation
/// for its top-level functions. Doc comments are the `///` lines directly
/// above a `fn`.
pub fn doc_file(path: &Path) -> Result<String, EmberError> {
    let source = fs::read_to_string(path)
        .map_err(|e| EmberError::Io(format!("cannot read {}: {e}", path.display())))?;
    let program = parse(&source).map_err(|e| tag_file(e, path))?;
    let lines: Vec<&str> = source.lines().collect();
    let mut out = String::new();
    out.push_str(&format!("## `{}`\n\n", path.display().to_string().replace('\\', "/")));
    if program.items.is_empty() {
        out.push_str("_No functions._\n\n");
        return Ok(out);
    }
    for f in &program.items {
        out.push_str(&format!("### `{}`\n\n", fn_signature(f)));
        let doc = doc_comment_above(&lines, f.name_span.line);
        if doc.is_empty() {
            out.push_str("_No documentation._\n\n");
        } else {
            for line in doc {
                out.push_str(&line);
                out.push('\n');
            }
            out.push('\n');
        }
    }
    Ok(out)
}

/// Collect `///` comment lines directly above a 1-based source line.
fn doc_comment_above(lines: &[&str], fn_line: u32) -> Vec<String> {
    let mut doc = Vec::new();
    let Some(fn_idx) = fn_line.checked_sub(1).map(|n| n as usize) else { return doc };
    let mut i = fn_idx;
    while i > 0 {
        let line = lines[i - 1].trim();
        if let Some(rest) = line.strip_prefix("///") {
            let text = rest.strip_prefix(' ').unwrap_or(rest).trim_end();
            doc.push(text.to_string());
            i -= 1;
        } else {
            break;
        }
    }
    doc.reverse();
    doc
}

fn type_expr_text(t: &TypeExpr) -> String {
    if t.name == "Fn" {
        let ps: Vec<String> = t.args.iter().map(type_expr_text).collect();
        let ret = t
            .ret
            .as_ref()
            .map(|r| format!(" -> {}", type_expr_text(r)))
            .unwrap_or_default();
        format!("fn({}){}", ps.join(", "), ret)
    } else if t.args.is_empty() {
        t.name.clone()
    } else {
        let ps: Vec<String> = t.args.iter().map(type_expr_text).collect();
        format!("{}<{}>", t.name, ps.join(", "))
    }
}

fn fn_signature(f: &FnDecl) -> String {
    let generics = if f.generics.is_empty() {
        String::new()
    } else {
        let ps: Vec<&str> = f.generics.iter().map(|g| g.name.as_str()).collect();
        format!("<{}>", ps.join(", "))
    };
    let params: Vec<String> = f
        .params
        .iter()
        .map(|p| format!("{}: {}", p.name, type_expr_text(&p.ty)))
        .collect();
    let ret = f
        .ret
        .as_ref()
        .map(|r| format!(" -> {}", type_expr_text(r)))
        .unwrap_or_default();
    format!("fn {}{}({}){}", f.name, generics, params.join(", "), ret)
}

/// Front end + code generation: return the standalone Rust source for
/// `source` (imports resolve relative to the current directory).
pub fn emit_rust(source: &str) -> Result<String, EmberError> {
    let dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let typed = check_program(load_source(source, &dir)?)?;
    Ok(ember_codegen::generate(&typed))
}

/// Like [`emit_rust`], for a program file. Imports resolve relative to the file.
pub fn emit_rust_file(path: &Path) -> Result<String, EmberError> {
    let typed = check_file(path)?;
    Ok(ember_codegen::generate(&typed))
}

/// Compile Ember `source` all the way to a native executable at `output`.
pub fn build(source: &str, output: &Path) -> Result<(), EmberError> {
    let rust = emit_rust(source)?;
    compile_rust(&rust, output)
}

/// Like [`build`], for a program file. Imports resolve relative to the file.
pub fn build_file(path: &Path, output: &Path) -> Result<(), EmberError> {
    let rust = emit_rust_file(path)?;
    compile_rust(&rust, output)
}

/// Like [`build_file`], but reuses a cached executable when the generated
/// Rust, compiler version, and `rustc` binary are unchanged. Returns `true`
/// when `rustc` was skipped.
pub fn build_file_cached(path: &Path, output: &Path) -> Result<bool, EmberError> {
    let rust = emit_rust_file(path)?;
    let rustc = find_rustc()?;
    let key = cache_key(&rust, &rustc);
    let dir = cache_dir();
    fs::create_dir_all(&dir).map_err(|e| {
        EmberError::Io(format!("cannot create cache directory {}: {e}", dir.display()))
    })?;
    let cached = dir.join(format!("{key}{}", std::env::consts::EXE_SUFFIX));
    let reused = cached.is_file();
    if !reused {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp = dir.join(format!(
            ".tmp-{}-{}{}",
            std::process::id(),
            nanos,
            std::env::consts::EXE_SUFFIX
        ));
        if let Err(err) = compile_rust_with(&rustc, &rust, &tmp) {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
        if fs::rename(&tmp, &cached).is_err() {
            let _ = fs::remove_file(&tmp);
            if !cached.is_file() {
                return Err(EmberError::Io(format!(
                    "cannot write cache file {}",
                    cached.display()
                )));
            }
        }
    }
    let same_output = match (fs::metadata(output), fs::metadata(&cached)) {
        (Ok(out), Ok(c)) => out.len() == c.len() && same_file_contents(output, &cached),
        _ => false,
    };
    if !same_output {
        fs::copy(&cached, output)
            .map_err(|e| EmberError::Io(format!("cannot write {}: {e}", output.display())))?;
    }
    Ok(reused)
}

/// Cache directory for compiled executables. `EMBER_CACHE_DIR` overrides it;
/// otherwise it is `%LOCALAPPDATA%\\emberc\\cache` on Windows and
/// `$XDG_CACHE_HOME/emberc` or `~/.cache/emberc` elsewhere, with a temporary
/// directory as the last fallback.
fn cache_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("EMBER_CACHE_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    if cfg!(windows) {
        if let Some(base) = std::env::var_os("LOCALAPPDATA") {
            return PathBuf::from(base).join("emberc").join("cache");
        }
    } else {
        if let Some(base) = std::env::var_os("XDG_CACHE_HOME") {
            return PathBuf::from(base).join("emberc");
        }
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(".cache").join("emberc");
        }
    }
    std::env::temp_dir().join("emberc-cache")
}

fn hash64(seed: u64, bytes: &[u8]) -> u64 {
    let mut hash = seed;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x00000100_000001b3);
    }
    hash
}

/// Fingerprint of the generated Rust, compiler version, and `rustc` binary.
fn cache_key(rust: &str, rustc: &Path) -> String {
    let mut data = Vec::new();
    data.extend_from_slice(rust.as_bytes());
    data.push(0);
    data.extend_from_slice(env!("CARGO_PKG_VERSION").as_bytes());
    data.push(0);
    data.extend_from_slice(rustc.to_string_lossy().as_bytes());
    if let Ok(m) = fs::metadata(rustc) {
        data.extend_from_slice(&m.len().to_le_bytes());
        if let Some(t) = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        {
            data.extend_from_slice(&t.as_nanos().to_le_bytes());
        }
    }
    format!(
        "{:016x}{:016x}",
        hash64(0xcbf2_9ce4_8422_2325, &data),
        hash64(0x8422_2325_cbf2_9ce4, &data)
    )
}

fn same_file_contents(a: &Path, b: &Path) -> bool {
    match (fs::read(a), fs::read(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

fn compile_rust(rust: &str, output: &Path) -> Result<(), EmberError> {
    let rustc = find_rustc()?;
    compile_rust_with(&rustc, rust, output)
}

fn compile_rust_with(rustc: &Path, rust: &str, output: &Path) -> Result<(), EmberError> {
    let tmp = unique_temp_path("rs");
    fs::write(&tmp, rust.as_bytes())
        .map_err(|e| EmberError::Io(format!("cannot write temporary file {}: {e}", tmp.display())))?;

    let result = run_rustc(rustc, &tmp, output);
    let _ = fs::remove_file(&tmp);
    result
}

// ----- module loader and name rewriter --------------------------------------

fn canonical(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn load_source(source: &str, dir: &Path) -> Result<Program, EmberError> {
    let mut root = parse(source)?;
    let path = dir.join("<source>.emb");
    flatten(&path, "", &mut root)
}

fn load_file(path: &Path) -> Result<Program, EmberError> {
    let source = fs::read_to_string(path)
        .map_err(|e| EmberError::Io(format!("cannot read {}: {e}", path.display())))?;
    let mut root = parse(&source).map_err(|e| tag_file(e, path))?;
    flatten(path, "", &mut root)
}

fn flatten(path: &Path, prefix: &str, root: &mut Program) -> Result<Program, EmberError> {
    let mut out = Program {
        items: Vec::new(),
        structs: Vec::new(),
        enums: Vec::new(),
        traits: Vec::new(),
        impls: Vec::new(),
        imports: Vec::new(),
    };
    let mut loader = Loader {
        loaded: HashMap::new(),
        in_progress: vec![canonical(path)],
    };
    loader.load_parsed(path, prefix, root, &mut out)?;
    Ok(out)
}

struct Loader {
    /// Canonical path -> prefix it was first loaded under.
    loaded: HashMap<PathBuf, String>,
    in_progress: Vec<PathBuf>,
}

impl Loader {
    fn load(
        &mut self,
        path: &Path,
        prefix: &str,
        origin: Option<Span>,
        out: &mut Program,
    ) -> Result<String, EmberError> {
        let canon = canonical(path);
        if let Some(existing) = self.loaded.get(&canon) {
            return Ok(existing.clone());
        }
        if let Some(pos) = self.in_progress.iter().position(|p| *p == canon) {
            let mut chain: Vec<String> = self.in_progress[pos..]
                .iter()
                .map(|p| p.display().to_string())
                .collect();
            chain.push(canon.display().to_string());
            return Err(EmberError::Diagnostics(vec![Diagnostic::new(
                "import",
                format!("import cycle: {}", chain.join(" -> ")),
                origin,
            )]));
        }
        let source = match std_lib::virtual_source(path) {
            Some(src) => src.to_string(),
            None => fs::read_to_string(path)
                .map_err(|e| EmberError::Io(format!("cannot read {}: {e}", path.display())))?,
        };
        let mut program = parse(&source).map_err(|e| tag_file(e, path))?;

        self.in_progress.push(canon.clone());
        let result = self.load_parsed(path, prefix, &mut program, out);
        self.in_progress.pop();
        result?;
        self.loaded.insert(canon, prefix.to_string());
        Ok(prefix.to_string())
    }

    fn load_parsed(
        &mut self,
        path: &Path,
        prefix: &str,
        program: &mut Program,
        out: &mut Program,
    ) -> Result<(), EmberError> {
        if prefix.is_empty() && program.imports.is_empty() {
            // Single-file program: no rewriting needed.
            out.items.append(&mut program.items);
            out.structs.append(&mut program.structs);
            out.enums.append(&mut program.enums);
            out.traits.append(&mut program.traits);
            out.impls.append(&mut program.impls);
            return Ok(());
        }

        let dir = path.parent().unwrap_or_else(|| Path::new("."));
        let decls = DeclNames::collect(program);
        let mut imports: Vec<(Vec<String>, String)> = Vec::new();

        for imp in program.imports.iter() {
            let (candidate, default_alias) = if let Some(std_name) = std_import_name(imp) {
                (
                    PathBuf::from("<std>").join(format!("{std_name}.emb")),
                    std_name,
                )
            } else {
                if imp.path.starts_with("std::") || imp.path.starts_with("std/") {
                    return Err(EmberError::Diagnostics(vec![Diagnostic::new(
                        "import",
                        format!(
                            "unknown standard-library module `{}` (available: {})",
                            imp.path,
                            std_lib::STD_MODULES.join(", ")
                        ),
                        Some(imp.span),
                    )
                    .with_file(path.display().to_string().replace('\\', "/"))]));
                }
                let (candidates, default_alias) = import_candidates(dir, imp);
                let Some(candidate) = candidates.iter().find(|c| c.is_file()).cloned() else {
                    return Err(EmberError::Diagnostics(vec![Diagnostic::new(
                        "import",
                        format!(
                            "cannot find module `{}` (looked for {})",
                            imp.path,
                            candidates[0].display()
                        ),
                        Some(imp.span),
                    )
                    .with_file(path.display().to_string().replace('\\', "/"))]));
                };
                (candidate, default_alias)
            };
            let alias = alias_ident(imp.alias.as_deref().unwrap_or(&default_alias));
            let child_prefix = if prefix.is_empty() {
                alias.clone()
            } else {
                format!("{prefix}::{alias}")
            };
            let actual = self.load(&candidate, &child_prefix, Some(imp.span), out)?;
            imports.push((vec![alias], actual.clone()));
            if !imp.is_path {
                let segs: Vec<String> = imp.path.split("::").map(str::to_string).collect();
                let already = imports.iter().any(|(p, _)| *p == segs);
                if !already {
                    imports.push((segs, actual));
                }
            }
        }
        // Longest matching qualifier first (so `a::b` wins over `a`).
        imports.sort_by(|a, b| b.0.len().cmp(&a.0.len()));

        let mut rewriter = Rewriter {
            own_prefix: prefix.to_string(),
            imports,
            decls,
            locals: Vec::new(),
            type_params: Vec::new(),
        };
        rewriter.rewrite_module(program);

        out.items.append(&mut program.items);
        out.structs.append(&mut program.structs);
        out.enums.append(&mut program.enums);
        out.traits.append(&mut program.traits);
        out.impls.append(&mut program.impls);
        Ok(())
    }
}

/// Return the standard-library module name for `import std::name` or
/// `import "std/name.emb"`.
fn std_import_name(imp: &ImportDecl) -> Option<String> {
    let raw = if imp.is_path {
        let rest = imp.path.strip_prefix("std/")?;
        rest.strip_suffix(".emb").unwrap_or(rest).to_string()
    } else {
        imp.path.strip_prefix("std::")?.to_string()
    };
    if std_lib::std_source(&raw).is_some() {
        Some(raw)
    } else {
        None
    }
}

/// Package roots from `EMBER_DEPS` (set by Forge to `.forge/deps`).
fn deps_roots() -> Vec<PathBuf> {
    std::env::var_os("EMBER_DEPS")
        .map(|v| std::env::split_paths(&v).collect())
        .unwrap_or_default()
}

/// Candidate files for an import: next to the source first, then in package roots.
fn import_candidates(dir: &Path, imp: &ImportDecl) -> (Vec<PathBuf>, String) {
    let (first, alias) = import_candidate(dir, imp);
    let mut all = vec![first];
    if !imp.is_path {
        let segs: Vec<&str> = imp.path.split("::").collect();
        for root in deps_roots() {
            let rel: PathBuf = segs.iter().collect();
            let candidate = root.join(&rel).with_extension("emb");
            if !all.contains(&candidate) {
                all.push(candidate);
            }
        }
    }
    (all, alias)
}

fn import_candidate(dir: &Path, imp: &ImportDecl) -> (PathBuf, String) {
    if imp.is_path {
        let rel = Path::new(&imp.path);
        let stem = rel
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| imp.path.clone());
        let mut candidate = dir.join(rel);
        if rel.extension().is_none() {
            candidate.set_extension("emb");
        }
        (candidate, stem)
    } else {
        let segs: Vec<&str> = imp.path.split("::").collect();
        let default_alias = segs.last().copied().unwrap_or("module").to_string();
        let mut candidate = dir.join(segs.iter().collect::<PathBuf>());
        candidate.set_extension("emb");
        (candidate, default_alias)
    }
}

fn alias_ident(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    match cleaned.chars().next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => cleaned,
        _ => format!("_{cleaned}"),
    }
}

/// Top-level names declared by one module, used to qualify its own references.
struct DeclNames {
    values: HashSet<String>,
    types: HashSet<String>,
    enums: HashSet<String>,
    /// Variant name -> first enum in this module declaring it.
    variants: HashMap<String, String>,
}

impl DeclNames {
    fn collect(program: &Program) -> Self {
        let mut values = HashSet::new();
        let mut types = HashSet::new();
        let mut enums = HashSet::new();
        let mut variants = HashMap::new();
        for f in &program.items {
            values.insert(f.name.clone());
        }
        for s in &program.structs {
            types.insert(s.name.clone());
        }
        for e in &program.enums {
            types.insert(e.name.clone());
            enums.insert(e.name.clone());
            for v in &e.variants {
                variants
                    .entry(v.name.clone())
                    .or_insert_with(|| e.name.clone());
            }
        }
        for t in &program.traits {
            types.insert(t.name.clone());
        }
        DeclNames { values, types, enums, variants }
    }
}

struct Rewriter {
    own_prefix: String,
    /// (qualifier segments, target prefix), longest qualifier first.
    imports: Vec<(Vec<String>, String)>,
    decls: DeclNames,
    locals: Vec<HashSet<String>>,
    type_params: Vec<HashSet<String>>,
}

impl Rewriter {
    fn qualify_own(&self, name: &str) -> String {
        if self.own_prefix.is_empty() {
            name.to_string()
        } else {
            format!("{}::{name}", self.own_prefix)
        }
    }

    fn is_local(&self, name: &str) -> bool {
        self.locals.iter().rev().any(|scope| scope.contains(name))
    }

    fn is_type_param(&self, name: &str) -> bool {
        self.type_params.iter().any(|scope| scope.contains(name))
    }

    fn push_scope(&mut self) {
        self.locals.push(HashSet::new());
    }

    fn pop_scope(&mut self) {
        self.locals.pop();
    }

    fn bind(&mut self, name: &str) {
        if let Some(scope) = self.locals.last_mut() {
            scope.insert(name.to_string());
        }
    }

    fn import_qualified(&self, name: &str) -> Option<String> {
        let segs: Vec<&str> = name.split("::").collect();
        for (pattern, target) in &self.imports {
            if segs.len() > pattern.len()
                && segs.iter().zip(pattern.iter()).all(|(a, b)| a == b)
            {
                let rest = segs[pattern.len()..].join("::");
                return Some(format!("{target}::{rest}"));
            }
        }
        None
    }

    /// Rewrite a value position name (variable, call, function reference).
    fn rewrite_value_name(&self, name: &str) -> String {
        if self.is_local(name) {
            return name.to_string();
        }
        if let Some(r) = self.import_qualified(name) {
            return r;
        }
        let segs: Vec<&str> = name.split("::").collect();
        if segs.len() == 1 {
            if self.decls.values.contains(name) {
                return self.qualify_own(name);
            }
            if let Some(en) = self.decls.variants.get(name) {
                return self.qualify_own(&format!("{en}::{name}"));
            }
            return name.to_string();
        }
        if self.decls.enums.contains(segs[0]) {
            return self.qualify_own(name);
        }
        name.to_string()
    }

    fn rewrite_variant_name(&self, name: &str) -> String {
        if let Some(r) = self.import_qualified(name) {
            return r;
        }
        let segs: Vec<&str> = name.split("::").collect();
        if segs.len() == 1 {
            if let Some(en) = self.decls.variants.get(name) {
                return self.qualify_own(&format!("{en}::{name}"));
            }
            return name.to_string();
        }
        if self.decls.enums.contains(segs[0]) {
            return self.qualify_own(name);
        }
        name.to_string()
    }

    fn rewrite_type_name(&self, name: &str) -> String {
        if is_builtin_type_name(name) || self.is_type_param(name) {
            return name.to_string();
        }
        if let Some(r) = self.import_qualified(name) {
            return r;
        }
        let segs: Vec<&str> = name.split("::").collect();
        if segs.len() == 1 {
            if self.decls.types.contains(name) {
                return self.qualify_own(name);
            }
            return name.to_string();
        }
        if self.decls.types.contains(segs[0]) {
            return self.qualify_own(name);
        }
        name.to_string()
    }

    fn rewrite_module(&mut self, program: &mut Program) {
        for f in &mut program.items {
            self.rewrite_fn(f, true);
        }
        for s in &mut program.structs {
            self.rewrite_struct(s);
        }
        for e in &mut program.enums {
            self.rewrite_enum(e);
        }
        for t in &mut program.traits {
            self.rewrite_trait(t);
        }
        for i in &mut program.impls {
            self.rewrite_impl(i);
        }
    }

    fn rewrite_type_params(&mut self, generics: &[ember_ast::GenericParam]) {
        let mut names = HashSet::new();
        for g in generics {
            names.insert(g.name.clone());
        }
        self.type_params.push(names);
    }

    fn rewrite_generics(&mut self, generics: &mut [ember_ast::GenericParam]) {
        for g in generics.iter_mut() {
            for b in &mut g.bounds {
                *b = self.rewrite_type_name(b);
            }
        }
        // Push after rewriting bounds: a generic parameter is not in scope in
        // its own bounds list, but is in the rest of the declaration.
        self.rewrite_type_params(generics);
    }

    fn rewrite_fn(&mut self, f: &mut FnDecl, rename: bool) {
        if rename {
            f.name = self.qualify_own(&f.name);
        }
        self.rewrite_generics(&mut f.generics);
        for p in &mut f.params {
            self.rewrite_type_expr(&mut p.ty);
            if let Some(d) = &mut p.default {
                self.rewrite_expr(d);
            }
        }
        if let Some(r) = &mut f.ret {
            self.rewrite_type_expr(r);
        }
        let saved = std::mem::replace(&mut self.locals, vec![HashSet::new()]);
        for p in &f.params {
            self.bind(&p.name);
        }
        self.rewrite_block(&mut f.body);
        self.locals = saved;
        self.type_params.pop();
    }

    fn rewrite_struct(&mut self, s: &mut StructDecl) {
        s.name = self.qualify_own(&s.name);
        self.rewrite_generics(&mut s.generics);
        for f in &mut s.fields {
            self.rewrite_type_expr(&mut f.ty);
        }
        self.type_params.pop();
    }

    fn rewrite_enum(&mut self, e: &mut EnumDecl) {
        e.name = self.qualify_own(&e.name);
        self.rewrite_generics(&mut e.generics);
        for v in &mut e.variants {
            for f in &mut v.fields {
                self.rewrite_type_expr(f);
            }
        }
        self.type_params.pop();
    }

    fn rewrite_trait(&mut self, t: &mut TraitDecl) {
        t.name = self.qualify_own(&t.name);
        for m in &mut t.methods {
            for p in &mut m.params {
                self.rewrite_type_expr(&mut p.ty);
                if let Some(d) = &mut p.default {
                    self.rewrite_expr(d);
                }
            }
            if let Some(r) = &mut m.ret {
                self.rewrite_type_expr(r);
            }
        }
    }

    fn rewrite_impl(&mut self, imp: &mut ImplDecl) {
        if let Some(t) = &mut imp.trait_name {
            *t = self.rewrite_type_name(t);
        }
        imp.type_name = self.rewrite_type_name(&imp.type_name);
        for m in &mut imp.methods {
            // Method names stay unprefixed: the type checker synthesizes
            // `{type_name}::{method}` for them.
            self.rewrite_fn(m, false);
        }
    }

    fn rewrite_type_expr(&mut self, te: &mut TypeExpr) {
        te.name = self.rewrite_type_name(&te.name);
        for a in &mut te.args {
            self.rewrite_type_expr(a);
        }
        if let Some(r) = &mut te.ret {
            self.rewrite_type_expr(r);
        }
    }

    fn rewrite_block(&mut self, block: &mut Block) {
        self.push_scope();
        for s in &mut block.stmts {
            self.rewrite_stmt(s);
        }
        if let Some(tail) = &mut block.tail {
            self.rewrite_expr(tail);
        }
        self.pop_scope();
    }

    fn rewrite_stmt(&mut self, stmt: &mut Stmt) {
        match stmt {
            Stmt::Let { name, ty, value, .. } => {
                if let Some(t) = ty {
                    self.rewrite_type_expr(t);
                }
                self.rewrite_expr(value);
                self.bind(name);
            }
            Stmt::LetTuple { names, ty, value, .. } => {
                if let Some(t) = ty {
                    self.rewrite_type_expr(t);
                }
                self.rewrite_expr(value);
                for name in names {
                    self.bind(name);
                }
            }
            Stmt::Return { value, .. } => {
                if let Some(v) = value {
                    self.rewrite_expr(v);
                }
            }
            Stmt::If(ifs) => self.rewrite_if(ifs),
            Stmt::While { cond, body, .. } => {
                self.rewrite_expr(cond);
                self.rewrite_block(body);
            }
            Stmt::Loop { body, .. } => self.rewrite_block(body),
            Stmt::For { var, iter, body, .. } => {
                match iter {
                    ForIter::Range { start, end } => {
                        self.rewrite_expr(start);
                        self.rewrite_expr(end);
                    }
                    ForIter::Array(a) => self.rewrite_expr(a),
                }
                self.push_scope();
                self.bind(var);
                self.rewrite_block(body);
                self.pop_scope();
            }
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
            Stmt::Match { scrutinee, arms, .. } => {
                self.rewrite_expr(scrutinee);
                for arm in arms {
                    self.push_scope();
                    self.rewrite_pattern(&mut arm.pattern);
                    self.rewrite_block(&mut arm.body);
                    self.pop_scope();
                }
            }
            Stmt::Assign { target, value, .. } => {
                self.rewrite_expr(target);
                self.rewrite_expr(value);
            }
            Stmt::Expr(e) => self.rewrite_expr(e),
        }
    }

    fn rewrite_if(&mut self, ifs: &mut IfStmt) {
        self.rewrite_expr(&mut ifs.cond);
        self.rewrite_block(&mut ifs.then_block);
        match &mut ifs.else_branch {
            Some(ElseBranch::Block(b)) => self.rewrite_block(b),
            Some(ElseBranch::If(nested)) => self.rewrite_if(nested),
            None => {}
        }
    }

    fn rewrite_pattern(&mut self, pat: &mut Pattern) {
        match &mut pat.kind {
            PatternKind::Wildcard => {}
            PatternKind::Binding(name) => {
                let name = name.clone();
                self.bind(&name);
            }
            PatternKind::Variant { name, fields } => {
                *name = self.rewrite_variant_name(name);
                for f in fields {
                    self.rewrite_pattern(f);
                }
            }
            PatternKind::Tuple(fields) => {
                for f in fields {
                    self.rewrite_pattern(f);
                }
            }
        }
    }

    fn rewrite_expr(&mut self, expr: &mut Expr) {
        match &mut expr.kind {
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) => {}
            ExprKind::Var { name, type_args } => {
                *name = self.rewrite_value_name(name);
                for t in type_args {
                    self.rewrite_type_expr(t);
                }
            }
            ExprKind::Call { name, args, type_args, .. } => {
                *name = self.rewrite_value_name(name);
                for a in args {
                    self.rewrite_expr(a);
                }
                for t in type_args {
                    self.rewrite_type_expr(t);
                }
            }
            ExprKind::Array(elems) => {
                for e in elems {
                    self.rewrite_expr(e);
                }
            }
            ExprKind::Tuple(elems) => {
                for e in elems {
                    self.rewrite_expr(e);
                }
            }
            ExprKind::StructLit { name, fields, .. } => {
                *name = self.rewrite_type_name(name);
                for f in fields {
                    self.rewrite_expr(&mut f.value);
                }
            }
            ExprKind::Field { base, .. } => self.rewrite_expr(base),
            ExprKind::Index { base, index } => {
                self.rewrite_expr(base);
                self.rewrite_expr(index);
            }
            ExprKind::MethodCall { receiver, args, .. } => {
                self.rewrite_expr(receiver);
                for a in args {
                    self.rewrite_expr(a);
                }
            }
            ExprKind::Closure { params, ret, body } => {
                for p in params.iter_mut() {
                    self.rewrite_type_expr(&mut p.ty);
                    if let Some(d) = &mut p.default {
                        self.rewrite_expr(d);
                    }
                }
                if let Some(r) = ret {
                    self.rewrite_type_expr(r);
                }
                self.push_scope();
                for p in params.iter() {
                    self.bind(&p.name);
                }
                self.rewrite_block(body);
                self.pop_scope();
            }
            ExprKind::Unary { operand, .. } => self.rewrite_expr(operand),
            ExprKind::Binary { lhs, rhs, .. } => {
                self.rewrite_expr(lhs);
                self.rewrite_expr(rhs);
            }
            ExprKind::Try { base } => self.rewrite_expr(base),
            ExprKind::If(ie) => self.rewrite_if_expr(ie),
        }
    }

    fn rewrite_if_expr(&mut self, ie: &mut IfExpr) {
        self.rewrite_expr(&mut ie.cond);
        self.rewrite_block(&mut ie.then_block);
        match &mut ie.else_branch {
            Some(ElseExprBranch::Block(b)) => self.rewrite_block(b),
            Some(ElseExprBranch::If(inner)) => self.rewrite_if_expr(inner),
            None => {}
        }
    }
}

fn is_builtin_type_name(name: &str) -> bool {
    matches!(
        name,
        "Int" | "Float" | "Bool" | "String" | "Unit" | "Array" | "Fn" | "Channel" | "Task" | "Self"
    )
}

fn run_rustc(rustc: &Path, source: &Path, output: &Path) -> Result<(), EmberError> {
    let result = Command::new(rustc)
        .arg("--edition")
        .arg("2021")
        .arg("--crate-name")
        .arg("ember_program")
        .arg("-O")
        .arg("-o")
        .arg(output)
        .arg(source)
        .output()
        .map_err(|e| EmberError::Io(format!("failed to run rustc ({}): {e}", rustc.display())))?;

    if result.status.success() {
        Ok(())
    } else {
        Err(EmberError::Backend(String::from_utf8_lossy(&result.stderr).into_owned()))
    }
}

/// Locate `rustc`: `EMBER_RUSTC`, then `PATH`, then `~/.cargo/bin`.
fn find_rustc() -> Result<PathBuf, EmberError> {
    if let Some(path) = std::env::var_os("EMBER_RUSTC") {
        if !path.is_empty() {
            return Ok(PathBuf::from(path));
        }
    }

    let exe = if cfg!(windows) { "rustc.exe" } else { "rustc" };

    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join(exe);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }

    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"));
    if let Some(home) = home {
        let candidate = PathBuf::from(home).join(".cargo").join("bin").join(exe);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }

    Err(EmberError::Backend(format!(
        "could not find `{exe}`; install Rust or set EMBER_RUSTC to the rustc executable"
    )))
}

fn unique_temp_path(ext: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("ember-{}-{}.{}", std::process::id(), nanos, ext))
}
