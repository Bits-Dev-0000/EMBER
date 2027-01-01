// Runtime support compiled into every generated Ember program as
// `mod __ember_runtime`. Kept dependency-free so generated code compiles with
// a bare `rustc` invocation.

use std::any::Any;
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::VecDeque;
use std::fmt::{self, Debug, Display};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::{Arc, Condvar, Mutex};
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

/// The `parse_int` builtin: parses decimal or `0x` hex text as an `Int`.
pub fn parse_int(value: &str) -> Option<i64> {
    let text = value.trim();
    if text.is_empty() {
        return None;
    }
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        return i64::from_str_radix(hex, 16).ok();
    }
    text.parse::<i64>().ok()
}

/// The `parse_float` builtin: parses text as a `Float`.
pub fn parse_float(value: &str) -> Option<f64> {
    value.trim().parse::<f64>().ok()
}

/// The `format_float` builtin: formats a `Float` with a fixed number of decimals.
pub fn format_float(value: f64, decimals: i64) -> String {
    let places = decimals.max(0).min(15) as usize;
    format!("{:.*}", places, value)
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

enum TaskSlot {
    Empty,
    Value(Box<dyn Any + Send>),
    Panicked,
    Taken,
}

struct TaskState {
    cancel: Arc<AtomicBool>,
    slot: Mutex<TaskSlot>,
    cv: Condvar,
    finished: AtomicBool,
}

thread_local! {
    static CURRENT_CANCEL: RefCell<Option<Arc<AtomicBool>>> = RefCell::new(None);
}

/// Handle to a spawned task. Non-Copy in Ember; `await` consumes it.
pub struct Task<T> {
    state: Arc<TaskState>,
    _marker: std::marker::PhantomData<fn() -> T>,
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

/// The `spawn` builtin: runs `f` on another thread with its own result slot
/// and cancellation flag.
pub fn spawn<F, T>(f: F) -> Task<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let cancel = Arc::new(AtomicBool::new(false));
    let state = Arc::new(TaskState {
        cancel: Arc::clone(&cancel),
        slot: Mutex::new(TaskSlot::Empty),
        cv: Condvar::new(),
        finished: AtomicBool::new(false),
    });
    let worker_state = Arc::clone(&state);
    thread::spawn(move || {
        let prev = CURRENT_CANCEL.with(|c| c.borrow_mut().replace(Arc::clone(&cancel)));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        CURRENT_CANCEL.with(|c| {
            *c.borrow_mut() = prev;
        });
        let outcome = match result {
            Ok(value) => TaskSlot::Value(Box::new(value)),
            Err(_) => TaskSlot::Panicked,
        };
        let mut slot = worker_state.slot.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(*slot, TaskSlot::Empty) {
            *slot = outcome;
        }
        worker_state.finished.store(true, AtomicOrdering::SeqCst);
        worker_state.cv.notify_all();
    });
    Task { state, _marker: std::marker::PhantomData }
}

fn take_task_result<T: 'static>(slot: TaskSlot) -> T {
    match slot {
        TaskSlot::Value(value) => *value.downcast::<T>().expect("task result type mismatch"),
        TaskSlot::Panicked => panic!("spawned task panicked"),
        TaskSlot::Taken | TaskSlot::Empty => panic!("task already awaited"),
    }
}

/// The `await` builtin: waits for a task and returns its result.
pub fn join<T: 'static>(task: Task<T>) -> T {
    let mut slot = task.state.slot.lock().unwrap_or_else(|e| e.into_inner());
    while matches!(*slot, TaskSlot::Empty) {
        slot = task.state.cv.wait(slot).unwrap_or_else(|e| e.into_inner());
    }
    let outcome = std::mem::replace(&mut *slot, TaskSlot::Taken);
    drop(slot);
    take_task_result(outcome)
}

