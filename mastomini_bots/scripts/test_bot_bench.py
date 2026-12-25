import json
import os
import sys
import tempfile
import unittest
from decimal import Decimal
from pathlib import Path
from unittest.mock import patch

import bot_bench as bench


class Synthetic(unittest.TestCase):
    def test_fail_closed(self):
        with self.assertRaises(SystemExit), patch.object(sys, "argv", ["bench", "--out", ".", "--live"]):
            bench.main()

    def test_budget_and_provider_errors(self):
        for result, expected in [(("sample", 9, Decimal("0.02"), "test"), 2), (TimeoutError(), 1)]:
            with tempfile.TemporaryDirectory() as tmp:
                out = Path(tmp)/"results"
                cmd = ["bench", "--out", str(out), "--live", "--candidate", "fake/id@test",
                       "--budget", "0.04", "--reserve", "0.02"]
                with patch.dict(os.environ, OPENROUTER_API_KEY="test"), patch.object(sys, "argv", cmd), \
                        patch.object(bench, "completion", return_value=result,
                                     side_effect=result if isinstance(result, Exception) else None) as mock:
                    with self.assertRaises(SystemExit):
                        bench.main()
                    self.assertEqual(mock.call_count, expected)
                    summary = json.loads((out/"summary.json").read_text(encoding="utf-8"))
                    self.assertLessEqual(Decimal(summary["spent_usd"]), Decimal("0.04"))

    def test_fixture(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(bench, "completion", side_effect=AssertionError):
            out = Path(tmp)/"run"
            with patch.object(sys, "argv", ["bench", "--out", str(out)]):
                bench.main()
            summary = json.loads((out/"summary.json").read_text(encoding="utf-8"))
            self.assertEqual(summary["spent_usd"], "0")
            self.assertEqual(len(summary["results"]), 5)
            for row in summary["results"]:
                self.assertEqual(row["accepted"], 30)
                self.assertEqual(row["first_pass"], 30 if row["candidate"] == "template" else 27)
            self.assertNotIn("candidate", (out/"blind.json").read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main()
