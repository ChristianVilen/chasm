//! Check reads for a target named outright: a branch, a tag or a workflow
//! run, whatever a checkout has checked out.
use super::*;
use serde_json::Value;

/// What to follow the checks of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Named {
    /// Every check on the commit a branch points at.
    Branch(String),
    /// Every check on the commit a tag names.
    Tag(String),
    /// The latest attempt of a workflow run, by ID.
    Run(u64),
}

/// The checks of a [`Named`] target.
#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    pub snapshot: Snapshot,
    /// Which attempt of a workflow run the snapshot is of.
    pub attempt: Option<u64>,
    /// The failing checks that are jobs cancelled before a runner took them.
    pub unrun: BTreeSet<String>,
    /// The checks a run's attempt took over from an earlier one.
    pub earlier: BTreeSet<String>,
}

/// Jobs per page, the most GitHub gives.
const JOBS_PAGE: usize = 100;

fn incomplete() -> String {
    "incomplete GitHub CI response".into()
}
fn string(v: &Value) -> Result<String, String> {
    v.as_str().map(str::to_owned).ok_or_else(incomplete)
}
/// The state of a REST workflow run or job. A run's or job's status is
/// `completed` once it has a conclusion.
fn state(v: &Value) -> Result<Checks, String> {
    if string(&v["status"])? != "completed" {
        return Ok(Checks::Pending);
    }
    let conclusion = v["conclusion"].as_str().unwrap_or_default();
    Ok(check_run_state(&conclusion.to_ascii_uppercase()))
}

impl WatchReader<'_> {
    /// None means the branch, tag or run isn't in `repo`.
    pub fn follow(&self, repo: &Repo, named: &Named) -> Result<Option<Reading>, String> {
        let subject = match named {
            Named::Branch(name) => Subject::Branch(name.clone()),
            Named::Tag(name) => Subject::Tag(name.clone()),
            Named::Run(id) => return self.run(repo, *id),
        };
        let mut unrun = BTreeSet::new();
        let snapshot = self.pages(repo, &subject, None, Some(&mut unrun))?;
        Ok(snapshot.map(|snapshot| Reading {
            snapshot,
            attempt: None,
            unrun,
            earlier: BTreeSet::new(),
        }))
    }

    /// Reads `path` below the repository, or None for a 404.
    fn get(&self, repo: &Repo, path: &str) -> Result<Option<Value>, String> {
        let path = format!("repos/{}/{}/{path}", repo.owner, repo.name);
        let out = rest(self.tools, self.gh, &repo.host, &path, self.timeout)
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            if out.stderr.contains("HTTP 404") {
                return Ok(None);
            }
            return Err(out.error().to_string());
        }
        serde_json::from_slice(&out.stdout)
            .map(Some)
            .map_err(|e| e.to_string())
    }

    /// The run and the jobs of its latest attempt. The run passes only once
    /// GitHub has concluded all of it a success.
    fn run(&self, repo: &Repo, id: u64) -> Result<Option<Reading>, String> {
        let Some(run) = self.get(repo, &format!("actions/runs/{id}"))? else {
            return Ok(None);
        };
        let attempt = run["run_attempt"].as_u64().ok_or_else(incomplete)?;
        let head = string(&run["head_sha"])?;
        let suite = string(&run["check_suite_node_id"])?;
        let rollup = match state(&run)? {
            Checks::Pending => Checks::Pending,
            _ if run["conclusion"] == "success" => Checks::Passing,
            _ => Checks::Failing,
        };
        let began = run["run_started_at"].as_str().unwrap_or_default();
        let mut unrun = BTreeSet::new();
        let mut earlier = BTreeSet::new();
        let mut runs: Vec<Attempt> = Vec::new();
        let mut ids = BTreeSet::new();
        for page in 1.. {
            let jobs = self
                .get(
                    repo,
                    &format!(
                        "actions/runs/{id}/attempts/{attempt}/jobs?per_page={JOBS_PAGE}&page={page}"
                    ),
                )?
                .ok_or_else(incomplete)?;
            let total = jobs["total_count"].as_u64().ok_or_else(incomplete)?;
            let jobs = jobs["jobs"].as_array().ok_or_else(incomplete)?;
            for job in jobs {
                let id = string(&job["node_id"])?;
                if !ids.insert(id.clone()) {
                    return Err(incomplete());
                }
                let state = state(job)?;
                if job["conclusion"] == "cancelled"
                    && job["runner_name"].as_str().unwrap_or_default().is_empty()
                {
                    unrun.insert(id.clone());
                }
                // Both are UTC in one format, which sorts as text.
                if attempt > 1 && job["completed_at"].as_str().is_some_and(|at| at < began) {
                    earlier.insert(id.clone());
                }
                runs.push(Attempt {
                    id,
                    suite: Some(suite.clone()),
                    name: string(&job["name"])?,
                    state,
                    url: (job["html_url"].as_str())
                        .filter(|u| u.starts_with("https://"))
                        .map(str::to_owned),
                });
            }
            if runs.len() as u64 >= total {
                break;
            }
            if jobs.is_empty() {
                return Err(incomplete());
            }
        }
        // A run can fail without a job of this attempt failing, as when its
        // workflow file is invalid.
        let told = |r: &Attempt| r.state == Checks::Failing && !earlier.contains(&r.id);
        if rollup == Checks::Failing && !runs.iter().any(told) {
            runs.push(Attempt {
                id: format!("run-{id}-attempt-{attempt}"),
                suite: Some(suite),
                name: format!(
                    "workflow run {} ended as {}",
                    run["name"].as_str().unwrap_or_default(),
                    run["conclusion"].as_str().unwrap_or("unknown")
                ),
                state: Checks::Failing,
                url: Some(repo.run_url(id)),
            });
        }
        Ok(Some(Reading {
            snapshot: Snapshot {
                head,
                rollup: Some(rollup),
                runs,
            },
            attempt: Some(attempt),
            unrun,
            earlier,
        }))
    }
}

