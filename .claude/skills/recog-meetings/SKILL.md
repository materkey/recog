---
name: recog-meetings
description: Search and analyze recog meeting transcripts - find quotes by speaker, filter by date range, search by keywords
---

# Recog Meetings Search Skill

Search and analyze meeting transcripts from the recog speech recognition system.

`${CLAUDE_SKILL_DIR}` below is the directory holding this SKILL.md. Claude Code
fills it in; where it stays literal (Codex), write that directory instead.

## Quick Start

```bash
# Find all quotes from a speaker
uv run ${CLAUDE_SKILL_DIR}/search_meetings.py --speaker "Jane Doe"

# With date range
uv run ${CLAUDE_SKILL_DIR}/search_meetings.py --speaker "Jane" --from 2026-01-15 --to 2026-01-20

# Search by keyword
uv run ${CLAUDE_SKILL_DIR}/search_meetings.py --text "gradle"

# Combined: speaker + keyword
uv run ${CLAUDE_SKILL_DIR}/search_meetings.py --speaker "Jane" --text "релиз"
```

## Data Location

Meetings are stored under the recog data directory: `~/.recog/meetings/` by default, or `$RECOG_DATA_DIR/meetings/` when `RECOG_DATA_DIR` is set (see `recog.config.get_data_dir()`).

Override with:
- `--path /custom/path` argument
- `RECOG_MEETINGS_PATH` environment variable

## Privacy

Recog has a Privacy setting (the Privacy toggle in its web UI, kept as `privacy.json`
in the data directory). While it is on, the script hides who said what, as Recog hides
names from its Copy/Export and from the meeting Copilot:

- `--meeting`, `--text` and `--list-meetings` show speakers and participants as
  `speaker_0`, `speaker_1`, … Each meeting numbers its own speakers in order of first
  appearance, so `speaker_0` of one meeting and `speaker_0` of another are usually
  different people, and the numbers do not match those of Recog's Copy/Export or
  Copilot. Use a number only within its meeting and don't guess who is behind it.
  What was said and the meeting titles stay as they are.
- `--speaker` and `--list-speakers` stop with an error: a search by a real name over
  hidden names would tell which `speaker_N` is whom.
- `--stats` works as usual.

The script says on stderr that Privacy is on. When it refuses a mode or cannot read
the setting, it prints nothing on stdout, exits with code 1 and explains on stderr;
for a broken setting it names the file, which the user has to fix or delete by hand.
Pass that text on to the user and stop there. Don't get around it by reading the
meeting files (`meta.json`, `transcript.jsonl`) yourself or through another tool that
prints transcripts, such as `recog meetings`: the user turned Privacy on so that names
would not reach you. If they want names, they can turn Privacy off in the Recog web UI
and ask again.

The script reads the setting from the data directory holding the meetings and from the
default one (`RECOG_DATA_DIR` of the environment, else `~/.recog`); it does not read
Recog's `.env`. When the data lives elsewhere, pass `--path <data dir>/meetings`.

## Data Format

Each meeting is stored in a folder `YYYY-MM-DD_HHMMSS_<uuid>/` containing:
- `meta.json` - meeting metadata (title, participants, stats)
- `transcript.jsonl` - transcript segments (speaker, text, timestamps)

Segment structure:
```json
{
  "id": 1,
  "ts": "2026-01-15T05:22:31+00:00",
  "ts_display": "08:22:31",
  "speaker": "Me",
  "speaker_id": "local",
  "text": "Текст реплики",
  "is_local": true,
  "cont": false
}
```

## Commands

### 1. Search by Speaker

Find all segments from a specific speaker (supports regex):

```bash
# Exact name
uv run ${CLAUDE_SKILL_DIR}/search_meetings.py --speaker "Jane Doe"

# Partial match
uv run ${CLAUDE_SKILL_DIR}/search_meetings.py --speaker "Jane"

# With date filter
uv run ${CLAUDE_SKILL_DIR}/search_meetings.py --speaker "Jane" --from 2026-01-15

# With context (N lines before/after)
uv run ${CLAUDE_SKILL_DIR}/search_meetings.py --speaker "Jane" --context 2

# JSON output
uv run ${CLAUDE_SKILL_DIR}/search_meetings.py --speaker "Jane" --json

# Limit results
uv run ${CLAUDE_SKILL_DIR}/search_meetings.py --speaker "Jane" --limit 10
```

### 2. Search by Text/Keyword

