#!/usr/bin/env python3
"""Choose the quality gate's baseline in CI and write it to `$GITHUB_ENV`.

A pull request is compared with its base. A push to main is compared with the
newest commit of its own history whose CI run on main succeeded, not with the
previous push: a failed run must stay failed until its regression is fixed, and
with the previous push as the baseline the next push took the regressed tree as
its starting point and passed. Another branch is compared with origin/main.
"""

import json
import os
import subprocess
import sys
import urllib.request

API = "https://api.github.com"
# The last successful pushes asked for; after a rewrite of main's history none
# of them may lie in it any more.
RUNS = 100


def accepted_commits(repository, workflow, token):
    """Head commits of the workflow's successful runs on pushes to main, newest first."""
    request = urllib.request.Request(
        f"{API}/repos/{repository}/actions/workflows/{workflow}/runs"
        f"?branch=main&event=push&status=success&per_page={RUNS}",
        headers={
            "Accept": "application/vnd.github+json",
            "Authorization": f"Bearer {token}",
            "X-GitHub-Api-Version": "2022-11-28",
        },
    )
    with urllib.request.urlopen(request, timeout=30) as response:
        return [run["head_sha"] for run in json.load(response)["workflow_runs"]]


def in_history(commit):
    """Whether HEAD contains `commit`; an object the clone does not have is not in it."""
    found = subprocess.run(
        ["git", "merge-base", "--is-ancestor", commit, "HEAD"], capture_output=True
    )
    return found.returncode == 0


def parent():
    return subprocess.check_output(["git", "rev-parse", "HEAD^"], text=True).strip()


def select(env, accepted, contains, fallback):
    """The baseline, and a warning when main's accepted commits are all outside its history."""
    if env.get("PR_BASE"):
        return env["PR_BASE"], None
    if env.get("GITHUB_REF") != "refs/heads/main":
        return "origin/main", None
    commit = next((sha for sha in accepted() if contains(sha)), None)
    if commit:
        return commit, None
    base = fallback()
    return base, (
        f"No commit of this history passed CI among the last {RUNS} successful runs "
        f"on main; comparing against {base}"
    )


def main():
    env = os.environ
    base, warning = select(
        env,
        lambda: accepted_commits(env["GITHUB_REPOSITORY"], env["WORKFLOW_FILE"], env["GH_TOKEN"]),
        in_history,
        parent,
    )
    if warning:
        print(f"::warning::{warning}")
    with open(env["GITHUB_ENV"], "a") as github_env:
        github_env.write(f"RECOG_QUALITY_BASE={base}\n")
    print(f"quality baseline: {base}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
