//! Text formatting shared across the app.

/// "1 file", "3 files": `n` with `one` or `many`, whichever agrees.
pub(crate) fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}
