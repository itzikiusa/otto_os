#!/usr/bin/env python3
"""Exercise the offline release comparator with temporary synthetic aggregates only."""

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

TOOL = Path(__file__).with_name("release_outcomes.py")
RATES = ("reopened", "lost_context", "crash", "stall", "incomplete_review", "duplicate_alert", "support")
FLOOR = ("--minimum-contributors", "2")


def stage(version: str, affected: int, median: int) -> dict:
    metrics = {name: {"contributors": 2, "eligible": 3, "affected": affected} for name in RATES}
    metrics["decision_seconds"] = {"contributors": 2, "eligible": 3, "median_seconds": median}
    return {"version": version, "observation_days": 14, "metrics": metrics}


class ReleaseOutcomesTests(unittest.TestCase):
    def setUp(self) -> None:
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.file = Path(folder.name) / "private-fixture.json"
        self.data = {
            "synthetic": True, "opt_in_only": True,
            "prior": stage("0.9.0", 1, 24), "candidate": stage("0.10.0", 2, 17),
        }
        self.old = self.data["prior"]["metrics"]
        self.new = self.data["candidate"]["metrics"]

    def invoke(self, *args: str, raw: str | None = None, valid: bool = False) -> dict | None:
        self.file.write_text(json.dumps(self.data) if raw is None else raw, encoding="utf-8")
        result = subprocess.run(
            [sys.executable, "-B", TOOL, self.file, *args], capture_output=True, text=True,
        )
        if valid:
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stderr, "")
            self.assertNotIn("-0.0,", result.stdout)
            return json.loads(result.stdout)
        self.assertEqual(result.returncode, 2)
        self.assertEqual(result.stdout, "")
        self.assertNotIn("private-fixture", result.stderr)
        self.assertNotIn("Traceback", result.stderr)

    def test_eight_metrics_with_no_rollup_or_automatic_gate(self) -> None:
        report = self.invoke(*FLOOR, valid=True)
        metrics = report.pop("metrics")
        self.assertEqual(report, {
            "synthetic": True, "prior": "0.9.0", "candidate": "0.10.0",
            "minimum_contributors": 2, "observation_days": 14,
        })
        self.assertEqual(set(metrics), {*RATES, "decision_seconds"})
        for name in RATES:
            # Subtracting the displayed values instead would give 33.3334.
            self.assertEqual(metrics[name], {
                "prior": 33.3333, "candidate": 66.6667, "delta": 33.3333,
                "delta_unit": "percentage points", "state": "higher",
            })
        self.assertEqual(metrics["decision_seconds"], {
            "prior": 24, "candidate": 17, "delta": -7, "delta_unit": "seconds", "state": "lower",
        })

    def test_zero_and_ties_at_display_precision(self) -> None:
        self.old["support"]["affected"] = 0
        self.old["crash"]["eligible"] = 2_000_000
        self.new["crash"]["affected"] = 0
        self.new["stall"].update(eligible=2_000_000, affected=3)
        metrics = self.invoke(*FLOOR, valid=True)["metrics"]
        self.assertEqual(metrics["support"]["prior"], 0)
        self.assertEqual(metrics["support"]["delta"], 66.6667)
        self.assertEqual(metrics["crash"]["delta"], 0)
        self.assertEqual(metrics["crash"]["state"], "unchanged at displayed precision")
        self.assertEqual(metrics["stall"]["candidate"], 0.0002)

    def test_unavailable_pairs_do_not_expose_either_side(self) -> None:
        del self.old["reopened"]
        self.new["lost_context"] = None
        self.old["crash"]["contributors"] = 1
        self.new["stall"].update(contributors=0, eligible=0, affected=0)
        self.new["decision_seconds"].update(contributors=0, eligible=0, median_seconds=0)
        metrics = self.invoke(*FLOOR, valid=True)["metrics"]
        for name in ("reopened", "lost_context", "crash", "stall", "decision_seconds"):
            self.assertEqual(metrics[name], {"state": "unavailable"})
        self.assertEqual(metrics["support"]["state"], "higher")
        self.assertEqual(self.invoke("--minimum-contributors", "3", valid=True)["metrics"],
                         dict.fromkeys(metrics, {"state": "unavailable"}))

    def test_empty_evidence_preserves_declared_origin(self) -> None:
        self.old.clear()
        self.new.clear()
        self.data["synthetic"] = False
        report = self.invoke(*FLOOR, valid=True)
        self.assertIs(report["synthetic"], False)
        self.assertEqual(report["metrics"], dict.fromkeys((*RATES, "decision_seconds"), {"state": "unavailable"}))

    def test_malformed_or_duplicate_json_and_unknown_fields(self) -> None:
        text = json.dumps(self.data)
        for raw in (
            "{", "[]", text.replace('"synthetic": true', '"synthetic": false, "synthetic": true'),
            text.replace('"affected": 1', '"affected": 0, "affected": 1', 1),
            text.replace('"affected": 1', '"affected": NaN', 1),
            text.replace('"reopened"', '"reopen_rates"'),
            text.replace('"version":', '"private-fixture": 1, "version":'),
            text.replace('"affected":', '"private-fixture": "private-fixture", "affected":'),
        ):
            with self.subTest(case=raw[:35]):
                self.invoke(*FLOOR, raw=raw)

    def test_rejects_invalid_metadata_and_unmatched_windows(self) -> None:
        candidate = self.data["candidate"]
        for obj, key, bad in (
            (self.data, "opt_in_only", [False, 1]),
            (self.data, "synthetic", [1, None]),
            (candidate, "observation_days", [0, 365 + 1, 7, True, 14.0]),
            (candidate, "version", ["0.9.0", "0.8.1", "v1.0.0", "1.2", "01.0.0", "1.0.0-rc.1"]),
        ):
            original = obj[key]
            for value in bad:
                with self.subTest(field=key, value=value):
                    obj[key] = value
                    self.invoke(*FLOOR)
            obj[key] = original

    def test_invalid_counts_even_when_the_other_side_is_missing(self) -> None:
        self.old.clear()
        for field, values in (
            ("contributors", [True, 0, 4]), ("eligible", [0, 1, 10**12 + 1]),
            ("affected", [-1, 4, 1.0, False, "1", None]),
        ):
            for value in values:
                with self.subTest(field=field, value=value):
                    self.new["support"] = {**self.new["crash"], field: value}
                    self.invoke(*FLOOR)
        del self.new["support"]
        self.new["decision_seconds"].update(contributors=0, eligible=0)
        self.invoke(*FLOOR)

    def test_exactly_one_input_and_explicit_minimum(self) -> None:
        for args in ((), FLOOR + FLOOR, FLOOR + ("private-fixture.json",), FLOOR + ("--check-gate",)):
            self.invoke(*args)
        for value in ("1", "-1", "2.5", "two", "1_0"):
            self.invoke("--minimum-contributors", value)


if __name__ == "__main__":
    unittest.main()
