//! Embedded sources of the `std::*` modules.
//!
//! Modules are ordinary Ember source text compiled by the real front end.
//! `import std::fs` (or `import "std/fs.emb"`) loads the matching source from
//! this table instead of the file system. The modules call native `std_*`
//! built-ins implemented in `ember-runtime`.

/// Return the source of a standard-library module by short name.
pub fn std_source(name: &str) -> Option<&'static str> {
    match name {
        "fs" => Some(FS),
        "io" => Some(IO),
        "collections" => Some(COLLECTIONS),
        "string" => Some(STRING),
        "net" => Some(NET),
        "time" => Some(TIME),
        "process" => Some(PROCESS),
        "env" => Some(ENV),
        "sync" => Some(SYNC),
        "task" => Some(TASK),
        "error" => Some(ERROR),
        _ => None,
    }
}

/// All module names in the standard library.
pub const STD_MODULES: &[&str] = &[
    "fs",
    "io",
    "collections",
    "string",
    "net",
    "time",
    "process",
    "env",
    "sync",
    "task",
    "error",
];

/// Map a virtual `<std>/<name>.emb` path back to its source.
pub fn virtual_source(path: &std::path::Path) -> Option<&'static str> {
    let text = path.to_string_lossy();
    let rest = text.strip_prefix("<std>")?;
    let rest = rest.trim_start_matches(['/', '\\']);
    let name = rest.strip_suffix(".emb").unwrap_or(rest);
    std_source(name)
}

const FS: &str = r#"
/// Read a whole file as a string.
fn read_file(path: String) -> Result<String, String> {
    return std_fs_read(path)
}

/// Write a string to a file, replacing its content. Returns the bytes written.
fn write_file(path: String, content: String) -> Result<Int, String> {
    return std_fs_write(path, content)
}

/// Append a string to a file, creating it when missing.
fn append_file(path: String, content: String) -> Result<Int, String> {
    return std_fs_append(path, content)
}

/// Delete a file.
fn delete_file(path: String) -> Result<Bool, String> {
    return std_fs_delete(path)
}

/// True when the path exists.
fn exists(path: String) -> Bool {
    return std_fs_exists(path)
}

/// True when the path is a directory.
fn is_dir(path: String) -> Bool {
    return std_fs_is_dir(path)
}

/// True when the path is a regular file.
fn is_file(path: String) -> Bool {
    return std_fs_is_file(path)
}

/// Create one directory.
fn create_dir(path: String) -> Result<Bool, String> {
    return std_fs_create_dir(path)
}

/// Create a directory and all missing parents.
fn create_dir_all(path: String) -> Result<Bool, String> {
    return std_fs_create_dir_all(path)
}

/// Remove an empty directory.
fn remove_dir(path: String) -> Result<Bool, String> {
    return std_fs_remove_dir(path)
}

/// Remove a directory and everything inside it.
fn remove_dir_all(path: String) -> Result<Bool, String> {
    return std_fs_remove_dir_all(path)
}

/// List directory entry names, sorted.
fn list_dir(path: String) -> Result<[String], String> {
    return std_fs_list_dir(path)
}

/// Copy a file.
fn copy_file(from: String, to: String) -> Result<Bool, String> {
    return std_fs_copy_file(from, to)
}

/// Rename or move a file or directory.
fn rename(from: String, to: String) -> Result<Bool, String> {
    return std_fs_rename(from, to)
}
"#;

const IO: &str = r#"
/// Read one line from standard input without the trailing newline.
/// Returns `None` at end of input.
fn read_line() -> Option<String> {
    return std_io_read_line()
}

/// Read all remaining standard input as a string.
fn read_all() -> String {
    return std_io_read_all()
}

/// Write text to standard output without a newline and flush.
fn write(text: String) {
    std_io_write(text)
}

/// Write a line to standard output.
fn writeln(text: String) {
    std_io_writeln(text)
}

/// Write a line to standard error.
fn eprintln(text: String) {
    std_io_eprintln(text)
}

/// Write a prompt (without a newline), then read one line.
fn prompt(text: String) -> Option<String> {
    std_io_write(text)
    return std_io_read_line()
}
"#;

