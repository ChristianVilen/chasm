//! A repository's newest open issues and pull requests, and those that
//! involve the user, read from GitHub with `gh`. Nothing here writes to
//! GitHub.

use std::collections::BTreeMap;
use std::path::Path;
use std::thread;
use std::time::Duration;

use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::Tools;
use crate::github::{self, Checks, GhError, Repo};
use crate::pulls;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Issue,
    Pull,
}

/// How an item involves the user; the first that applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Involves {
    Review,
    Assigned,
    Mentioned,
}

/// An open issue or pull request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub kind: Kind,
    pub number: u64,
    pub title: String,
    /// The author's login; empty for a deleted account.
    pub author: String,
    /// When it was opened, in Unix milliseconds.
    pub created_ms: i64,
    /// Always false for an issue.
    pub draft: bool,
    /// Always `None` for an issue.
    pub checks: Option<Checks>,
    pub involves: Option<Involves>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inbox {
    /// The signed-in user's login.
    pub viewer: String,
    /// All the repository's open issues, listed or not.
    pub open_issues: u64,
    /// All the repository's open pull requests, listed or not.
    pub open_pulls: u64,
    /// The newest open issues and pull requests and all those involving the
    /// user, newest first, each once.
    pub items: Vec<Item>,
}

const QUERY: &str = "query($o:String!,$n:String!,$r:String!,$a:String!,$m:String!){\
 viewer{login} repository(owner:$o,name:$n){\
 issues(states:OPEN,first:50,orderBy:{field:CREATED_AT,direction:DESC}){totalCount nodes{...I}}\
 pullRequests(states:OPEN,first:50,orderBy:{field:CREATED_AT,direction:DESC}){totalCount nodes{...P}}}\
 review:search(query:$r,type:ISSUE,first:100){...S}\
 assigned:search(query:$a,type:ISSUE,first:100){...S}\
 mentioned:search(query:$m,type:ISSUE,first:100){...S}}";
/// One more page of a search.
const MORE: &str = "query($q:String!,$c:String!){\
 search(query:$q,type:ISSUE,first:100,after:$c){...S}}";
/// What [`QUERY`] and [`MORE`] read of each item and search.
const FRAGMENTS: &str = " fragment I on Issue{__typename number title createdAt author{login}}\
 fragment P on PullRequest{__typename number title createdAt isDraft author{login} statusCheckRollup{state}}\
 fragment S on SearchResultItemConnection{pageInfo{hasNextPage endCursor} nodes{...I ...P}}";
/// GitHub returns at most 1,000 results of a search.
const PAGES: usize = 10;

/// Each search and how its results involve the user. `repo:` takes only
/// `owner/name`: the host is the one gh is asked.
fn searches(repo: &Repo) -> [(Involves, String); 3] {
    let scope = format!("repo:{}/{} is:open", repo.owner, repo.name);
    [
        (
            Involves::Review,
            format!("{scope} is:pr review-requested:@me"),
        ),
        (Involves::Assigned, format!("{scope} assignee:@me")),
        (Involves::Mentioned, format!("{scope} mentions:@me")),
    ]
}

/// Joins the lists: one item per number, with its strongest involvement.
fn join(newest: Vec<Item>, involving: Vec<Item>) -> Vec<Item> {
    let mut by_number = BTreeMap::<u64, Item>::new();
    for item in newest.into_iter().chain(involving) {
        let involves = item.involves;
        let known = by_number.entry(item.number).or_insert(item);
        known.involves = match (known.involves, involves) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
    }
    let mut items: Vec<_> = by_number.into_values().collect();
    items.sort_by_key(|i| std::cmp::Reverse((i.created_ms, i.number)));
    items
}

