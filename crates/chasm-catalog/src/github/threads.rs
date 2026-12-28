//! The open review threads of a pull request, read whole or not at all.

use serde::Deserialize;

use super::*;

/// Threads asked for at once, fewer each time GitHub gives up on a page, as
/// it does on large pull requests of large repositories.
const PAGE_SIZES: [usize; 4] = [100, 50, 20, 5];
/// The most asked for once a page wasn't answered in time.
const SMALL: usize = 20;
/// Comments of a thread read with it; the rest of an open thread's are read
/// after it.
const COMMENTS: usize = 50;
/// How often a read starts over because the pull request got new commits.
const RESTARTS: usize = 3;
/// What GitHub answers when a query took it too long.
const GAVE_UP: &str = "Something went wrong while executing your query";

/// Whether GitHub answered with `e` as the page was too large for it.
fn too_much(e: &GhError) -> bool {
    match e {
        GhError::Failed(e) => [GAVE_UP, "HTTP 502", "HTTP 504", INCOMPLETE]
            .iter()
            .any(|said| e.contains(said)),
        _ => false,
    }
}

const COMMENT_FIELDS: &str = "pageInfo{hasNextPage endCursor} nodes{id body createdAt url \
 diffHunk isMinimized viewerDidAuthor author{login __typename}}";

/// A pull request's open threads and the commits they were read at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Review {
    /// It is neither merged nor closed.
    pub open: bool,
    pub head: String,
    pub base: String,
    /// Its last change as the read began.
    pub updated_ms: Option<i64>,
    /// None are resolved, outdated or without a comment to show.
    pub threads: Vec<Thread>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thread {
    pub id: String,
    pub path: String,
    /// `None` for a thread on the whole file.
    pub lines: Option<Lines>,
    /// Oldest first.
    pub comments: Vec<Comment>,
}

/// The lines a thread is on in the pull request, as numbered in `commit`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lines {
    /// They are of the version before the pull request.
    pub old: bool,
    /// The first line of a range, unless it is on the other side.
    pub start: Option<u32>,
    pub line: u32,
    /// The commit whose files the numbers are of, or for `old` ones, of what
    /// it starts from: `None` for the pull request's last. GitHub can leave
    /// them at an earlier one when others are pushed.
    pub commit: Option<String>,
    /// The diff the first comment was written on, ending with `line`.
    pub hunk: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comment {
    pub id: String,
    /// `None` for an account that is gone.
    pub author: Option<String>,
    pub bot: bool,
    /// The account `gh` is signed in to wrote it.
    pub mine: bool,
    pub created_ms: i64,
    pub url: String,
    pub body: String,
}

/// Reads the open threads of pull request `number` of `repo`, each `gh` run
/// getting SIGTERM within `timeout`. GitHub gives up on a page before that
/// and says so, so a run it doesn't answer in time has most likely no
/// connection: only one smaller page is asked for then. Both together end
/// within one and a half times `timeout`, and each lasts longer than the
/// ten seconds GitHub takes to give up. An error in any page fails the
/// read, so a thread is never missing without a word.
pub fn threads(
    tools: &Tools,
    gh: &Path,
    repo: &Repo,
    number: u64,
    timeout: Duration,
) -> Result<Review, GhError> {
    let run = |query: &str, vars: &[(String, String)], again: bool| {
        let timeout = timeout * if again { 3 } else { 4 } / 5;
        let out = graphql(tools, gh, &repo.host, query, vars, timeout)?;
        match out.status.success() {
            true => Ok(out.stdout),
            false => Err(out.error()),
        }
    };
    read(repo, number, run)
}

/// How many lines of the diff above a thread's own are kept.
const MORE_LINES: usize = 4;

type Vars<'a> = &'a [(String, String)];