const STRING: &str = r#"
/// True when `s` contains `sub`.
fn contains(s: String, sub: String) -> Bool {
    return std_str_contains(s, sub)
}

/// True when `s` starts with `prefix`.
fn starts_with(s: String, prefix: String) -> Bool {
    return std_str_starts_with(s, prefix)
}

/// True when `s` ends with `suffix`.
fn ends_with(s: String, suffix: String) -> Bool {
    return std_str_ends_with(s, suffix)
}

/// Split `s` on `sep`. An empty separator splits into characters.
fn split(s: String, sep: String) -> [String] {
    return std_str_split(s, sep)
}

/// Join strings with `sep` between them.
fn join(parts: [String], sep: String) -> String {
    return std_str_join(parts, sep)
}

/// Replace every occurrence of `from` with `to`.
fn replace(s: String, from: String, to: String) -> String {
    return std_str_replace(s, from, to)
}

/// Remove leading and trailing whitespace.
fn trim(s: String) -> String {
    return std_str_trim(s)
}

/// Convert to upper case.
fn upper(s: String) -> String {
    return std_str_upper(s)
}

/// Convert to lower case.
fn lower(s: String) -> String {
    return std_str_lower(s)
}

/// Character index of the first `sub` in `s`, or -1.
fn index_of(s: String, sub: String) -> Int {
    return std_str_index_of(s, sub)
}

/// Substring by character indices; `end` is exclusive and clamped.
fn substring(s: String, start: Int, end: Int) -> String {
    return std_str_substring(s, start, end)
}

/// The character at `index` as a one-character string, or `""`.
fn char_at(s: String, index: Int) -> String {
    return std_str_char_at(s, index)
}

/// Every character as a one-character string.
fn chars(s: String) -> [String] {
    return std_str_chars(s)
}

/// Repeat `s` `times` times.
fn repeat(s: String, times: Int) -> String {
    return std_str_repeat(s, times)
}

/// Replace `{}` placeholders with the arguments from left to right.
fn format(template: String, args: [String]) -> String {
    return std_str_format(template, args)
}

/// True when the string is empty.
fn is_empty(s: String) -> Bool {
    return len(s) == 0
}

/// Create an empty string buffer. The handle is an `Int` and is `Copy`.
fn buffer_new() -> Int {
    return std_str_buffer_new()
}

/// Append `text` to the buffer without copying the text already stored.
fn buffer_push(handle: Int, text: String) {
    std_str_buffer_push(handle, text)
}

/// Number of characters currently in the buffer.
fn buffer_len(handle: Int) -> Int {
    return std_str_buffer_len(handle)
}

/// Return the buffer content as a new `String`. The buffer keeps its text.
fn buffer_to_string(handle: Int) -> String {
    return std_str_buffer_to_string(handle)
}

/// Remove all text from the buffer.
fn buffer_clear(handle: Int) {
    std_str_buffer_clear(handle)
}
"#;

const COLLECTIONS: &str = r#"
// Vec-like helpers work on Ember arrays `[T]` directly. Make an empty array
// with a normal literal: `let xs: [Int] = []`.

/// Return the array unchanged (copy).
fn vec_from<T>(items: [T]) -> [T] {
    return clone(items)
}

/// Return a copy of the array with `value` appended.
fn vec_push<T>(items: [T], value: T) -> [T] {
    var out = clone(items)
    push(out, value)
    return out
}

/// Number of elements.
fn vec_len<T>(items: [T]) -> Int {
    return len(items)
}

/// True when the array has no elements.
fn vec_is_empty<T>(items: [T]) -> Bool {
    return len(items) == 0
}

/// Element at `index`, or `None` when out of range.
fn vec_get<T>(items: [T], index: Int) -> Option<T> {
    if index >= 0 && index < len(items) {
        let found: Option<T> = Some(items[index])
        return found
    }
    let missing: Option<T> = None
    return missing
}

/// True when any element equals `value`.
fn vec_contains<T>(items: [T], value: T) -> Bool {
    var i = 0
    while i < len(items) {
        if items[i] == value {
            return true
        }
        i = i + 1
    }
    return false
}

/// Array with elements in reverse order.
fn vec_reverse<T>(items: [T]) -> [T] {
    var out: [T] = []
    var i = len(items) - 1
    while i >= 0 {
        push(out, clone(items[i]))
        i = i - 1
    }
    return out
}