/// The `await_timeout` builtin: waits up to `ms` milliseconds for a task.
/// Returns `None` on timeout; the task keeps running in the background.
pub fn join_timeout<T: 'static>(task: Task<T>, ms: i64) -> Option<T> {
    let wait = std::time::Duration::from_millis(ms.max(0) as u64);
    let start = std::time::Instant::now();
    let mut slot = task.state.slot.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if !matches!(*slot, TaskSlot::Empty) {
            break;
        }
        let elapsed = start.elapsed();
        if elapsed >= wait {
            return None;
        }
        let (guard, _) = task
            .state
            .cv
            .wait_timeout(slot, wait - elapsed)
            .unwrap_or_else(|e| e.into_inner());
        slot = guard;
    }
    let outcome = std::mem::replace(&mut *slot, TaskSlot::Taken);
    drop(slot);
    Some(take_task_result(outcome))
}

/// The `cancel` builtin: asks a task to stop. The task checks the request
/// with `is_cancelled()` and returns early when it sees it.
pub fn cancel<T>(task: &Task<T>) {
    task.state.cancel.store(true, AtomicOrdering::SeqCst);
}

/// The `is_cancelled` builtin: true when the current task was asked to stop.
pub fn is_cancelled() -> bool {
    CURRENT_CANCEL.with(|c| {
        c.borrow()
            .as_ref()
            .map(|flag| flag.load(AtomicOrdering::SeqCst))
            .unwrap_or(false)
    })
}

/// The `is_finished` builtin: true after a task has completed.
pub fn is_finished<T>(task: &Task<T>) -> bool {
    task.state.finished.load(AtomicOrdering::SeqCst)
}

/// The `detach` builtin: drops the handle and lets the task finish in the
/// background without awaiting it.
pub fn detach<T>(task: Task<T>) {
    drop(task);
}

/// Shared state of a structured-concurrency scope.
struct ScopeState {
    cancel: Arc<AtomicBool>,
    cancels: Mutex<Vec<Arc<AtomicBool>>>,
    waiters: Mutex<Vec<Box<dyn FnOnce() + Send>>>,
}

fn wait_task_state(state: &Arc<TaskState>) {
    let mut slot = state.slot.lock().unwrap_or_else(|e| e.into_inner());
    while matches!(*slot, TaskSlot::Empty) {
        slot = state.cv.wait(slot).unwrap_or_else(|e| e.into_inner());
    }
    let outcome = std::mem::replace(&mut *slot, TaskSlot::Taken);
    drop(slot);
    match outcome {
        TaskSlot::Value(_) => {}
        _ => panic!("spawned task panicked"),
    }
}

/// The `scope_new` builtin: creates a structured-concurrency scope handle.
pub fn task_scope_new() -> i64 {
    insert_handle(Handle::Scope(Arc::new(ScopeState {
        cancel: Arc::new(AtomicBool::new(false)),
        cancels: Mutex::new(Vec::new()),
        waiters: Mutex::new(Vec::new()),
    })))
}

/// The `scope_attach` builtin: adds a task to a scope. The scope waits for it
/// on `scope_wait` and cancels it on `scope_cancel`.
pub fn task_scope_attach<T: 'static>(scope: i64, task: Task<T>) {
    let state = get_scope(scope);
    if state.cancel.load(AtomicOrdering::SeqCst) {
        task.state.cancel.store(true, AtomicOrdering::SeqCst);
    }
    state
        .cancels
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Arc::clone(&task.state.cancel));
    let task_state = Arc::clone(&task.state);
    state
        .waiters
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Box::new(move || wait_task_state(&task_state)));
}

/// The `scope_wait` builtin: waits for every task attached to the scope.
pub fn task_scope_wait(scope: i64) {
    let state = get_scope(scope);
    let waiters: Vec<Box<dyn FnOnce() + Send>> = {
        let mut guard = state.waiters.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *guard)
    };
    let mut panicked = false;
    for waiter in waiters {
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(waiter)).is_err() {
            panicked = true;
        }
    }
    if panicked {
        panic!("spawned task panicked");
    }
}