/// [`threads`], with `run` answering a query and its variables, and told
/// whether the one before it wasn't answered in time.
fn read(
    repo: &Repo,
    number: u64,
    mut run: impl FnMut(&str, Vars, bool) -> Result<Vec<u8>, GhError>,
) -> Result<Review, GhError> {
    let mut sizes = PAGE_SIZES.iter().copied().peekable();
    let mut unanswered = false;
    'whole: for _ in 0..RESTARTS {
        let mut after: Option<String> = None;
        let mut nodes: Vec<ThreadNode> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut at: Option<(String, String)> = None;
        // What changes as later pages are read may be on an earlier one.
        let mut updated: Option<Option<i64>> = None;
        loop {
            let size = *sizes.peek().expect("the last size is never dropped");
            let mut vars = vec![var("o", &repo.owner), var("n", &repo.name)];
            vars.extend(after.as_deref().map(|cursor| var("c", cursor)));
            let answer = match run(&page_query(number, size), &vars, unanswered) {
                Err(GhError::TimedOut) if !unanswered && size > PAGE_SIZES[3] => {
                    unanswered = true;
                    sizes.next();
                    while sizes.next_if(|size| *size > SMALL).is_some() {}
                    continue;
                }
                Err(e) if too_much(&e) && size > PAGE_SIZES[3] => {
                    unanswered = false;
                    sizes.next();
                    continue;
                }
                answer => answer?,
            };
            unanswered = false;
            let pull = parse::<Data>(&answer)?.repository.and_then(|r| r.pull);
            let pull = pull.ok_or_else(|| {
                GhError::NoAccess(format!("GitHub has no pull request #{number} in {repo}"))
            })?;
            let ends = (pull.head.clone(), pull.base.clone());
            if *at.get_or_insert_with(|| ends.clone()) != ends {
                continue 'whole;
            }
            let updated_ms = pull.updated_at.as_deref().and_then(unix_ms);
            let updated_ms = *updated.get_or_insert(updated_ms);
            let page = pull.threads;
            // One added meanwhile moves the others to the next page.
            nodes.extend(
                (page.nodes.into_iter().flatten()).filter(|node| seen.insert(node.id.clone())),
            );
            if page.page_info.has_next_page {
                after = Some(cursor(page.page_info)?);
                continue;
            }
            let mut threads = Vec::new();
            for node in nodes.into_iter().filter(|n| !n.resolved && !n.outdated) {
                let run = &mut |query: &str, vars: Vars| run(query, vars, false);
                threads.extend(thread(node, &pull.head, run)?);
            }
            return Ok(Review {
                open: pull.state == "OPEN",
                head: pull.head,
                base: pull.base,
                updated_ms,
                threads,
            });
        }
    }
    Err(GhError::Failed(
        "the pull request kept getting new commits".into(),
    ))
}

fn page_query(number: u64, size: usize) -> String {
    format!(
        "query($o:String!,$n:String!,$c:String){{repository(owner:$o,name:$n){{\
         pullRequest(number:{number}){{state updatedAt headRefOid baseRefOid \
         reviewThreads(first:{size},after:$c){{pageInfo{{hasNextPage endCursor}} nodes{{\
         id isResolved isOutdated subjectType path originalLine diffSide startDiffSide \
         first:comments(first:1){{nodes{{line startLine commit{{oid}}}}}} comments(first:{COMMENTS}){{{COMMENT_FIELDS}}}}}}}}}}}}}"
    )
}

/// `node` of a pull request at `head` as shown, with the comments past its
/// first page; none if nothing of it is.
fn thread(
    node: ThreadNode,
    head: &str,
    run: &mut impl FnMut(&str, Vars) -> Result<Vec<u8>, GhError>,
) -> Result<Option<Thread>, GhError> {
    let mut comments: Vec<CommentNode> = node.comments.nodes.into_iter().flatten().collect();
    let mut info = node.comments.page_info;
    let mut seen: std::collections::HashSet<String> =
        comments.iter().map(|c| c.id.clone()).collect();
    while info.has_next_page {
        let query = format!(
            "query($t:ID!,$c:String){{node(id:$t){{...on PullRequestReviewThread{{\
             comments(first:{COMMENTS},after:$c){{{COMMENT_FIELDS}}}}}}}}}"
        );
        let vars = [var("t", &node.id), var("c", &cursor(info)?)];
        // Resolved and deleted meanwhile, it has no more.
        let Some(page) = parse::<More>(&run(&query, &vars)?)?.node else {
            break;
        };
        comments.extend(
            (page.comments.nodes.into_iter().flatten()).filter(|c| seen.insert(c.id.clone())),
        );
        info = page.comments.page_info;
    }
    let hunk = (comments.first()).map_or_else(String::new, |c| c.diff_hunk.clone());
    // The thread's own numbers can each be of another commit. Its first
    // comment's are of the one it names.
    let on = (node.first.nodes.into_iter().flatten().next()).unwrap_or_default();
    let lines = match (node.subject.as_deref(), on.line.or(node.original_line)) {
        (Some("FILE"), _) | (_, None) => None,
        (_, Some(line)) => {
            let old = node.side.as_deref() == Some("LEFT");
            let start = (on.start_line)
                .filter(|start| *start < line)
                .filter(|_| node.start_side.is_none() || node.start_side == node.side);
            let count = start.map_or(1, |start| line - start + 1) as usize;
            Some(Lines {
                old,
                start,
                line,
                commit: (on.commit.map(|c| c.oid)).filter(|oid| oid != head),
                hunk: leading_to(&hunk, old, count),
            })
        }
    };
    let comments: Vec<Comment> = (comments.into_iter().filter(|c| !c.minimized))
        .map(|c| Comment {
            bot: c.author.as_ref().is_some_and(|a| a.kind == "Bot"),
            author: c.author.map(|a| a.login),
            id: c.id,
            mine: c.mine,
            created_ms: unix_ms(&c.created_at).unwrap_or_default(),
            url: c.url,
            body: c.body,
        })
        .collect();
    Ok((!comments.is_empty()).then_some(Thread {
        id: node.id,
        path: node.path,
        lines,
        comments,
    }))
}

