#!/usr/bin/env python3
"""Checks that the shards of a CI run together ran every test program once.

What should have run is asked of cargo (`cargo metadata`: every target of
every package that has tests), not of the shards. What did run is in their
logs, in the lines scripts/ci/run-in-shard.sh prints.

Usage: scripts/ci/check-shards.py <log>...     exits 1 when a program was
                                               left out or ran twice
"""

import json
import re
import subprocess
import sys
from collections import Counter

RAN = re.compile(r"^shard \S+: runs (\S+)$", re.MULTILINE)


def program(package, target):
    """A target as its program is named: cargo turns `-` into `_`."""
    return f"{package}/{target.replace('-', '_')}"


def expected():
    out = subprocess.run(
        ["cargo", "metadata", "--no-deps", "--format-version=1"],
        check=True, capture_output=True, text=True,
    ).stdout
    return Counter(
        program(package["name"], target["name"])
        for package in json.loads(out)["packages"]
        for target in package["targets"]
        if target["test"]
    )


def main(logs):
    if not logs:
        print(__doc__.strip(), file=sys.stderr)
        return 2
    ran = Counter()
    for log in logs:
        with open(log, encoding="utf-8", errors="replace") as text:
            ran.update(RAN.findall(text.read()))
    wanted = expected()
    for name in sorted((wanted - ran).elements()):
        print(f"no shard ran {name}")
    for name in sorted((ran - wanted).elements()):
        print(f"ran once too often: {name}")
    if ran != wanted:
        return 1
    print(f"{ran.total()} test programs, each run by one shard")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
