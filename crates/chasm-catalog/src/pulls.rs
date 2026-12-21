//! A repository's open pull requests, to pick one to check out, and one
//! pull request's head and base, read from GitHub with `gh`. Nothing here
//! writes to GitHub.

use std::path::Path;
use std::time::Duration;

use serde::Deserialize;

use crate::Tools;
use crate::github::{self, Checks, GhError, Hosts, Repo};

/// Open pull requests listed, newest first; a pull request asked by
/// number need not be among them.
const LISTED: usize = 50;
/// Pull requests awaiting the user's review that are listed first.
const REQUESTED: usize = 30;

/// A pull request as the picker shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenPull {
    pub number: u64,
    pub title: String,
    /// The author's login; empty for a deleted account.
    pub author: String,
    pub draft: bool,
    pub checks: Option<Checks>,
    /// The user's review is requested, directly or through a team.
    pub review_requested: bool,
    /// The head branch's name; empty when its fork was deleted.
    pub branch: String,
    /// The login owning the fork the head is in; empty when the head is
    /// in the repository itself.
    pub fork: String,
    /// When it was last updated, in RFC 3339; empty if GitHub didn't say.
    pub updated: String,
}

/// A pull request's head and base, what checking it out needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullHead {
    pub number: u64,
    pub title: String,
    pub open: bool,
    /// The repository it merges into.
    pub base: Repo,
    pub base_ref: String,
    /// The repository its branch is in; `None` once that is deleted.
    pub head: Option<Repo>,
    pub head_ref: String,
}

/// What the user gave to name a pull request: its number, `#` and a
/// number, or its URL on GitHub.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selector {
    pub number: u64,
    /// The repository a URL names.
    pub repo: Option<Repo>,
}

