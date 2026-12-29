// Runtime support compiled into every generated Ember program as
// `mod __ember_runtime`. Kept dependency-free so generated code compiles with
// a bare `rustc` invocation.

use std::fmt::Display;

/// The `print` builtin: prints one value followed by a newline.
pub fn print<T: Display>(value: T) {
    println!("{value}");
}

#[cfg(test)]
mod tests {
    use super::print;

    #[test]
    fn print_accepts_every_ember_value_type() {
        let _: fn(i64) = print::<i64>;
        let _: fn(f64) = print::<f64>;
        let _: fn(bool) = print::<bool>;
        let _: fn(String) = print::<String>;
    }
}
