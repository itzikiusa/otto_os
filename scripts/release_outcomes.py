#!/usr/bin/env python3
"""Compare two offline opt-in snapshots from docs/testing/release-outcomes-template.md."""

import argparse
import json
import re
from fractions import Fraction
from pathlib import Path

METRICS = (
    "reopened", "lost_context", "crash", "stall", "incomplete_review",
    "duplicate_alert", "support", "decision_seconds",
)
VERSION = re.compile(r"(?:0|[1-9][0-9]{0,5})(?:\.(?:0|[1-9][0-9]{0,5})){2}")


class InvalidAggregate(ValueError):
    """Only fixed messages are safe to show. Never echo input keys, values or paths."""


def unique_fields(pairs: list[tuple[str, object]]) -> dict:
    fields = dict(pairs)
    if len(fields) != len(pairs):
        raise InvalidAggregate("Duplicate JSON field.")
    return fields


def exact_fields(record: dict, *fields: str) -> None:
    if not isinstance(record, dict) or record.keys() != set(fields):
        raise InvalidAggregate("Expected the exact fields in the release outcomes template.")


def count(value: int) -> int:
    if type(value) is not int or not 0 <= value <= 10**12:
        raise InvalidAggregate("Counts must be whole numbers from 0 through 10^12.")
    return value


def validate_stage(stage: dict) -> tuple[int, ...]:
    exact_fields(stage, "version", "observation_days", "metrics")
    version = stage["version"]
    if not isinstance(version, str) or not VERSION.fullmatch(version):
        raise InvalidAggregate("Use numeric X.Y.Z versions with no leading zeros.")
    if not 1 <= count(stage["observation_days"]) <= 365:
        raise InvalidAggregate("Observation windows must span 1 to 365 days.")
    metrics = stage["metrics"]
    if not isinstance(metrics, dict) or metrics.keys() - set(METRICS):
        raise InvalidAggregate("Expected a map of known release metrics.")
    return tuple(map(int, version.split(".")))


def observation(metric: str, row: dict | None, minimum: int) -> Fraction | int | None:
    if row is None:
        return None
    seconds = metric == "decision_seconds"
    field = "median_seconds" if seconds else "affected"
    exact_fields(row, "contributors", "eligible", field)
    contributors, eligible, value = (count(row[k]) for k in ("contributors", "eligible", field))
    if contributors > eligible or bool(contributors) != bool(eligible):
        raise InvalidAggregate("Contributor count is inconsistent with eligible observations.")
    if (not eligible and value) or (not seconds and value > eligible):
        raise InvalidAggregate("Metric value is inconsistent with eligible observations.")
    if contributors < minimum:
        return None
    return value if seconds else Fraction(100 * value, eligible)


def display(value: Fraction | int) -> float | int:
    return float(round(value, 4)) if isinstance(value, Fraction) else value


def compare(data: dict, minimum: int) -> dict:
    if count(minimum) < 2:
        raise InvalidAggregate("Choose a minimum of at least two contributors.")
    exact_fields(data, "synthetic", "opt_in_only", "prior", "candidate")
    if data["opt_in_only"] is not True or type(data["synthetic"]) is not bool:
        raise InvalidAggregate("Require opt_in_only=true and a boolean synthetic flag.")
    prior, candidate = data["prior"], data["candidate"]
    if validate_stage(prior) >= validate_stage(candidate):
        raise InvalidAggregate("The candidate must be newer than the prior version.")
    if prior["observation_days"] != candidate["observation_days"]:
        raise InvalidAggregate("Observation windows must match.")

    results = {}
    for metric in METRICS:
        # Validate both sides even when one side will suppress the entire pair.
        a, b = (observation(metric, s["metrics"].get(metric), minimum) for s in (prior, candidate))
        if a is None or b is None:
            results[metric] = {"state": "unavailable"}
            continue
        # Subtract the exact rates before rounding each displayed number once.
        delta = display(b - a)
        results[metric] = {
            "prior": display(a), "candidate": display(b), "delta": delta,
            "delta_unit": "seconds" if metric == "decision_seconds" else "percentage points",
            "state": "higher" if delta > 0 else "lower" if delta < 0 else "unchanged at displayed precision",
        }
    return {
        "synthetic": data["synthetic"], "observation_days": prior["observation_days"],
        "prior": prior["version"], "candidate": candidate["version"],
        "minimum_contributors": minimum, "metrics": results,
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("aggregate", type=Path, help="one local aggregate JSON file")
    parser.add_argument("--minimum-contributors", required=True, action="append", metavar="N",
                        help="suppress both values if either cohort falls below N (integer >= 2)")
    args, extra = parser.parse_known_args()
    floors = args.minimum_contributors
    if extra or len(floors) != 1 or not re.fullmatch("[0-9]+", floors[0]):
        parser.error("Supply one aggregate file and one integer --minimum-contributors.")
    try:
        if not args.aggregate.is_file():
            raise InvalidAggregate("Expected a local JSON file.")
        with args.aggregate.open(encoding="utf-8") as source:
            report = compare(json.load(source, object_pairs_hook=unique_fields), int(floors[0]))
    except InvalidAggregate as exc:
        parser.error(str(exc))
    except (OSError, ValueError, RecursionError):
        parser.error("Could not read the aggregate. Check the file, JSON and numeric limits.")
    print(json.dumps(report, indent=2, allow_nan=False))


if __name__ == "__main__":
    main()