impl Selector {
    /// The pull request `text` names; a URL's host must be one of `hosts`.
    pub fn parse(hosts: &Hosts, text: &str) -> Result<Self, String> {
        let text = text.trim();
        let bad = || format!("{text:?} is not a pull request number or URL");
        // GitHub's numbers are GraphQL Ints.
        let number = |s: &str| {
            s.parse::<u64>()
                .ok()
                .filter(|n| (1..=i32::MAX as u64).contains(n))
        };
        if let Some(n) = number(text.strip_prefix('#').unwrap_or(text)) {
            return Ok(Self {
                number: n,
                repo: None,
            });
        }
        let rest = text
            .strip_prefix("https://")
            .or_else(|| text.strip_prefix("http://"))
            .unwrap_or(text);
        let rest = rest.strip_prefix("www.").unwrap_or(rest);
        let (host, rest) = rest.split_once('/').ok_or_else(bad)?;
        // owner/name/pull/N, then perhaps /files, a query or a fragment.
        let rest = rest.split(['?', '#']).next().unwrap_or_default();
        let mut parts = rest.split('/');
        let (Some(owner), Some(name), Some("pull"), Some(n)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(bad());
        };
        let repo =
            Repo::from_url(hosts, &format!("https://{host}/{owner}/{name}")).ok_or_else(bad)?;
        Ok(Self {
            number: number(n).ok_or_else(bad)?,
            repo: Some(repo),
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListNode {
    number: u64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    is_draft: bool,
    #[serde(default)]
    author: Option<Login>,
    #[serde(default)]
    status_check_rollup: Option<Rollup>,
    #[serde(default)]
    head_ref_name: String,
    #[serde(default)]
    is_cross_repository: bool,
    #[serde(default)]
    head_repository_owner: Option<Login>,
    #[serde(default)]
    updated_at: String,
}

#[derive(Deserialize)]
struct Login {
    login: String,
}

#[derive(Deserialize)]
struct Rollup {
    state: String,
}

#[derive(Deserialize)]
struct Nodes<T> {
    nodes: Vec<Option<T>>,
}

#[derive(Deserialize)]
struct ListRepo {
    #[serde(rename = "pullRequests")]
    pull_requests: Nodes<ListNode>,
}

#[derive(Deserialize)]
struct ListData {
    repository: Option<ListRepo>,
    #[serde(default)]
    search: Option<Nodes<serde_json::Value>>,
}

#[derive(Deserialize)]
struct Answer<T> {
    data: Option<T>,
    #[serde(default)]
    errors: Vec<GraphError>,
}

#[derive(Deserialize)]
struct GraphError {
    #[serde(rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    path: Vec<serde_json::Value>,
    #[serde(default)]
    message: String,
}

const LIST_FIELDS: &str = "number title isDraft author{login} statusCheckRollup{state} \
     headRefName isCrossRepository headRepositoryOwner{login} updatedAt";

/// `repo`'s open pull requests: those awaiting the user's review first,
/// then the rest, most recently updated first.
pub fn list_open(
    tools: &Tools,
    gh: &Path,
    repo: &Repo,
    timeout: Duration,
) -> Result<Vec<OpenPull>, GhError> {
    let query = format!(
        "query($o:String!,$n:String!,$q:String!){{\
         repository(owner:$o,name:$n){{pullRequests(states:OPEN,first:{LISTED},\
         orderBy:{{field:UPDATED_AT,direction:DESC}}){{nodes{{{LIST_FIELDS}}}}}}}\
         search(query:$q,type:ISSUE,first:{REQUESTED}){{nodes{{...on PullRequest{{{LIST_FIELDS}}}}}}}}}"
    );
    let vars = [
        ("o".to_owned(), repo.owner.clone()),
        ("n".to_owned(), repo.name.clone()),
        ("q".to_owned(), review_requested_query(repo)),
    ];
    let out = github::graphql(tools, gh, &repo.host, &query, &vars, timeout)?;
    // An error in the search, or in a pull request's checks, leaves the
    // repository's list.
    match parse_list(&out.stdout) {
        Err(_) if !out.status.success() => Err(out.error()),
        listed => listed,
    }
}

/// The search for `repo`'s pull requests awaiting the user's review. Its
/// `repo:` takes only `owner/name`: the host is the one gh is asked.
fn review_requested_query(repo: &Repo) -> String {
    format!(
        "repo:{}/{} is:pr is:open review-requested:@me",
        repo.owner, repo.name
    )
}

fn parse_list(stdout: &[u8]) -> Result<Vec<OpenPull>, GhError> {
    let answer: Answer<ListData> = serde_json::from_slice(stdout)
        .map_err(|e| GhError::Failed(format!("gh printed unreadable JSON: {e}")))?;
    let data = answer
        .data
        .ok_or_else(|| GhError::Failed("gh's answer has no data".into()))?;
    let repo = data
        .repository
        .ok_or_else(|| GhError::Failed("GitHub has no such repository".into()))?;
    let pull = |n: ListNode, review_requested: bool| OpenPull {
        number: n.number,
        title: n.title,
        author: n.author.map(|a| a.login).unwrap_or_default(),
        draft: n.is_draft,
        checks: n.status_check_rollup.and_then(|r| checks(&r.state)),
        review_requested,
        branch: match n.is_cross_repository && n.head_repository_owner.is_none() {
            true => String::new(),
            false => n.head_ref_name,
        },
        fork: if n.is_cross_repository {
            n.head_repository_owner.map(|o| o.login).unwrap_or_default()
        } else {
            String::new()
        },
        updated: n.updated_at,
    };
    // A search hit that isn't a pull request is an empty object.
    let mut out: Vec<OpenPull> = data
        .search
        .map(|s| s.nodes)
        .unwrap_or_default()
        .into_iter()
        .flatten()
        .filter_map(|v| serde_json::from_value::<ListNode>(v).ok())
        .map(|n| pull(n, true))
        .collect();
    for node in repo.pull_requests.nodes.into_iter().flatten() {
        if !out.iter().any(|p| p.number == node.number) {
            out.push(pull(node, false));
        }
    }
    Ok(out)
}

pub(crate) fn checks(state: &str) -> Option<Checks> {
    match state {
        "SUCCESS" => Some(Checks::Passing),
        "FAILURE" | "ERROR" => Some(Checks::Failing),
        "PENDING" | "EXPECTED" => Some(Checks::Pending),
        _ => None,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HeadNode {
    number: u64,
    #[serde(default)]
    title: String,
    state: String,
    base_ref_name: String,
    head_ref_name: String,
    #[serde(default)]
    head_repository: Option<HeadRepo>,
}

#[derive(Deserialize)]
struct HeadRepo {
    name: String,
    owner: Login,
}

#[derive(Deserialize)]
struct HeadRepoNode {
    #[serde(rename = "pullRequest")]
    pull_request: Option<HeadNode>,
}

#[derive(Deserialize)]
struct HeadData {
    repository: Option<HeadRepoNode>,
}

/// Pull request `number` of `repo`, `None` if it has no such one.
pub fn head(
    tools: &Tools,
    gh: &Path,
    repo: &Repo,
    number: u64,
    timeout: Duration,
) -> Result<Option<PullHead>, GhError> {
    let query = format!(
        "query($o:String!,$n:String!){{repository(owner:$o,name:$n){{\
         pullRequest(number:{number}){{number title state baseRefName headRefName \
         headRepository{{name owner{{login}}}}}}}}}}"
    );
    let vars = [
        ("o".to_owned(), repo.owner.clone()),
        ("n".to_owned(), repo.name.clone()),
    ];
    let out = github::graphql(tools, gh, &repo.host, &query, &vars, timeout)?;
    match parse_head(&out.stdout, repo) {
        Err(_) if !out.status.success() => Err(out.error()),
        found => found,
    }
}

fn parse_head(stdout: &[u8], repo: &Repo) -> Result<Option<PullHead>, GhError> {
    let answer: Answer<HeadData> = serde_json::from_slice(stdout)
        .map_err(|e| GhError::Failed(format!("gh printed unreadable JSON: {e}")))?;
    let data = answer
        .data
        .ok_or_else(|| GhError::Failed("gh's answer has no data".into()))?;
    // A missing pull request is a NOT_FOUND error on it beside a null
    // answer; any other error is one.
    let Some(node) = data.repository.and_then(|r| r.pull_request) else {
        let missing = !answer.errors.is_empty()
            && answer.errors.iter().all(|e| {
                e.kind.as_deref() == Some("NOT_FOUND")
                    && e.path
                        .iter()
                        .map(|p| p.as_str())
                        .eq([Some("repository"), Some("pullRequest")])
            });
        if missing {
            return Ok(None);
        }
        return Err(GhError::Failed(match answer.errors.first() {
            Some(e) if !e.message.is_empty() => format!("GitHub said: {}", e.message),
            _ => format!("GitHub has no answer about {repo}'s pull request"),
        }));
    };
    let head = match node.head_repository {
        Some(h) => Some(
            Repo::in_host(&repo.host, &format!("{}/{}", h.owner.login, h.name))
                .ok_or_else(|| GhError::Failed("gh named an unreadable head repository".into()))?,
        ),
        None => None,
    };
    Ok(Some(PullHead {
        number: node.number,
        title: node.title,
        open: node.state == "OPEN",
        base: repo.clone(),
        base_ref: node.base_ref_name,
        head,
        head_ref: node.head_ref_name,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(owner: &str, name: &str) -> Repo {
        Repo::github(owner, name)
    }

    #[test]
    fn the_review_search_names_the_repository_without_its_host() {
        for host in [crate::github::GITHUB_COM, "ghe.acme.test"] {
            assert_eq!(
                review_requested_query(&Repo::on(host, "acme", "widget")),
                "repo:acme/widget is:pr is:open review-requested:@me",
                "{host}"
            );
        }
    }

    #[test]
    fn selectors_are_numbers_or_pull_request_urls() {
        for (text, number, r) in [
            ("42", 42, None),
            (" #42 ", 42, None),
            (
                "https://github.com/Acme/Widget/pull/42",
                42,
                Some(("acme", "widget")),
            ),
            (
                "github.com/acme/widget/pull/42/files",
                42,
                Some(("acme", "widget")),
            ),
            (
                "https://github.com/acme/widget/pull/42#discussion_r1",
                42,
                Some(("acme", "widget")),
            ),
        ] {
            let sel = Selector::parse(&Hosts::default(), text).unwrap();
            assert_eq!(sel.number, number, "{text}");
            assert_eq!(sel.repo, r.map(|(o, n)| repo(o, n)), "{text}");
        }
        for text in [
            "",
            "0",
            "-3",
            "abc",
            "https://gitlab.com/acme/widget/pull/42",
            "https://github.com/acme/widget/issues/42",
            "https://github.com/acme/widget/pull/x",
        ] {
            assert!(Selector::parse(&Hosts::default(), text).is_err(), "{text}");
        }
    }

    #[test]
    fn a_pull_requests_url_names_it_on_its_own_host() {
        let hosts = Hosts::default();
        hosts.learn("ghe.acme.test");
        for repo in [
            Repo::github("acme", "widget"),
            Repo::on("ghe.acme.test", "acme", "widget"),
        ] {
            let sel = Selector::parse(&hosts, &repo.pull_url(17300)).unwrap();
            assert_eq!(sel.number, 17300, "{repo}");
            assert_eq!(sel.repo.as_ref(), Some(&repo));
        }
        assert_eq!(
            Repo::on("ghe.acme.test", "acme", "widget").pull_url(7),
            "https://ghe.acme.test/acme/widget/pull/7"
        );
    }

    #[test]
    fn review_requests_come_first_and_once() {
        let json = br#"{"data":{
            "repository":{"pullRequests":{"nodes":[
                {"number":7,"title":"Seven","isDraft":false,"author":{"login":"ann"},
                 "statusCheckRollup":{"state":"SUCCESS"}},
                {"number":5,"title":"Five","isDraft":true,"author":null,
                 "statusCheckRollup":null}
            ]}},
            "search":{"nodes":[
                {"number":5,"title":"Five","isDraft":true,"author":null,
                 "statusCheckRollup":{"state":"FAILURE"}},
                {}
            ]}}}"#;
        let pulls = parse_list(json).unwrap();
        let summary: Vec<_> = pulls
            .iter()
            .map(|p| (p.number, p.review_requested, p.checks, p.author.as_str()))
            .collect();
        assert_eq!(
            summary,
            [
                (5, true, Some(Checks::Failing), ""),
                (7, false, Some(Checks::Passing), "ann"),
            ]
        );
    }

    #[test]
    fn a_listed_pull_names_its_branch_and_the_fork_it_comes_from() {
        let json = br#"{"data":{"repository":{"pullRequests":{"nodes":[
            {"number":2,"title":"Own","isDraft":false,"author":null,
             "statusCheckRollup":null,"headRefName":"fix/own",
             "isCrossRepository":false,"headRepositoryOwner":{"login":"acme"}},
            {"number":1,"title":"Theirs","isDraft":false,"author":null,
             "statusCheckRollup":null,"headRefName":"patch-1",
             "isCrossRepository":true,"headRepositoryOwner":{"login":"jlee"}},
            {"number":3,"title":"Gone","isDraft":false,"author":null,
             "statusCheckRollup":null,"headRefName":"main",
             "isCrossRepository":true,"headRepositoryOwner":null}
        ]}},"search":{"nodes":[]}}}"#;
        let pulls = parse_list(json).unwrap();
        let heads: Vec<_> = pulls
            .iter()
            .map(|p| (p.number, p.branch.as_str(), p.fork.as_str()))
            .collect();
        assert_eq!(
            heads,
            [(2, "fix/own", ""), (1, "patch-1", "jlee"), (3, "", "")]
        );
    }

    #[test]
    fn a_head_names_its_fork_or_none_once_deleted() {
        let base = repo("acme", "widget");
        let json = br#"{"data":{"repository":{"pullRequest":{"number":9,"title":"Fix",
            "state":"OPEN","baseRefName":"main","headRefName":"fix",
            "headRepository":{"name":"Widget-Fork","owner":{"login":"Bob"}}}}}}"#;
        let head = parse_head(json, &base).unwrap().unwrap();
        assert_eq!(head.head, Some(repo("bob", "widget-fork")));
        assert!(head.open);
        let json = br#"{"data":{"repository":{"pullRequest":{"number":9,"title":"Fix",
            "state":"MERGED","baseRefName":"main","headRefName":"fix",
            "headRepository":null}}}}"#;
        let head = parse_head(json, &base).unwrap().unwrap();
        assert_eq!((head.head, head.open), (None, false));
        let json = br#"{"data":{"repository":{"pullRequest":null}},
            "errors":[{"type":"NOT_FOUND","path":["repository","pullRequest"]}]}"#;
        assert_eq!(parse_head(json, &base).unwrap(), None);
        // A repository the user can't see isn't a missing pull request.
        let json = br#"{"data":{"repository":null},
            "errors":[{"type":"FORBIDDEN","path":["repository"],"message":"SAML"}]}"#;
        assert!(parse_head(json, &base).is_err());
    }
}
