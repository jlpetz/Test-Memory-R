import io
import json
import unittest

from first_error_readings import report


class FirstErrorReadingsTest(unittest.TestCase):
    def recording(self, *rows, torn=b"", header=None):
        records = ({"format": "tmr.live", "version": 2, **(header or {})}, *rows)
        return io.BytesIO(b"".join(json.dumps({"run_id": "test", **r}).encode() + b"\n" for r in records) + torn)

    def test_first_check_can_come_from_summary_and_missing_values_stay_missing(self):
        def poll(seq, time, readings, part=1, parts=1):
            return dict(kind="sensor_poll", source="Zen", seq=seq, part=part, parts=parts, at_unix_ms=1000 + time,
                        sampled_at_unix_ms=900 + time, run_ms=time, readings=readings)

        check = {"class": "seal", "cycle": 1, "step": 0, "name": "Final seal check"}
        rows = self.recording(
            *[{"kind": "sensor_definition", "source": "Zen", "label": "Memory", "id": name, "unit": "°C"} for name in ("a", "b")],
            poll(1, 100, [["a", 39]], parts=2), poll(1, 100, [["b", 41]], part=2, parts=2),
            {"kind": "failed_check", **check, "run_ms": 2000, "at_unix_ms": 3000},
            poll(3, 2200, [["a", 42]]),
            {"kind": "failed_check_summary", **check, "first_run_ms": 1000, "first_at_unix_ms": 2000, "dropped_detail": 1},
            {"kind": "lost_polls", "count": 1}, {"ended": True})
        text = "\n".join(report(rows))
        self.assertIn("seal check at 1000 ms", text)
        self.assertIn("39 °C (-900 ms, source -1000 ms) -> 42 °C (+1200 ms, source +1100 ms)", text)
        self.assertIn("41 °C (-900 ms, source -1000 ms) -> missing (+1200 ms) [1 missing poll]", text)

    def test_setup_whea_uses_utc_and_torn_last_poll_stays_incomplete(self):
        rows = self.recording(
            {"kind": "failed_check", "class": "whea_corrected", "run_ms": None, "at_unix_ms": 900, "event_at_unix_ms": 800},
            {"kind": "sensor_definition", "source": "LHM", "id": "a", "label": "A", "unit": "V"},
            {"kind": "sensor_poll", "source": "LHM", "seq": 1, "part": 1, "parts": 2, "readings": [["a", 1.2]],
             "run_ms": 5, "at_unix_ms": 1100, "sampled_at_unix_ms": None}, torn=b'{"part":2')
        text = "\n".join(report(rows))
        self.assertIn("during setup", text)
        self.assertIn("Windows event UTC Unix ms 800", text)
        self.assertIn("no poll -> incomplete poll (+200 ms)", text)
        self.assertIn("incomplete recording", text)

    def test_disappearing_dimm_keeps_its_own_bracketing_readings_and_gap(self):
        def poll(seq, ms, values):
            return dict(kind="sensor_poll", source="LHM", seq=seq, part=1, parts=1, at_unix_ms=ms, run_ms=ms,
                        sampled_at_unix_ms=None, readings=values)
        rows = self.recording(
            {"kind": "sensor_definition", "source": "LHM", "id": "b", "label": "DIMM B", "unit": "°C"},
            poll(1, 1000, [["b", 39]]), poll(2, 3000, [["a", 55]]),
            {"kind": "failed_check", "class": "test", "at_unix_ms": 5000, "run_ms": 5000},
            poll(3, 7000, [["a", 55]]), poll(4, 9000, [["b", 44]]), {"ended": True})
        text = "\n".join(report(rows))
        self.assertIn("39 °C (-4000 ms) -> 44 °C (+4000 ms) [missing (-2000 ms), missing (+2000 ms)]", text)

    def test_old_format_and_recording_without_a_timed_error(self):
        self.assertIn("No failed check was recorded.", list(report(self.recording({"ended": True}))))
        self.assertIn("Error counts are present without a timestamped check.", list(report(self.recording({"test_errors": 1}))))
        with self.assertRaisesRegex(ValueError, "version 2"):
            list(report(io.BytesIO(b'{"format":"tmr.live","version":1}\n')))

    def test_fixed_catalog_uses_feed_times_and_nulls_with_one_row_for_both_sources(self):
        header = dict(version=3, sources=["Zen", "LHM"], sensors=[
            dict(source=src, id="a", label="DIMM A", unit="°C") for src in ("Zen", "LHM")],
            startup_timings={"payload": "x" * 70000})
        rows = self.recording(
            dict(kind="sample", seq=1, run_ms=30, at_unix_ms=1030, values=[38, 40], feeds=[[None, 990, 980], [None, 995, None]]),
            dict(kind="failed_check", **{"class": "seal"}, run_ms=100, at_unix_ms=1100),
            dict(kind="sample", seq=2, run_ms=190, at_unix_ms=1190, values=[None, 40], feeds=[[180, 1180, 980], [170, 1170, None]]),
            dict(kind="sample", seq=4, run_ms=4200, at_unix_ms=5200, values=[39, None], feeds=[[4190, 5190, 4900], [None, None, None]],
                 ended=True), header=header)
        text = "\n".join(report(rows))
        self.assertIn("dropped 1 collector tick and", text)
        self.assertIn("38 °C (-110 ms, source -120 ms) -> 39 °C (+4090 ms, source +3800 ms) [missing (+80 ms), 1 missing tick]", text)
        self.assertIn("40 °C (-105 ms) -> 40 °C (+70 ms)", text)
        self.assertNotIn("incomplete recording", text)

    def test_v3_rejects_shifted_columns_and_ignores_an_incomplete_final_row(self):
        header = dict(version=3, sources=["Zen"], sensors=[dict(source="Zen", id="a", label="A", unit="V")])
        check = {"kind": "failed_check", "class": "test", "run_ms": 10, "at_unix_ms": 110}
        row = dict(kind="sample", seq=1, values=[None], feeds=[[None, None, None]], at_unix_ms=100, run_ms=0)
        text = "\n".join(report(self.recording(row, check, torn=b'{"kind":"sample"', header=header)))
        self.assertIn("incomplete recording", text)
        self.assertIn("missing (-10 ms) -> no poll", text)
        with self.assertRaisesRegex(ValueError, "sensor or source count"):
            list(report(self.recording({**row, "values": []}, check, header=header)))
