// Runtime support compiled into every generated Ember program as
// `mod __ember_runtime`. Kept dependency-free so generated code compiles with
// a bare `rustc` invocation.

use std::cmp::Ordering;
use std::fmt::{self, Debug, Display};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

/// The `print` builtin: prints one value followed by a newline.
pub fn print<T: Display>(value: T) {
    println!("{value}");
}

/// The `print_debug` builtin: prints a value's debug form.
pub fn print_debug<T: Debug>(value: T) {
    println!("{value:?}");
}

/// The `len` builtin: length of a string (in characters) or array.
pub fn len<T: EmberLen + ?Sized>(value: &T) -> i64 {
    value.ember_len()
}

pub trait EmberLen {
    fn ember_len(&self) -> i64;
}

impl EmberLen for String {
    fn ember_len(&self) -> i64 {
        self.chars().count() as i64
    }
}

impl EmberLen for str {
    fn ember_len(&self) -> i64 {
        self.chars().count() as i64
    }
}

impl<T> EmberLen for Vec<T> {
    fn ember_len(&self) -> i64 {
        self.len() as i64
    }
}

/// The `push` builtin: appends one element to an array.
pub fn push<T>(values: &mut Vec<T>, value: T) {
    values.push(value);
}

/// The `str` builtin: turns a printable value into a string.
pub fn to_str<T: Display>(value: &T) -> String {
    format!("{value}")
}

/// The `assert` builtin: panics when the condition is false.
pub fn assert_cond(cond: bool, message: Option<&str>) {
    if !cond {
        match message {
            Some(m) => panic!("{m}"),
            None => panic!("assertion failed"),
        }
    }
}

/// Handle to a spawned task. Non-Copy in Ember; `join` consumes it.
pub struct Task<T> {
    inner: Option<JoinHandle<T>>,
}

impl<T> fmt::Debug for Task<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Task")
    }
}

// Derived structs/enums may hold a Task field and still ask for these traits.
// shortcut: tasks have no equality or clone semantics, so equality is always
// false and cloning panics; revisit if Task fields need structural derives.
impl<T> PartialEq for Task<T> {
    fn eq(&self, _other: &Self) -> bool {
        false
    }
}

impl<T> PartialOrd for Task<T> {
    fn partial_cmp(&self, _other: &Self) -> Option<Ordering> {
        None
    }
}

impl<T> Clone for Task<T> {
    fn clone(&self) -> Self {
        panic!("Task values cannot be cloned")
    }
}

/// The `spawn` builtin: runs `f` on another thread.
pub fn spawn<F, T>(f: F) -> Task<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    Task { inner: Some(thread::spawn(f)) }
}

/// The `await` builtin: waits for a task and returns its result.
pub fn join<T>(mut task: Task<T>) -> T {
    task.inner
        .take()
        .expect("task already awaited")
        .join()
        .expect("spawned task panicked")
}

/// A multi-producer-ish channel handle. Cloning shares the same channel.
pub struct Channel<T> {
    tx: Arc<Mutex<mpsc::Sender<T>>>,
    rx: Arc<Mutex<mpsc::Receiver<T>>>,
    closed: Arc<AtomicBool>,
}

impl<T> Clone for Channel<T> {
    fn clone(&self) -> Self {
        Self {
            tx: Arc::clone(&self.tx),
            rx: Arc::clone(&self.rx),
            closed: Arc::clone(&self.closed),
        }
    }
}

impl<T> fmt::Debug for Channel<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Channel")
    }
}

impl<T> PartialEq for Channel<T> {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.tx, &other.tx) && Arc::ptr_eq(&self.rx, &other.rx)
    }
}

impl<T> PartialOrd for Channel<T> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        if self == other {
            Some(Ordering::Equal)
        } else {
            None
        }
    }
}

/// The `channel` builtin: creates a fresh channel.
pub fn channel<T>() -> Channel<T> {
    let (tx, rx) = mpsc::channel();
    Channel {
        tx: Arc::new(Mutex::new(tx)),
        rx: Arc::new(Mutex::new(rx)),
        closed: Arc::new(AtomicBool::new(false)),
    }
}

