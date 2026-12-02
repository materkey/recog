"""Tests for the recog-meetings skill's search script under the Privacy setting."""

import importlib.util
import json
import sys
from pathlib import Path

import pytest

SCRIPT_PATH = (
    Path(__file__).resolve().parent.parent
    / ".claude"
    / "skills"
    / "recog-meetings"
    / "search_meetings.py"
)
SPEC = importlib.util.spec_from_file_location("search_meetings", SCRIPT_PATH)
search_meetings = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
sys.modules[SPEC.name] = search_meetings
SPEC.loader.exec_module(search_meetings)

FIRST = "2026-01-15_100000_aaaa1111"
SECOND = "2026-01-16_100000_bbbb2222"
REAL_NAMES = ["Alice", "Bob", "Robert", "Carol", "Dave", "Morgan"]


def segment(speaker, text, speaker_id, **extra):
    return {"speaker": speaker, "speaker_id": speaker_id, "text": text, **extra}


def write_meeting(meetings, meeting_id, segments, participants):
    directory = meetings / meeting_id
    directory.mkdir(parents=True)
    meta = {
        "id": meeting_id,
        "title": "Weekly sync",
        "created_at": f"{meeting_id[:10]}T10:00:00+00:00",
        "participants": participants,
    }
    (directory / "meta.json").write_text(json.dumps(meta))
    rows = [{"id": i, "ts_display": f"10:00:0{i}", **row} for i, row in enumerate(segments)]
    (directory / "transcript.jsonl").write_text("\n".join(json.dumps(row) for row in rows))


def write_meetings(meetings):
    """Two meetings: Bob renamed to Robert in the participants, the user's
    microphone rows under the profile name Morgan while the conference calls them
    Dave, a capture-loss marker, and Carol, who never spoke in the first."""
    write_meeting(
        meetings,
        FIRST,
        [
            segment("Alice", "hello", "p-alice"),
            segment("Система", "capture lost", "__system__"),
            segment("Bob", "hi there", "p-bob"),
            segment("Morgan", "my point", "local", is_local=True),
            segment("Alice", "agreed", "p-alice"),
        ],
        {
            "p-alice": {"name": "Alice", "is_local": False, "first_seen": "t"},
            "p-bob": {"name": "Robert", "is_local": False, "first_seen": "t"},
            "__system__": {"name": "Система", "is_local": False, "first_seen": "t"},
            "p-dave": {"name": "Dave", "is_local": True, "first_seen": "t"},
            "p-carol": {"name": "Carol", "is_local": False, "first_seen": "t"},
        },
    )
    write_meeting(
        meetings,
        SECOND,
        [
            segment("Carol", "morning", "p-carol"),
            segment("Alice", "news", "p-alice"),
        ],
        {
            "p-carol": {"name": "Carol", "is_local": False, "first_seen": "t"},
            "p-alice": {"name": "Alice", "is_local": False, "first_seen": "t"},
        },
    )


def set_privacy(data_dir, content):
    data_dir.mkdir(parents=True, exist_ok=True)
    (data_dir / "privacy.json").write_text(content)


@pytest.fixture(autouse=True)
def data_dir(tmp_path, monkeypatch):
    """The default data directory with the two meetings; nothing of the
    developer's installation is reachable."""
    data = tmp_path / "data"
    write_meetings(data / "meetings")
    monkeypatch.setenv("HOME", str(tmp_path / "home"))
    monkeypatch.setenv("RECOG_DATA_DIR", str(data))
    monkeypatch.delenv("RECOG_MEETINGS_PATH", raising=False)
    monkeypatch.chdir(tmp_path)
    return data


def run(capsys, monkeypatch, *argv):
    monkeypatch.setattr(sys, "argv", ["search_meetings.py", *argv])
    try:
        search_meetings.main()
        code = 0
    except SystemExit as error:
        code = error.code or 0
    captured = capsys.readouterr()
    return code, captured.out, captured.err


def speakers(out):
    return [row["speaker"] for row in json.loads(out)]


def test_privacy_off_when_reading_a_meeting_then_real_names_are_printed(capsys, monkeypatch):
    code, out, _ = run(capsys, monkeypatch, "--meeting", FIRST, "--json")
    assert code == 0
    assert speakers(out) == ["Alice", "Bob", "Morgan", "Alice"]


