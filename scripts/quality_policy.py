"""Project policy over pinned tool results; no source metrics are computed here."""

import difflib
import math

CRAP_CEILING = 10


def number(value):
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise ValueError(f"Expected a numeric metric: {value!r}")
    if not math.isfinite(value) or value < 0:
        raise ValueError(f"Invalid metric: {value!r}")
    return value


def identity(row):
    return f"{row['path']}::{row['key_name']}"


def score_index(rows):
    if not isinstance(rows, list) or not rows:
        raise ValueError("Missing CRAP inventory")
    result = {}
    for row in rows:
        key = identity(row)
        if key in result or row["flag"] != "measured":
            raise ValueError(f"Ambiguous or unmeasured function: {key}")
        number(row["crap"])
        if not 0 <= number(row["cov"]) <= 1:
            raise ValueError(f"Invalid function coverage: {key}")
        result[key] = row
    return result


def crap_regressions(baseline, head):
    """Every head function over the ceiling, whatever its baseline score.

    The baseline only gives the delta in the report. A tolerance for existing
    functions let a score climb past the ceiling in steps below it, and a baseline
    already over it, as after a failed run, kept every such function passing.
    """
    previous, current = score_index(baseline), score_index(head)
    failures = []
    for key, row in current.items():
        old = previous.get(key)
        delta = row["crap"] - old["crap"] if old else None
        if row["crap"] > CRAP_CEILING:
            failures.append(
                {
                    "kind": "crap",
                    "function": key,
                    "baseline": old["crap"] if old else None,
                    "head": row["crap"],
                    "delta": delta,
                }
            )
    return failures


# scb-check's erosion, per function: a function is complex above this
# complexity, and its mass is that complexity times the square root of its
# lines. Deterministic, so no tolerance as for coverage-driven CRAP.
EROSION_THRESHOLD = 10
EROSION_KINDS = (("erosion", "ccn"), ("cognitive-erosion", "cognitive"))


def shape_index(rows):
    if not isinstance(rows, list) or not rows:
        raise ValueError("Missing function inventory")
    result = {}
    for row in rows:
        key = identity(row)
        if key in result:
            raise ValueError(f"Ambiguous function: {key}")
        for field in ("ccn", "cognitive", "nloc"):
            number(row[field])
        result[key] = row
    return result


def complex_mass(row, field):
    return row[field] * math.sqrt(row["nloc"]) if row[field] > EROSION_THRESHOLD else 0.0


def erosion_regressions(baseline, head):
    """A complex function that is new, or heavier than in the baseline."""
    previous, current = shape_index(baseline), shape_index(head)
    failures = []
    for key, row in current.items():
        old = previous.get(key)
        for kind, field in EROSION_KINDS:
            mass, before = complex_mass(row, field), complex_mass(old, field) if old else 0.0
            if mass > before:
                failures.append(
                    {"kind": kind, "function": key, "baseline": before or None, "head": mass}
                )
    return failures


def unchanged_lines(before, after):
    matcher = difflib.SequenceMatcher(a=before.splitlines(), b=after.splitlines(), autojunk=False)
    return {
        new + offset + 1: old + offset + 1
        for old, new, size in matcher.get_matching_blocks()
        for offset in range(size)
    }


def lint_regressions(baseline, head, mapping):
    def key(row, line):
        return row["code"], row["message"], line, row["location"]["column"]

    validate_lint(baseline)
    validate_lint(head)
    old = {key(row, row["location"]["row"]) for row in baseline}
    return [row for row in head if key(row, mapping.get(row["location"]["row"])) not in old]


def format_regressions(source, formatted, mapping):
    changes = difflib.SequenceMatcher(
        a=source.splitlines(), b=formatted.splitlines(), autojunk=False
    )
    return [
        start + 1
        for tag, start, end, _, _ in changes.get_opcodes()
        if tag != "equal"
        and any(line not in mapping for line in range(start + 1, max(start + 2, end + 1)))
    ]


def pair_key(pair):
    functions = pair["functions"]
    if len(functions) != 2 or not 0 <= number(pair["similarity"]) <= 1:
        raise ValueError("Malformed duplicate candidate")
    return tuple(sorted(identity(row) for row in functions))


def similar_spans(report):
    """{(span, span): similarity} of every pair jscpd's `report` implies, a span being
    a file and its first and last line.

    Of functions with one structure (similarity 1) jscpd lists each against the first
    only, and a function near them against that first only. The other pairs follow:
    functions of one structure are equally similar to any third. Without them the
    listed pairs would change when the first of a group is deleted or moved.
    """
    listed = {}
    twins = {}
    for clone in report["duplicates"]:
        first, second = (
            (side["name"], side["start"], side["end"])
            for side in (clone["firstFile"], clone["secondFile"])
        )
        listed[first, second] = clone["similarity"]
        if clone["similarity"] == 1:
            group = twins.get(first, {first}) | twins.get(second, {second})
            twins.update(dict.fromkeys(group, group))
    return {
        tuple(sorted((one, other))): similarity
        for (first, second), similarity in listed.items()
        for one in twins.get(first, {first})
        for other in twins.get(second, {second})
        if one != other
    }


def with_similar_structure(duplicates, report, functions):
    """`duplicates` plus the pairs of jscpd's `report` that are not among them.

    `duplicates` are found by text, the report's by structure; each side of its pairs
    must be one function of the inventory.
    """
    by_span = {(row["path"], row["start"], row["end"]): row for row in functions}
    result = list(duplicates)
    known = {pair_key(pair) for pair in result}
    for spans, similarity in sorted(similar_spans(report).items()):
        missing = [span for span in spans if span not in by_span]
        if missing:
            raise ValueError(f"jscpd reports functions the inventory lacks: {missing}")
        pair = {
            "functions": sorted((by_span[span] for span in spans), key=identity),
            "similarity": similarity,
            "structure": True,
        }
        if pair_key(pair) not in known:
            known.add(pair_key(pair))
            result.append(pair)
    return result


def duplicate_regressions(baseline, head, exceptions):
    old = {pair_key(pair) for pair in baseline}
    allowed = {}
    for entry in exceptions["duplicates"]:
        key = tuple(sorted(entry["functions"]))
        if len(key) != 2 or not entry["reason"].strip() or key in allowed:
            raise ValueError("Duplicate exceptions need an exact pair and a review reason")
        allowed[key] = entry["reason"]
    return [
        {"kind": "duplicate", **pair}
        for pair in head
        if pair_key(pair) not in old and pair_key(pair) not in allowed
    ]


def validate_lint(rows):
    if not isinstance(rows, list):
        raise ValueError("Ruff findings must be an array")
    for row in rows:
        if not isinstance(row["code"], str) or not isinstance(row["message"], str):
            raise ValueError("Malformed Ruff diagnostic")
        for coordinate in ("row", "column"):
            value = row["location"][coordinate]
            if type(value) is not int or value < 1:
                raise ValueError("Malformed Ruff location")
    return rows