/// The `close` builtin: marks the channel closed. Later `send` panics; `recv`
/// drains values that are already queued, then panics.
pub fn close<T>(channel: &Channel<T>) {
    channel.closed.store(true, AtomicOrdering::SeqCst);
}

/// The `send` builtin: sends one value into the channel.
pub fn send<T>(channel: &Channel<T>, value: T) {
    if channel.closed.load(AtomicOrdering::SeqCst) {
        panic!("channel closed");
    }
    let tx = channel.tx.lock().unwrap();
    tx.send(value).expect("channel closed");
}

/// The `recv` builtin: waits for and returns the next value from the channel.
pub fn recv<T>(channel: &Channel<T>) -> T {
    let rx = channel.rx.lock().unwrap();
    if channel.closed.load(AtomicOrdering::SeqCst) {
        return rx.try_recv().expect("channel closed");
    }
    rx.recv().expect("channel closed")
}

// ---------------------------------------------------------------------------
// Standard-library runtime (`std::*` modules)
// ---------------------------------------------------------------------------

use std::collections::HashMap;
use std::net::{TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::process::Command;
use std::sync::atomic::{AtomicI64, Ordering as SeqOrd};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

enum Handle {
    Mutex(Arc<Mutex<i64>>),
    AtomicI64(Arc<AtomicI64>),
    AtomicBool(Arc<AtomicBool>),
    TcpStream(Arc<TcpStream>),
    TcpListener(Arc<TcpListener>),
    UdpSocket(Arc<UdpSocket>),
}

fn get_tcp_stream(id: i64) -> Result<Arc<TcpStream>, String> {
    let map = handles().lock().unwrap_or_else(|e| e.into_inner());
    match map.get(&id) {
        Some(Handle::TcpStream(s)) => Ok(Arc::clone(s)),
        _ => Err(format!("invalid TCP handle {id}")),
    }
}

fn get_tcp_listener(id: i64) -> Result<Arc<TcpListener>, String> {
    let map = handles().lock().unwrap_or_else(|e| e.into_inner());
    match map.get(&id) {
        Some(Handle::TcpListener(l)) => Ok(Arc::clone(l)),
        _ => Err(format!("invalid TCP listener handle {id}")),
    }
}

fn get_udp_socket(id: i64) -> Result<Arc<UdpSocket>, String> {
    let map = handles().lock().unwrap_or_else(|e| e.into_inner());
    match map.get(&id) {
        Some(Handle::UdpSocket(s)) => Ok(Arc::clone(s)),
        _ => Err(format!("invalid UDP handle {id}")),
    }
}

fn handles() -> &'static Mutex<HashMap<i64, Handle>> {
    static H: OnceLock<Mutex<HashMap<i64, Handle>>> = OnceLock::new();
    H.get_or_init(|| Mutex::new(HashMap::new()))
}

fn next_handle() -> i64 {
    static N: AtomicI64 = AtomicI64::new(1);
    N.fetch_add(1, SeqOrd::SeqCst)
}

fn insert_handle(handle: Handle) -> i64 {
    let id = next_handle();
    handles().lock().unwrap_or_else(|e| e.into_inner()).insert(id, handle);
    id
}

fn remove_handle(id: i64) {
    handles().lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
}

// ----- std::fs -------------------------------------------------------------

pub fn std_fs_read(path: &str) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| e.to_string())
}

pub fn std_fs_write(path: &str, content: &str) -> Result<i64, String> {
    std::fs::write(path, content)
        .map(|_| content.len() as i64)
        .map_err(|e| e.to_string())
}

pub fn std_fs_append(path: &str, content: &str) -> Result<i64, String> {
    use std::io::Write;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut f| {
            f.write_all(content.as_bytes())?;
            Ok(content.len() as i64)
        })
        .map_err(|e| e.to_string())
}