def test_privacy_on_when_reading_a_meeting_then_speakers_are_numbered_by_first_appearance(
    data_dir, capsys, monkeypatch
):
    set_privacy(data_dir, '{"enabled": true}')
    code, out, err = run(capsys, monkeypatch, "--meeting", FIRST, "--json")
    assert code == 0
    assert speakers(out) == ["speaker_0", "speaker_1", "speaker_2", "speaker_0"]
    assert "Privacy" in err


def test_privacy_on_when_searching_text_then_each_meeting_numbers_its_own_speakers(
    data_dir, capsys, monkeypatch
):
    set_privacy(data_dir, '{"enabled": true}')
    code, out, _ = run(capsys, monkeypatch, "--text", "morning|news|hello", "--json")
    assert code == 0
    rows = [(row["meeting_id"], row["speaker"], row["text"]) for row in json.loads(out)]
    assert rows == [
        (SECOND, "speaker_0", "morning"),
        (SECOND, "speaker_1", "news"),
        (FIRST, "speaker_0", "hello"),
    ]


def test_privacy_on_when_listing_meetings_then_participants_follow_their_transcript_aliases(
    data_dir, capsys, monkeypatch
):
    set_privacy(data_dir, '{"enabled": true}')
    code, out, _ = run(capsys, monkeypatch, "--list-meetings", "--json")
    assert code == 0
    participants = {row["id"]: row["participants"] for row in json.loads(out)}
    # Robert is Bob's row (speaker_1) by speaker_id, Dave the user's microphone rows
    # (speaker_2) by is_local, Система is left out, silent Carol takes the next number.
    assert participants[FIRST] == ["speaker_0", "speaker_1", "speaker_2", "speaker_3"]
    assert participants[SECOND] == ["speaker_0", "speaker_1"]


@pytest.mark.parametrize(
    "argv",
    [
        ["--meeting", FIRST, "--json"],
        ["--meeting", FIRST],
        ["--text", "."],
        ["--text", ".", "--json"],
        ["--list-meetings"],
        ["--list-meetings", "--json"],
        ["--stats", "--json"],
    ],
)
def test_privacy_on_when_a_mode_runs_then_no_real_name_appears_in_the_output(
    data_dir, capsys, monkeypatch, argv
):
    set_privacy(data_dir, '{"enabled": true}')
    code, out, err = run(capsys, monkeypatch, *argv)
    assert code == 0
    assert out
    assert [name for name in REAL_NAMES if name in out + err] == []


def test_privacy_set_off_when_searching_text_then_real_names_are_printed_without_a_notice(
    data_dir, capsys, monkeypatch
):
    set_privacy(data_dir, '{"enabled": false}')
    code, out, err = run(capsys, monkeypatch, "--text", "hello|morning", "--json")
    assert code == 0
    assert speakers(out) == ["Carol", "Alice"]
    assert "Privacy" not in err


def test_privacy_set_off_when_listing_meetings_then_real_participants_are_printed_without_a_notice(
    data_dir, capsys, monkeypatch
):
    set_privacy(data_dir, '{"enabled": false}')
    code, out, err = run(capsys, monkeypatch, "--list-meetings", "--json")
    assert code == 0
    participants = {row["id"]: row["participants"] for row in json.loads(out)}
    assert sorted(participants[FIRST]) == ["Alice", "Carol", "Dave", "Robert", "Система"]
    assert sorted(participants[SECOND]) == ["Alice", "Carol"]
    assert "Privacy" not in err


@pytest.mark.parametrize("argv", [["--speaker", "Alice"], ["--list-speakers"]])
def test_privacy_on_when_searching_by_speaker_then_it_refuses_and_prints_nothing(
    data_dir, capsys, monkeypatch, argv
):
    set_privacy(data_dir, '{"enabled": true}')
    code, out, err = run(capsys, monkeypatch, *argv, "--json")
    assert code == 1
    assert out == ""
    assert "Privacy" in err


def test_privacy_off_when_searching_by_speaker_then_quotes_are_found(capsys, monkeypatch):
    code, out, _ = run(capsys, monkeypatch, "--speaker", "alice", "--json")
    assert code == 0
    assert [row["text"] for row in json.loads(out)] == ["news", "hello", "agreed"]


def test_empty_speaker_when_privacy_is_on_then_it_is_unnumbered(data_dir, capsys, monkeypatch):
    set_privacy(data_dir, '{"enabled": true}')
    write_meeting(
        data_dir / "meetings",
        "2026-01-17_100000_cccc3333",
        [segment("", "noise", "p-x"), segment("Alice", "hello", "p-alice")],
        {},
    )
    code, out, _ = run(capsys, monkeypatch, "--meeting", "2026-01-17_100000_cccc3333", "--json")
    assert code == 0
    assert speakers(out) == ["speaker_?", "speaker_0"]


