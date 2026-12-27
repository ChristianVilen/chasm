//! Small text encodings that several crates need the same.

/// `arg` as one word of a POSIX shell's command line.
pub fn shell_quote(arg: &str) -> String {
    // zsh looks up a word that starts with `=` as a command.
    let plain = !arg.is_empty()
        && !arg.starts_with('=')
        && (arg.bytes()).all(|b| b.is_ascii_alphanumeric() || b"-_./=@:".contains(&b));
    if plain {
        return arg.to_owned();
    }
    format!("'{}'", arg.replace('\'', r"'\''"))
}

/// Lowercase hex of `bytes`.
pub fn hex_lower(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// 64-bit FNV-1a, whose output never changes across toolchains, so what is
/// named or stored by it is found again.
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Whether `text` is a git object's full hash, SHA-1 or SHA-256.
pub fn is_hex_oid(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_words_are_quoted_only_when_needed() {
        assert_eq!(shell_quote("/a/b-c_d.e:f@g=h"), "/a/b-c_d.e:f@g=h");
        assert_eq!(shell_quote(""), "''");
        assert_eq!(shell_quote("=ls"), "'=ls'");
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
    }

    #[test]
    fn encodings_are_pinned() {
        assert_eq!(hex_lower(&[0x00, 0x0f, 0xa5]), "000fa5");
        assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a64(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert!(is_hex_oid(&"a1".repeat(20)) && is_hex_oid(&"a1".repeat(32)));
        assert!(!is_hex_oid(&"a1".repeat(21)) && !is_hex_oid(&"g1".repeat(20)));
    }
}
