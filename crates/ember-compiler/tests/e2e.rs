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

fn temp_dir(label: &str) -> PathBuf {
    let dir = temp_path(label, "d");
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn write_source(dir: &PathBuf, rel: &str, source: &str) -> PathBuf {
    let path = dir.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dir");
    }
    fs::write(&path, source).expect("write source");
    path
}

#[test]
fn runs_composites_closures_generics_traits() {
    let dir = temp_dir("features");
    let main = write_source(
        &dir,
        "main.emb",
        r#"
struct Vec2 {
    x: Int,
    y: Int,
}

trait Eq {
    fn eq(self, other: Self) -> Bool
}

impl Eq for Vec2 {
    fn eq(self, other: Vec2) -> Bool {
        return self.x == other.x && self.y == other.y
    }
}

impl Vec2 {
    fn sum(self) -> Int {
        return self.x + self.y
    }
}

enum Shape {
    Circle(Int),
    Square(Int),
}

fn area(s: Shape) -> Int {
    match s {
        Circle(r) => {
            return r * 3
        }
        Square(x) => {
            return x
        }
    }
}

fn id<T>(x: T) -> T {
    return x
}

fn main() {
    let a = Vec2 { x: 2, y: 3 }
    print(a.sum())
    print(a == Vec2 { x: 2, y: 3 })
    print(area(Circle(4)) + area(Square(5)))
    let xs = [1, 2, 3]
    print(xs[2])
    let base = 10
    let add = |n: Int| -> Int {
        return base + n
    }
    print(id(add(5)))
}
"#,
    );
    let output = emberc().arg("run").arg(&main).output().expect("run emberc");
    let _ = fs::remove_dir_all(&dir);

    assert!(
        output.status.success(),
        "emberc run failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "5\ntrue\n17\n3\n15\n");
}

#[test]
fn runs_generic_structs_and_enums() {
    let dir = temp_dir("generic_composites");
    let main = write_source(
        &dir,
        "main.emb",
        r#"
struct Box<T> {
    value: T,
}

enum Opt<T> {
    Some(T),
    None,
}

fn wrap<T>(x: T) -> Box<T> {
    return Box { value: x }
}

fn unwrap_or<T>(opt: Opt<T>, fallback: T) -> T {
    var keep = fallback
    match opt {
        Opt::Some(v) => { keep = v }
        Opt::None => { }
    }
    return keep
}

fn main() {
    print(wrap(4).value)
    let yes: Opt<String> = Opt::Some("yes")
    print(unwrap_or(yes, "no"))
    let none: Opt<Int> = Opt::None
    print(unwrap_or(none, 5))
}
"#,
    );
    let output = emberc().arg("run").arg(&main).output().expect("run emberc");
    let _ = fs::remove_dir_all(&dir);

    assert!(
        output.status.success(),
        "emberc run failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "4\nyes\n5\n");
}

#[test]
fn runs_concurrency_program() {
    let dir = temp_dir("concurrency");
    let main = write_source(
        &dir,
        "main.emb",
        r#"
fn work(n: Int) -> Int {
    return n * 2
}

fn main() {
    let ch = channel()
    let t = spawn(|| -> Int {
        send(ch, 41)
        return 1
    })
    print(await(t) + recv(ch))
    let t2 = spawn(work, 21)
    print(await(t2))
}
"#,
    );
    let output = emberc().arg("run").arg(&main).output().expect("run emberc");
    let _ = fs::remove_dir_all(&dir);

    assert!(
        output.status.success(),
        "emberc run failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "42\n42\n");
}

#[test]
fn runs_multi_file_imports() {
    let dir = temp_dir("imports");
    write_source(
        &dir,
        "lib/math.emb",
        r#"
fn double(x: Int) -> Int {
    return x * 2
}

struct Pair {
    a: Int,
    b: Int,
}

fn make_pair(x: Int, y: Int) -> Pair {
    return Pair { a: x, b: y }
}
"#,
    );
    write_source(
        &dir,
        "geo/vec.emb",
        r#"
import "../lib/math.emb" as m

fn mag(x: Int) -> Int {
    let p = m::make_pair(x, 2)
    return m::double(p.a + p.b)
}
"#,
    );
    let main = write_source(
        &dir,
        "main.emb",
        r#"
import "lib/math.emb" as m
import geo::vec

fn main() {
    let p = m::make_pair(3, 4)
    print(m::double(p.a) + p.b)
    print(vec::mag(5))
}
"#,
    );
    let output = emberc().arg("run").arg(&main).output().expect("run emberc");
    let _ = fs::remove_dir_all(&dir);

    assert!(
        output.status.success(),
        "emberc run failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "10\n14\n");
}

#[test]
fn reports_import_cycles_and_missing_modules() {
    let dir = temp_dir("import-errors");
    let a = write_source(&dir, "a.emb", "import \"b\"\nfn main() {}\n");
    write_source(&dir, "b.emb", "import \"a\"\nfn b() {}\n");
    let missing = write_source(&dir, "missing.emb", "import \"nope\"\nfn main() {}\n");

    let cycle = emberc().arg("check").arg(&a).output().expect("run emberc");
    let absent = emberc().arg("check").arg(&missing).output().expect("run emberc");
    let _ = fs::remove_dir_all(&dir);

    assert_eq!(cycle.status.code(), Some(1));
    let cycle_err = String::from_utf8_lossy(&cycle.stderr);
    assert!(cycle_err.contains("error[import]"), "stderr: {cycle_err}");
    assert!(cycle_err.contains("import cycle"), "stderr: {cycle_err}");

    assert_eq!(absent.status.code(), Some(1));
    let absent_err = String::from_utf8_lossy(&absent.stderr);
    assert!(absent_err.contains("error[import]"), "stderr: {absent_err}");
    assert!(absent_err.contains("cannot find module `nope`"), "stderr: {absent_err}");
}

#[test]
fn prints_version() {
    for flag in ["--version", "-V"] {
        let output = emberc().arg(flag).output().expect("run emberc");
        assert!(output.status.success(), "emberc {flag} failed");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            format!("emberc {}", env!("CARGO_PKG_VERSION"))
        );
    }
}

#[test]
fn colored_diagnostics_follow_ember_color() {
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
    let dir = temp_dir("color");
    let path = write_source(&dir, "moved.emb", source);

    let colored = emberc()
        .arg("check")
        .arg(&path)
        .env("EMBER_COLOR", "always")
        .output()
        .expect("run emberc");
    let plain = emberc()
        .arg("check")
        .arg(&path)
        .env_remove("EMBER_COLOR")
        .env_remove("NO_COLOR")
        .output()
        .expect("run emberc");
    let _ = fs::remove_dir_all(&dir);

    assert_eq!(colored.status.code(), Some(1));
    let colored_err = String::from_utf8_lossy(&colored.stderr);
    assert!(colored_err.contains("\x1b[1;31merror[ownership]\x1b[0m"), "stderr: {colored_err:?}");
    assert!(colored_err.contains("\x1b[36m--> "), "stderr: {colored_err:?}");
    assert!(colored_err.contains("moved.emb:9:19"), "stderr: {colored_err:?}");

    assert_eq!(plain.status.code(), Some(1));
    let plain_err = String::from_utf8_lossy(&plain.stderr);
    assert!(!plain_err.contains('\x1b'), "stderr: {plain_err:?}");
    assert!(plain_err.contains("error[ownership]"), "stderr: {plain_err:?}");
}
