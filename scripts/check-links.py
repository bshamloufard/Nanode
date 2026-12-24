#!/usr/bin/env python3
"""Checks that what the repository says about its own files is true.

  1. Every relative link in a Markdown file leads to a tracked file or
     directory, and its #fragment to a heading there.
  2. Every path under docs/ that a file names in passing (a comment in the
     code, a script, a setting's explanation) exists.

Files under docs/history/ are records: their links are checked, but not the
paths they name in passing, which were true when written. Nor are those in
captured traffic, test fixtures and the app's sample threads.

Usage: scripts/check-links.py     exits 1 when something is broken, naming
                                  each place as file:line
Needs git and nothing else.
"""

import os
import re
import subprocess
import sys
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
HISTORY = "docs/history/"
# Captured traffic and sample messages talk about other projects' docs/.
SAMPLES = re.compile(r"^docs/research/pi-samples/|^ios/App/Sample/|/fixtures/")

LINK = re.compile(r"\]\(<?([^)\s>]+)>?(?:\s+\"[^\"]*\")?\)")
HTML_LINK = re.compile(r"(?:src|href)=\"([^\"]+)\"")
# A path into this repository's docs/: one of its folders, present or past,
# or a Markdown file directly in it. Tests and samples have a docs/ of their
# own with other names in it.
DOCS_PATH = re.compile(
    r"(?<![\w./-])docs/(?:(?:brand|contracts|decisions|history|ios|plan|reports|research|specs)\b[\w./-]*|[\w-]+\.md\b)"
)
FENCE = re.compile(r"^\s*(```|~~~)")
INLINE_CODE = re.compile(r"`[^`]*`")
HEADING = re.compile(r"^#{1,6}\s+(.*?)\s*#*$")


def tracked_files():
    """Every file git would commit: tracked, or new and not ignored."""
    out = subprocess.run(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"],
        cwd=ROOT, check=True, capture_output=True, text=True,
    ).stdout
    return sorted({name for name in out.split("\0") if name and (ROOT / name).is_file()})


def read(name):
    """The file's text, or None when it is not text."""
    try:
        return (ROOT / name).read_text(encoding="utf-8")
    except UnicodeDecodeError:
        return None


def prose(text):
    """The lines of a Markdown file outside code blocks, with their numbers."""
    fenced = False
    for number, line in enumerate(text.splitlines(), 1):
        if FENCE.match(line):
            fenced = not fenced
        elif not fenced:
            yield number, line


def anchors(text):
    """The fragments GitHub gives a Markdown file's headings."""
    seen = Counter()
    found = set()
    for _, line in prose(text):
        heading = HEADING.match(line)
        if not heading:
            continue
        words = re.sub(r"\[([^\]]*)\]\([^)]*\)", r"\1", heading[1]).lower()
        slug = re.sub(r"[^\w\- ]", "", words).replace(" ", "-")
        found.add(f"{slug}-{seen[slug]}" if seen[slug] else slug)
        seen[slug] += 1
    return found


def broken_links(name, text, exists):
    """(line, what is wrong) for each link of a Markdown file that fails."""
    for number, line in prose(text):
        line = INLINE_CODE.sub("", line)
        for target in LINK.findall(line) + HTML_LINK.findall(line):
            if re.match(r"[a-z][a-z0-9+.-]*:", target):
                continue  # another site
            path, _, fragment = target.partition("#")
            to = os.path.normpath(os.path.join(os.path.dirname(name), path)) if path else name
            if to not in exists:
                yield number, f"no file {target}"
            elif fragment and to.endswith(".md") and fragment not in anchors(read(to)):
                yield number, f"no heading #{fragment} in {to}"


def broken_mentions(text, exists):
    """(line, what is wrong) for each path under docs/ that is not there."""
    for number, line in enumerate(text.splitlines(), 1):
        for path in DOCS_PATH.findall(line):
            path = path.rstrip("./-")
            # A decision may be named by its number alone.
            if path not in exists and not any(p.startswith(path + "-") for p in exists):
                yield number, f"names {path}, which does not exist"


def main():
    if len(sys.argv) > 1:
        print(__doc__.strip())
        return 0 if sys.argv[1] in ("-h", "--help") else 2
    files = tracked_files()
    exists = set(files)
    for name in files:
        exists.update(str(parent) for parent in Path(name).parents)

    problems = []
    for name in files:
        text = read(name)
        if text is None:
            continue
        found = []
        if name.endswith(".md"):
            found += broken_links(name, text, exists)
        if not name.startswith(HISTORY) and not SAMPLES.search(name):
            found += broken_mentions(text, exists)
        problems += [f"{name}:{number}: {what}" for number, what in sorted(set(found))]

    for problem in problems:
        print(problem)
    if problems:
        print(f"{len(problems)} broken link(s) or path(s)", file=sys.stderr)
        return 1
    print(f"links and paths are good in {len(files)} files")
    return 0


if __name__ == "__main__":
    sys.exit(main())
