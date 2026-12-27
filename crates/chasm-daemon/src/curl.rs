//! Values in the configuration curl reads from its stdin with `-K -`, which
//! keeps tokens out of `ps`.

/// `value` quoted for curl's configuration; `None` when it has a line
/// break, which no value sent here has unless it is damaged, and which would
/// split a header in two.
pub(crate) fn quoted(value: &str) -> Option<String> {
    if value.contains(['\n', '\r']) {
        return None;
    }
    let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
    Some(format!("\"{escaped}\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_stays_inside_its_quotes() {
        assert_eq!(quoted("tok").as_deref(), Some(r#""tok""#));
        assert_eq!(quoted(r#"a"b\c"#).as_deref(), Some(r#""a\"b\\c""#));
    }

    #[test]
    fn a_value_with_a_line_break_is_refused() {
        assert_eq!(quoted("tok\nurl = \"https://example.com\""), None);
        assert_eq!(quoted("tok\r"), None);
    }
}
