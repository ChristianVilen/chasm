//! chasm's user docs, compiled in from docs/: the index, pages, sections and
//! search that `chasm docs` prints. Links between pages are written as site
//! paths (`/worktrees/#hooks`) and printed as `chasm docs` commands.

use std::collections::HashMap;
use std::fmt::Write as _;

#[cfg(test)]
mod manifest;

/// A page of the docs, in docs/sidebar.yaml's order.
#[derive(Debug)]
pub struct Page {
    pub group: &'static str,
    pub slug: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    source: &'static str,
    body_start: usize,
}

impl Page {
    /// The page's Markdown after its frontmatter.
    pub fn body(&self) -> &'static str {
        self.source[self.body_start..].trim_start_matches('\n')
    }

    /// Its sections, as the anchor that names each in `<page>#<section>`
    /// and its heading.
    pub fn sections(&self) -> Vec<(String, String)> {
        (headings(self.body()).into_iter())
            .map(|h| (h.anchor, h.text))
            .collect()
    }
}

/// Every page, in docs/sidebar.yaml's order.
pub static PAGES: &[Page] = include!(concat!(env!("OUT_DIR"), "/pages.rs"));

const HOW_TO_READ: &str =
    "Read a page with `chasm docs <page>`, a section with `chasm docs <page>#<section>`.\n";

/// The pages by group, each with its slug, title and description.
pub fn index() -> String {
    index_of(PAGES)
}

/// A page (`worktrees`) or one of its sections (`worktrees#hooks`), with
/// links between pages rewritten to `chasm docs` commands. Fails with a
/// message naming the closest pages or the page's sections.
pub fn show(target: &str) -> Result<String, String> {
    show_in(PAGES, target)
}

/// One line per section that has every word of `query`, ignoring case.
pub fn search(query: &str) -> String {
    search_in(PAGES, query)
}

fn index_of(pages: &[Page]) -> String {
    let mut out = String::new();
    if pages.is_empty() {
        out.push_str("There are no docs pages yet.\n");
        return out;
    }
    let width = pages.iter().map(|p| p.slug.len()).max().unwrap_or(0);
    let mut group = None;
    for page in pages {
        if group != Some(page.group) {
            group = Some(page.group);
            writeln!(out, "{}", page.group).unwrap();
        }
        writeln!(
            out,
            "  {:width$}  {}: {}",
            page.slug, page.title, page.description
        )
        .unwrap();
    }
    out.push_str(HOW_TO_READ);
    out
}

fn show_in(pages: &[Page], target: &str) -> Result<String, String> {
    let (slug, anchor) = match target.split_once('#') {
        Some((slug, anchor)) => (slug, Some(anchor)),
        None => (target, None),
    };
    let slug = slug.trim_matches('/');
    let Some(page) = pages.iter().find(|p| p.slug == slug) else {
        return Err(unknown_page(pages, slug));
    };
    let body = page.body();
    let text = match anchor.filter(|a| !a.is_empty()) {
        None => format!("# {}\n\n{body}", page.title),
        Some(anchor) => {
            let headings = headings(body);
            let Some(i) = headings.iter().position(|h| h.anchor == anchor) else {
                let mut message = format!("`{slug}` has no section `{anchor}`.");
                if headings.is_empty() {
                    message.push_str(" It has no sections.");
                } else {
                    message.push_str(" Its sections:");
                    for h in &headings {
                        write!(message, "\n  {slug}#{}", h.anchor).unwrap();
                    }
                }
                return Err(message);
            };
            let level = headings[i].level;
            let end = headings[i + 1..]
                .iter()
                .find(|h| h.level <= level)
                .map_or(body.len(), |h| h.start);
            body[headings[i].start..end].to_owned()
        }
    };
    let mut text = rewrite_links(text.trim_end());
    text.push('\n');
    Ok(text)
}

fn unknown_page(pages: &[Page], slug: &str) -> String {
    let mut close: Vec<(usize, &str)> = pages
        .iter()
        .filter_map(|p| {
            let distance = if !slug.is_empty() && (p.slug.contains(slug) || slug.contains(p.slug)) {
                0
            } else {
                levenshtein(slug, p.slug)
            };
            (distance <= (slug.len().max(p.slug.len()) / 3).max(2)).then_some((distance, p.slug))
        })
        .collect();
    close.sort();
    let mut message = format!("There is no docs page `{slug}`.");
    if !close.is_empty() {
        let names: Vec<_> = close
            .iter()
            .take(3)
            .map(|(_, s)| format!("`{s}`"))
            .collect();
        write!(message, " Did you mean {}?", names.join(", ")).unwrap();
    }
    message.push_str(" Run `chasm docs` for the list of pages.");
    message
}

