"""Select affected crates and split the actual nextest inventory across hosted runners."""

import json
import math
from pathlib import Path
import re
import sys

# Estimate the cost of a comparison on a four-thread hosted runner.
THREADS = 4
TARGET_SECONDS = 240
MAX_PR_SHARDS = 8


def scope(paths):
    """Accept only known crate-local inputs. Shared or unfamiliar changes run every harness."""
    packages = set()
    for path in paths:
        if path.startswith(("docs/", "changelog.d/")) or ("/" not in path and path.endswith(".md")):
            continue
        match = re.fullmatch(
            r"crates/(harpas-(?:engine|server|worldgen|anvil|java|protocol-java))/(?:src|tests|data|schema)/.+",
            path,
        )
        if not match:
            return "all()"
        packages.add(match[1])
    # nextest includes the crate itself and all its transitive reverse dependencies.
    return " | ".join(f"rdeps(={p})" for p in sorted(packages)) or "skip"


def weights():
    seconds = {}
    for line in Path(__file__).with_name("parity-seconds.tsv").read_text().splitlines():
        if line and not line.startswith("#"):
            name, value = line.split()
            seconds[name] = int(value)
    return seconds


def shards(inventory, estimates, pull_request):
    tests = []
    for binary, suite in inventory["rust-suites"].items():
        for name, case in suite["testcases"].items():
            if case["filter-match"]["status"] != "matches":
                continue
            seconds = estimates.get(f"{binary}/{name}", estimates.get(binary, 25))
            # Exclusive cases in .config/nextest.toml occupy every test thread.
            if binary == "harpas-server::world_loading" or name == "saved_cow_follows_wheat_matches_vanilla":
                seconds *= THREADS
            tests.append((max(1, seconds), binary, name))
    if not tests:
        raise ValueError("no parity tests selected")

    count = 4
    if pull_request:
        total = sum(seconds for seconds, _, _ in tests)
        count = min(MAX_PR_SHARDS, math.ceil(total / (THREADS * TARGET_SECONDS)))
    loads = [0] * min(count, len(tests))
    groups = [[] for _ in loads]
    for seconds, binary, name in sorted(tests, reverse=True):
        index = min(range(len(loads)), key=loads.__getitem__)
        groups[index].append(f"(binary_id(={binary}) & test(={name}))")
        loads[index] += seconds
    return groups


if __name__ == "__main__":
    if sys.argv[1:] == ["scope"]:
        # git diff --no-renames -z includes both sides of a rename, even for unusual filenames.
        paths = sys.stdin.buffer.read().decode(errors="surrogateescape").split("\0")
        print(scope(path for path in paths if path))
    else:
        groups = shards(json.load(sys.stdin), weights(), sys.argv[1] == "pull_request")
        print(f"{sum(map(len, groups))} comparisons on {len(groups)} runners", file=sys.stderr)
        jobs = [{"shard": i, "filter": " | ".join(group)} for i, group in enumerate(groups, 1)]
        print(json.dumps({"include": jobs}, separators=(",", ":")))