/// The end of `hunk` with the last `count` lines of its side and a few more,
/// under its header: the start of a long one tells nothing of them.
fn leading_to(hunk: &str, old: bool, count: usize) -> String {
    let other = if old { '+' } else { '-' };
    let lines: Vec<&str> = hunk.split('\n').collect();
    let start = (lines.iter().enumerate().rev())
        .filter(|(_, line)| !line.starts_with(other) && !line.starts_with('\\'))
        .nth(count + MORE_LINES)
        .map_or(0, |(at, _)| at);
    let header = (lines.first()).filter(|line| start > 0 && line.starts_with("@@"));
    let kept: Vec<&str> = header.into_iter().chain(&lines[start..]).copied().collect();
    kept.join("\n")
}

fn var(name: &str, value: &str) -> (String, String) {
    (name.to_owned(), value.to_owned())
}

fn cursor(info: PageInfo) -> Result<String, GhError> {
    (info.end_cursor)
        .ok_or_else(|| GhError::Failed("GitHub named no cursor for the next page".into()))
}

fn parse<T: serde::de::DeserializeOwned>(stdout: &[u8]) -> Result<T, GhError> {
    #[derive(Deserialize)]
    struct Answer<T> {
        data: Option<T>,
    }
    let answer: Answer<T> = serde_json::from_slice(stdout)
        .map_err(|e| GhError::Failed(format!("gh printed unreadable JSON: {e}")))?;
    (answer.data).ok_or_else(|| GhError::Failed("gh's answer has no data".into()))
}

#[derive(Deserialize)]
struct Data {
    repository: Option<RepositoryNode>,
}

#[derive(Deserialize)]
struct RepositoryNode {
    #[serde(rename = "pullRequest")]
    pull: Option<PullNode>,
}

#[derive(Deserialize)]
struct PullNode {
    state: String,
    #[serde(rename = "updatedAt")]
    updated_at: Option<String>,
    #[serde(rename = "headRefOid")]
    head: String,
    #[serde(rename = "baseRefOid")]
    base: String,
    #[serde(rename = "reviewThreads")]
    threads: Page<ThreadNode>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page<T> {
    page_info: PageInfo,
    nodes: Vec<Option<T>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadNode {
    id: String,
    #[serde(rename = "isResolved")]
    resolved: bool,
    #[serde(rename = "isOutdated")]
    outdated: bool,
    #[serde(rename = "subjectType")]
    subject: Option<String>,
    path: String,
    original_line: Option<u32>,
    #[serde(rename = "diffSide")]
    side: Option<String>,
    #[serde(rename = "startDiffSide")]
    start_side: Option<String>,
    first: First,
    comments: Page<CommentNode>,
}

#[derive(Deserialize)]
struct First {
    nodes: Vec<Option<OnNode>>,
}

/// The lines a comment is on.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OnNode {
    line: Option<u32>,
    start_line: Option<u32>,
    commit: Option<CommitNode>,
}

#[derive(Deserialize)]
struct CommitNode {
    oid: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommentNode {
    id: String,
    body: String,
    created_at: String,
    url: String,
    #[serde(default)]
    diff_hunk: String,
    #[serde(default, rename = "isMinimized")]
    minimized: bool,
    #[serde(default, rename = "viewerDidAuthor")]
    mine: bool,
    author: Option<AuthorNode>,
}

#[derive(Deserialize)]
struct AuthorNode {
    login: String,
    #[serde(default, rename = "__typename")]
    kind: String,
}

#[derive(Deserialize)]
struct More {
    node: Option<MoreNode>,
}

#[derive(Deserialize)]
struct MoreNode {
    comments: Page<CommentNode>,
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn comment(id: &str) -> Value {
        json!({"id": id, "body": format!("about {id}"), "createdAt": "2026-12-27T10:00:00Z",
               "url": format!("https://github.com/acme/billing/pull/219#{id}"),
               "diffHunk": "@@ -1 +1 @@\n+a", "isMinimized": false, "viewerDidAuthor": false,
               "author": {"login": "maria-lind", "__typename": "User"}})
    }