fn levenshtein(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let next = (row[j + 1] + 1)
                .min(row[j] + 1)
                .min(diagonal + usize::from(ca != *cb));
            diagonal = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}

fn search_in(pages: &[Page], query: &str) -> String {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return "Give words to search for, as in `chasm docs --search \"remove on merge\"`.\n"
            .into();
    }
    let has = |text: &str| {
        let text = text.to_lowercase();
        words.iter().any(|w| text.contains(w.as_str()))
    };
    let mut out = String::new();
    for page in pages {
        let body = page.body();
        let headings = headings(body);
        // Each section's command, heading, text and heading text: the text
        // before the first heading under the page's title and description,
        // then each heading's own text up to the next heading. The heading
        // text is searched, but a line of the text is shown first.
        let mut sections = vec![(
            format!("chasm docs {}", page.slug),
            page.title,
            &body[..headings.first().map_or(body.len(), |h| h.start)],
            format!("{}\n{}\n", page.title, page.description),
        )];
        for (i, h) in headings.iter().enumerate() {
            let end = headings.get(i + 1).map_or(body.len(), |n| n.start);
            let text = body[h.start..end].split_once('\n').map_or("", |(_, t)| t);
            sections.push((
                format!("chasm docs {}#{}", page.slug, h.anchor),
                h.text.as_str(),
                text,
                h.text.clone(),
            ));
        }
        for (command, heading, text, extra) in sections {
            let text = rewrite_links(text);
            let all = format!("{extra}\n{text}").to_lowercase();
            if !words.iter().all(|w| all.contains(w.as_str())) {
                continue;
            }
            let line = text
                .lines()
                .chain(extra.lines())
                .find(|l| has(l))
                .unwrap_or_default()
                .trim();
            let line: String = if line.chars().count() > 100 {
                line.chars().take(99).chain(['…']).collect()
            } else {
                line.to_owned()
            };
            writeln!(out, "{command}  {heading}: {line}").unwrap();
        }
    }
    if out.is_empty() {
        format!("No docs section has all of: {query}. Run `chasm docs` for the list of pages.\n")
    } else {
        out
    }
}

/// An ATX heading in a page's body.
#[derive(Debug, PartialEq)]
struct Heading {
    level: usize,
    text: String,
    anchor: String,
    /// The offset of the heading's line in the body.
    start: usize,
}

/// The body's headings, outside code blocks, with the anchors the docs site
/// gives them.
fn headings(body: &str) -> Vec<Heading> {
    let mut seen = HashMap::new();
    let mut headings = Vec::new();
    let mut offset = 0;
    let mut fence = Fence::default();
    for line in body.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        if fence.code(line) {
            continue;
        }
        let Some((level, text)) = atx_heading(line) else {
            continue;
        };
        let anchor = github_slug(&plain_text(text), &mut seen);
        headings.push(Heading {
            level,
            text: text.to_owned(),
            anchor,
            start,
        });
    }
    headings
}

/// Tracks fenced code blocks across lines.
#[derive(Default)]
struct Fence(Option<(char, usize)>);

impl Fence {
    /// Whether `line` opens, closes or sits inside a code block.
    fn code(&mut self, line: &str) -> bool {
        let trimmed = line.trim_start_matches(' ');
        let marker = (line.len() - trimmed.len() <= 3)
            .then(|| trimmed.chars().next().filter(|c| *c == '`' || *c == '~'))
            .flatten()
            .map(|c| (c, trimmed.chars().take_while(|x| *x == c).count()))
            .filter(|&(c, n)| n >= 3 && !(c == '`' && trimmed[n..].contains('`')));
        match (self.0, marker) {
            (None, Some(open)) => self.0 = Some(open),
            (Some((c, n)), Some((mc, mn)))
                if c == mc && mn >= n && trimmed[mn..].trim().is_empty() =>
            {
                self.0 = None
            }
            (None, None) => return false,
            _ => {}
        }
        true
    }
}

fn atx_heading(line: &str) -> Option<(usize, &str)> {
    let trimmed = line.trim_end();
    let indent = trimmed.len() - trimmed.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let trimmed = &trimmed[indent..];
    let level = trimmed.chars().take_while(|c| *c == '#').count();
    let rest = &trimmed[level..];
    if !(1..=6).contains(&level) || !(rest.is_empty() || rest.starts_with([' ', '\t'])) {
        return None;
    }
    let mut text = rest.trim();
    // An optional closing sequence of `#`s after a space.
    let closed = text.trim_end_matches('#');
    if closed.is_empty() || closed.ends_with([' ', '\t']) {
        text = closed.trim_end();
    }
    Some((level, text))
}