pub fn std_fs_delete(path: &str) -> Result<bool, String> {
    std::fs::remove_file(path).map(|_| true).map_err(|e| e.to_string())
}

pub fn std_fs_exists(path: &str) -> bool {
    std::path::Path::new(path).exists()
}

pub fn std_fs_is_dir(path: &str) -> bool {
    std::path::Path::new(path).is_dir()
}

pub fn std_fs_is_file(path: &str) -> bool {
    std::path::Path::new(path).is_file()
}

pub fn std_fs_create_dir(path: &str) -> Result<bool, String> {
    std::fs::create_dir(path).map(|_| true).map_err(|e| e.to_string())
}

pub fn std_fs_create_dir_all(path: &str) -> Result<bool, String> {
    std::fs::create_dir_all(path).map(|_| true).map_err(|e| e.to_string())
}

pub fn std_fs_remove_dir(path: &str) -> Result<bool, String> {
    std::fs::remove_dir(path).map(|_| true).map_err(|e| e.to_string())
}

pub fn std_fs_remove_dir_all(path: &str) -> Result<bool, String> {
    std::fs::remove_dir_all(path).map(|_| true).map_err(|e| e.to_string())
}

pub fn std_fs_list_dir(path: &str) -> Result<Vec<String>, String> {
    let entries = std::fs::read_dir(path).map_err(|e| e.to_string())?;
    let mut names: Vec<String> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        names.push(entry.file_name().to_string_lossy().to_string());
    }
    names.sort();
    Ok(names)
}

pub fn std_fs_copy_file(from: &str, to: &str) -> Result<bool, String> {
    std::fs::copy(from, to).map(|_| true).map_err(|e| e.to_string())
}

pub fn std_fs_rename(from: &str, to: &str) -> Result<bool, String> {
    std::fs::rename(from, to).map(|_| true).map_err(|e| e.to_string())
}

// ----- std::io -------------------------------------------------------------

pub fn std_io_read_line() -> Option<String> {
    use std::io::Write as _;
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    match std::io::stdin().read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => {
            while line.ends_with('\n') || line.ends_with('\r') {
                line.pop();
            }
            Some(line)
        }
    }
}

pub fn std_io_read_all() -> String {
    use std::io::Read as _;
    let mut text = String::new();
    let _ = std::io::stdin().read_to_string(&mut text);
    text
}

pub fn std_io_write(text: &str) {
    use std::io::Write as _;
    print!("{text}");
    let _ = std::io::stdout().flush();
}

pub fn std_io_writeln(text: &str) {
    println!("{text}");
}

pub fn std_io_eprintln(text: &str) {
    eprintln!("{text}");
}

// ----- std::string ---------------------------------------------------------

pub fn std_str_contains(s: &str, sub: &str) -> bool {
    s.contains(sub)
}

pub fn std_str_starts_with(s: &str, prefix: &str) -> bool {
    s.starts_with(prefix)
}

pub fn std_str_ends_with(s: &str, suffix: &str) -> bool {
    s.ends_with(suffix)
}

pub fn std_str_split(s: &str, sep: &str) -> Vec<String> {
    if sep.is_empty() {
        return s.chars().map(|c| c.to_string()).collect();
    }
    s.split(sep).map(|p| p.to_string()).collect()
}

pub fn std_str_join(parts: &[String], sep: &str) -> String {
    parts.join(sep)
}

pub fn std_str_replace(s: &str, from: &str, to: &str) -> String {
    s.replace(from, to)
}

pub fn std_str_trim(s: &str) -> String {
    s.trim().to_string()
}

pub fn std_str_upper(s: &str) -> String {
    s.to_uppercase()
}

pub fn std_str_lower(s: &str) -> String {
    s.to_lowercase()
}

pub fn std_str_index_of(s: &str, sub: &str) -> i64 {
    match s.find(sub) {
        Some(byte_pos) => s[..byte_pos].chars().count() as i64,
        None => -1,
    }
}

