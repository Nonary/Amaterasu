"""Regression checks for the host's JSONL video timing export."""

from io import StringIO
import json
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
from plugin_performance import analyze, distribution


def frame(i, **extra):
    item = dict(type="frame", id=i, instance=7, origin="presentation", budget_us=8333,
                at_us=i * 8000, elapsed_us=2310, overdue=False, outcome="completed",
                capture_us=1100, submit_us=1150, output_us=1900, ready_us=None, socket_us=2300)
    return item | extra


def recording(rows, **checkpoint):
    footer = dict(type="checkpoint", observed=len(rows), export_dropped=0,
                  diagnostics_dropped=0, finished=True) | checkpoint
    return StringIO("".join(json.dumps(row) + "\n"
                            for row in [{"video_trace": 1, "seconds": 10}, *rows, footer]))


class PluginPerformance(unittest.TestCase):
    def test_nearest_rank(self):
        self.assertEqual(distribution(list(range(1000, 0, -1))),
                         {"n": 1000, "p50": 500, "p95": 950, "p99": 990, "p99.9": 999, "max": 1000})

    def test_completed_latency_by_origin_and_instance(self):
        report = analyze(recording([
            frame(0),
            frame(1, origin="capture_observed", capture_us=0),
            frame(2, origin="output_observed", capture_us=None, submit_us=None, output_us=1),
            frame(3, ready_us=2200),
            frame(4, instance=8),
            frame(5, overdue=True, outcome="discarded", elapsed_us=9100, socket_us=None),
        ]), warmup=0.008)
        self.assertEqual(report["problems"], [])
        self.assertEqual(report["excluded"], 1)
        capture, orphan, actual, second = report["groups"]
        self.assertEqual(second["instance"], 8)
        self.assertEqual(capture["latencies"]["capture_us"]["p50"], 0)
        self.assertEqual(orphan["latencies"]["submit_to_output_us"], {"n": 0})
        self.assertEqual(actual["outcomes"], {"completed": 1, "discarded": 1})
        self.assertEqual(actual["over_budget"], 1)
        self.assertEqual(actual["latencies"]["submit_to_output_us"]["p99"], 750)
        self.assertEqual(actual["latencies"]["ready_us"]["p95"], 2200)
        self.assertEqual(second["missing_markers"]["ready_us"], 1)

    def test_truncated_and_lossy_traces_are_flagged(self):
        trace = recording([frame(1)], finished=False, observed=2, export_dropped=1)
        report = analyze(StringIO(trace.read() + '{"type":"fr'))
        self.assertIn("missing final checkpoint", report["problems"])
        self.assertIn("reported trace loss", report["problems"])
        self.assertTrue(analyze(recording([frame(1)], diagnostics_dropped=2))["problems"])
        self.assertTrue(analyze(recording([frame(1)]), warmup=1)["problems"])

    def test_rejects_snapshots_and_impossible_measurements(self):
        for source in (StringIO('{"schema":1,"timing":[]}'), recording([frame(1)], observed=3),
                       recording([frame(1, submit_us=2000)])):
            with self.assertRaises(ValueError):
                analyze(source)


if __name__ == "__main__":
    unittest.main()