/// Last element, or `None` when the array is empty. The array is not changed.
fn vec_pop<T>(items: [T]) -> Option<T> {
    if len(items) == 0 {
        let missing: Option<T> = None
        return missing
    }
    let last: Option<T> = Some(clone(items[len(items) - 1]))
    return last
}

/// Copy of the array with `value` inserted at `index` (clamped to 0..len).
fn vec_insert<T>(items: [T], index: Int, value: T) -> [T] {
    var at = index
    if at < 0 {
        at = 0
    }
    if at > len(items) {
        at = len(items)
    }
    var out: [T] = []
    var i = 0
    while i < len(items) {
        if i == at {
            push(out, clone(value))
        }
        push(out, clone(items[i]))
        i = i + 1
    }
    if at >= len(items) {
        push(out, value)
    }
    return out
}

/// Copy of the array without the element at `index` (out of range returns a copy).
fn vec_remove<T>(items: [T], index: Int) -> [T] {
    var out: [T] = []
    var i = 0
    while i < len(items) {
        if i != index {
            push(out, clone(items[i]))
        }
        i = i + 1
    }
    return out
}

/// Copy of the elements in `start..end` (bounds are clamped).
fn vec_slice<T>(items: [T], start: Int, end: Int) -> [T] {
    var s = start
    var e = end
    if s < 0 {
        s = 0
    }
    if s > len(items) {
        s = len(items)
    }
    if e < s {
        e = s
    }
    if e > len(items) {
        e = len(items)
    }
    var out: [T] = []
    var i = s
    while i < e {
        push(out, clone(items[i]))
        i = i + 1
    }
    return out
}

/// Copy of the array sorted in ascending order (insertion sort). Works for
/// element types that support `>` (for example `Int`, `Float`, and `String`).
fn vec_sort<T>(items: [T]) -> [T] {
    var out = clone(items)
    var i = 1
    while i < len(out) {
        var j = i
        while j > 0 && out[j - 1] > out[j] {
            let tmp = clone(out[j])
            out[j] = clone(out[j - 1])
            out[j - 1] = tmp
            j = j - 1
        }
        i = i + 1
    }
    return out
}

/// New array with `f` applied to every element.
fn vec_map<T, U>(items: [T], f: fn(T) -> U) -> [U] {
    var out: [U] = []
    var i = 0
    while i < len(items) {
        push(out, f(clone(items[i])))
        i = i + 1
    }
    return out
}

/// New array with only the elements where `f` returns true.
fn vec_filter<T>(items: [T], f: fn(T) -> Bool) -> [T] {
    var out: [T] = []
    var i = 0
    while i < len(items) {
        if f(clone(items[i])) {
            push(out, clone(items[i]))
        }
        i = i + 1
    }
    return out
}

// HashMap-like map with keys and values in arrays (linear lookup).

/// A key/value map. Keys keep insertion order. Build an empty map with a
/// literal and a type annotation: `let m: Map<String, Int> = Map { keys: [], values: [] }`.
struct Map<K, V> {
    keys: [K],
    values: [V],
}

fn find_key<K, V>(m: Map<K, V>, key: K) -> Int {
    var i = 0
    while i < len(m.keys) {
        if m.keys[i] == key {
            return i
        }
        i = i + 1
    }
    return -1
}

/// Insert or replace `key`. Returns the new map (value semantics).
fn map_insert<K, V>(m: Map<K, V>, key: K, value: V) -> Map<K, V> {
    var out = m
    let idx = find_key(clone(out), clone(key))
    if idx >= 0 {
        out.values[idx] = value
        return out
    } else {
        push(out.keys, key)
        push(out.values, value)
        return out
    }
}

/// Get the value for `key`, or `None`.
fn map_get<K, V>(m: Map<K, V>, key: K) -> Option<V> {
    let idx = find_key(clone(m), clone(key))
    if idx >= 0 {
        let found: Option<V> = Some(clone(m.values[idx]))
        return found
    }
    let missing: Option<V> = None
    return missing
}

/// Get the value for `key`, or `default`.
fn map_get_or<K, V>(m: Map<K, V>, key: K, default: V) -> V {
    let idx = find_key(clone(m), clone(key))
    if idx >= 0 {
        return clone(m.values[idx])
    }
    return default
}

