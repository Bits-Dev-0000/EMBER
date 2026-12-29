//! Compiler driver for Ember: runs the full pipeline
//! (lex → parse → type check → ownership → Rust codegen → `rustc`) and
//! exposes each stage for the `emberc` CLI and library users.

use ember_ast::{Diagnostic, Program, TypedProgram};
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

/// Run the front end: parse, type-check and ownership-check `source`.
pub fn check(source: &str) -> Result<TypedProgram, EmberError> {
    let program = parse(source)?;
    let typed = ember_typeck::check(&program).map_err(EmberError::Diagnostics)?;
    ember_ownership::check(&typed).map_err(EmberError::Diagnostics)?;
    Ok(typed)
}

/// Front end + code generation: return the standalone Rust source.
pub fn emit_rust(source: &str) -> Result<String, EmberError> {
    let typed = check(source)?;
    Ok(ember_codegen::generate(&typed))
}

/// Compile Ember `source` all the way to a native executable at `output`.
pub fn build(source: &str, output: &Path) -> Result<(), EmberError> {
    let rust = emit_rust(source)?;
    let rustc = find_rustc()?;

    let tmp = unique_temp_path("rs");
    fs::write(&tmp, rust.as_bytes())
        .map_err(|e| EmberError::Io(format!("cannot write temporary file {}: {e}", tmp.display())))?;

    let result = run_rustc(&rustc, &tmp, output);
    let _ = fs::remove_file(&tmp);
    result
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
