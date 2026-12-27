//! Complete check reads for a single bound pull request, or for the commit
//! at the tip of a branch.
use super::*;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, serde::Serialize, Deserialize)]
pub struct Attempt {
    pub id: String,
    pub suite: Option<String>,
    pub name: String,
    pub state: Checks,
    pub url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, Deserialize)]
pub struct Snapshot {
    pub head: String,
    pub rollup: Option<Checks>,
    pub runs: Vec<Attempt>,
}

pub struct WatchReader<'a> {
    pub tools: &'a Tools,
    pub gh: &'a Path,
    pub timeout: Duration,
}

fn incomplete() -> String {
    "incomplete GitHub CI response".into()
}
fn string(v: &Value) -> Result<String, String> {
    v.as_str().map(str::to_owned).ok_or_else(incomplete)
}

/// What a watch reads the checks of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Subject {
    /// An open pull request and its head commit.
    Pull(u64),
    /// The commit a branch points at.
    Branch(String),
    /// The commit a tag names, directly or through tag objects.
    Tag(String),
}

const ROLLUP: &str = "statusCheckRollup{state contexts(first:100AFTER){totalCount \
 pageInfo{hasNextPage endCursor} nodes{...on CheckRun{id name checkSuite{idSUITE} status \
 conclusion detailsUrlRUN} ...on StatusContext{id context state targetUrl}}}}";

#[cfg(all(test, unix))]
fn fields(subject: &Subject, more: bool) -> String {
    query_fields(subject, more, false)
}

/// The GraphQL fields of `subject`, with `runners` what tells a job no
/// runner took from one that ran ([`never_ran`]).
pub(super) fn query_fields(subject: &Subject, more: bool, runners: bool) -> String {
    let (suite, run) = match runners {
        true => (" workflowRun{databaseId}", " steps(first:1){totalCount}"),
        false => ("", ""),
    };
    let rollup = ROLLUP
        .replace("AFTER", if more { ",after:$cursor" } else { "" })
        .replace("SUITE", suite)
        .replace("RUN", run);
    match subject {
        Subject::Pull(number) => {
            format!("pullRequest(number:{number}){{state headRefOid {rollup}}}")
        }
        Subject::Branch(branch) => {
            // A JSON string is a GraphQL string literal.
            let name = serde_json::to_string(&format!("refs/heads/{branch}"))
                .expect("serializable string");
            format!("ref(qualifiedName:{name}){{target{{...on Commit{{oid {rollup}}}}}}}")
        }
        Subject::Tag(tag) => {
            let name =
                serde_json::to_string(&format!("refs/tags/{tag}")).expect("serializable string");
            let commit = format!("...on Commit{{oid {rollup}}}");
            // An annotated tag names a tag object, which can name another.
            format!(
                "ref(qualifiedName:{name}){{target{{{commit} ...on Tag{{target{{{commit} \
                 ...on Tag{{target{{{commit}}}}}}}}}}}}}"
            )
        }
    }
}

/// The head commit and its rollup, or None for a closed or merged pull
/// request or a deleted branch or tag.
fn head(subject: &Subject, mut v: Value) -> Result<Option<(String, Value)>, String> {
    let mut commit = match subject {
        Subject::Pull(_) => {
            let pr = v["pullRequest"].take();
            match pr["state"].as_str() {
                Some("MERGED" | "CLOSED") => return Ok(None),
                Some("OPEN") => (),
                _ => return Err(incomplete()),
            }
            let head = string(&pr["headRefOid"])?;
            (head, pr)
        }
        Subject::Branch(_) => {
            let r = v.get_mut("ref").ok_or_else(incomplete)?;
            if r.is_null() {
                return Ok(None);
            }
            let target = r["target"].take();
            (string(&target["oid"])?, target)
        }
        Subject::Tag(tag) => {
            let r = v.get_mut("ref").ok_or_else(incomplete)?;
            if r.is_null() {
                return Ok(None);
            }
            let mut target = r["target"].take();
            while let Some(inner) = target.get_mut("target") {
                target = inner.take();
            }
            if target["oid"].is_null() {
                return Err(format!("tag {tag} doesn't name a commit"));
            }
            (string(&target["oid"])?, target)
        }
    };
    if commit.0.len() != 40 || !commit.0.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(incomplete());
    }
    let roll = commit
        .1
        .get_mut("statusCheckRollup")
        .ok_or_else(incomplete)?
        .take();
    Ok(Some((commit.0, roll)))
}

