//! `emberc` command-line interface.

use ember_compiler::{
    build_file_cached, build_test_harness_file, check_file_with_warnings, doc_file,
    emit_rust_file, EmberError,
};
use std::fs;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::Command;

const USAGE: &str = "\
emberc - compiler for the Ember language

USAGE:
    emberc build <file.emb> [-o <output>]
    emberc run <file.emb>
    emberc check <file.emb>
    emberc emit-rust <file.emb>
    emberc fmt [--write] <file.emb>...
    emberc test <file.emb>...
    emberc doc <file.emb>...

COMMANDS:
    build        Compile a program to a native executable
    run          Compile and run a program
    check        Parse, type-check and ownership-check without compiling
    emit-rust    Print the generated Rust source
    fmt          Format Ember source files (uses the real Ember parser)
    test         Compile and run every zero-argument `test_*` function
    doc          Print markdown docs for top-level functions (`///` comments)

OPTIONS:
    -o <output>    Output path for `build` (default: input path with the executable extension)
    -w, --write    Write formatted output back to the file(s) in `fmt`
    -h, --help     Show this help
    -V, --version  Print version
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(real_main(&args));
}

fn real_main(args: &[String]) -> i32 {
    let Some(command) = args.first() else {
        eprint!("{USAGE}");
        return 2;
    };
    match command.as_str() {
        "-h" | "--help" | "help" => {
            print!("{USAGE}");
            0
        }
        "-V" | "--version" => {
            println!("emberc {}", env!("CARGO_PKG_VERSION"));
            0
        }
        "build" => cmd_build(&args[1..]),
        "run" => cmd_run(&args[1..]),
        "check" => cmd_check(&args[1..]),
        "emit-rust" => cmd_emit_rust(&args[1..]),
        "fmt" => cmd_fmt(&args[1..]),
        "test" => cmd_test(&args[1..]),
        "doc" => cmd_doc(&args[1..]),
        other => usage_error(&format!("unknown command `{other}`")),
    }
}

fn parse_args(args: &[String], allow_output: bool) -> Result<(PathBuf, Option<PathBuf>), String> {
    let mut input: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "-o" || arg == "--output" {
            if !allow_output {
                return Err(format!("`{arg}` is only valid for `emberc build`"));
            }
            i += 1;
            let Some(value) = args.get(i) else {
                return Err(format!("missing value after `{arg}`"));
            };
            if output.replace(PathBuf::from(value)).is_some() {
                return Err("output path given more than once".into());
            }
        } else if arg.starts_with('-') && arg != "-" {
            return Err(format!("unknown option `{arg}`"));
        } else if input.replace(PathBuf::from(arg)).is_some() {
            return Err("expected exactly one input file".into());
        }
        i += 1;
    }
    match input {
        Some(input) => Ok((input, output)),
        None => Err("missing input file".into()),
    }
}

/// `EMBER_COLOR=always|never` overrides detection; otherwise `NO_COLOR`
/// disables color and a terminal on stderr enables it.
fn use_color() -> bool {
    match std::env::var("EMBER_COLOR").ok().as_deref() {
        Some("always") | Some("1") => return true,
        Some("never") | Some("0") => return false,
        _ => {}
    }
    if std::env::var_os("NO_COLOR").map_or(false, |v| !v.is_empty()) {
        return false;
    }
    std::io::stderr().is_terminal()
}

/// Render one diagnostic, with a source line and caret when the source can be
/// read.
fn render_diagnostic(
    d: &ember_ast::Diagnostic,
    fallback_path: Option<&str>,
    fallback: Option<&str>,
    level: &str,
    color: bool,
) -> String {
    let accent = if level == "warning" { "33" } else { "31" };
    let mut out = if color {
        format!(
            "\x1b[1;{accent}m{level}[{}]\x1b[0m: \x1b[1m{}\x1b[0m",
            d.phase, d.message
        )
    } else {
        format!("{level}[{}]: {}", d.phase, d.message)
    };
    if let Some(s) = d.span {
        if s.line > 0 {
            let file = d.file.as_deref().or(fallback_path);
            let loc = match file {
                Some(f) => format!("{}:{}:{}", f, s.line, s.col),
                None => format!("line {}, column {}", s.line, s.col),
            };
            if color {
                out.push_str(&format!("\n  \x1b[36m--> {loc}\x1b[0m"));
            } else {
                out.push_str(&format!("\n  --> {loc}"));
            }
            let source = match &d.file {
                Some(f) => fs::read_to_string(f).ok(),
                None => fallback.map(|s| s.to_string()),
            };
            if let Some(src) = source {
                if let Some(text) = src.lines().nth((s.line - 1) as usize) {
                    let gutter = s.line.to_string();
                    let pad = " ".repeat(gutter.len());
                    let col0 = s.col.max(1) as usize - 1;
                    let caret_pad = " ".repeat(col0);
                    let line_len = text.chars().count();
                    let span_len = if s.end > s.start { (s.end - s.start) as usize } else { 1 };
                    let caret_len = span_len.min(line_len.saturating_sub(col0).max(1)).max(1);
                    let caret = if color {
                        format!("\x1b[1;{accent}m{}\x1b[0m", "^".repeat(caret_len))
                    } else {
                        "^".repeat(caret_len)
                    };
                    let gutter_line = if color {
                        format!("\x1b[36m{pad} |\x1b[0m")
                    } else {
                        format!("{pad} |")
                    };
                    let gutter_src = if color {
                        format!("\x1b[36m{gutter} |\x1b[0m")
                    } else {
                        format!("{gutter} |")
                    };
                    out.push_str(&format!(
                        "\n{gutter_line}\n{gutter_src} {text}\n{gutter_line} {caret_pad}{caret}"
                    ));
                }
            }
        }
    }
    if let Some(help) = &d.help {
        if color {
            out.push_str(&format!("\n  \x1b[1;36m= help:\x1b[0m {help}"));
        } else {
            out.push_str(&format!("\n  = help: {help}"));
        }
    }
    out
}

