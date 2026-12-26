//! Text formatting shared across the app.

/// "1 file", "3 files": `n` with `one` or `many`, whichever agrees.
pub(crate) fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// `secs` as `42s`, `3m 05s` or `1h 02m`.
pub(crate) fn duration(secs: i64) -> String {
    let secs = secs.max(0);
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m {:02}s", secs / 60, secs % 60),
        _ => format!("{}h {:02}m", secs / 3600, secs / 60 % 60),
    }
}

/// `n` with its thousands apart: "13,336".
pub(crate) fn thousands(n: u64) -> String {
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
pub(crate) fn capitalised(text: &str) -> String {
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
pub(crate) fn gib(n: u64) -> f64 {
    n as f64 / GIB
}

/// A size in binary units, to three digits or so: "61 KB", "1.5 MB",
/// "412 MB", "8.4 GB", "12 GB".
pub(crate) fn bytes(n: u64) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_keeps_its_spelling_at_the_start_of_a_sentence() {
        assert_eq!(capitalised("iPhone 17 is closed"), "iPhone 17 is closed");
        assert_eq!(
            capitalised("all simulators stopped"),
            "All simulators stopped"
        );
        assert_eq!(capitalised("a device"), "A device");
        assert_eq!(capitalised(""), "");
    }

    #[test]
    fn thousands_are_set_apart() {
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1284), "1,284");
        assert_eq!(thousands(1_234_567), "1,234,567");
    }

    #[test]
    fn bytes_picks_a_unit() {
        let mb = 1024 * 1024;
        assert_eq!(bytes(0), "1 KB");
        assert_eq!(bytes(61 * 1024), "61 KB");
        assert_eq!(bytes(mb + mb / 2), "1.5 MB");
        assert_eq!(bytes(412 * mb), "412 MB");
        assert_eq!(bytes(1023 * mb + mb * 3 / 4), "1.0 GB");
        assert_eq!(bytes(8 * 1024 * mb + 410 * mb), "8.4 GB");
        assert_eq!(bytes(12 * 1024 * mb), "12 GB");
    }
}
