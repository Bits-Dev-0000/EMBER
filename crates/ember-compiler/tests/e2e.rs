//! End-to-end tests: compile and run real Ember programs through the
//! `emberc` binary and the driver library.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn example(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("examples")
        .join(name)
        .join("main.emb")
}

fn emberc() -> Command {
    Command::new(env!("CARGO_BIN_EXE_emberc"))
}

fn temp_path(label: &str, ext: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "ember-test-{label}-{}-{nanos}.{ext}",
        std::process::id()
    ))
}

#[test]
fn builds_and_runs_hello_example() {
    let source = fs::read_to_string(example("hello")).expect("read hello example");
    let mut exe = temp_path("hello", "bin");
    exe.set_extension(std::env::consts::EXE_SUFFIX.trim_start_matches('.'));

    ember_compiler::build(&source, &exe).expect("hello should compile");

    let output = Command::new(&exe).output().expect("run compiled hello");
    let _ = fs::remove_file(&exe);

    assert!(output.status.success(), "hello exited with {:?}", output.status);
    assert_eq!(String::from_utf8_lossy(&output.stdout), "Hello, Developer\n");
}

#[test]
fn runs_basics_example() {
    let output = emberc()
        .arg("run")
        .arg(example("basics"))
        .output()
        .expect("run emberc");

    assert!(
        output.status.success(),
        "emberc run failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "Hello, Ember\nHello, Ember!\n5\n55\n15\nfib works\n"
    );
}

#[test]
fn check_reports_use_after_move() {
    let source = r#"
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
"#;
    let path = temp_path("moved", "emb");
    fs::write(&path, source).expect("write temp program");

    let output = emberc().arg("check").arg(&path).output().expect("run emberc check");
    let _ = fs::remove_file(&path);

    assert_eq!(output.status.code(), Some(1), "check should fail");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("ownership"), "stderr: {stderr}");
    assert!(stderr.contains("use of moved value `user`"), "stderr: {stderr}");
}

#[test]
fn check_accepts_valid_program_without_output() {
    let output = emberc()
        .arg("check")
        .arg(example("basics"))
        .output()
        .expect("run emberc check");

    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(output.stdout.is_empty());
    assert!(output.stderr.is_empty());
}

#[test]
fn build_default_output_replaces_extension() {
    let dir = temp_path("default-output", "d");
    fs::create_dir_all(&dir).expect("create temp dir");
    let input = dir.join("main.emb");
    fs::copy(example("hello"), &input).expect("copy hello example");
    let expected = dir.join(format!("main{}", std::env::consts::EXE_SUFFIX));

    let output = emberc().arg("build").arg(&input).output().expect("run emberc build");
    assert!(
        output.status.success(),
        "build failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(expected.exists(), "expected default output at {}", expected.display());

    let run = Command::new(&expected).output().expect("run default output");
    let _ = fs::remove_dir_all(&dir);

    assert!(run.status.success());
    assert_eq!(String::from_utf8_lossy(&run.stdout), "Hello, Developer\n");
}

#[test]
fn usage_errors_exit_with_code_2() {
    let output = emberc().arg("check").arg("-o").arg("x").arg("in.emb").output().expect("run emberc");
    assert_eq!(output.status.code(), Some(2));
}
