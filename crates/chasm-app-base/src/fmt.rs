//! Text formatting shared across the app.

/// "1 file", "3 files": `n` with `one` or `many`, whichever agrees.
pub fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// `secs` as `42s`, `3m 05s` or `1h 02m`.
pub fn duration(secs: i64) -> String {
    let secs = secs.max(0);
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m {:02}s", secs / 60, secs % 60),
        _ => format!("{}h {:02}m", secs / 3600, secs / 60 % 60),
    }
}

/// `n` with its thousands apart: "13,336".
pub fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// `text` with its first letter a capital. A name that goes on with a capital,
/// such as iPhone, stays as it is spelled.
pub fn capitalised(text: &str) -> String {
    if text.chars().nth(1).is_some_and(char::is_uppercase) {
        return text.to_owned();
    }
    let mut chars = text.chars();
    (chars.next().into_iter())
        .flat_map(char::to_uppercase)
        .chain(chars)
        .collect()
}

const KIB: f64 = 1024.;
const MIB: f64 = KIB * 1024.;
const GIB: f64 = MIB * 1024.;

/// `n` bytes in gibibytes.
pub fn gib(n: u64) -> f64 {
    n as f64 / GIB
}

/// A size in binary units, to three digits or so: "61 KB", "1.5 MB",
/// "412 MB", "8.4 GB", "12 GB".
pub fn bytes(n: u64) -> String {
    let n = n as f64;
    if n < 1000. * KIB {
        return format!("{} KB", (n / KIB).ceil().max(1.));
    }
    let mb = n / MIB;
    if mb < 9.95 {
        format!("{mb:.1} MB")
    } else if mb < 1023.5 {
        format!("{} MB", mb.round())
    } else if mb < 10_188.8 {
        format!("{:.1} GB", mb / KIB)
    } else {
        format!("{} GB", (mb / KIB).round())
    }
}

/// `text` with a capital and a full stop.
pub fn sentence(text: &str) -> String {
    let text = text.trim();
    let mut chars = text.chars();
    let mut said: String = chars
        .next()
        .map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect());
    if !said.ends_with(['.', '!', '?']) {
        said.push('.');
    }
    said
}