pub fn std_str_substring(s: &str, start: i64, end: i64) -> String {
    let chars: Vec<char> = s.chars().collect();
    let len = chars.len() as i64;
    let a = start.max(0).min(len) as usize;
    let b = end.max(start.max(0)).min(len) as usize;
    if a >= b {
        return String::new();
    }
    chars[a..b].iter().collect()
}

pub fn std_str_char_at(s: &str, index: i64) -> String {
    if index < 0 {
        return String::new();
    }
    s.chars().nth(index as usize).map(|c| c.to_string()).unwrap_or_default()
}

pub fn std_str_chars(s: &str) -> Vec<String> {
    s.chars().map(|c| c.to_string()).collect()
}

pub fn std_str_repeat(s: &str, times: i64) -> String {
    if times <= 0 {
        return String::new();
    }
    s.repeat(times as usize)
}

pub fn std_str_format(template: &str, args: &[String]) -> String {
    let mut out = String::new();
    let mut rest = template;
    let mut index = 0usize;
    while let Some(pos) = rest.find("{}") {
        out.push_str(&rest[..pos]);
        if index < args.len() {
            out.push_str(&args[index]);
            index += 1;
        }
        rest = &rest[pos + 2..];
    }
    out.push_str(rest);
    out
}

// ----- std::env ------------------------------------------------------------

pub fn std_env_get(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

pub fn std_env_set(name: &str, value: &str) {
    std::env::set_var(name, value);
}

pub fn std_env_remove(name: &str) {
    std::env::remove_var(name);
}

pub fn std_env_vars() -> Vec<String> {
    let mut vars: Vec<String> = std::env::vars().map(|(k, v)| format!("{k}={v}")).collect();
    vars.sort();
    vars
}

pub fn std_env_args() -> Vec<String> {
    std::env::args().collect()
}

pub fn std_env_exit(code: i64) {
    std::process::exit(code as i32);
}

pub fn std_env_cwd() -> String {
    std::env::current_dir()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default()
}

pub fn std_env_set_cwd(path: &str) -> Result<bool, String> {
    std::env::set_current_dir(path).map(|_| true).map_err(|e| e.to_string())
}

// ----- std::time -----------------------------------------------------------

pub fn std_time_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn std_time_now_ns() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as i64)
        .unwrap_or(0)
}

fn monotonic_start() -> &'static Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now)
}

pub fn std_time_monotonic_ms() -> i64 {
    monotonic_start().elapsed().as_millis() as i64
}

pub fn std_time_sleep_ms(ms: i64) {
    if ms > 0 {
        thread::sleep(Duration::from_millis(ms as u64));
    }
}

// ----- std::process --------------------------------------------------------

pub fn std_process_run(command: &str, args: &[String]) -> Result<i64, String> {
    match Command::new(command).args(args).status() {
        Ok(status) => Ok(status.code().unwrap_or(-1) as i64),
        Err(e) => Err(e.to_string()),
    }
}

pub fn std_process_output(command: &str, args: &[String]) -> Result<String, String> {
    match Command::new(command).args(args).output() {
        Ok(out) if out.status.success() => Ok(String::from_utf8_lossy(&out.stdout).to_string()),
        Ok(out) => Err(format!(
            "command failed with status {:?}: {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr).trim()
        )),
        Err(e) => Err(e.to_string()),
    }
}

pub fn std_process_pid() -> i64 {
    std::process::id() as i64
}

// ----- std::net ------------------------------------------------------------

pub fn std_net_tcp_listen(addr: &str) -> Result<i64, String> {
    TcpListener::bind(addr)
        .map(|l| insert_handle(Handle::TcpListener(Arc::new(l))))
        .map_err(|e| e.to_string())
}

pub fn std_net_tcp_accept(listener: i64) -> Option<i64> {
    let l = get_tcp_listener(listener).ok()?;
    l.accept().ok().map(|(s, _)| insert_handle(Handle::TcpStream(Arc::new(s))))
}

