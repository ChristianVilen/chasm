//! Unified diff hunk parsing.

use crate::Hunk;

/// The hunks of unified diff `diff`, by their `@@` headers' counts.
pub fn hunks(diff: &str) -> Vec<Hunk> {
    let mut out = Vec::new();
    let mut lines = diff.lines().peekable();
    while let Some(line) = lines.next() {
        let Some((old_start, old_len, new_start, new_len)) = header(line) else {
            continue;
        };
        let (mut old_left, mut new_left) = (old_len, new_len);
        // A zero-length range names the line before the insertion.
        let mut hunk = Hunk {
            old_start: old_start.saturating_add(u32::from(old_len == 0)),
            new_start: new_start.saturating_add(u32::from(new_len == 0)),
            lines: Vec::new(),
        };
        while old_left > 0 || new_left > 0 {
            let Some(line) = lines.next() else { break };
            match line.as_bytes().first() {
                Some(b'+') => new_left = new_left.saturating_sub(1),
                Some(b'-') => old_left = old_left.saturating_sub(1),
                Some(b'\\') => {}
                _ => {
                    old_left = old_left.saturating_sub(1);
                    new_left = new_left.saturating_sub(1);
                }
            }
            hunk.lines.push(line.to_owned());
        }
        if let Some(marker) = lines.next_if(|line| line.starts_with('\\')) {
            hunk.lines.push(marker.to_owned());
        }
        out.push(hunk);
    }
    out
}

/// A hunk header `@@ -a[,b] +c[,d] @@`: its starts and counts.
pub fn header(line: &str) -> Option<(u32, u32, u32, u32)> {
    let rest = line.strip_prefix("@@ -")?;
    let (ranges, _) = rest.split_once(" @@")?;
    let (old, new) = ranges.split_once(" +")?;
    let range = |r: &str| -> Option<(u32, u32)> {
        match r.split_once(',') {
            Some((start, len)) => Some((start.parse().ok()?, len.parse().ok()?)),
            None => Some((r.parse().ok()?, 1)),
        }
    };
    let (old_start, old_len) = range(old)?;
    let (new_start, new_len) = range(new)?;
    Some((old_start, old_len, new_start, new_len))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hunks_follow_their_headers_counts() {
        let diff = "--- a/f\n+++ b/f\n@@ -1,2 +1,2 @@\n a\n-b\n+c\n@@ -9 +9,2 @@\n--x\n+-x\n+y\n";
        let got = hunks(diff);
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].old_start, got[0].new_start), (1, 1));
        assert_eq!(got[0].lines, [" a", "-b", "+c"]);
        assert_eq!(got[1].lines, ["--x", "+-x", "+y"]);
    }
}