/// Reads `repo`'s inbox, each `gh` run getting SIGTERM after `timeout` and
/// each after the first starting `pace` after the one before ended.
/// An error anywhere, in any page of any search, fails the whole read: a
/// partial answer would make old items look new in a later one.
pub fn read(
    tools: &Tools,
    gh: &Path,
    repo: &Repo,
    timeout: Duration,
    pace: Duration,
) -> Result<Inbox, GhError> {
    let run = |query: &str, vars: &[(String, String)]| {
        let query = format!("{query}{FRAGMENTS}");
        let out = github::graphql(tools, gh, &repo.host, &query, vars, timeout)?;
        // gh exits unsuccessfully for any `errors` entry.
        if !out.status.success() {
            return Err(out.error());
        }
        Ok(out.stdout)
    };
    let var = |name: &str, value: &str| (name.to_owned(), value.to_owned());
    let searches = searches(repo);
    let [(_, review), (_, assigned), (_, mentioned)] = &searches;
    let vars = [
        var("o", &repo.owner),
        var("n", &repo.name),
        var("r", review),
        var("a", assigned),
        var("m", mentioned),
    ];
    let first: First = parse(&run(QUERY, &vars)?)?;
    let repository = first
        .repository
        .ok_or_else(|| GhError::Failed("GitHub has no such repository".into()))?;

    let newest = repository
        .issues
        .nodes
        .into_iter()
        .chain(repository.pull_requests.nodes)
        .flatten()
        .map(|node| node.item(None))
        .collect::<Result<_, _>>()?;
    let mut involving = Vec::new();
    let pages = [first.review, first.assigned, first.mentioned];
    for ((involves, search), mut page) in searches.iter().zip(pages) {
        for page_number in 1.. {
            for node in page.nodes.into_iter().flatten() {
                involving.push(node.item(Some(*involves))?);
            }
            if !page.page_info.has_next_page || page_number == PAGES {
                break;
            }
            let cursor = page.page_info.end_cursor.ok_or_else(|| {
                GhError::Failed("GitHub named no cursor for a search's next page".into())
            })?;
            let vars = [var("q", search), var("c", &cursor)];
            thread::sleep(pace);
            page = parse::<More>(&run(MORE, &vars)?)?.search;
        }
    }
    Ok(Inbox {
        viewer: first.viewer.login,
        open_issues: repository.issues.total_count,
        open_pulls: repository.pull_requests.total_count,
        items: join(newest, involving),
    })
}

/// The data of gh's answer, which must have no `errors` beside it.
fn parse<T: DeserializeOwned>(stdout: &[u8]) -> Result<T, GhError> {
    let unreadable =
        |e: serde_json::Error| GhError::Failed(format!("gh printed unreadable JSON: {e}"));
    let answer: Answer = serde_json::from_slice(stdout).map_err(unreadable)?;
    // Before the data's shape: an error may have left nulls in it.
    if let Some(e) = answer.errors.first() {
        return Err(GhError::Failed(format!("GitHub said: {}", e.message)));
    }
    let data = answer
        .data
        .ok_or_else(|| GhError::Failed("gh's answer has no data".into()))?;
    serde_json::from_value(data).map_err(unreadable)
}

#[derive(Deserialize)]
struct Answer {
    data: Option<serde_json::Value>,
    #[serde(default)]
    errors: Vec<GraphError>,
}

#[derive(Deserialize)]
struct GraphError {
    #[serde(default)]
    message: String,
}

#[derive(Deserialize)]
struct First {
    viewer: Login,
    repository: Option<Repository>,
    review: Search,
    assigned: Search,
    mentioned: Search,
}