pub fn std_net_tcp_connect(addr: &str) -> Result<i64, String> {
    TcpStream::connect(addr)
        .map(|s| insert_handle(Handle::TcpStream(Arc::new(s))))
        .map_err(|e| e.to_string())
}

pub fn std_net_tcp_send(conn: i64, data: &str) -> Result<i64, String> {
    use std::io::Write;
    let stream = get_tcp_stream(conn)?;
    let mut s = stream.as_ref();
    s.write_all(data.as_bytes())
        .map(|_| data.len() as i64)
        .map_err(|e| e.to_string())
}

pub fn std_net_tcp_recv(conn: i64, max_bytes: i64) -> Result<String, String> {
    use std::io::Read;
    let limit = max_bytes.max(1).min(1_048_576) as usize;
    let mut buf = vec![0u8; limit];
    let stream = get_tcp_stream(conn)?;
    let mut s = stream.as_ref();
    s.read(&mut buf)
        .map(|n| String::from_utf8_lossy(&buf[..n]).to_string())
        .map_err(|e| e.to_string())
}

pub fn std_net_tcp_close(conn: i64) {
    remove_handle(conn);
}

pub fn std_net_tcp_addr(conn: i64) -> String {
    match get_tcp_stream(conn) {
        Ok(s) => s.peer_addr().map(|a| a.to_string()).unwrap_or_default(),
        Err(_) => String::new(),
    }
}

pub fn std_net_udp_bind(addr: &str) -> Result<i64, String> {
    UdpSocket::bind(addr)
        .map(|s| insert_handle(Handle::UdpSocket(Arc::new(s))))
        .map_err(|e| e.to_string())
}

pub fn std_net_udp_send(socket: i64, addr: &str, data: &str) -> Result<i64, String> {
    let s = get_udp_socket(socket)?;
    s.send_to(data.as_bytes(), addr)
        .map(|n| n as i64)
        .map_err(|e| e.to_string())
}

pub fn std_net_udp_recv(socket: i64, max_bytes: i64) -> Result<String, String> {
    let limit = max_bytes.max(1).min(65_507) as usize;
    let mut buf = vec![0u8; limit];
    let s = get_udp_socket(socket)?;
    s.recv_from(&mut buf)
        .map(|(n, _)| String::from_utf8_lossy(&buf[..n]).to_string())
        .map_err(|e| e.to_string())
}

pub fn std_net_udp_close(socket: i64) {
    remove_handle(socket);
}

pub fn std_net_resolve(host: &str) -> Result<String, String> {
    match (host, 0u16).to_socket_addrs() {
        Ok(mut addrs) => addrs
            .next()
            .map(|a| a.ip().to_string())
            .ok_or_else(|| format!("cannot resolve `{host}`")),
        Err(e) => Err(e.to_string()),
    }
}

// ----- std::sync -----------------------------------------------------------

pub fn std_sync_mutex_new(value: i64) -> i64 {
    insert_handle(Handle::Mutex(Arc::new(Mutex::new(value))))
}

pub fn std_sync_mutex_get(handle: i64) -> i64 {
    let map = handles().lock().unwrap_or_else(|e| e.into_inner());
    match map.get(&handle) {
        Some(Handle::Mutex(m)) => *m.lock().unwrap_or_else(|e| e.into_inner()),
        _ => panic!("invalid mutex handle {handle}"),
    }
}

pub fn std_sync_mutex_set(handle: i64, value: i64) {
    let map = handles().lock().unwrap_or_else(|e| e.into_inner());
    match map.get(&handle) {
        Some(Handle::Mutex(m)) => *m.lock().unwrap_or_else(|e| e.into_inner()) = value,
        _ => panic!("invalid mutex handle {handle}"),
    }
}

pub fn std_sync_mutex_add(handle: i64, delta: i64) -> i64 {
    let map = handles().lock().unwrap_or_else(|e| e.into_inner());
    match map.get(&handle) {
        Some(Handle::Mutex(m)) => {
            let mut guard = m.lock().unwrap_or_else(|e| e.into_inner());
            *guard += delta;
            *guard
        }
        _ => panic!("invalid mutex handle {handle}"),
    }
}