    fn page(nodes: Vec<Value>, next: Option<&str>) -> Value {
        json!({"pageInfo": {"hasNextPage": next.is_some(), "endCursor": next}, "nodes": nodes})
    }

    fn thread(id: &str, more: Value) -> Value {
        let mut node = json!({"id": id, "isResolved": false, "isOutdated": false,
            "subjectType": "LINE", "path": "a.rs", "originalLine": 9,
            "diffSide": "RIGHT", "startDiffSide": null, "first": on(9, None, "h"),
            "comments": page(vec![comment(&format!("{id}-1"))], None)});
        let fields = node.as_object_mut().unwrap();
        fields.extend(more.as_object().unwrap().clone());
        node
    }

    /// What the first comment says of its lines.
    fn on(line: u32, start: Option<u32>, commit: &str) -> Value {
        json!({"nodes": [{"line": line, "startLine": start, "commit": {"oid": commit}}]})
    }

    fn answer(head: &str, threads: Value) -> Vec<u8> {
        json!({"data": {"repository": {"pullRequest": {"state": "OPEN",
            "updatedAt": "2026-12-27T10:00:00Z", "headRefOid": head, "baseRefOid": "b0",
            "reviewThreads": threads}}}})
        .to_string()
        .into_bytes()
    }

    /// A query and its variables.
    type Asked = (String, Vec<(String, String)>);

    /// Reads with `answers` in their order; what was asked too.
    fn read_all(answers: Vec<Result<Vec<u8>, GhError>>) -> (Result<Review, GhError>, Vec<Asked>) {
        let mut asked = Vec::new();
        let mut answers = answers.into_iter();
        let review = read(&Repo::github("acme", "billing"), 219, |query, vars, _| {
            asked.push((query.to_owned(), vars.to_vec()));
            answers.next().expect("no more is asked")
        });
        assert!(answers.next().is_none(), "all of it is asked");
        (review, asked)
    }

    fn ids(review: &Review) -> Vec<&str> {
        review.threads.iter().map(|t| t.id.as_str()).collect()
    }

    #[test]
    fn every_page_is_read_and_a_thread_only_once() {
        let first = page(
            vec![thread("t1", json!({})), thread("t2", json!({}))],
            Some("x"),
        );
        let second = page(vec![thread("t2", json!({})), thread("t3", json!({}))], None);
        let (review, asked) = read_all(vec![Ok(answer("h", first)), Ok(answer("h", second))]);
        assert_eq!(ids(&review.unwrap()), ["t1", "t2", "t3"]);
        assert!(!asked[0].1.iter().any(|(name, _)| name == "c"));
        assert!(asked[1].1.contains(&var("c", "x")));
    }

    #[test]
    fn the_flags_decide_what_is_dropped() {
        let threads = page(
            vec![
                thread("resolved", json!({"isResolved": true})),
                thread("outdated", json!({"isOutdated": true})),
                thread(
                    "no-line",
                    json!({"first": {"nodes": [{}]}, "originalLine": 4}),
                ),
                thread("file", json!({"subjectType": "FILE", "originalLine": null})),
            ],
            None,
        );
        let review = read_all(vec![Ok(answer("h", threads))]).0.unwrap();
        assert_eq!(ids(&review), ["no-line", "file"]);
        assert_eq!(review.threads[0].lines.as_ref().unwrap().line, 4);
        assert_eq!(review.threads[1].lines, None);
    }

    #[test]
    fn lines_name_the_commit_they_are_numbered_in_unless_it_is_the_last() {
        let threads = page(
            vec![
                thread("last", json!({})),
                thread("earlier", json!({"first": on(47, Some(46), "g")})),
            ],
            None,
        );
        let review = read_all(vec![Ok(answer("h", threads))]).0.unwrap();
        let lines = |n: usize| {
            let lines = review.threads[n].lines.as_ref().unwrap();
            (lines.start, lines.line, lines.commit.as_deref())
        };
        assert_eq!(lines(0), (None, 9, None));
        assert_eq!(lines(1), (Some(46), 47, Some("g")));
    }