/// A heading's text as the site renders it: link and image targets and HTML
/// tags dropped, keeping their text.
fn plain_text(markdown: &str) -> String {
    let mut out = String::new();
    let mut rest = markdown;
    loop {
        let link = rest
            .find("](")
            .and_then(|i| Some((i, i + 2 + rest[i + 2..].find(')')? + 1)));
        let tag = rest
            .match_indices('<')
            .find(|(i, _)| rest[i + 1..].starts_with(|c: char| c.is_ascii_alphabetic() || c == '/'))
            .and_then(|(i, _)| Some((i, i + rest[i..].find('>')? + 1)));
        let Some((start, end)) = [link, tag].into_iter().flatten().min() else {
            break;
        };
        out.push_str(&rest[..start]);
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// GitHub's heading slug, as github-slugger makes it and the docs site uses:
/// lowercase, punctuation removed, each space a `-`, and `-1`, `-2` and so
/// on after a slug already in `seen`.
fn github_slug(text: &str, seen: &mut HashMap<String, usize>) -> String {
    let base: String = text
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        .map(|c| if c == ' ' { '-' } else { c })
        .collect();
    let mut slug = base.clone();
    while seen.contains_key(&slug) {
        let n = seen.get_mut(&base).unwrap();
        *n += 1;
        slug = format!("{base}-{n}");
    }
    seen.insert(slug.clone(), 0);
    slug
}

/// Rewrites links to pages (`[Hooks](/worktrees/#hooks)`) as the commands
/// that print them (``Hooks (`chasm docs worktrees#hooks`)``), outside code
/// blocks. Other links stay as they are.
fn rewrite_links(markdown: &str) -> String {
    let mut out = String::with_capacity(markdown.len());
    let mut fence = Fence::default();
    for line in markdown.split_inclusive('\n') {
        if fence.code(line) {
            out.push_str(line);
        } else {
            rewrite_line(line, &mut out);
        }
    }
    out
}

/// Rewrites the links of a line whose brackets lie outside its code spans.
/// A link label may itself contain code spans.
fn rewrite_line(line: &str, out: &mut String) {
    let spans = code_spans(line);
    let in_code = |i: usize| spans.iter().any(|s| s.contains(&i));
    let mut done = 0;
    let mut from = 0;
    while let Some(found) = line[from..].find("](/") {
        let i = from + found;
        let target_start = i + 2;
        if in_code(i) {
            from = i + 1;
            continue;
        }
        let Some(len) = line[target_start..].find(')') else {
            break;
        };
        let end = target_start + len + 1;
        if in_code(end - 1) {
            from = i + 1;
            continue;
        }
        let target = &line[target_start..end - 1];
        let open = line[done..i]
            .rmatch_indices('[')
            .map(|(o, _)| done + o)
            .find(|&o| !in_code(o));
        if let (Some(open), Some(command)) = (open, docs_command(target))
            && !(open > 0 && line.as_bytes()[open - 1] == b'!')
        {
            out.push_str(&line[done..open]);
            write!(out, "{} (`{command}`)", &line[open + 1..i]).unwrap();
        } else {
            out.push_str(&line[done..end]);
        }
        done = end;
        from = end;
    }
    out.push_str(&line[done..]);
}

/// The byte ranges of a line's code spans, backticks included.
fn code_spans(line: &str) -> Vec<std::ops::Range<usize>> {
    let mut spans = Vec::new();
    let mut from = 0;
    while let Some(found) = line[from..].find('`') {
        let open = from + found;
        let ticks = line[open..].len() - line[open..].trim_start_matches('`').len();
        let after = open + ticks;
        // The span closes at the next run of exactly as many backticks.
        let close = line[after..]
            .match_indices(&line[open..after])
            .find(|(i, _)| {
                let i = after + i;
                !line[i + ticks..].starts_with('`') && !line[..i].ends_with('`')
            });
        let Some((close, _)) = close else {
            break;
        };
        let end = after + close + ticks;
        spans.push(open..end);
        from = end;
    }
    spans
}

/// The `chasm docs` command for a site path: `/worktrees/`,
/// `/worktrees/#hooks`, or `/` for the index.
fn docs_command(target: &str) -> Option<String> {
    // The first word, without a link title.
    let path = target.split_whitespace().next()?.strip_prefix('/')?;
    let (path, anchor) = match path.split_once('#') {
        Some((path, anchor)) => (path, Some(anchor).filter(|a| !a.is_empty())),
        None => (path, None),
    };
    let slug = path.strip_suffix('/').unwrap_or(path);
    if slug.contains(['/', ' ', '.', '?']) {
        return None;
    }
    Some(match (slug, anchor) {
        ("", None) => "chasm docs".into(),
        ("", Some(_)) => return None,
        (slug, None) => format!("chasm docs {slug}"),
        (slug, Some(anchor)) => format!("chasm docs {slug}#{anchor}"),
    })
}

#[cfg(test)]
mod tests;
