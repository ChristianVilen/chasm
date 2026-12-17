//! Complete check reads for a single bound pull request.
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

fn fields(number: u64, more: bool) -> String {
    let after = if more { ",after:$cursor" } else { "" };
    format!(
        "pullRequest(number:{number}){{state headRefOid statusCheckRollup{{state \
 contexts(first:100{after}){{totalCount pageInfo{{hasNextPage endCursor}} nodes{{\
 ...on CheckRun{{id name checkSuite{{id}} status conclusion detailsUrl}} \
 ...on StatusContext{{id context state targetUrl}}}}}}}}}}"
    )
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

    pub fn discover(&self, lookup: &Lookup) -> Result<(Repo, u64), String> {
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
        found.ok_or_else(|| "no matching open pull request".into())
    }

    /// None means a confirmed closed or merged PR.
    pub fn snapshot(&self, base: &Repo, number: u64) -> Result<Option<Snapshot>, String> {
        self.pages(base, number, None)
    }

    /// The first page of each PR in one repository fits in one request.
    /// Each connection has its own cursor for the remaining pages.
    pub fn batch(&self, base: &Repo, numbers: &[u64]) -> Vec<Result<Option<Snapshot>, String>> {
        if numbers.len() == 1 {
            return vec![self.snapshot(base, numbers[0])];
        }
        let fields = numbers
            .iter()
            .map(|n| format!("p{n}:{}", fields(*n, false)))
            .collect::<Vec<_>>()
            .join(" ");
        let mut data = match self.read(base, &fields, None) {
            Ok(data) => data,
            Err(e) => return vec![Err(e); numbers.len()],
        };
        numbers
            .iter()
            .map(|n| self.pages(base, *n, Some(data[format!("p{n}")].take())))
            .collect()
    }

    fn pages(
        &self,
        base: &Repo,
        number: u64,
        mut initial: Option<Value>,
    ) -> Result<Option<Snapshot>, String> {
        let mut cursor: Option<String> = None;
        let mut first = None;
        let mut runs = Vec::new();
        let mut ids = BTreeSet::new();
        loop {
            let pr = match initial.take() {
                Some(pr) => pr,
                None => self.read(
                    base,
                    &fields(number, cursor.is_some()),
                    cursor.as_deref().map(|c| ("cursor", c)),
                )?["pullRequest"]
                    .take(),
            };
            match pr["state"].as_str() {
                Some("MERGED" | "CLOSED") => return Ok(None),
                Some("OPEN") => (),
                _ => return Err(incomplete()),
            }
            let head = string(&pr["headRefOid"])?;
            if head.len() != 40 || !head.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err(incomplete());
            }
            let roll = pr.get("statusCheckRollup").ok_or_else(incomplete)?;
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
            "p1":{"state":"MERGED"},
            "p2":{"state":"OPEN","headRefOid":"a".repeat(40),"statusCheckRollup":null}
            }}})
            .to_string(),
        )
        .unwrap();
        let batch = WatchReader {
            tools: &Tools::inherit(),
            gh: &gh,
            timeout: Duration::from_secs(5),
        }
        .batch(&Repo::github("a", "b"), &[1, 2]);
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
            .snapshot(&Repo::github("a", "b"), 1)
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
            nullable.is_ok() && discovery.is_ok(),
            "{nullable:?} {discovery:?}"
        );
    }
}