#[derive(Deserialize)]
struct More {
    search: Search,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repository {
    issues: Open,
    pull_requests: Open,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Open {
    total_count: u64,
    nodes: Vec<Option<Node>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Search {
    page_info: PageInfo,
    nodes: Vec<Option<Node>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Node {
    #[serde(rename = "__typename")]
    typename: Typename,
    number: u64,
    title: String,
    created_at: String,
    #[serde(default)]
    is_draft: bool,
    author: Option<Login>,
    #[serde(default)]
    status_check_rollup: Option<Rollup>,
}

#[derive(Deserialize)]
enum Typename {
    Issue,
    PullRequest,
}

#[derive(Deserialize)]
struct Login {
    login: String,
}

#[derive(Deserialize)]
struct Rollup {
    state: String,
}

impl Node {
    fn item(self, involves: Option<Involves>) -> Result<Item, GhError> {
        let created_ms = github::unix_ms(&self.created_at).ok_or_else(|| {
            GhError::Failed(format!(
                "GitHub sent an unreadable time: {}",
                self.created_at
            ))
        })?;
        Ok(Item {
            kind: match self.typename {
                Typename::Issue => Kind::Issue,
                Typename::PullRequest => Kind::Pull,
            },
            number: self.number,
            title: self.title,
            author: self.author.map(|a| a.login).unwrap_or_default(),
            created_ms,
            draft: self.is_draft,
            checks: self
                .status_check_rollup
                .and_then(|r| pulls::checks(&r.state)),
            involves,
        })
    }
}

/// `read` runs a stub `gh`, a shell script.
#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use serde_json::{Value, json};

    use super::*;

    fn issue(number: u64) -> Value {
        json!({"__typename": "Issue", "number": number, "title": format!("Issue {number}"),
               "createdAt": format!("2026-01-{number:02}T00:00:00Z"),
               "author": {"login": "ann"}})
    }

    fn pull(number: u64) -> Value {
        json!({"__typename": "PullRequest", "number": number,
               "title": format!("Pull {number}"),
               "createdAt": format!("2026-01-{number:02}T00:00:00Z"),
               "isDraft": true, "author": null,
               "statusCheckRollup": {"state": "FAILURE"}})
    }

    fn search(nodes: &[Value], next: Option<&str>) -> Value {
        json!({"pageInfo": {"hasNextPage": next.is_some(), "endCursor": next},
               "nodes": nodes})
    }

    fn open(total: u64, nodes: &[Value]) -> Value {
        json!({"totalCount": total, "nodes": nodes})
    }

    fn answer(issues: Value, pulls: Value, searches: [Value; 3]) -> Value {
        let [review, assigned, mentioned] = searches;
        json!({"data": {
            "viewer": {"login": "me"},
            "repository": {"issues": issues, "pullRequests": pulls},
            "review": review, "assigned": assigned, "mentioned": mentioned}})
    }

    fn none() -> Value {
        search(&[], None)
    }

    /// Reads an inbox from a `gh` that prints `first`, then `more[c]` when
    /// asked for the page after cursor `c`, and exits with `status`.
    fn read_stub(first: &Value, more: &[(&str, Value)], status: i32) -> Result<Inbox, GhError> {
        read_paced(first, more, status, Duration::ZERO)
    }

    fn read_paced(
        first: &Value,
        more: &[(&str, Value)],
        status: i32,
        pace: Duration,
    ) -> Result<Inbox, GhError> {
        let dir = tempfile::tempdir().unwrap();
        let mut script = "#!/bin/sh\ncase \"$*\" in\n".to_owned();
        for (i, (cursor, page)) in more.iter().enumerate() {
            let file = dir.path().join(format!("page{i}"));
            std::fs::write(&file, page.to_string()).unwrap();
            script += &format!("*\" c={cursor}\"*) cat '{}';;\n", file.display());
        }
        let file = dir.path().join("first");
        std::fs::write(&file, first.to_string()).unwrap();
        script += &format!("*) cat '{}';;\nesac\nexit {status}\n", file.display());
        let gh = dir.path().join("gh");
        std::fs::write(&gh, script).unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let repo = Repo::github("acme", "widget");
        read(&Tools::inherit(), &gh, &repo, Duration::from_secs(10), pace)
    }

    fn involvement(inbox: &Inbox) -> Vec<(u64, Option<Involves>)> {
        inbox.items.iter().map(|i| (i.number, i.involves)).collect()
    }

    #[test]
    fn each_number_is_listed_once_with_its_strongest_involvement() {
        let first = answer(
            open(70, &[issue(3), issue(1)]),
            open(9, &[pull(2)]),
            [
                search(&[pull(2)], None),
                search(&[pull(2), issue(1)], None),
                search(&[issue(4), issue(1), pull(2)], None),
            ],
        );
        let inbox = read_stub(&first, &[], 0).unwrap();
        assert_eq!(
            (inbox.viewer.as_str(), inbox.open_issues, inbox.open_pulls),
            ("me", 70, 9)
        );
        assert_eq!(
            involvement(&inbox),
            [
                (4, Some(Involves::Mentioned)),
                (3, None),
                (2, Some(Involves::Review)),
                (1, Some(Involves::Assigned)),
            ]
        );
        assert_eq!(
            inbox.items[2],
            Item {
                kind: Kind::Pull,
                number: 2,
                title: "Pull 2".into(),
                author: String::new(),
                created_ms: github::unix_ms("2026-01-02T00:00:00Z").unwrap(),
                draft: true,
                checks: Some(Checks::Failing),
                involves: Some(Involves::Review),
            }
        );
        assert_eq!(
            (inbox.items[1].kind, inbox.items[1].author.as_str()),
            (Kind::Issue, "ann")
        );
    }

    #[test]
    fn every_page_of_a_search_is_read() {
        let first = answer(
            open(0, &[]),
            open(0, &[]),
            [
                none(),
                search(&[issue(1)], Some("a1")),
                search(&[issue(4)], Some("m1")),
            ],
        );
        let page = |nodes: &[Value], next| json!({"data": {"search": search(nodes, next)}});
        let more = [
            ("a1", page(&[issue(2)], Some("a2"))),
            ("a2", page(&[issue(3)], None)),
            ("m1", page(&[issue(5)], None)),
        ];
        let inbox = read_stub(&first, &more, 0).unwrap();
        let assigned = Some(Involves::Assigned);
        let mentioned = Some(Involves::Mentioned);
        assert_eq!(
            involvement(&inbox),
            [
                (5, mentioned),
                (4, mentioned),
                (3, assigned),
                (2, assigned),
                (1, assigned),
            ]
        );
    }

    #[test]
    fn a_repository_with_issues_turned_off_has_only_pulls() {
        let first = answer(open(0, &[]), open(1, &[pull(2)]), [none(), none(), none()]);
        let inbox = read_stub(&first, &[], 0).unwrap();
        assert_eq!(inbox.open_issues, 0);
        assert_eq!(involvement(&inbox), [(2, None)]);
    }

    #[test]
    fn an_error_beside_partial_data_fails_the_read() {
        let mut first = answer(open(1, &[issue(1)]), open(0, &[]), [none(), none(), none()]);
        first["data"]["mentioned"] = Value::Null;
        first["errors"] = json!([{"message": "timed out"}]);
        // gh exits 1 for it, but its answer alone is enough to refuse.
        for status in [0, 1] {
            let err = read_stub(&first, &[], status).unwrap_err();
            assert!(matches!(err, GhError::Failed(_)), "{err:?}");
        }
    }

    #[test]
    fn each_further_page_waits_for_the_pace() {
        let first = answer(
            open(0, &[]),
            open(0, &[]),
            [
                none(),
                search(&[issue(1)], Some("a1")),
                search(&[issue(2)], Some("m1")),
            ],
        );
        let page = json!({"data": {"search": none()}});
        let more = [("a1", page.clone()), ("m1", page)];
        let pace = Duration::from_millis(300);
        let started = std::time::Instant::now();
        read_paced(&first, &more, 0, pace).unwrap();
        assert!(started.elapsed() >= 2 * pace);
    }

    #[test]
    fn an_error_in_a_later_page_fails_the_read() {
        let first = answer(
            open(0, &[]),
            open(0, &[]),
            [none(), search(&[issue(1)], Some("a1")), none()],
        );
        let page = json!({"data": {"search": search(&[issue(2)], None)},
                          "errors": [{"message": "rate limited"}]});
        let err = read_stub(&first, &[("a1", page)], 0).unwrap_err();
        assert_eq!(err, GhError::Failed("GitHub said: rate limited".into()));
    }

    #[test]
    fn a_missing_repository_fails_the_read() {
        let mut first = answer(open(0, &[]), open(0, &[]), [none(), none(), none()]);
        first["data"]["repository"] = Value::Null;
        assert!(read_stub(&first, &[], 0).is_err());
        first["errors"] = json!([{"type": "NOT_FOUND", "path": ["repository"]}]);
        assert!(read_stub(&first, &[], 1).is_err());
    }

    #[test]
    fn gh_without_credentials_is_reported_as_signed_out() {
        let err = read_stub(&json!({}), &[], 4).unwrap_err();
        assert_eq!(err, GhError::Unauthenticated("github.com".into()));
    }
}