/// Whether a check run is a workflow job cancelled before a runner took it,
/// the only cancelled job without a step.
pub(super) fn never_ran(run: &Value) -> bool {
    run["conclusion"] == "CANCELLED"
        && run["checkSuite"]["workflowRun"].is_object()
        && run["steps"]["totalCount"] == 0
}

impl WatchReader<'_> {
    fn read(
        &self,
        repo: &Repo,
        fields: &str,
        extra: Option<(&str, &str)>,
    ) -> Result<Value, String> {
        let mut vars = vec![
            ("o".into(), repo.owner.clone()),
            ("n".into(), repo.name.clone()),
        ];
        let mut params = String::new();
        if let Some((key, value)) = extra {
            params = format!(",${key}:String!");
            vars.push((key.into(), value.into()));
        }
        let query = format!(
            "query($o:String!,$n:String!{params}){{repository(owner:$o,name:$n){{{fields}}}}}"
        );
        let out = graphql(self.tools, self.gh, &repo.host, &query, &vars, self.timeout)
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(out.error().to_string());
        }
        let mut v: Value = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
        if !v["errors"].is_null() || !v["data"]["repository"].is_object() {
            return Err(incomplete());
        }
        Ok(v["data"]["repository"].take())
    }

    /// The open pull request from `lookup`'s branch, if there is one.
    pub fn discover(&self, lookup: &Lookup) -> Result<Option<(Repo, u64)>, String> {
        let mut found = None;
        for base in &lookup.bases {
            let v = self.read(
                base,
                "pullRequests(headRefName:$branch,states:[OPEN],first:100){\
 pageInfo{hasNextPage} nodes{number headRepository{nameWithOwner}}}",
                Some(("branch", &lookup.branch)),
            )?;
            let prs = &v["pullRequests"];
            if prs["pageInfo"]["hasNextPage"] != false {
                return Err(incomplete());
            }
            for p in prs["nodes"].as_array().ok_or_else(incomplete)? {
                if p.get("headRepository") == Some(&Value::Null) {
                    continue;
                }
                if string(&p["headRepository"]["nameWithOwner"])?
                    .eq_ignore_ascii_case(&format!("{}/{}", lookup.head.owner, lookup.head.name))
                {
                    if found.is_some() {
                        return Err("multiple matching open pull requests".into());
                    }
                    found = Some((base.clone(), p["number"].as_u64().ok_or_else(incomplete)?));
                }
            }
        }
        Ok(found)
    }

    /// None means a confirmed closed or merged PR, or a deleted branch.
    pub fn snapshot(&self, base: &Repo, subject: &Subject) -> Result<Option<Snapshot>, String> {
        self.pages(base, subject, None, None)
    }

    /// The first page of each subject in one repository fits in one request.
    /// Each connection has its own cursor for the remaining pages.
    pub fn batch(
        &self,
        base: &Repo,
        subjects: &[Subject],
    ) -> Vec<Result<Option<Snapshot>, String>> {
        if let [subject] = subjects {
            return vec![self.snapshot(base, subject)];
        }
        let fields = subjects
            .iter()
            .enumerate()
            .map(|(i, s)| format!("s{i}:{}", query_fields(s, false, false)))
            .collect::<Vec<_>>()
            .join(" ");
        let mut data = match self.read(base, &fields, None) {
            Ok(data) => data,
            Err(e) => return vec![Err(e); subjects.len()],
        };
        subjects
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let alias = match s {
                    Subject::Pull(_) => "pullRequest",
                    Subject::Branch(_) | Subject::Tag(_) => "ref",
                };
                let page = data.get_mut(format!("s{i}")).ok_or_else(incomplete)?.take();
                self.pages(base, s, Some(serde_json::json!({ alias: page })), None)
            })
            .collect()
    }

    pub(super) fn pages(
        &self,
        base: &Repo,
        subject: &Subject,
        mut initial: Option<Value>,
        mut unrun: Option<&mut BTreeSet<String>>,
    ) -> Result<Option<Snapshot>, String> {
        let mut cursor: Option<String> = None;
        let mut first = None;
        let mut runs = Vec::new();
        let mut ids = BTreeSet::new();
        loop {
            let page = match initial.take() {
                Some(page) => page,
                None => self.read(
                    base,
                    &query_fields(subject, cursor.is_some(), unrun.is_some()),
                    cursor.as_deref().map(|c| ("cursor", c)),
                )?,
            };
            let Some((head, roll)) = head(subject, page)? else {
                return Ok(None);
            };
            if roll.is_null() && first.is_none() {
                return Ok(Some(Snapshot {
                    head,
                    rollup: None,
                    runs,
                }));
            }
            let rollup = Some(status_state(&string(&roll["state"])?));
            let ctx = &roll["contexts"];
            let count = ctx["totalCount"].as_u64().ok_or_else(incomplete)?;
            let key = (head.clone(), rollup, count);
            if first.get_or_insert(key.clone()) != &key {
                return Err("CI changed during pagination".into());
            }
            let nodes = ctx["nodes"].as_array().ok_or_else(incomplete)?;
            for n in nodes {
                let id = string(&n["id"])?;
                if !ids.insert(id.clone()) {
                    return Err(incomplete());
                }
                if let Some(unrun) = unrun.as_deref_mut()
                    && never_ran(n)
                {
                    unrun.insert(id.clone());
                }
                let suite = if n["name"].is_string() {
                    string(&n["status"])?;
                    if n.get("checkSuite") == Some(&Value::Null) {
                        None
                    } else {
                        Some(string(&n["checkSuite"]["id"])?)
                    }
                } else {
                    string(&n["state"])?;
                    None
                };
                let run = serde_json::from_value::<Context>(n.clone())
                    .map_err(|_| incomplete())?
                    .read()
                    .ok_or_else(incomplete)?;
                runs.push(Attempt {
                    id,
                    suite,
                    name: run.name,
                    state: run.state,
                    url: run.url,
                });
            }
            let info = &ctx["pageInfo"];
            if info["hasNextPage"] == false && runs.len() as u64 == count {
                return Ok(Some(Snapshot { head, rollup, runs }));
            }
            if info["hasNextPage"] != true || nodes.is_empty() || runs.len() as u64 >= count {
                return Err(incomplete());
            }
            cursor = Some(string(&info["endCursor"])?);
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};
    #[test]
    fn ci_watch_requires_complete_consistent_pages() {
        let tmp = tempfile::tempdir().unwrap();
        let gh = tmp.path().join("gh");
        fs::write(
            &gh,
            r#"#!/bin/sh
cd "$(dirname "$0")"
case "$*" in *cursor=more*) cat second;; *) cat first;; esac
"#,
        )
        .unwrap();
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(
            tmp.path().join("first"),
            serde_json::json!({"data":{"repository":{
            "s0":{"state":"MERGED"},
            "s1":{"state":"OPEN","headRefOid":"a".repeat(40),"statusCheckRollup":null}
            }}})
            .to_string(),
        )
        .unwrap();
        let batch = WatchReader {
            tools: &Tools::inherit(),
            gh: &gh,
            timeout: Duration::from_secs(5),
        }
        .batch(
            &Repo::github("a", "b"),
            &[Subject::Pull(1), Subject::Pull(2)],
        );
        assert!(matches!(
            batch.as_slice(),
            [Ok(None), Ok(Some(Snapshot { rollup: None, .. }))]
        ));
        let page = |head: &str, start: usize, end: usize, more: bool| {
            let nodes=(start..end).map(|i|serde_json::json!({"id":i.to_string(),"state":"FAILURE","context":"test","targetUrl":"http://unsafe"})).collect::<Vec<_>>();
            serde_json::json!({"data":{"repository":{"pullRequest":{"state":"OPEN","headRefOid":head.repeat(40),"statusCheckRollup":{"state":"FAILURE","contexts":{"totalCount":101,"pageInfo":{"hasNextPage":more,"endCursor":"more"},"nodes":nodes}}}}}})
        };
        fs::write(
            tmp.path().join("first"),
            page("a", 0, 100, true).to_string(),
        )
        .unwrap();
        let read = || {
            WatchReader {
                tools: &Tools::inherit(),
                gh: &gh,
                timeout: Duration::from_secs(5),
            }
            .snapshot(&Repo::github("a", "b"), &Subject::Pull(1))
        };
        for second in [
            page("b", 100, 101, false),
            page("a", 100, 100, false),
            page("a", 99, 100, false),
        ] {
            fs::write(tmp.path().join("second"), second.to_string()).unwrap();
            assert!(read().is_err())
        }
        fs::write(
            tmp.path().join("second"),
            page("a", 100, 101, false).to_string(),
        )
        .unwrap();
        let s = read().unwrap().unwrap();
        assert_eq!(s.runs.len(), 101);
        assert!(s.runs.iter().all(|r| r.url.is_none() && r.suite.is_none()));
        let mut last = page("a", 100, 101, false);
        last["data"]["repository"]["pullRequest"]["statusCheckRollup"]["contexts"]["nodes"][0] =
            serde_json::json!({"id":"100","name":"job","status":"IN_PROGRESS","checkSuite":null});
        fs::write(tmp.path().join("second"), last.to_string()).unwrap();
        let nullable = read();
        fs::write(tmp.path().join("first"),r#"{"data":{"repository":{"pullRequests":{"pageInfo":{"hasNextPage":false},"nodes":[{"headRepository":null},{"headRepository":{"nameWithOwner":"a/b"},"number":1}]}}}}"#).unwrap();
        let base = Repo::github("a", "b");
        let discovery = WatchReader {
            tools: &Tools::inherit(),
            gh: &gh,
            timeout: Duration::from_secs(5),
        }
        .discover(&Lookup {
            head: base.clone(),
            branch: "topic".into(),
            bases: vec![base],
        });
        assert!(
            nullable.is_ok() && matches!(discovery, Ok(Some(_))),
            "{nullable:?} {discovery:?}"
        );
    }
    #[test]
    fn branch_reads_its_tip_commit() {
        let tmp = tempfile::tempdir().unwrap();
        let gh = tmp.path().join("gh");
        fs::write(&gh, "#!/bin/sh\ncat \"$(dirname \"$0\")/answer\"\n").unwrap();
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
        let tip = serde_json::json!({"target":{"oid":"c".repeat(40),"statusCheckRollup":{"state":"SUCCESS","contexts":{"totalCount":1,"pageInfo":{"hasNextPage":false},"nodes":[{"id":"r","name":"ci","checkSuite":{"id":"s"},"status":"COMPLETED","conclusion":"SUCCESS"}]}}}});
        fs::write(
            tmp.path().join("answer"),
            serde_json::json!({"data":{"repository":{"s0":tip,"s1":null,"s2":{"state":"MERGED"}}}})
                .to_string(),
        )
        .unwrap();
        let reader = WatchReader {
            tools: &Tools::inherit(),
            gh: &gh,
            timeout: Duration::from_secs(5),
        };
        let base = Repo::github("a", "b");
        let read = reader.batch(
            &base,
            &[
                Subject::Branch("main".into()),
                Subject::Branch("gone\"".into()),
                Subject::Pull(3),
            ],
        );
        assert!(
            matches!(read.as_slice(), [Ok(Some(s)), Ok(None), Ok(None)]
                if s.head == "c".repeat(40) && s.rollup == Some(Checks::Passing) && s.runs.len() == 1),
            "{read:?}"
        );
        assert!(fields(&Subject::Branch("x\"y".into()), false).contains(r#""refs/heads/x\"y""#));
    }
}