/// The `scope_cancel` builtin: asks every attached task to stop.
pub fn task_scope_cancel(scope: i64) {
    let state = get_scope(scope);
    state.cancel.store(true, AtomicOrdering::SeqCst);
    let flags = state.cancels.lock().unwrap_or_else(|e| e.into_inner());
    for flag in flags.iter() {
        flag.store(true, AtomicOrdering::SeqCst);
    }
}

struct ChanState<T> {
    items: VecDeque<T>,
    capacity: Option<usize>,
    closed: bool,
}

struct ChannelInner<T> {
    state: Mutex<ChanState<T>>,
    not_empty: Condvar,
    not_full: Condvar,
}

/// A multi-producer, multi-consumer channel handle. Cloning shares it.
pub struct Channel<T> {
    inner: Arc<ChannelInner<T>>,
}

impl<T> Clone for Channel<T> {
    fn clone(&self) -> Self {
        Self { inner: Arc::clone(&self.inner) }
    }
}

impl<T> fmt::Debug for Channel<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Channel")
    }
}

impl<T> PartialEq for Channel<T> {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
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

fn new_channel<T>(capacity: Option<usize>) -> Channel<T> {
    Channel {
        inner: Arc::new(ChannelInner {
            state: Mutex::new(ChanState { items: VecDeque::new(), capacity, closed: false }),
            not_empty: Condvar::new(),
            not_full: Condvar::new(),
        }),
    }
}

/// The `channel` builtin: creates a fresh unbounded channel.
pub fn channel<T>() -> Channel<T> {
    new_channel(None)
}

/// The `channel_bounded` builtin: creates a channel that holds at most
/// `capacity` values. Senders wait while the buffer is full.
pub fn channel_bounded<T>(capacity: i64) -> Channel<T> {
    if capacity <= 0 {
        panic!("channel capacity must be at least 1");
    }
    new_channel(Some(capacity as usize))
}

/// The `close` builtin: marks the channel closed. Later `send` panics; `recv`
/// drains values that are already queued, then panics.
pub fn close<T>(channel: &Channel<T>) {
    let mut state = channel.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    state.closed = true;
    channel.inner.not_empty.notify_all();
    channel.inner.not_full.notify_all();
}

/// The `send` builtin: sends one value into the channel, waiting for space
/// when the channel is bounded and full.
pub fn send<T>(channel: &Channel<T>, value: T) {
    let mut state = channel.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if state.closed {
            panic!("channel closed");
        }
        if state.capacity.map_or(true, |cap| state.items.len() < cap) {
            state.items.push_back(value);
            channel.inner.not_empty.notify_one();
            return;
        }
        state = channel
            .inner
            .not_full
            .wait(state)
            .unwrap_or_else(|e| e.into_inner());
    }
}

/// The `try_send` builtin: sends without waiting. Returns false when the
/// channel is full or closed.
pub fn try_send<T>(channel: &Channel<T>, value: T) -> bool {
    let mut state = channel.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if state.closed {
        return false;
    }
    if state.capacity.map_or(false, |cap| state.items.len() >= cap) {
        return false;
    }
    state.items.push_back(value);
    channel.inner.not_empty.notify_one();
    true
}

/// The `send_timeout` builtin: waits up to `ms` milliseconds for space.
/// Returns false on timeout or when the channel is closed.
pub fn send_timeout<T>(channel: &Channel<T>, value: T, ms: i64) -> bool {
    let wait = std::time::Duration::from_millis(ms.max(0) as u64);
    let start = std::time::Instant::now();
    let mut state = channel.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if state.closed {
            return false;
        }
        if state.capacity.map_or(true, |cap| state.items.len() < cap) {
            state.items.push_back(value);
            channel.inner.not_empty.notify_one();
            return true;
        }
        let elapsed = start.elapsed();
        if elapsed >= wait {
            return false;
        }
        let (guard, _) = channel
            .inner
            .not_full
            .wait_timeout(state, wait - elapsed)
            .unwrap_or_else(|e| e.into_inner());
        state = guard;
    }
}

