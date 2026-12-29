//! `emberc` command-line interface.

use ember_compiler::{build, check, emit_rust, EmberError};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const USAGE: &str = "\
emberc - compiler for the Ember language

USAGE:
    emberc build <file.emb> [-o <output>]
    emberc run <file.emb>
    emberc check <file.emb>
    emberc emit-rust <file.emb>

COMMANDS:
    build        Compile a program to a native executable
    run          Compile and run a program
    check        Parse, type-check and ownership-check without compiling
    emit-rust    Print the generated Rust source

OPTIONS:
    -o <output>  Output path for `build` (default: input path with the executable extension)
    -h, --help   Show this help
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
        "build" => cmd_build(&args[1..]),
        "run" => cmd_run(&args[1..]),
        "check" => cmd_check(&args[1..]),
        "emit-rust" => cmd_emit_rust(&args[1..]),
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

fn read_source(path: &Path) -> Result<String, EmberError> {
    fs::read_to_string(path).map_err(|e| EmberError::Io(format!("cannot read {}: {e}", path.display())))
}

fn report(err: &EmberError) -> i32 {
    eprintln!("{err}");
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
    let source = match read_source(&input) {
        Ok(source) => source,
        Err(err) => return report(&err),
    };
    match build(&source, &output) {
        Ok(()) => 0,
        Err(err) => report(&err),
    }
}

fn cmd_check(args: &[String]) -> i32 {
    let (input, _) = match parse_args(args, false) {
        Ok(parsed) => parsed,
        Err(message) => return usage_error(&message),
    };
    let source = match read_source(&input) {
        Ok(source) => source,
        Err(err) => return report(&err),
    };
    match check(&source) {
        Ok(_) => 0,
        Err(err) => report(&err),
    }
}

fn cmd_emit_rust(args: &[String]) -> i32 {
    let (input, _) = match parse_args(args, false) {
        Ok(parsed) => parsed,
        Err(message) => return usage_error(&message),
    };
    let source = match read_source(&input) {
        Ok(source) => source,
        Err(err) => return report(&err),
    };
    match emit_rust(&source) {
        Ok(rust) => {
            print!("{rust}");
            0
        }
        Err(err) => report(&err),
    }
}

fn cmd_run(args: &[String]) -> i32 {
    let (input, _) = match parse_args(args, false) {
        Ok(parsed) => parsed,
        Err(message) => return usage_error(&message),
    };
    let source = match read_source(&input) {
        Ok(source) => source,
        Err(err) => return report(&err),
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

    if let Err(err) = build(&source, &exe) {
        return report(&err);
    }

    let status = Command::new(&exe).status();
    let _ = fs::remove_file(&exe);
    match status {
        Ok(status) => status.code().unwrap_or(1),
        Err(err) => report(&EmberError::Io(format!("cannot run {}: {err}", exe.display()))),
    }
}