pub fn std_sync_atomic_new(value: i64) -> i64 {
    insert_handle(Handle::AtomicI64(Arc::new(AtomicI64::new(value))))
}

pub fn std_sync_atomic_load(handle: i64) -> i64 {
    let map = handles().lock().unwrap_or_else(|e| e.into_inner());
    match map.get(&handle) {
        Some(Handle::AtomicI64(a)) => a.load(SeqOrd::SeqCst),
        _ => panic!("invalid atomic handle {handle}"),
    }
}

pub fn std_sync_atomic_store(handle: i64, value: i64) {
    let map = handles().lock().unwrap_or_else(|e| e.into_inner());
    match map.get(&handle) {
        Some(Handle::AtomicI64(a)) => a.store(value, SeqOrd::SeqCst),
        _ => panic!("invalid atomic handle {handle}"),
    }
}

pub fn std_sync_atomic_add(handle: i64, delta: i64) -> i64 {
    let map = handles().lock().unwrap_or_else(|e| e.into_inner());
    match map.get(&handle) {
        Some(Handle::AtomicI64(a)) => a.fetch_add(delta, SeqOrd::SeqCst) + delta,
        _ => panic!("invalid atomic handle {handle}"),
    }
}

pub fn std_sync_atomic_sub(handle: i64, delta: i64) -> i64 {
    let map = handles().lock().unwrap_or_else(|e| e.into_inner());
    match map.get(&handle) {
        Some(Handle::AtomicI64(a)) => a.fetch_sub(delta, SeqOrd::SeqCst) - delta,
        _ => panic!("invalid atomic handle {handle}"),
    }
}

pub fn std_sync_atomic_cas(handle: i64, expected: i64, new_value: i64) -> bool {
    let map = handles().lock().unwrap_or_else(|e| e.into_inner());
    match map.get(&handle) {
        Some(Handle::AtomicI64(a)) => {
            a.compare_exchange(expected, new_value, SeqOrd::SeqCst, SeqOrd::SeqCst).is_ok()
        }
        _ => panic!("invalid atomic handle {handle}"),
    }
}

pub fn std_sync_atomic_bool_new(value: bool) -> i64 {
    insert_handle(Handle::AtomicBool(Arc::new(AtomicBool::new(value))))
}

pub fn std_sync_atomic_bool_load(handle: i64) -> bool {
    let map = handles().lock().unwrap_or_else(|e| e.into_inner());
    match map.get(&handle) {
        Some(Handle::AtomicBool(a)) => a.load(SeqOrd::SeqCst),
        _ => panic!("invalid atomic handle {handle}"),
    }
}

pub fn std_sync_atomic_bool_store(handle: i64, value: bool) {
    let map = handles().lock().unwrap_or_else(|e| e.into_inner());
    match map.get(&handle) {
        Some(Handle::AtomicBool(a)) => a.store(value, SeqOrd::SeqCst),
        _ => panic!("invalid atomic handle {handle}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn print_accepts_every_ember_value_type() {
        let _: fn(i64) = print::<i64>;
        let _: fn(f64) = print::<f64>;
        let _: fn(bool) = print::<bool>;
        let _: fn(String) = print::<String>;
    }

    #[test]
    fn collections_threads_and_channels_work() {
        let mut xs = vec![1i64, 2];
        push(&mut xs, 3);
        assert_eq!(len(&xs), 3);
        assert_eq!(len(&String::from("héllo")), 5);

        let ch = channel::<i64>();
        send(&ch, 5);
        let sender = ch.clone();
        let task = spawn(move || {
            send(&sender, 21);
            2i64
        });
        assert_eq!(recv(&ch), 5);
        assert_eq!(recv(&ch), 21);
        assert_eq!(join(task), 2);
    }
}