/// True when `key` is in the map.
fn map_contains_key<K, V>(m: Map<K, V>, key: K) -> Bool {
    return find_key(clone(m), clone(key)) >= 0
}

/// Remove `key` when present.
fn map_remove<K, V>(m: Map<K, V>, key: K) -> Map<K, V> {
    let idx = find_key(clone(m), clone(key))
    var keys: [K] = []
    var values: [V] = []
    var i = 0
    while i < len(m.keys) {
        if i != idx {
            push(keys, clone(m.keys[i]))
            push(values, clone(m.values[i]))
        }
        i = i + 1
    }
    return Map { keys: keys, values: values }
}

/// Number of entries.
fn map_len<K, V>(m: Map<K, V>) -> Int {
    return len(m.keys)
}

/// Copy of all keys in insertion order.
fn map_keys<K, V>(m: Map<K, V>) -> [K] {
    return clone(m.keys)
}

/// Copy of all values in insertion order.
fn map_values<K, V>(m: Map<K, V>) -> [V] {
    return clone(m.values)
}

// HashSet-like set of unique values.

/// A set of unique values, kept in insertion order. Build an empty set with a
/// literal and a type annotation: `let s: Set<Int> = Set { items: [] }`.
struct Set<T> {
    items: [T],
}

/// True when `value` is in the set.
fn set_contains<T>(s: Set<T>, value: T) -> Bool {
    var i = 0
    while i < len(s.items) {
        if s.items[i] == value {
            return true
        }
        i = i + 1
    }
    return false
}

/// Add `value` when it is not present yet.
fn set_insert<T>(s: Set<T>, value: T) -> Set<T> {
    if set_contains(clone(s), clone(value)) {
        return s
    }
    var out = s
    push(out.items, value)
    return out
}

/// Remove `value` when present.
fn set_remove<T>(s: Set<T>, value: T) -> Set<T> {
    var out: Set<T> = Set { items: [] }
    var i = 0
    while i < len(s.items) {
        if !(s.items[i] == value) {
            push(out.items, clone(s.items[i]))
        }
        i = i + 1
    }
    return out
}

/// Number of items.
fn set_len<T>(s: Set<T>) -> Int {
    return len(s.items)
}

/// Copy of all items.
fn set_to_vec<T>(s: Set<T>) -> [T] {
    return clone(s.items)
}

// Hash map with String keys and String values backed by the runtime hash
// table. The handle is an `Int` (Copy), so it can cross task boundaries.

/// Create an empty hash map. Returns a handle.
fn hashmap_new() -> Int {
    return std_collections_hashmap_new()
}

/// Insert or replace `key` with `value`.
fn hashmap_set(handle: Int, key: String, value: String) {
    std_collections_hashmap_set(handle, key, value)
}

/// Get the value for `key`, or `None`.
fn hashmap_get(handle: Int, key: String) -> Option<String> {
    return std_collections_hashmap_get(handle, key)
}

/// Remove `key` and return its old value, or `None`.
fn hashmap_remove(handle: Int, key: String) -> Option<String> {
    return std_collections_hashmap_remove(handle, key)
}

/// True when `key` is present.
fn hashmap_contains(handle: Int, key: String) -> Bool {
    return std_collections_hashmap_contains(handle, key)
}

/// Number of entries.
fn hashmap_len(handle: Int) -> Int {
    return std_collections_hashmap_len(handle)
}

/// All keys in sorted order.
fn hashmap_keys(handle: Int) -> [String] {
    return std_collections_hashmap_keys(handle)
}

/// All values, ordered by sorted key.
fn hashmap_values(handle: Int) -> [String] {
    return std_collections_hashmap_values(handle)
}

/// Remove every entry.
fn hashmap_clear(handle: Int) {
    std_collections_hashmap_clear(handle)
}
"#;

const NET: &str = r#"
/// Start a TCP listener on `addr` (for example "127.0.0.1:8080").
/// Returns a handle, or an error message.
fn tcp_listen(addr: String) -> Result<Int, String> {
    return std_net_tcp_listen(addr)
}

