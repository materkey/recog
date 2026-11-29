"""Tests for `scripts/quality_baseline.py`, the quality gate's baseline in CI."""

import importlib.util
import json
import subprocess
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parent.parent / "scripts/quality_baseline.py"
spec = importlib.util.spec_from_file_location("quality_baseline", SCRIPT)
baseline = importlib.util.module_from_spec(spec)
spec.loader.exec_module(baseline)

MAIN = {"GITHUB_REF": "refs/heads/main", "PR_BASE": ""}


def unreachable():
    raise AssertionError("not asked")


def test_run_started_by_hand_with_a_baseline_when_selecting_then_that_one_with_a_warning():
    env = {**MAIN, "QUALITY_BASE_OVERRIDE": "given"}
    base, warning = baseline.select(env, unreachable, unreachable, unreachable)
    assert base == "given"
    assert "given by hand" in warning


def test_pull_request_when_selecting_then_its_base_without_asking_for_runs():
    env = {"GITHUB_REF": "refs/pull/7/merge", "PR_BASE": "abc"}
    assert baseline.select(env, unreachable, unreachable, unreachable) == ("abc", None)


def test_push_to_another_branch_when_selecting_then_origin_main():
    env = {"GITHUB_REF": "refs/heads/topic", "PR_BASE": ""}
    assert baseline.select(env, unreachable, unreachable, unreachable) == ("origin/main", None)


def test_push_to_main_after_a_failed_run_when_selecting_then_the_last_accepted_commit_in_history():
    # "red" is the previous push, whose run failed: it is not among the accepted ones.
    accepted = ["rewritten", "green", "older"]
    history = {"green", "older", "red"}
    assert baseline.select(MAIN, lambda: accepted, history.__contains__, unreachable) == (
        "green",
        None,
    )


def test_push_to_main_when_no_accepted_commit_is_in_history_then_the_parent_with_a_warning():
    base, warning = baseline.select(MAIN, lambda: ["rewritten"], lambda sha: False, lambda: "p")
    assert base == "p"
    assert "comparing against p" in warning


@pytest.fixture
def history(tmp_path, monkeypatch):
    """A repository with three commits, the current directory; their hashes, oldest first."""
    config = ["-c", "user.name=Test", "-c", "user.email=test@example.com"]
    subprocess.run(["git", "init", "-q"], cwd=tmp_path, check=True)
    for message in ("one", "two", "three"):
        subprocess.run(
            [
                "git",
                *config,
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--allow-empty",
                "-qm",
                message,
            ],
            cwd=tmp_path,
            check=True,
        )
    monkeypatch.chdir(tmp_path)
    log = subprocess.check_output(["git", "log", "--reverse", "--format=%H"], text=True)
    return log.split()


def test_commit_of_head_history_when_checked_then_it_is_in_history_and_others_are_not(history):
    assert baseline.in_history(history[0])
    assert not baseline.in_history("f" * 40)
    assert baseline.parent() == history[1]


def test_push_to_main_when_run_then_github_env_names_the_accepted_commit(
    history, tmp_path, monkeypatch
):
    output = tmp_path / "github-env"
    monkeypatch.setattr(baseline, "accepted_commits", lambda *_: ["f" * 40, history[0]])
    for name, value in {
        **MAIN,
        "GITHUB_ENV": str(output),
        "GITHUB_REPOSITORY": "example/recog",
        "WORKFLOW_FILE": "ci.yml",
        "GH_TOKEN": "token",
    }.items():
        monkeypatch.setenv(name, value)
    assert baseline.main() == 0
    assert output.read_text() == f"RECOG_QUALITY_BASE={history[0]}\n"


def test_runs_when_asked_then_successful_runs_of_main_without_pull_requests(monkeypatch):
    asked = {}

    class Response:
        def __enter__(self):
            return self

        def __exit__(self, *_):
            return False

        def read(self):
            runs = [
                {"head_sha": "c", "event": "pull_request"},
                {"head_sha": "b", "event": "workflow_dispatch"},
                {"head_sha": "a", "event": "push"},
            ]
            return json.dumps({"workflow_runs": runs}).encode()

    def urlopen(request, timeout):
        asked["url"], asked["auth"] = request.full_url, request.get_header("Authorization")
        return Response()

    monkeypatch.setattr(baseline.urllib.request, "urlopen", urlopen)
    assert baseline.accepted_commits("example/recog", "ci.yml", "token") == ["b", "a"]
    assert asked["url"].startswith(
        "https://api.github.com/repos/example/recog/actions/workflows/ci.yml/runs?"
    )
    for query in ("branch=main", "status=success"):
        assert query in asked["url"]
    assert asked["auth"] == "Bearer token"