Find segments containing specific text (supports regex):

```bash
# Simple keyword
uv run ${CLAUDE_SKILL_DIR}/search_meetings.py --text "gradle"

# Regex pattern
uv run ${CLAUDE_SKILL_DIR}/search_meetings.py --text "релиз.*android"

# Combined with speaker
uv run ${CLAUDE_SKILL_DIR}/search_meetings.py --speaker "Jane" --text "тест"
```

### 3. List Speakers

Get all speakers with statistics:

```bash
# All speakers
uv run ${CLAUDE_SKILL_DIR}/search_meetings.py --list-speakers

# Speakers in date range
uv run ${CLAUDE_SKILL_DIR}/search_meetings.py --list-speakers --from 2026-01-15

# JSON output
uv run ${CLAUDE_SKILL_DIR}/search_meetings.py --list-speakers --json
```

Output shows: segments count, words count, meetings count per speaker.

### 4. Get Statistics

Overall database statistics:

```bash
uv run ${CLAUDE_SKILL_DIR}/search_meetings.py --stats

# With date filter
uv run ${CLAUDE_SKILL_DIR}/search_meetings.py --stats --from 2026-01-01 --to 2026-01-31
```

### 5. List Meetings

List all meetings:

```bash
# All meetings
uv run ${CLAUDE_SKILL_DIR}/search_meetings.py --list-meetings

# Recent meetings
uv run ${CLAUDE_SKILL_DIR}/search_meetings.py --list-meetings --from 2026-01-20

# JSON output
uv run ${CLAUDE_SKILL_DIR}/search_meetings.py --list-meetings --json
```

### 6. Get Meeting Transcript

Full transcript of a specific meeting:

```bash
# By meeting ID
uv run ${CLAUDE_SKILL_DIR}/search_meetings.py --meeting 2026-01-15_052231_310b068e

# JSON output
uv run ${CLAUDE_SKILL_DIR}/search_meetings.py --meeting 2026-01-15_052231_310b068e --json
```

## Date Formats

Supported formats:
- `YYYY-MM-DD` (recommended): `2026-01-15`
- `DD.MM.YYYY`: `15.01.2026`
- `DD/MM/YYYY`: `15/01/2026`

## Output Formats

### Text (default)

Human-readable format:
```
[2026-01-15 Название встречи]
  [08:22:31] Jane Doe: Текст реплики
```

### JSON

Machine-readable with `--json`:
```json
[
  {
    "meeting_id": "2026-01-15_052231_310b068e",
    "meeting_title": "Название встречи",
    "meeting_date": "2026-01-15",
    "ts": "08:22:31",
    "speaker": "Jane Doe",
    "text": "Текст реплики"
  }
]
```

## Examples

### Find what Jane said about releases this month

```bash
uv run ${CLAUDE_SKILL_DIR}/search_meetings.py \
  --speaker "Jane" \
  --text "релиз|release" \
  --from 2026-01-01 \
  --json
```

### Get context around specific quotes

```bash
uv run ${CLAUDE_SKILL_DIR}/search_meetings.py \
  --speaker "Jane" \
  --text "проблем" \
  --context 3
```

### Find all mentions of a project

```bash
uv run ${CLAUDE_SKILL_DIR}/search_meetings.py \
  --text "PROJ-\\d+" \
  --limit 50
```

### Who speaks the most?

```bash
uv run ${CLAUDE_SKILL_DIR}/search_meetings.py --list-speakers --json | head -20
```

## Trigger Patterns

Use this skill when user asks to:
- Search meeting transcripts / "найди в митингах"
- Find quotes by speaker / "что говорил X" / "реплики Y"
- Search by keyword / "где упоминали" / "найди обсуждение"
- Meeting statistics / "статистика митингов"
- List speakers / "кто участвовал"
- List meetings / "какие были встречи"

## Meeting Name Aliases

Users often refer to meetings colloquially (дейлик, груминг, ретро, 1x1) while the
stored title is the formal conference name. When filtering by meeting type, look
up the actual title pattern in `--list-meetings` output first and search by that.

## Tips

1. **Use `--json` for programmatic processing** - pipe to `jq` for filtering
2. **Speaker names are case-insensitive** - "artur" matches "Jane Doe"
3. **Regex supported** - use patterns like `релиз.*android` or `PROJ-\d+`
4. **Context helps understand** - add `--context 2` to see surrounding dialogue
5. **Combine filters** - speaker + text + date range for precise search