/// Wait for one TCP connection. Returns a connection handle, or `None` on error.
fn tcp_accept(listener: Int) -> Option<Int> {
    return std_net_tcp_accept(listener)
}

/// Connect to a TCP server. Returns a connection handle.
fn tcp_connect(addr: String) -> Result<Int, String> {
    return std_net_tcp_connect(addr)
}

/// Send a string over a TCP connection. Returns bytes written.
fn tcp_send(conn: Int, data: String) -> Result<Int, String> {
    return std_net_tcp_send(conn, data)
}

/// Read at most `max_bytes` bytes from a TCP connection as a string.
/// An empty string means the peer closed the connection.
fn tcp_recv(conn: Int, max_bytes: Int) -> Result<String, String> {
    return std_net_tcp_recv(conn, max_bytes)
}

/// Close a TCP connection or listener handle.
fn tcp_close(conn: Int) {
    std_net_tcp_close(conn)
}

/// Peer address of a TCP connection, or `""`.
fn tcp_peer_addr(conn: Int) -> String {
    return std_net_tcp_addr(conn)
}

/// Bind a UDP socket on `addr` (for example "127.0.0.1:9000").
fn udp_bind(addr: String) -> Result<Int, String> {
    return std_net_udp_bind(addr)
}

/// Send one UDP datagram to `addr`.
fn udp_send(socket: Int, addr: String, data: String) -> Result<Int, String> {
    return std_net_udp_send(socket, addr, data)
}

/// Wait for one UDP datagram and return its text.
fn udp_recv(socket: Int, max_bytes: Int) -> Result<String, String> {
    return std_net_udp_recv(socket, max_bytes)
}

/// Close a UDP socket handle.
fn udp_close(socket: Int) {
    std_net_udp_close(socket)
}

/// Resolve a host name to its first IP address as a string.
fn resolve(host: String) -> Result<String, String> {
    return std_net_resolve(host)
}
"#;

const TIME: &str = r#"
/// A length of time in milliseconds.
struct Duration {
    millis: Int,
}

impl Duration {
    fn as_millis(self) -> Int {
        return self.millis
    }

    fn as_secs(self) -> Int {
        return self.millis / 1000
    }
}

/// A point in time measured by the monotonic clock, in milliseconds.
struct Instant {
    millis: Int,
}

impl Instant {
    fn as_millis(self) -> Int {
        return self.millis
    }
}

/// Current wall-clock time as milliseconds since the Unix epoch.
fn now_ms() -> Int {
    return std_time_now_ms()
}

/// Current wall-clock time as nanoseconds since the Unix epoch.
fn now_ns() -> Int {
    return std_time_now_ns()
}

/// Milliseconds since the program started (monotonic clock).
fn monotonic_ms() -> Int {
    return std_time_monotonic_ms()
}

/// Pause the current thread for `ms` milliseconds.
fn sleep_ms(ms: Int) {
    std_time_sleep_ms(ms)
}

/// Make a duration from milliseconds.
fn duration_ms(ms: Int) -> Duration {
    return Duration { millis: ms }
}

/// Make a duration from seconds.
fn duration_secs(secs: Int) -> Duration {
    return Duration { millis: secs * 1000 }
}

/// Capture the current monotonic time.
fn instant_now() -> Instant {
    return Instant { millis: std_time_monotonic_ms() }
}

/// Time passed since `start`.
fn elapsed_since(start: Instant) -> Duration {
    return Duration { millis: std_time_monotonic_ms() - start.millis }
}

/// Milliseconds passed since a monotonic timestamp.
fn elapsed_ms(start_ms: Int) -> Int {
    return std_time_monotonic_ms() - start_ms
}
"#;

const PROCESS: &str = r#"
/// Run a command with arguments and wait for it. Returns its exit code,
/// or an error message when the command cannot start.
fn run(command: String, args: [String]) -> Result<Int, String> {
    return std_process_run(command, args)
}

/// Run a command and capture its standard output.
/// Non-zero exit status or a missing command gives an error message.
fn output(command: String, args: [String]) -> Result<String, String> {
    return std_process_output(command, args)
}

/// Process id of the current program.
fn pid() -> Int {
    return std_process_pid()
}
"#;

