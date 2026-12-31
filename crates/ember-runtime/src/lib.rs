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