/// The `recv` builtin: waits for and returns the next value from the channel.
pub fn recv<T>(channel: &Channel<T>) -> T {
    let mut state = channel.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if let Some(value) = state.items.pop_front() {
            channel.inner.not_full.notify_one();
            return value;
        }
        if state.closed {
            panic!("channel closed");
        }
        state = channel
            .inner
            .not_empty
            .wait(state)
            .unwrap_or_else(|e| e.into_inner());
    }
}

/// The `try_recv` builtin: returns the next value without waiting, or `None`
/// when the channel is empty right now.
pub fn try_recv<T>(channel: &Channel<T>) -> Option<T> {
    let mut state = channel.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let value = state.items.pop_front();
    if value.is_some() {
        channel.inner.not_full.notify_one();
    }
    value
}

/// The `recv_timeout` builtin: waits up to `ms` milliseconds for a value.
/// Returns `None` on timeout or when the channel is closed and empty.
pub fn recv_timeout<T>(channel: &Channel<T>, ms: i64) -> Option<T> {
    let wait = std::time::Duration::from_millis(ms.max(0) as u64);
    let start = std::time::Instant::now();
    let mut state = channel.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if let Some(value) = state.items.pop_front() {
            channel.inner.not_full.notify_one();
            return Some(value);
        }
        if state.closed {
            return None;
        }
        let elapsed = start.elapsed();
        if elapsed >= wait {
            return None;
        }
        let (guard, _) = channel
            .inner
            .not_empty
            .wait_timeout(state, wait - elapsed)
            .unwrap_or_else(|e| e.into_inner());
        state = guard;
    }
}

// ---------------------------------------------------------------------------
// Standard-library runtime (`std::*` modules)
// ---------------------------------------------------------------------------

