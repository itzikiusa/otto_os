#!/usr/bin/env python3
"""Reconcile a separate Otto Rune audit with its raw inventory and task files.

Read-only. No network, build, daemon, or dependency on the prototype in CI.
A status in this report evaluates the prototype at the time of the audit.
"""
import argparse
from collections import Counter, defaultdict
import json
from pathlib import Path
import re

ROW = re.compile(r"^\|\s*([A-Z]+-A\d+)\s*\|.*?\|\s*(✅|🌱|❌|⛔|=)")
CHECK = re.compile(r"^- \[[ xX]\] \*\*([A-Z]+-A\d+)\*\*", re.MULTILINE)
KINDS = {"✅": "complete", "🌱": "partial", "❌": "missing", "⛔": "excluded", "=": "duplicates"}


def count(statuses):
    result = Counter(KINDS[s] for s in statuses)
    result["raw"] = sum(result.values())
    result["in_scope"] = sum(result[k] for k in ("complete", "partial", "missing"))
    result["coverage_percent"] = round(100 * result["complete"] / max(result["in_scope"], 1), 2)
    return dict(result)


def report(root):
    inventory = root / "inventory"
    raw = {}
    for table in sorted((inventory / "raw").glob("*.tsv")):
        for line in table.read_text().splitlines()[1:]:
            key = line.partition("\t")[0]
            if key in raw:
                raise ValueError(f"Duplicate raw identifier {key}")
            raw[key] = table.stem
    if not raw:
        raise ValueError(f"Missing raw inventory under {inventory}")
    status = {}
    changes = Counter()
    # The two addenda supersede prior rows. In particular D13 reopens
    # browser-only functionality after the original domain count.
    for path in sorted(inventory.glob("*.md"), key=lambda p: (p.name.startswith("zz-"), p.name == "zz-browser.md", p.name)):
        for line in path.read_text().splitlines():
            row = ROW.match(line)
            if row is None:
                continue
            key, kind = row.groups()
            if key in status and status[key] != kind:
                changes[f"{path.name} {KINDS[status[key]]} to {KINDS[kind]}"] += 1
            status[key] = kind
    if raw.keys() != status.keys():
        raise ValueError(f"Unmatched raw and classified identifiers: {sorted(raw.keys() ^ status.keys())[:10]}")
    task_files = list((root / "tasks").glob("*.md"))
    checklists = defaultdict(set)
    for file in task_files:
        for key in CHECK.findall(file.read_text()):
            checklists[key].add(file.stem)
    open_items = {key for key, kind in status.items() if kind in ("❌", "🌱")}
    return {
        "inventory": count(status.values()),
        "domains": {domain: count(status[k] for k in status if raw[k] == domain)
                    for domain in sorted(set(raw.values()))},
        "corrections": dict(changes),
        "tasks": {
            "files": len(task_files),
            "distinct_items": len(checklists),
            "multiple_tasks": sum(len(names) > 1 for names in checklists.values()),
            "checklist_assignments": sum(map(len, checklists.values())),
            "open_items_without_task": sorted(open_items - checklists.keys()),
            "unrecognized_items": sorted(checklists.keys() - raw.keys()),
        },
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", nargs="?", type=Path,
                        default=next((p for p in (Path.home() / "otto-rune/docs/parity",
                                                   Path.home() / "otto_rune/docs/parity") if p.is_dir()), None))
    opts = parser.parse_args()
    if not opts.directory:
        parser.error("Pass the path to the prototype docs/parity folder.")
    print(json.dumps(report(opts.directory), indent=2, ensure_ascii=False))