const ENV: &str = r#"
/// Read an environment variable, or `None` when it is not set.
fn get(name: String) -> Option<String> {
    return std_env_get(name)
}

/// Set an environment variable for this process.
fn set(name: String, value: String) {
    std_env_set(name, value)
}

/// Remove an environment variable.
fn remove(name: String) {
    std_env_remove(name)
}

/// All environment variables as sorted `NAME=VALUE` strings.
fn vars() -> [String] {
    return std_env_vars()
}

/// Command-line arguments as strings. The first item is the program path.
fn args() -> [String] {
    return std_env_args()
}

/// Stop the program with an exit code.
fn exit(code: Int) {
    std_env_exit(code)
}

/// Current working directory.
fn current_dir() -> String {
    return std_env_cwd()
}

/// Change the current working directory.
fn set_current_dir(path: String) -> Result<Bool, String> {
    return std_env_set_cwd(path)
}
"#;

const SYNC: &str = r#"
// Shared Int state across tasks. Handles are `Int` values (Copy), so they can
// be moved into `spawn` closures and shared between tasks.

/// Create a mutex-protected integer with an initial value. Returns a handle.
fn mutex_new(value: Int) -> Int {
    return std_sync_mutex_new(value)
}

/// Read the protected integer.
fn mutex_get(handle: Int) -> Int {
    return std_sync_mutex_get(handle)
}

/// Replace the protected integer.
fn mutex_set(handle: Int, value: Int) {
    std_sync_mutex_set(handle, value)
}

/// Add `delta` under the lock and return the new value.
fn mutex_add(handle: Int, delta: Int) -> Int {
    return std_sync_mutex_add(handle, delta)
}

/// Create an atomic integer. Returns a handle.
fn atomic_new(value: Int) -> Int {
    return std_sync_atomic_new(value)
}

/// Load an atomic integer.
fn atomic_load(handle: Int) -> Int {
    return std_sync_atomic_load(handle)
}

/// Store an atomic integer.
fn atomic_store(handle: Int, value: Int) {
    std_sync_atomic_store(handle, value)
}

/// Add and return the new value.
fn atomic_add(handle: Int, delta: Int) -> Int {
    return std_sync_atomic_add(handle, delta)
}

/// Subtract and return the new value.
fn atomic_sub(handle: Int, delta: Int) -> Int {
    return std_sync_atomic_sub(handle, delta)
}

/// Compare-and-swap: set to `new_value` only when the current value is
/// `expected`. Returns true when the swap happened.
fn atomic_cas(handle: Int, expected: Int, new_value: Int) -> Bool {
    return std_sync_atomic_cas(handle, expected, new_value)
}

/// Create an atomic `Bool`. Returns a handle.
fn atomic_bool_new(value: Bool) -> Int {
    return std_sync_atomic_bool_new(value)
}

/// Load an atomic `Bool`.
fn atomic_bool_load(handle: Int) -> Bool {
    return std_sync_atomic_bool_load(handle)
}

/// Store an atomic `Bool`.
fn atomic_bool_store(handle: Int, value: Bool) {
    std_sync_atomic_bool_store(handle, value)
}

/// Create a reader-writer locked integer. Returns a handle.
fn rwlock_new(value: Int) -> Int {
    return std_sync_rwlock_new(value)
}

/// Read the locked integer shared.
fn rwlock_get(handle: Int) -> Int {
    return std_sync_rwlock_get(handle)
}

/// Replace the locked integer exclusively.
fn rwlock_set(handle: Int, value: Int) {
    std_sync_rwlock_set(handle, value)
}

/// Add `delta` exclusively and return the new value.
fn rwlock_add(handle: Int, delta: Int) -> Int {
    return std_sync_rwlock_add(handle, delta)
}

/// Create a counting semaphore with `permits` permits. Returns a handle.
fn semaphore_new(permits: Int) -> Int {
    return std_sync_semaphore_new(permits)
}

/// Wait for one permit and take it.
fn semaphore_acquire(handle: Int) {
    std_sync_semaphore_acquire(handle)
}

/// Take one permit without waiting. Returns false when none is free.
fn semaphore_try_acquire(handle: Int) -> Bool {
    return std_sync_semaphore_try_acquire(handle)
}