def test_system_event_when_privacy_is_on_then_it_takes_no_number(data_dir, capsys, monkeypatch):
    set_privacy(data_dir, '{"enabled": true}')
    write_meeting(
        data_dir / "meetings",
        "2026-01-17_100000_cccc3333",
        [
            segment("Система", "paused", "system-event", event_type="session_pause"),
            segment("Alice", "hello", "p-alice"),
        ],
        {},
    )
    code, out, _ = run(capsys, monkeypatch, "--meeting", "2026-01-17_100000_cccc3333", "--json")
    assert code == 0
    assert speakers(out) == ["Система", "speaker_0"]


def test_privacy_on_only_in_the_default_dir_when_path_points_at_a_copy_then_names_are_hidden(
    tmp_path, data_dir, capsys, monkeypatch
):
    set_privacy(data_dir, '{"enabled": true}')
    copy = tmp_path / "copy" / "meetings"
    write_meetings(copy)
    code, out, _ = run(capsys, monkeypatch, "--meeting", FIRST, "--json", "--path", str(copy))
    assert code == 0
    assert speakers(out) == ["speaker_0", "speaker_1", "speaker_2", "speaker_0"]


def test_privacy_on_only_in_the_parent_of_path_when_the_default_is_off_then_names_are_hidden(
    tmp_path, data_dir, capsys, monkeypatch
):
    set_privacy(data_dir, '{"enabled": false}')
    other = tmp_path / "other"
    write_meetings(other / "meetings")
    set_privacy(other, '{"enabled": true}')
    argv = ["--meeting", FIRST, "--json", "--path", str(other / "meetings")]
    code, out, _ = run(capsys, monkeypatch, *argv)
    assert code == 0
    assert speakers(out) == ["speaker_0", "speaker_1", "speaker_2", "speaker_0"]


def test_relative_path_inside_the_meetings_folder_when_its_parent_has_privacy_then_names_are_hidden(
    tmp_path, data_dir, capsys, monkeypatch
):
    set_privacy(data_dir, '{"enabled": false}')
    other = tmp_path / "other"
    write_meetings(other / "meetings")
    set_privacy(other, '{"enabled": true}')
    monkeypatch.chdir(other / "meetings")
    code, out, _ = run(capsys, monkeypatch, "--meeting", FIRST, "--json", "--path", ".")
    assert code == 0
    assert speakers(out) == ["speaker_0", "speaker_1", "speaker_2", "speaker_0"]


def test_symlinked_meetings_folder_when_its_target_has_privacy_then_names_are_hidden(
    tmp_path, data_dir, capsys, monkeypatch
):
    set_privacy(data_dir, '{"enabled": false}')
    real = tmp_path / "real"
    write_meetings(real / "meetings")
    set_privacy(real, '{"enabled": true}')
    link = tmp_path / "elsewhere" / "meetings"
    link.parent.mkdir()
    link.symlink_to(real / "meetings")
    code, out, _ = run(capsys, monkeypatch, "--meeting", FIRST, "--json", "--path", str(link))
    assert code == 0
    assert speakers(out) == ["speaker_0", "speaker_1", "speaker_2", "speaker_0"]


@pytest.mark.parametrize("content", ['{"enabled": "yes"}', "{", "[true]"])
@pytest.mark.parametrize("where", ["default", "parent of --path"])
def test_corrupt_setting_when_running_then_it_fails_and_prints_nothing(
    tmp_path, data_dir, capsys, monkeypatch, content, where
):
    other = tmp_path / "other"
    write_meetings(other / "meetings")
    broken = data_dir if where == "default" else other
    set_privacy(broken, content)
    argv = ["--meeting", FIRST, "--json", "--path", str(other / "meetings")]
    code, out, err = run(capsys, monkeypatch, *argv)
    assert code == 1
    assert out == ""
    assert str(broken / "privacy.json") in err


def test_privacy_on_when_showing_stats_then_speakers_are_counted_by_real_name(
    data_dir, capsys, monkeypatch
):
    set_privacy(data_dir, '{"enabled": true}')
    code, out, _ = run(capsys, monkeypatch, "--stats", "--json")
    assert code == 0
    # Alice, Bob, Morgan and Carol: per-meeting aliases would count three.
    assert json.loads(out)["speakers"] == 4