/// What a checkout knows of commits pushed to GitHub.
pub struct Local<'a> {
    pub tools: &'a Tools,
    pub dir: &'a Path,
    pub refs: &'a Refs,
    pub repo: &'a Repo,
    pub timeout: Duration,
}

impl Local<'_> {
    /// Whether GitHub may only not show `head` yet as its `branch`: it is
    /// what was last pushed there, or a commit of local branch `local` that
    /// `shown`, the commit GitHub shows, lacks.
    pub fn awaits(&self, branch: &str, local: &str, head: &str, shown: &str) -> bool {
        let contains = |tip: &str| {
            self.git(&["merge-base", "--is-ancestor", head, tip])
                .is_some()
        };
        self.refs.last_seen(self.repo).contains(&(branch, head))
            || self.refs.has_branch(local)
                && contains(&format!("refs/heads/{local}"))
                && !contains(shown)
    }

    /// The commit local tag `tag` names.
    pub fn tag(&self, tag: &str) -> Option<String> {
        let name = format!("refs/tags/{tag}^{{commit}}");
        let out = self.git(&["rev-parse", "--verify", "--quiet", &name])?;
        Some(out.trim().to_owned())
    }

    /// The options that name `head`'s checks.
    pub fn suggest(&self, head: &str) -> Vec<String> {
        let tags = self.git(&["tag", "--points-at", head]).unwrap_or_default();
        (self.refs.last_seen(self.repo).into_iter())
            .filter(|(_, oid)| *oid == head)
            .map(|(name, _)| format!("--branch {name}"))
            .chain(tags.lines().map(|tag| format!("--tag {tag}")))
            .take(4)
            .collect()
    }

    fn git(&self, args: &[&str]) -> Option<String> {
        let deadline = Instant::now() + self.timeout;
        let out = crate::diff::git(self.tools, self.dir, args, &[], deadline).ok()?;
        String::from_utf8(out).ok()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    /// A `gh` that answers a request from the file its path or query names.
    fn stub(answers: &[(&str, Value)]) -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        let gh = tmp.path().join("gh");
        fs::write(
            &gh,
            r#"#!/bin/sh
cd "$(dirname "$0")"
case "$*" in
 *graphql*) cat graphql;;
 *) for last; do :; done
    f=$(printf %s "$last" | tr '/?&=' '____')
    test -e "$f" && cat "$f" || { echo 'gh: Not Found (HTTP 404)' >&2; exit 1; };;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
        for (path, answer) in answers {
            let name = path.replace(['/', '?', '&', '='], "_");
            fs::write(tmp.path().join(name), answer.to_string()).unwrap();
        }
        tmp
    }
    fn follow(stub: &tempfile::TempDir, named: &Named) -> Result<Option<Reading>, String> {
        WatchReader {
            tools: &Tools::inherit(),
            gh: &stub.path().join("gh"),
            timeout: Duration::from_secs(5),
        }
        .follow(&Repo::github("a", "b"), named)
    }
    fn run(attempt: u64, status: &str, conclusion: Option<&str>) -> (&'static str, Value) {
        (
            "repos/a/b/actions/runs/5",
            serde_json::json!({"name":"CI","run_attempt":attempt,"status":status,
                "conclusion":conclusion,"head_sha":"a".repeat(40),"check_suite_node_id":"CS",
                "run_started_at":"2026-12-23T00:00:22Z"}),
        )
    }
    fn job(id: &str, conclusion: &str, runner: Option<&str>, at: &str) -> Value {
        serde_json::json!({"node_id":id,"name":id,"status":"completed","conclusion":conclusion,
            "runner_name":runner,"completed_at":at,"html_url":"https://github.com/a/b/job"})
    }
    const FIRST: &str = "repos/a/b/actions/runs/5/attempts/1/jobs?per_page=100&page=1";
    const SECOND: &str = "repos/a/b/actions/runs/5/attempts/2/jobs?per_page=100&page=1";
    const AFTER: &str = "2026-12-23T00:10:00Z";

    #[test]
    fn a_run_tells_a_job_without_a_runner_from_a_failure() {
        let jobs = serde_json::json!({"total_count":4,"jobs":[
            job("ok", "success", Some("r1"), AFTER),
            job("unrun", "cancelled", Some(""), AFTER),
            job("stopped", "cancelled", Some("r2"), AFTER),
            job("skipped", "skipped", None, AFTER)]});
        let tmp = stub(&[run(1, "completed", Some("failure")), (FIRST, jobs)]);
        let r = follow(&tmp, &Named::Run(5)).unwrap().unwrap();
        assert_eq!(r.attempt, Some(1));
        assert_eq!(r.snapshot.rollup, Some(Checks::Failing));
        assert_eq!(r.unrun, BTreeSet::from(["unrun".into()]));
        let states: Vec<_> = r.snapshot.runs.iter().map(|r| r.state).collect();
        use Checks::*;
        assert_eq!(states, [Passing, Failing, Failing, Passing]);
        assert_eq!(follow(&tmp, &Named::Run(6)), Ok(None));
    }

    #[test]
    fn an_attempt_marks_the_jobs_it_took_over() {
        let old = "2026-12-22T23:52:26Z";
        let jobs = |last: Value| {
            serde_json::json!({"total_count":2,"jobs":[
            job("old", "failure", Some("r"), old), last]})
        };
        let tmp = stub(&[
            run(2, "completed", Some("failure")),
            (SECOND, jobs(job("new", "success", Some("r"), AFTER))),
        ]);
        let r = follow(&tmp, &Named::Run(5)).unwrap().unwrap();
        assert_eq!(r.earlier, BTreeSet::from(["old".into()]));
        // The attempt's own failure is told though none of its jobs failed.
        assert_eq!(r.snapshot.runs.last().unwrap().id, "run-5-attempt-2");
        let tmp = stub(&[
            run(2, "completed", Some("failure")),
            (SECOND, jobs(job("new", "failure", Some("r"), AFTER))),
        ]);
        let r = follow(&tmp, &Named::Run(5)).unwrap().unwrap();
        assert_eq!(r.snapshot.runs.len(), 2);
    }

    #[test]
    fn a_run_passes_only_as_a_whole_and_needs_every_job() {
        let jobs =
            serde_json::json!({"total_count":1,"jobs":[job("ok", "success", Some("r"), AFTER)]});
        for (status, conclusion, rollup) in [
            ("in_progress", None, Checks::Pending),
            ("queued", None, Checks::Pending),
            ("completed", Some("success"), Checks::Passing),
            ("completed", Some("skipped"), Checks::Failing),
            ("completed", Some("startup_failure"), Checks::Failing),
        ] {
            let tmp = stub(&[run(1, status, conclusion), (FIRST, jobs.clone())]);
            let r = follow(&tmp, &Named::Run(5)).unwrap().unwrap();
            assert_eq!(r.snapshot.rollup, Some(rollup), "{status} {conclusion:?}");
        }
        let mut more = jobs;
        more["total_count"] = 101.into();
        let tmp = stub(&[run(1, "in_progress", None), (FIRST, more.clone())]);
        assert!(follow(&tmp, &Named::Run(5)).is_err());
        let rest: Vec<_> = (0..100)
            .map(|i| job(&i.to_string(), "success", Some("r"), AFTER))
            .collect();
        let tmp = stub(&[
            run(1, "in_progress", None),
            (FIRST, more),
            (
                "repos/a/b/actions/runs/5/attempts/1/jobs?per_page=100&page=2",
                serde_json::json!({"total_count":101,"jobs":rest}),
            ),
        ]);
        let r = follow(&tmp, &Named::Run(5)).unwrap().unwrap();
        assert_eq!(r.snapshot.runs.len(), 101);
    }

    #[test]
    fn a_tag_is_read_through_its_tag_objects() {
        let check = |steps: u64, conclusion: &str, suite: Value| {
            serde_json::json!({"id":format!("{steps}{conclusion}{}", suite["id"]),"name":"job",
                "checkSuite":suite,"status":"COMPLETED","conclusion":conclusion,
                "steps":{"totalCount":steps}})
        };
        let actions = serde_json::json!({"id":"s","workflowRun":{"databaseId":5}});
        let other = serde_json::json!({"id":"t","workflowRun":null});
        let commit = serde_json::json!({"oid":"c".repeat(40),"statusCheckRollup":{"state":"FAILURE",
            "contexts":{"totalCount":3,"pageInfo":{"hasNextPage":false},"nodes":[
                check(0, "CANCELLED", actions.clone()),
                check(3, "CANCELLED", actions),
                check(0, "CANCELLED", other)]}}});
        let answer =
            |target: Value| serde_json::json!({"data":{"repository":{"ref":{"target":target}}}});
        let tag = Named::Tag("v1".into());
        for target in [
            commit.clone(),
            serde_json::json!({ "target": commit }),
            serde_json::json!({"target":{"target":commit}}),
        ] {
            let r = follow(&stub(&[("graphql", answer(target))]), &tag)
                .unwrap()
                .unwrap();
            assert_eq!(r.snapshot.head, "c".repeat(40));
            assert_eq!(r.unrun.len(), 1, "{:?}", r.unrun);
        }
        let blob = follow(&stub(&[("graphql", answer(serde_json::json!({})))]), &tag);
        assert_eq!(blob, Err("tag v1 doesn't name a commit".into()));
        let gone = serde_json::json!({"data":{"repository":{"ref":null}}});
        assert_eq!(follow(&stub(&[("graphql", gone)]), &tag), Ok(None));
    }

    #[test]
    fn ordinary_reads_ask_nothing_more() {
        let main = Subject::Branch("main".into());
        assert!(!query_fields(&main, false, false).contains("steps"));
        assert!(query_fields(&main, false, true).contains("steps(first:1)"));
    }

    #[test]
    fn home_is_origin_or_the_only_remote() {
        let refs = |remotes: &[(&str, &str)]| {
            let text: String = remotes
                .iter()
                .flat_map(|(n, r)| {
                    ["fetch", "push"].map(|k| format!("{n}\tgit@github.com:{r}.git ({k})\n"))
                })
                .collect();
            Refs::parse(&Hosts::default(), &text, "")
        };
        let ab = Some(Repo::github("a", "b"));
        assert_eq!(refs(&[("origin", "a/b"), ("upstream", "c/b")]).home(), ab);
        assert_eq!(refs(&[("gh", "a/b"), ("fork-c", "c/b")]).home(), ab);
        assert_eq!(refs(&[("x", "a/b"), ("y", "c/b")]).home(), None);
        assert_eq!(refs(&[]).home(), None);
    }
}
