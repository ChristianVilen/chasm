//! Terminal output as plain text.

/// Terminal output as its text: escape sequences dropped, and a line
/// redrawn after a carriage return as it was drawn last.
///
/// A control sequence runs to its final byte (`@` to `~`). An operating
/// system command (a link, a title) runs to BEL or ESC `\`; any other ESC
/// inside it cancels it and starts a new sequence. Any other escape is two
/// characters. A carriage return discards the line only once something is
/// drawn after it, so a trailing one leaves the line as it was, and `\r\n`
/// is a plain newline.
pub fn plain_output(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut line_start = 0;
    let mut redraw = false;
    let mut chars = text.chars().peekable();
    // An ESC that cancelled an OSC and still has to begin its own sequence.
    let mut again = false;
    loop {
        let c = if std::mem::take(&mut again) {
            '\u{1b}'
        } else if let Some(c) = chars.next() {
            c
        } else {
            break;
        };
        match c {
            '\u{1b}' => match chars.next() {
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    while let Some(&c) = chars.peek() {
                        if c == '\u{1b}' {
                            chars.next();
                            again = chars.next_if_eq(&'\\').is_none();
                            break;
                        }
                        chars.next();
                        if c == '\u{7}' {
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\r' => redraw = true,
            '\n' => {
                redraw = false;
                out.push('\n');
                line_start = out.len();
            }
            c => {
                if std::mem::take(&mut redraw) {
                    out.truncate(line_start);
                }
                out.push(c);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::plain_output;

    #[test]
    fn a_redrawn_line_is_as_drawn_last() {
        assert_eq!(plain_output("50%\r100%\ndone"), "100%\ndone");
        assert_eq!(plain_output("a\r\nb\r\n"), "a\nb\n");
    }

    #[test]
    fn a_trailing_carriage_return_keeps_the_line() {
        assert_eq!(plain_output("abc\r"), "abc");
        assert_eq!(plain_output("abc\r\x1b[2K"), "abc");
        assert_eq!(plain_output("abc\r\x1b[2Kxy"), "xy");
    }

    #[test]
    fn control_sequences_are_dropped() {
        assert_eq!(plain_output("\x1b[32mgreen\x1b[0m \x1b[3~ok"), "green ok");
        assert_eq!(plain_output("\x1b7x\x1b8"), "x");
    }

    #[test]
    fn an_osc_ends_at_bel_or_st() {
        assert_eq!(
            plain_output("\x1b]8;;https://x\x07link\x1b]8;;\x07!"),
            "link!"
        );
        assert_eq!(plain_output("\x1b]0;title\x1b\\text"), "text");
    }

    #[test]
    fn an_escape_inside_an_osc_cancels_it() {
        assert_eq!(plain_output("\x1b]0;title\x1b[31mred"), "red");
        assert_eq!(plain_output("\x1b]0;unterminated"), "");
    }
}
