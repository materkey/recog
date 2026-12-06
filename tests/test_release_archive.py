"""The release archive builds the extension from a copy of the checkout's tracked files."""

import importlib
import os
import re
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).absolute().parents[1] / "scripts"))
release = importlib.import_module("release")

RELATIVE_IMPORT = re.compile(r"""\bfrom\s+['"](\.{1,2}/[^'"]+)['"]""")


def tracked(*flags):
    names = subprocess.check_output(["git", "ls-files", "-z", *flags], cwd=release.ROOT)
    return {name for name in names.decode().split("\0") if name}


def test_extension_copy_when_made_for_the_release_build_then_every_imported_file_is_in_it(
    tmp_path,
):
    extension = release.extension_source(tmp_path / "source")

    missing = [
        f"{script.relative_to(extension)} imports {target}"
        for script in sorted((extension / "src").rglob("*.js"))
        for target in RELATIVE_IMPORT.findall(script.read_text())
        if not (script.parent / target).is_file()
    ]
    assert missing == []


def test_extension_copy_when_made_for_the_release_build_then_it_holds_the_tracked_files_only(
    tmp_path,
):
    source = tmp_path / "source"

    release.extension_source(source)

    copied = set()
    for folder, directories, files in os.walk(source):
        links = [name for name in directories if (Path(folder) / name).is_symlink()]
        for name in [*files, *links]:
            copied.add((Path(folder) / name).relative_to(source).as_posix())
    assert copied == tracked() - tracked("--deleted")


def test_tracked_file_deleted_without_staging_when_the_copy_is_made_then_it_is_left_out(
    tmp_path, monkeypatch
):
    checkout = tmp_path / "checkout"
    checkout.mkdir()
    (checkout / "kept.txt").write_text("kept\n")
    (checkout / "deleted.txt").write_text("deleted\n")
    subprocess.run(["git", "init", "-q"], cwd=checkout, check=True)
    subprocess.run(["git", "add", "kept.txt", "deleted.txt"], cwd=checkout, check=True)
    (checkout / "deleted.txt").unlink()
    monkeypatch.setattr(release, "ROOT", checkout)

    release.copy_tracked(tmp_path / "copy")

    assert [path.name for path in (tmp_path / "copy").iterdir()] == ["kept.txt"]