fn report(err: &EmberError, path: Option<&Path>) -> i32 {
    let color = use_color();
    match err {
        EmberError::Diagnostics(diags) => {
            let fallback_path = path.map(|p| p.display().to_string().replace('\\', "/"));
            let fallback = path.and_then(|p| fs::read_to_string(p).ok());
            for (i, d) in diags.iter().enumerate() {
                if i > 0 {
                    eprintln!();
                }
                eprintln!(
                    "{}",
                    render_diagnostic(
                        d,
                        fallback_path.as_deref(),
                        fallback.as_deref(),
                        "error",
                        color
                    )
                );
            }
        }
        other => eprintln!("{}", other.render_colored(color)),
    }
    1
}

fn usage_error(message: &str) -> i32 {
    eprintln!("error: {message}\n");
    eprint!("{USAGE}");
    2
}

fn default_output(input: &Path) -> PathBuf {
    input.with_extension(std::env::consts::EXE_SUFFIX.trim_start_matches('.'))
}

fn cmd_build(args: &[String]) -> i32 {
    let (input, output) = match parse_args(args, true) {
        Ok(parsed) => parsed,
        Err(message) => return usage_error(&message),
    };
    let output = output.unwrap_or_else(|| default_output(&input));
    match build_file_cached(&input, &output) {
        Ok(_) => 0,
        Err(err) => report(&err, Some(&input)),
    }
}

fn cmd_fmt(args: &[String]) -> i32 {
    let mut write = false;
    let mut files: Vec<PathBuf> = Vec::new();
    for arg in args {
        if arg == "--write" || arg == "-w" {
            write = true;
        } else if arg.starts_with('-') && arg != "-" {
            return usage_error(&format!("unknown option `{arg}`"));
        } else {
            files.push(PathBuf::from(arg));
        }
    }
    if files.is_empty() {
        return usage_error("missing input file");
    }
    if !write && files.len() > 1 {
        return usage_error("`emberc fmt` prints one file to stdout; use `--write` to format several files");
    }
    let mut ok = 0usize;
    let mut failed = 0usize;
    for path in &files {
        let source = match fs::read_to_string(path) {
            Ok(source) => source,
            Err(err) => {
                eprintln!("warning: {}: skipped, cannot read: {err}", path.display());
                failed += 1;
                continue;
            }
        };
        match ember_fmt::format(&source) {
            Ok(formatted) => {
                if write {
                    if formatted != source {
                        if let Err(err) = fs::write(path, &formatted) {
                            eprintln!("warning: {}: skipped, cannot write: {err}", path.display());
                            failed += 1;
                            continue;
                        }
                    }
                } else {
                    print!("{formatted}");
                }
                ok += 1;
            }
            Err(diag) => {
                if use_color() {
                    eprintln!(
                        "\x1b[1;33mwarning\x1b[0m: {}: skipped, {diag}",
                        path.display()
                    );
                } else {
                    eprintln!("warning: {}: skipped, {diag}", path.display());
                }
                failed += 1;
            }
        }
    }
    if ok == 0 && failed > 0 {
        1
    } else {
        0
    }
}

fn print_warning(d: &ember_ast::Diagnostic, path: Option<&Path>, fallback: Option<&str>) {
    let file = path.map(|p| p.display().to_string().replace('\\', "/"));
    eprintln!(
        "{}",
        render_diagnostic(d, file.as_deref(), fallback, "warning", use_color())
    );
}