/// Give one permit back.
fn semaphore_release(handle: Int) {
    std_sync_semaphore_release(handle)
}

/// Number of free permits.
fn semaphore_available(handle: Int) -> Int {
    return std_sync_semaphore_available(handle)
}

/// Create a barrier for `count` tasks. Returns a handle.
fn barrier_new(count: Int) -> Int {
    return std_sync_barrier_new(count)
}

/// Wait until `count` tasks reach the barrier.
fn barrier_wait(handle: Int) {
    std_sync_barrier_wait(handle)
}
"#;

const TASK: &str = r#"
// Thread pools and structured concurrency built on tasks and channels.

/// Create a thread pool with `workers` worker threads (at least 1).
/// Returns a pool handle. The handle is Copy and can cross task boundaries.
fn pool_new(workers: Int) -> Int {
    return std_task_pool_new(workers)
}

/// Submit a zero-argument job to the pool. Returns false when the pool is
/// shut down.
fn pool_submit(pool: Int, job: fn() -> Unit) -> Bool {
    return std_task_pool_submit(pool, job)
}

/// Wait until all submitted jobs finish.
fn pool_wait(pool: Int) {
    std_task_pool_wait(pool)
}

/// Wait for all jobs, stop the worker threads, and free the pool handle.
fn pool_shutdown(pool: Int) {
    std_task_pool_shutdown(pool)
}

/// Create a structured-concurrency group handle.
fn group_new() -> Int {
    return scope_new()
}

/// Add a task to a group. The group waits for it on `group_wait` and cancels
/// it on `group_cancel`.
fn group_attach<T>(group: Int, task: Task<T>) {
    scope_attach(group, task)
}

/// Wait for every task attached to the group.
fn group_wait(group: Int) {
    scope_wait(group)
}

/// Ask every task attached to the group to stop (cooperative).
fn group_cancel(group: Int) {
    scope_cancel(group)
}

/// Wait up to `ms` milliseconds for a task result. Returns `None` on timeout;
/// the task keeps running in the background.
fn timeout<T>(task: Task<T>, ms: Int) -> Option<T> {
    return await_timeout(task, ms)
}
"#;

const ERROR: &str = r#"
/// A simple error value with a message and a numeric code.
struct Error {
    message: String,
    code: Int,
}

impl Error {
    /// Text form: `"message (code N)"`.
    fn describe(self) -> String {
        return clone(self.message) + " (code " + str(self.code) + ")"
    }
}

/// Make an error with code 0.
fn new_error(message: String) -> Error {
    return Error { message: message, code: 0 }
}

/// Make an error with an explicit code.
fn error_with_code(message: String, code: Int) -> Error {
    return Error { message: message, code: code }
}

/// The error message.
fn message(e: Error) -> String {
    return clone(e.message)
}

/// The numeric error code.
fn code(e: Error) -> Int {
    return e.code
}

/// The error message as a string.
fn to_string(e: Error) -> String {
    return clone(e.message)
}

/// True when the result is `Ok`.
fn is_ok<T, E>(value: Result<T, E>) -> Bool {
    match value {
        Ok(v) => { return true }
        Err(e) => { return false }
    }
}

/// True when the result is `Err`.
fn is_err<T, E>(value: Result<T, E>) -> Bool {
    match value {
        Ok(v) => { return false }
        Err(e) => { return true }
    }
}

/// The `Ok` value, or `default` for `Err`.
fn unwrap_or<T, E>(value: Result<T, E>, default: T) -> T {
    match value {
        Ok(v) => { return v }
        Err(e) => { return default }
    }
}

/// Turn an `Option` into a `Result`: `None` becomes `Err(error)`.
fn ok_or<T, E>(value: Option<T>, error: E) -> Result<T, E> {
    match value {
        Some(v) => {
            let result: Result<T, E> = Ok(v)
            return result
        }
        None => {
            let result: Result<T, E> = Err(error)
            return result
        }
    }
}

/// Keep the `Ok` value or replace it with another `Result`'s error.
fn and_then<T, E>(value: Result<T, E>, fallback: Result<T, E>) -> Result<T, E> {
    match value {
        Ok(v) => {
            let result: Result<T, E> = Ok(v)
            return result
        }
        Err(e) => { return fallback }
    }
}
"#;