use std::collections::HashMap;
use std::net::{TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::process::Command;
use std::sync::atomic::{AtomicI64, Ordering as SeqOrd};
use std::sync::{Barrier as StdBarrier, OnceLock, RwLock as StdRwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

struct PoolQueue {
    jobs: VecDeque<Box<dyn FnOnce() + Send>>,
    stop: bool,
    active: i64,
}

struct PoolState {
    queue: Mutex<PoolQueue>,
    work_cv: Condvar,
    done_cv: Condvar,
    workers: Mutex<Vec<JoinHandle<()>>>,
}

struct SemaphoreState {
    permits: Mutex<i64>,
    cv: Condvar,
}

enum Handle {
    Mutex(Arc<Mutex<i64>>),
    AtomicI64(Arc<AtomicI64>),
    AtomicBool(Arc<AtomicBool>),
    TcpStream(Arc<TcpStream>),
    TcpListener(Arc<TcpListener>),
    UdpSocket(Arc<UdpSocket>),
    Scope(Arc<ScopeState>),
    StrMap(Arc<Mutex<HashMap<String, String>>>),
    StrBuf(Arc<Mutex<String>>),
    Pool(Arc<PoolState>),
    RwLock(Arc<StdRwLock<i64>>),
    Semaphore(Arc<SemaphoreState>),
    Barrier(Arc<StdBarrier>),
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

fn get_scope(id: i64) -> Arc<ScopeState> {
    let map = handles().lock().unwrap_or_else(|e| e.into_inner());
    match map.get(&id) {
        Some(Handle::Scope(s)) => Arc::clone(s),
        _ => panic!("invalid scope handle {id}"),
    }
}

fn get_pool(id: i64) -> Arc<PoolState> {
    let map = handles().lock().unwrap_or_else(|e| e.into_inner());
    match map.get(&id) {
        Some(Handle::Pool(p)) => Arc::clone(p),
        _ => panic!("invalid pool handle {id}"),
    }
}

fn get_rwlock(id: i64) -> Arc<StdRwLock<i64>> {
    let map = handles().lock().unwrap_or_else(|e| e.into_inner());
    match map.get(&id) {
        Some(Handle::RwLock(l)) => Arc::clone(l),
        _ => panic!("invalid rwlock handle {id}"),
    }
}

fn get_semaphore(id: i64) -> Arc<SemaphoreState> {
    let map = handles().lock().unwrap_or_else(|e| e.into_inner());
    match map.get(&id) {
        Some(Handle::Semaphore(s)) => Arc::clone(s),
        _ => panic!("invalid semaphore handle {id}"),
    }
}

fn get_barrier(id: i64) -> Arc<StdBarrier> {
    let map = handles().lock().unwrap_or_else(|e| e.into_inner());
    match map.get(&id) {
        Some(Handle::Barrier(b)) => Arc::clone(b),
        _ => panic!("invalid barrier handle {id}"),
    }
}

fn get_strmap(id: i64) -> Arc<Mutex<HashMap<String, String>>> {
    let map = handles().lock().unwrap_or_else(|e| e.into_inner());
    match map.get(&id) {
        Some(Handle::StrMap(m)) => Arc::clone(m),
        _ => panic!("invalid hashmap handle {id}"),
    }
}

fn get_strbuf(id: i64) -> Arc<Mutex<String>> {
    let map = handles().lock().unwrap_or_else(|e| e.into_inner());
    match map.get(&id) {
        Some(Handle::StrBuf(b)) => Arc::clone(b),
        _ => panic!("invalid string buffer handle {id}"),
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

// ----- std::collections (string hash map) ----------------------------------

pub fn std_collections_hashmap_new() -> i64 {
    insert_handle(Handle::StrMap(Arc::new(Mutex::new(HashMap::new()))))
}

pub fn std_collections_hashmap_set(handle: i64, key: &str, value: &str) {
    let map = get_strmap(handle);
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    guard.insert(key.to_string(), value.to_string());
}

pub fn std_collections_hashmap_get(handle: i64, key: &str) -> Option<String> {
    let map = get_strmap(handle);
    let guard = map.lock().unwrap_or_else(|e| e.into_inner());
    guard.get(key).cloned()
}

pub fn std_collections_hashmap_remove(handle: i64, key: &str) -> Option<String> {
    let map = get_strmap(handle);
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    guard.remove(key)
}

pub fn std_collections_hashmap_contains(handle: i64, key: &str) -> bool {
    let map = get_strmap(handle);
    let guard = map.lock().unwrap_or_else(|e| e.into_inner());
    guard.contains_key(key)
}

pub fn std_collections_hashmap_len(handle: i64) -> i64 {
    let map = get_strmap(handle);
    let guard = map.lock().unwrap_or_else(|e| e.into_inner());
    guard.len() as i64
}

pub fn std_collections_hashmap_keys(handle: i64) -> Vec<String> {
    let map = get_strmap(handle);
    let guard = map.lock().unwrap_or_else(|e| e.into_inner());
    let mut keys: Vec<String> = guard.keys().cloned().collect();
    keys.sort();
    keys
}

pub fn std_collections_hashmap_values(handle: i64) -> Vec<String> {
    let map = get_strmap(handle);
    let guard = map.lock().unwrap_or_else(|e| e.into_inner());
    let mut keys: Vec<&String> = guard.keys().collect();
    keys.sort();
    keys.into_iter().filter_map(|k| guard.get(k).cloned()).collect()
}

pub fn std_collections_hashmap_clear(handle: i64) {
    let map = get_strmap(handle);
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    guard.clear();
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

// ----- std::string buffer ---------------------------------------------------

pub fn std_str_buffer_new() -> i64 {
    insert_handle(Handle::StrBuf(Arc::new(Mutex::new(String::new()))))
}

pub fn std_str_buffer_push(handle: i64, text: &str) {
    let buf = get_strbuf(handle);
    let mut guard = buf.lock().unwrap_or_else(|e| e.into_inner());
    guard.push_str(text);
}

pub fn std_str_buffer_len(handle: i64) -> i64 {
    let buf = get_strbuf(handle);
    let guard = buf.lock().unwrap_or_else(|e| e.into_inner());
    guard.chars().count() as i64
}

pub fn std_str_buffer_to_string(handle: i64) -> String {
    let buf = get_strbuf(handle);
    let guard = buf.lock().unwrap_or_else(|e| e.into_inner());
    guard.clone()
}

pub fn std_str_buffer_clear(handle: i64) {
    let buf = get_strbuf(handle);
    let mut guard = buf.lock().unwrap_or_else(|e| e.into_inner());
    guard.clear();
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

pub fn std_sync_rwlock_new(value: i64) -> i64 {
    insert_handle(Handle::RwLock(Arc::new(StdRwLock::new(value))))
}

pub fn std_sync_rwlock_get(handle: i64) -> i64 {
    let lock = get_rwlock(handle);
    let value = *lock.read().unwrap_or_else(|e| e.into_inner());
    value
}

pub fn std_sync_rwlock_set(handle: i64, value: i64) {
    let lock = get_rwlock(handle);
    *lock.write().unwrap_or_else(|e| e.into_inner()) = value;
}

pub fn std_sync_rwlock_add(handle: i64, delta: i64) -> i64 {
    let lock = get_rwlock(handle);
    let mut guard = lock.write().unwrap_or_else(|e| e.into_inner());
    *guard += delta;
    *guard
}

pub fn std_sync_semaphore_new(permits: i64) -> i64 {
    insert_handle(Handle::Semaphore(Arc::new(SemaphoreState {
        permits: Mutex::new(permits.max(0)),
        cv: Condvar::new(),
    })))
}

pub fn std_sync_semaphore_acquire(handle: i64) {
    let sem = get_semaphore(handle);
    let mut permits = sem.permits.lock().unwrap_or_else(|e| e.into_inner());
    while *permits <= 0 {
        permits = sem.cv.wait(permits).unwrap_or_else(|e| e.into_inner());
    }
    *permits -= 1;
}

pub fn std_sync_semaphore_try_acquire(handle: i64) -> bool {
    let sem = get_semaphore(handle);
    let mut permits = sem.permits.lock().unwrap_or_else(|e| e.into_inner());
    if *permits > 0 {
        *permits -= 1;
        true
    } else {
        false
    }
}

pub fn std_sync_semaphore_release(handle: i64) {
    let sem = get_semaphore(handle);
    let mut permits = sem.permits.lock().unwrap_or_else(|e| e.into_inner());
    *permits += 1;
    sem.cv.notify_one();
}

pub fn std_sync_semaphore_available(handle: i64) -> i64 {
    let sem = get_semaphore(handle);
    let available = *sem.permits.lock().unwrap_or_else(|e| e.into_inner());
    available
}

pub fn std_sync_barrier_new(count: i64) -> i64 {
    let n = if count < 1 { 1 } else { count as usize };
    insert_handle(Handle::Barrier(Arc::new(StdBarrier::new(n))))
}

pub fn std_sync_barrier_wait(handle: i64) {
    get_barrier(handle).wait();
}

// ----- std::task -----------------------------------------------------------

/// The shape of a zero-argument Ember closure `fn() -> Unit`.
pub type EmberFn0 = Arc<dyn Fn() -> () + Send + Sync>;

fn pool_worker(pool: Arc<PoolState>) {
    let mut queue = pool.queue.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        let job = match queue.jobs.pop_front() {
            Some(job) => job,
            None => {
                if queue.stop {
                    return;
                }
                queue = pool.work_cv.wait(queue).unwrap_or_else(|e| e.into_inner());
                continue;
            }
        };
        drop(queue);
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
        queue = pool.queue.lock().unwrap_or_else(|e| e.into_inner());
        queue.active -= 1;
        pool.done_cv.notify_all();
    }
}

pub fn std_task_pool_new(workers: i64) -> i64 {
    let n = if workers < 1 { 1 } else { workers as usize };
    let pool = Arc::new(PoolState {
        queue: Mutex::new(PoolQueue { jobs: VecDeque::new(), stop: false, active: 0 }),
        work_cv: Condvar::new(),
        done_cv: Condvar::new(),
        workers: Mutex::new(Vec::new()),
    });
    let mut handles = Vec::new();
    for _ in 0..n {
        let worker_pool = Arc::clone(&pool);
        handles.push(thread::spawn(move || pool_worker(worker_pool)));
    }
    *pool.workers.lock().unwrap_or_else(|e| e.into_inner()) = handles;
    insert_handle(Handle::Pool(pool))
}

pub fn std_task_pool_submit(pool: i64, job: EmberFn0) -> bool {
    let state = get_pool(pool);
    let mut queue = state.queue.lock().unwrap_or_else(|e| e.into_inner());
    if queue.stop {
        return false;
    }
    queue.jobs.push_back(Box::new(move || {
        job();
    }));
    queue.active += 1;
    state.work_cv.notify_one();
    true
}

pub fn std_task_pool_wait(pool: i64) {
    let state = get_pool(pool);
    let mut queue = state.queue.lock().unwrap_or_else(|e| e.into_inner());
    while queue.active > 0 {
        queue = state.done_cv.wait(queue).unwrap_or_else(|e| e.into_inner());
    }
}

pub fn std_task_pool_shutdown(pool: i64) {
    let state = get_pool(pool);
    {
        let mut queue = state.queue.lock().unwrap_or_else(|e| e.into_inner());
        queue.stop = true;
        state.work_cv.notify_all();
    }
    let handles: Vec<JoinHandle<()>> = {
        let mut guard = state.workers.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *guard)
    };
    for handle in handles {
        let _ = handle.join();
    }
    let mut queue = state.queue.lock().unwrap_or_else(|e| e.into_inner());
    while queue.active > 0 {
        queue = state.done_cv.wait(queue).unwrap_or_else(|e| e.into_inner());
    }
    remove_handle(pool);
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

    #[test]
    fn bounded_channels_and_nonblocking_ops_work() {
        let ch = channel_bounded::<i64>(2);
        assert!(try_send(&ch, 1));
        assert!(try_send(&ch, 2));
        assert!(!try_send(&ch, 3));
        assert!(!send_timeout(&ch, 3, 5));
        assert_eq!(recv(&ch), 1);
        assert!(send_timeout(&ch, 3, 50));
        assert_eq!(recv_timeout(&ch, 50), Some(2));
        assert_eq!(try_recv(&ch), Some(3));
        assert_eq!(try_recv(&ch), None);
        assert_eq!(recv_timeout(&ch, 5), None);
        close(&ch);
        assert!(!try_send(&ch, 4));
        assert_eq!(recv_timeout(&ch, 5), None);
    }

    #[test]
    fn task_cancel_timeout_finish_and_detach_work() {
        let t = spawn(|| {
            while !is_cancelled() {
                thread::sleep(Duration::from_millis(1));
            }
            7i64
        });
        assert!(!is_finished(&t));
        cancel(&t);
        assert_eq!(join(t), 7);

        let slow = spawn(|| {
            thread::sleep(Duration::from_millis(80));
            5i64
        });
        assert_eq!(join_timeout(slow, 5), None);

        let fast = spawn(|| 9i64);
        assert_eq!(join_timeout(fast, 500), Some(9));

        let ch = channel::<i64>();
        let sender = ch.clone();
        let worker = spawn(move || {
            thread::sleep(Duration::from_millis(5));
            send(&sender, 11);
        });
        detach(worker);
        assert_eq!(recv(&ch), 11);
    }

    #[test]
    fn structured_scope_waits_and_cancels_children() {
        let scope = task_scope_new();
        let counter = std_sync_atomic_new(0);
        for _ in 0..4 {
            let c = counter;
            let task = spawn(move || {
                for _ in 0..25 {
                    std_sync_atomic_add(c, 1);
                }
            });
            task_scope_attach(scope, task);
        }
        task_scope_wait(scope);
        assert_eq!(std_sync_atomic_load(counter), 100);

        let stop_scope = task_scope_new();
        let flag = std_sync_atomic_new(0);
        let f = flag;
        let task = spawn(move || {
            while !is_cancelled() {
                thread::sleep(Duration::from_millis(1));
            }
            std_sync_atomic_store(f, 1);
        });
        task_scope_attach(stop_scope, task);
        task_scope_cancel(stop_scope);
        task_scope_wait(stop_scope);
        assert_eq!(std_sync_atomic_load(flag), 1);
    }

    #[test]
    fn thread_pool_runs_all_jobs() {
        let pool = std_task_pool_new(4);
        let counter = std_sync_atomic_new(0);
        for _ in 0..200 {
            let c = counter;
            let job: EmberFn0 = Arc::new(move || {
                std_sync_atomic_add(c, 1);
            });
            assert!(std_task_pool_submit(pool, job));
        }
        std_task_pool_wait(pool);
        assert_eq!(std_sync_atomic_load(counter), 200);
        std_task_pool_shutdown(pool);
    }

    #[test]
    fn string_buffer_accumulates() {
        let buf = std_str_buffer_new();
        assert_eq!(std_str_buffer_len(buf), 0);
        std_str_buffer_push(buf, "hello");
        std_str_buffer_push(buf, " ");
        std_str_buffer_push(buf, "héllo");
        assert_eq!(std_str_buffer_len(buf), 11);
        assert_eq!(std_str_buffer_to_string(buf), "hello héllo");
        std_str_buffer_push(buf, "!");
        assert_eq!(std_str_buffer_to_string(buf), "hello héllo!");
        std_str_buffer_clear(buf);
        assert_eq!(std_str_buffer_len(buf), 0);
        assert_eq!(std_str_buffer_to_string(buf), "");
    }

    #[test]
    fn sync_primitives_work() {
        let lock = std_sync_rwlock_new(10);
        assert_eq!(std_sync_rwlock_get(lock), 10);
        std_sync_rwlock_set(lock, 20);
        assert_eq!(std_sync_rwlock_add(lock, 5), 25);

        let sem = std_sync_semaphore_new(1);
        assert!(std_sync_semaphore_try_acquire(sem));
        assert!(!std_sync_semaphore_try_acquire(sem));
        assert_eq!(std_sync_semaphore_available(sem), 0);
        std_sync_semaphore_release(sem);
        assert_eq!(std_sync_semaphore_available(sem), 1);
        std_sync_semaphore_acquire(sem);
        std_sync_semaphore_release(sem);

        let barrier = std_sync_barrier_new(2);
        let b2 = barrier;
        let task = spawn(move || {
            std_sync_barrier_wait(b2);
        });
        std_sync_barrier_wait(barrier);
        join(task);
    }

    #[test]
    fn concurrency_stress_no_lost_updates() {
        let ch = channel_bounded::<i64>(16);
        let mut producers = Vec::new();
        for p in 0..8 {
            let c = ch.clone();
            producers.push(spawn(move || {
                for i in 0..100 {
                    send(&c, p * 100 + i);
                }
            }));
        }
        let mut sum = 0i64;
        for _ in 0..800 {
            sum += recv(&ch);
        }
        for task in producers {
            join(task);
        }
        assert_eq!(sum, (0..800).sum::<i64>());
    }
}
