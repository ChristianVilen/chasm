"""Reads GitHub Actions runs and their jobs through `gh`, read-only.

    import ci_runs
    run = ci_runs.read_run(51188853684, cwd=checkout)
    run["attempt"], run["url"], run["completed"]
    for job in run["jobs"]:
        job["name"], job["state"], job["queued_s"], job["url"]

A job's `state` is what became of it in the run's latest attempt:

    queued      waiting for a runner
    running     on a runner
    passed      ran and succeeded
    failed      ran and failed or timed out
    cancelled   stopped after a runner had started it
    never_ran   finished without ever getting a runner: cancelled in the
                queue, or skipped (`conclusion` tells which)

GitHub sets `started_at` on jobs that never ran, so an empty `runner_name`
decides. `queued_s` is how long the job waited, or has waited, for its runner.

`gh run rerun --failed` copies the jobs it doesn't rerun into the new attempt
with new creation times. Such a job is reported from the attempt it ran in.
`failed_attempts` lists the earlier attempts in which the job ran and failed
and hadn't passed since.

Every function raises GhError when GitHub can't be read or its answer isn't
understood, so a caller never takes a partial answer for the whole.
"""

import json
import re
import subprocess
import time
from datetime import datetime

GH_TIMEOUT_S = 60
QUEUED = {"queued", "waiting", "pending", "requested"}


class GhError(Exception):
    pass


def gh_json(path, cwd=None):
    """GETs an API path; `{owner}/{repo}` in it is the repository of `cwd`."""
    try:
        done = subprocess.run(
            ["gh", "api", "--method", "GET", path], cwd=cwd, text=True,
            capture_output=True, stdin=subprocess.DEVNULL, timeout=GH_TIMEOUT_S)
    except (OSError, subprocess.TimeoutExpired) as error:
        raise GhError(f"gh api {path}: {error}") from error
    if done.returncode:
        raise GhError(f"gh api {path}: {done.stderr.strip() or done.returncode}")
    try:
        return json.loads(done.stdout)
    except ValueError as error:
        raise GhError(f"gh api {path}: not JSON") from error


def _listing(path, key, cwd):
    answer = gh_json(path, cwd)
    items = answer.get(key) if isinstance(answer, dict) else None
    if not isinstance(items, list) or answer.get("total_count") != len(items):
        raise GhError(f"gh api {path}: incomplete list of {key}")
    return items


def seconds(stamp):
    return datetime.fromisoformat(stamp.replace("Z", "+00:00")).timestamp()


def job_state(job):
    status, conclusion = job["status"], job["conclusion"]
    if status in QUEUED:
        return "queued"
    if status == "in_progress":
        return "running"
    if status != "completed":
        raise GhError(f"job {job['name']!r} has unknown status {status!r}")
    if conclusion == "success":
        return "passed"
    if conclusion in ("cancelled", "skipped"):
        if not job["runner_name"]:
            return "never_ran"
        # Cancelling a job hides that one of its steps had already failed.
        if any(s["conclusion"] == "failure" for s in job.get("steps") or []):
            return "failed"
        return "cancelled"
    return "failed"


def _read_job(job, attempt, now):
    state = job_state(job)
    if state == "queued":
        end = now
    elif state == "never_ran":
        end = seconds(job["completed_at"])
    else:
        end = seconds(job["started_at"])
    return {
        "name": job["name"],
        "state": state,
        "conclusion": job["conclusion"],
        "queued_s": max(0, round(end - seconds(job["created_at"]))),
        "url": job["html_url"],
        "attempt": attempt,
        "failed_attempts": [],
    }


def read_jobs(attempts, now=None):
    """The jobs of the last of `attempts`, GitHub's job lists from the first
    attempt on."""
    now = time.time() if now is None else now
    known = {}
    try:
        for number, jobs in enumerate(attempts, 1):
            current = {}
            for raw in jobs:
                name = raw["name"]
                if name in current:
                    raise GhError(f"two jobs are named {name!r}")
                before = known.get(name)
                if before and raw["runner_name"] and before[0] == raw["runner_id"]:
                    current[name] = before
                    continue
                job = _read_job(raw, number, now)
                if before:
                    failed = before[1]["failed_attempts"]
                    if before[1]["state"] == "failed":
                        failed = [*failed, before[1]["attempt"]]
                    elif before[1]["state"] == "passed":
                        failed = []
                    job["failed_attempts"] = failed
                current[name] = (raw["runner_id"], job)
            # A new attempt lists its jobs gradually; keep the old ones'
            # history for when they appear, but don't report them.
            known |= current
            latest = current
    except (KeyError, TypeError, ValueError, AttributeError) as error:
        raise GhError(f"unexpected job data from GitHub: {error!r}") from error
    return [job for _, job in latest.values()]


def read_run(run_id, cwd=None, now=None):
    """One run with the jobs of its latest attempt."""
    base = f"repos/{{owner}}/{{repo}}/actions/runs/{run_id}"
    run = gh_json(base, cwd)
    try:
        result = {
            "id": run["id"],
            "attempt": run["run_attempt"],
            "url": run["html_url"],
            "sha": run["head_sha"],
            "completed": run["status"] == "completed",
        }
        attempts = range(1, result["attempt"] + 1)
    except (KeyError, TypeError) as error:
        raise GhError(f"unexpected data for run {run_id}: {error!r}") from error
    result["jobs"] = read_jobs(
        [_listing(f"{base}/attempts/{n}/jobs?per_page=100", "jobs", cwd)
         for n in attempts], now)
    return result


def runs_of_commit(workflow, sha, cwd=None, branch=""):
    """The IDs of `workflow`'s runs on exactly the tree of `sha`, for a branch
    or tag whose name matches the pattern `branch`. A pull request's runs test
    a merge with its base, so they don't count."""
    path = (f"repos/{{owner}}/{{repo}}/actions/workflows/{workflow}/runs"
            f"?head_sha={sha}&per_page=100")
    try:
        return [run["id"] for run in _listing(path, "workflow_runs", cwd)
                if run["event"] != "pull_request" and run["head_sha"] == sha
                and re.match(branch, run["head_branch"] or "")]
    except (KeyError, TypeError) as error:
        raise GhError(f"unexpected list of runs: {error!r}") from error