fn cmd_check(args: &[String]) -> i32 {
    let (input, _) = match parse_args(args, false) {
        Ok(parsed) => parsed,
        Err(message) => return usage_error(&message),
    };
    let (result, warnings) = check_file_with_warnings(&input);
    let source = fs::read_to_string(&input).ok();
    for w in &warnings {
        print_warning(w, Some(&input), source.as_deref());
    }
    match result {
        Ok(_) => 0,
        Err(err) => report(&err, Some(&input)),
    }
}

fn collect_files(args: &[String], what: &str) -> Result<Vec<PathBuf>, String> {
    let mut files: Vec<PathBuf> = Vec::new();
    for arg in args {
        if arg.starts_with('-') && arg != "-" {
            return Err(format!("unknown option `{arg}`"));
        }
        files.push(PathBuf::from(arg));
    }
    if files.is_empty() {
        return Err("missing input file".into());
    }
    let _ = what;
    Ok(files)
}

/// `emberc test <file.emb>...`: build a panic-catching harness for each file
/// and run every zero-argument top-level `test_*` function. Prints
/// `test <file>::<name> ... ok` or `... FAILED: <message>` per test.
fn cmd_test(args: &[String]) -> i32 {
    let files = match collect_files(args, "test") {
        Ok(f) => f,
        Err(message) => return usage_error(&message),
    };
    let mut failed_total = 0usize;
    for path in &files {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let exe = std::env::temp_dir().join(format!(
            "ember-test-{}-{}{}",
            std::process::id(),
            nanos,
            std::env::consts::EXE_SUFFIX
        ));
        if let Err(err) = build_test_harness_file(path, &exe) {
            let _ = fs::remove_file(&exe);
            return report(&err, Some(path));
        }
        let output = Command::new(&exe).output();
        let _ = fs::remove_file(&exe);
        let output = match output {
            Ok(o) => o,
            Err(err) => {
                return report(
                    &EmberError::Io(format!("cannot run {}: {err}", exe.display())),
                    None,
                )
            }
        };
        let file = path.display().to_string().replace('\\', "/");
        let stdout = String::from_utf8_lossy(&output.stdout);
        for line in stdout.lines() {
            if let Some(rest) = line.strip_prefix("__EMBER_TEST__ ") {
                let mut parts = rest.splitn(3, ' ');
                let status = parts.next().unwrap_or("");
                let name = parts.next().unwrap_or("");
                let msg = parts.next().unwrap_or("");
                let color = use_color();
                if status == "ok" {
                    if color {
                        println!("test {file}::{name} ... \x1b[1;32mok\x1b[0m");
                    } else {
                        println!("test {file}::{name} ... ok");
                    }
                } else {
                    if color {
                        println!(
                            "test {file}::{name} ... \x1b[1;31mFAILED\x1b[0m: {msg}"
                        );
                    } else {
                        println!("test {file}::{name} ... FAILED: {msg}");
                    }
                    failed_total += 1;
                }
            } else {
                println!("{line}");
            }
        }
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            eprintln!("error: test harness for {} failed: {}", path.display(), stderr.trim());
            return 1;
        }
    }
    if failed_total > 0 {
        1
    } else {
        0
    }
}

/// `emberc doc <file.emb>...`: print markdown for each file's top-level
/// functions, using the real parser and `///` comments directly above a `fn`.
fn cmd_doc(args: &[String]) -> i32 {
    let files = match collect_files(args, "doc") {
        Ok(f) => f,
        Err(message) => return usage_error(&message),
    };
    for path in &files {
        match doc_file(path) {
            Ok(md) => print!("{md}"),
            Err(err) => return report(&err, Some(path)),
        }
    }
    0
}

fn cmd_emit_rust(args: &[String]) -> i32 {
    let (input, _) = match parse_args(args, false) {
        Ok(parsed) => parsed,
        Err(message) => return usage_error(&message),
    };
    match emit_rust_file(&input) {
        Ok(rust) => {
            print!("{rust}");
            0
        }
        Err(err) => report(&err, Some(&input)),
    }
}

fn cmd_run(args: &[String]) -> i32 {
    let (input, _) = match parse_args(args, false) {
        Ok(parsed) => parsed,
        Err(message) => return usage_error(&message),
    };

    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let exe = std::env::temp_dir().join(format!(
        "ember-run-{}-{}{}",
        std::process::id(),
        nanos,
        std::env::consts::EXE_SUFFIX
    ));

    if let Err(err) = build_file_cached(&input, &exe) {
        return report(&err, Some(&input));
    }

    let status = Command::new(&exe).status();
    let _ = fs::remove_file(&exe);
    match status {
        Ok(status) => status.code().unwrap_or(1),
        Err(err) => report(
            &EmberError::Io(format!("cannot run {}: {err}", exe.display())),
            None,
        ),
    }
}