    #[test]
    fn minimized_comments_and_accounts_that_are_gone() {
        let mut hidden = comment("hidden");
        hidden["isMinimized"] = json!(true);
        let mut ghost = comment("ghost");
        ghost["author"] = json!(null);
        let mut bot = comment("bot");
        bot["author"] = json!({"login": "coderabbitai", "__typename": "Bot"});
        let threads = page(
            vec![
                thread(
                    "all-hidden",
                    json!({"comments": page(vec![hidden.clone()], None)}),
                ),
                thread(
                    "t",
                    json!({"comments": page(vec![hidden, ghost, bot], None)}),
                ),
            ],
            None,
        );
        let review = read_all(vec![Ok(answer("h", threads))]).0.unwrap();
        assert_eq!(ids(&review), ["t"]);
        let who: Vec<_> = (review.threads[0].comments.iter())
            .map(|c| (c.author.as_deref(), c.bot))
            .collect();
        assert_eq!(who, [(None, false), (Some("coderabbitai"), true)]);
    }

    #[test]
    fn the_rest_of_a_long_thread_is_read_only_if_it_is_open() {
        let long = page(vec![comment("c1")], Some("more"));
        let threads = page(
            vec![
                thread("done", json!({"isResolved": true, "comments": long})),
                thread(
                    "open",
                    json!({"comments": page(vec![comment("c1")], Some("more"))}),
                ),
            ],
            None,
        );
        let rest = json!({"data": {"node": {"comments": page(vec![comment("c2")], None)}}});
        let (review, asked) = read_all(vec![
            Ok(answer("h", threads)),
            Ok(rest.to_string().into_bytes()),
        ]);
        assert_eq!(review.unwrap().threads[0].comments.len(), 2);
        assert_eq!(asked[1].1, [var("t", "open"), var("c", "more")]);
    }

    /// It says so in other ways too.
    #[test]
    fn a_page_that_fails_for_its_size_is_asked_for_in_smaller_ones() {
        let failed = |e: &str| GhError::Failed(e.to_owned());
        for e in [
            failed("gh failed (exit status: 1): gh: HTTP 502"),
            failed("gh failed (exit status: 1): gh: HTTP 504"),
            failed(INCOMPLETE),
        ] {
            let threads = page(vec![thread("t", json!({}))], None);
            let (review, asked) = read_all(vec![Err(e), Ok(answer("h", threads))]);
            assert_eq!(ids(&review.unwrap()), ["t"]);
            assert!(asked[1].0.contains("reviewThreads(first:50,"));
        }
    }

    #[test]
    fn new_commits_between_pages_start_the_read_over() {
        let first = || page(vec![thread("old", json!({}))], Some("x"));
        let last = |id: &str| page(vec![thread(id, json!({}))], None);
        let (review, _) = read_all(vec![
            Ok(answer("h1", first())),
            Ok(answer("h2", last("t2"))),
            Ok(answer("h2", last("new"))),
        ]);
        let review = review.unwrap();
        assert_eq!((review.head.as_str(), ids(&review)), ("h2", vec!["new"]));
    }

    /// GitHub gives the diff from its first line, a whole new file's too.
    #[test]
    fn of_the_diff_only_what_leads_to_the_lines_is_kept() {
        let long: String = (1..=5000)
            .map(|n| format!("\n+line {n}\n-was {n}"))
            .collect();
        let hunk = |side: &str, start: Option<u32>| {
            let mut first = comment("c");
            first["diffHunk"] = json!(format!("@@ -1,5000 +1,5000 @@{long}"));
            let fields = json!({"first": on(5000, start, "h"), "diffSide": side,
                "comments": page(vec![first], None)});
            let review = read_all(vec![Ok(answer("h", page(vec![thread("t", fields)], None)))]);
            review.0.unwrap().threads[0].lines.clone().unwrap().hunk
        };
        assert_eq!(
            hunk("RIGHT", None).lines().next(),
            Some("@@ -1,5000 +1,5000 @@")
        );
        assert!(hunk("RIGHT", None).ends_with("+line 5000\n-was 5000"));
        assert!(hunk("RIGHT", None).len() < 1000);
        let range = hunk("LEFT", Some(4900));
        assert!(range.contains("-was 4900\n") && range.len() < 10_000);
    }
}
