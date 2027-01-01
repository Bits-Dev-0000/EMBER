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
fn runs_phase3_concurrency_features() {
    let dir = temp_dir("concurrency-phase3");
    let main = write_source(
        &dir,
        "main.emb",
        r#"
import std::sync
import std::task as task
import std::time

fn main() {
    let ch: Channel<Int> = channel_bounded(2)
    print(try_send(ch, 1))
    print(try_send(ch, 2))
    print(try_send(ch, 3))
    print(send_timeout(ch, 4, 10))
    print(recv(ch))
    print(send_timeout(ch, 4, 10))
    let got = recv_timeout(ch, 10)
    match got {
        Some(v) => { print(v) }
        None => { print(-1) }
    }
    let empty = recv_timeout(ch, 5)
    match empty {
        Some(v) => { print(v) }
        None => { print(-1) }
    }

    let worker = spawn(|| -> Int {
        while !is_cancelled() {
            time::sleep_ms(1)
        }
        return 7
    })
    time::sleep_ms(20)
    cancel(worker)
    print(await(worker))

    let slow = spawn(|| -> Int {
        time::sleep_ms(80)
        return 5
    })
    let timed = await_timeout(slow, 5)
    match timed {
        Some(v) => { print(v) }
        None => { print(-1) }
    }
    let fast = spawn(|| -> Int { return 9 })
    let done = await_timeout(fast, 500)
    match done {
        Some(v) => { print(v) }
        None => { print(-1) }
    }

    let out = channel()
    let bg = spawn(|| -> Int {
        send(out, 11)
        return 0
    })
    detach(bg)
    print(recv(out))

    let group = scope_new()
    let counter = sync::atomic_new(0)
    var i = 0
    while i < 4 {
        let t = spawn(|| -> Int {
            sync::atomic_add(counter, 1)
            return 0
        })
        scope_attach(group, t)
        i = i + 1
    }
    scope_wait(group)
    print(sync::atomic_load(counter))

    let g2 = task::group_new()
    let t2 = spawn(|| -> Int { return 3 })
    task::group_attach(g2, t2)
    task::group_wait(g2)

    let pool = task::pool_new(2)
    let jobs = sync::atomic_new(0)
    var j = 0
    while j < 20 {
        let job = || {
            sync::atomic_add(jobs, 1)
        }
        let ok = task::pool_submit(pool, job)
        j = j + 1
    }
    task::pool_wait(pool)
    print(sync::atomic_load(jobs))
    task::pool_shutdown(pool)

    let rw = sync::rwlock_new(10)
    sync::rwlock_set(rw, 20)
    print(sync::rwlock_add(rw, 5))
    let sem = sync::semaphore_new(1)
    print(sync::semaphore_try_acquire(sem))
    print(sync::semaphore_try_acquire(sem))
    sync::semaphore_release(sem)
    print(sync::semaphore_available(sem))
    let b = sync::barrier_new(2)
    let bt = spawn(|| -> Int {
        sync::barrier_wait(b)
        return 1
    })
    sync::barrier_wait(b)
    print(await(bt))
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
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "true\ntrue\nfalse\nfalse\n1\ntrue\n2\n4\n7\n-1\n9\n11\n4\n20\n25\ntrue\nfalse\n1\n1\n"
    );
}

#[test]
fn runs_concurrency_stress_program() {
    let dir = temp_dir("concurrency-stress");
    let main = write_source(
        &dir,
        "main.emb",
        r#"
import std::sync
import std::task as task

fn main() {
    let ch: Channel<Int> = channel_bounded(8)
    let count = sync::atomic_new(0)
    let group = scope_new()
    var p = 0
    while p < 4 {
        let t = spawn(|| -> Int {
            var i = 0
            while i < 50 {
                send(ch, 1)
                i = i + 1
            }
            return 0
        })
        scope_attach(group, t)
        p = p + 1
    }
    var sum = 0
    var r = 0
    while r < 200 {
        sum = sum + recv(ch)
        r = r + 1
    }
    scope_wait(group)
    print(sum)

    let pool = task::pool_new(4)
    var j = 0
    while j < 100 {
        let job = || {
            sync::atomic_add(count, 1)
        }
        let ok = task::pool_submit(pool, job)
        j = j + 1
    }
    task::pool_wait(pool)
    task::pool_shutdown(pool)
    print(sync::atomic_load(count))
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
    assert_eq!(String::from_utf8_lossy(&output.stdout), "200\n100\n");
}

#[test]
fn rejects_task_capture_and_task_clone() {
    let dir = temp_dir("task-errors");
    let capture = write_source(
        &dir,
        "capture.emb",
        r#"
fn main() {
    let t = spawn(|| -> Int { return 1 })
    let f = || -> Int {
        return await(t)
    }
    print(f())
}
"#,
    );
    let clone = write_source(
        &dir,
        "clone.emb",
        r#"
fn main() {
    let t = spawn(|| -> Int { return 1 })
    let u = clone(t)
    print(await(u))
}
"#,
    );
    let capture_out = emberc().arg("check").arg(&capture).output().expect("run emberc check");
    let clone_out = emberc().arg("check").arg(&clone).output().expect("run emberc check");
    let _ = fs::remove_dir_all(&dir);

    assert_eq!(capture_out.status.code(), Some(1));
    let capture_err = String::from_utf8_lossy(&capture_out.stderr);
    assert!(
        capture_err.contains("a `Task` value cannot be captured by a closure"),
        "stderr: {capture_err}"
    );

    assert_eq!(clone_out.status.code(), Some(1));
    let clone_err = String::from_utf8_lossy(&clone_out.stderr);
    assert!(clone_err.contains("cannot clone a `Task` value"), "stderr: {clone_err}");
}

#[test]
fn runs_new_literals_indexing_formatting_and_hashmap() {
    let dir = temp_dir("new-features");
    let main = write_source(
        &dir,
        "main.emb",
        r#"
import std::collections

struct Point {
    x: Int,
    y: Int,
}

fn main() {
    print(0xFF)
    print(1_000)
    print(1.5e2)
    print(7.5 % 2.0)
    print('a')
    let s = "héllo"
    print(s[1])
    print(s[99])
    print(len(s))

    let x = 3
    let y = 4
    let p = Point { x, y }
    print(p.x + p.y)

    match parse_int("42") {
        Some(n) => { print(n) }
        None => { print(-1) }
    }
    match parse_int("nope") {
        Some(n) => { print(n) }
        None => { print(-1) }
    }
    match parse_float("2.5") {
        Some(v) => { print(format_float(v, 2)) }
        None => { print("bad") }
    }
    print(str(12) + "!")

    let m = collections::hashmap_new()
    collections::hashmap_set(m, "b", "2")
    collections::hashmap_set(m, "a", "1")
    print(collections::hashmap_len(m))
    print(collections::hashmap_contains(m, "a"))
    match collections::hashmap_get(m, "b") {
        Some(v) => { print(v) }
        None => { print("none") }
    }
    let keys = collections::hashmap_keys(m)
    print(keys[0] + keys[1])
    match collections::hashmap_remove(m, "a") {
        Some(v) => { print(v) }
        None => { print("none") }
    }
    print(collections::hashmap_len(m))
    collections::hashmap_clear(m)
    print(collections::hashmap_len(m))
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
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "255\n1000\n150\n1.5\na\né\n\n5\n7\n42\n-1\n2.50\n12!\n2\ntrue\n2\nab\n1\n1\n0\n"
    );
}

#[test]
fn runs_collections_array_helpers() {
    let dir = temp_dir("array-helpers");
    let main = write_source(
        &dir,
        "main.emb",
        r#"
import std::collections

fn main() {
    let nums = [3, 1, 2]
    let sorted = collections::vec_sort(nums)
    print(sorted[0])
    print(sorted[1])
    print(sorted[2])
    print(collections::vec_contains(clone(sorted), 2))

    let inserted = collections::vec_insert(clone(sorted), 1, 9)
    print(inserted[0])
    print(inserted[1])
    print(inserted[2])
    let removed = collections::vec_remove(inserted, 1)
    print(len(removed))

    let sliced = collections::vec_slice(clone(removed), 1, 3)
    print(sliced[0])
    print(sliced[1])
    match collections::vec_pop(sliced) {
        Some(v) => { print(v) }
        None => { print(-1) }
    }

    let doubled = collections::vec_map(clone(removed), |n: Int| -> Int { return n * 2 })
    print(doubled[2])
    let evens = collections::vec_filter(clone(removed), |n: Int| -> Bool { return n % 2 == 0 })
    print(len(evens))
    print(evens[0])

    let words = collections::vec_sort(["b", "a", "c"])
    print(words[0] + words[1] + words[2])
    let reversed = collections::vec_reverse(removed)
    print(reversed[0])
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
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "1\n2\n3\ntrue\n1\n9\n2\n3\n2\n3\n3\n6\n1\n2\nabc\n3\n"
    );
}

#[test]
fn rejects_non_exhaustive_match() {
    let dir = temp_dir("match-error");
    let main = write_source(
        &dir,
        "main.emb",
        r#"
enum Color {
    Red,
    Blue,
}

fn name(c: Color) -> String {
    match c {
        Red => { return "red" }
    }
    return "none"
}

fn main() {
    print(name(Red))
}
"#,
    );
    let output = emberc().arg("check").arg(&main).output().expect("run emberc check");
    let _ = fs::remove_dir_all(&dir);

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("non-exhaustive `match`"), "stderr: {stderr}");
    assert!(stderr.contains("`Color::Blue`"), "stderr: {stderr}");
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
