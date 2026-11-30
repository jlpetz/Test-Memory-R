"""Show the recorded observations on either side of the first failed check in a TMR flight recording."""

import argparse
import itertools
import json
from pathlib import Path
from typing import NamedTuple, Optional


class Observation(NamedTuple):
    offset: int
    seq: int
    ordinal: int
    sampled: Optional[int]
    complete: bool
    value: Optional[float] = None


def bracket(pair, obs):
    before, after = pair
    if obs.offset <= 0 and (before is None or obs.offset >= before.offset):
        pair[0] = obs
    if obs.offset >= 0 and (after is None or obs.offset < after.offset):
        pair[1] = obs


def records(file, run_id):
    file.seek(0)
    for line in iter(lambda: file.readline(65537), b""):
        if len(line) > 65536:
            raise ValueError("line exceeds the recording's 64 KiB limit")
        if not line.endswith(b"\n"):
            return  # Interrupted write.
        row = json.loads(line)
        if row.get("run_id") == run_id:
            yield row


def report(file):
    header = json.loads(file.readline(65537))
    if header.get("format") != "tmr.live" or header.get("version") != 2:
        raise ValueError("this report requires a version 2 TMR flight recording")
    run_id = header["run_id"]
    first = first_key = None
    catalog = {}
    lost = dropped = 0
    ended = counts_only = False
    for row in records(file, run_id):
        kind = row.get("kind")
        if kind == "sensor_definition":
            catalog[row["source"], row["id"]] = row["label"], row["unit"]
        elif kind == "lost_polls":
            lost += row["count"]
        elif kind is None:
            ended |= row.get("ended", False)
            counts_only |= any(row.get(k, 0) for k in ("test_errors", "seal_errors", "whea_errors"))
        if kind == "failed_check_summary":
            dropped += row["dropped_detail"]
            run_ms, utc = row["first_run_ms"], row["first_at_unix_ms"]
        elif kind == "failed_check":
            run_ms, utc = row["run_ms"], row["at_unix_ms"]
        else:
            continue
        # Setup WHEA observations precede the suite clock. Prefer a detailed check to its summary at the same instant.
        key = (run_ms is not None, utc if run_ms is None else run_ms, kind == "failed_check_summary")
        if first_key is None or key < first_key:
            first_key = key
            first = row, run_ms, utc

    yield f"Run {run_id}" + ("" if ended else " (incomplete recording)")
    if lost or dropped:
        yield f"Recorder dropped {lost} sensor polls and {dropped} individual check records."
    if first is None:
        yield "Error counts are present without a timestamped check." if counts_only else "No failed check was recorded."
        return
    row, first_ms, first_utc = first
    when = "during setup" if first_ms is None else f"at {first_ms} ms"
    step = f", cycle {row['cycle']}, step {row['step']} {row['name']}" if row.get("step") is not None else ""
    yield f"Earliest recorded {row['class']} check {when}{step} (observed UTC Unix ms {first_utc})."
    if row.get("event_at_unix_ms") is not None:
        yield f"Windows event UTC Unix ms {row['event_at_unix_ms']}."
    if not catalog:
        yield "No sensor definitions were recorded."
        return

    nearby_polls, nearby_values, ordinals = {}, {}, {}
    polls = (r for r in records(file, run_id) if r.get("kind") == "sensor_poll")
    for (source, seq), group in itertools.groupby(polls, lambda r: (r["source"], r["seq"])):
        head = next(group)
        parts, values = set(), {}
        for part in itertools.chain((head,), group):
            parts.add(part["part"])
            values.update(part["readings"])
        complete = len(parts) == head["parts"] and min(parts) == 1 and max(parts) == head["parts"]
        delta = head["at_unix_ms"] - first_utc if first_ms is None else head["run_ms"] - first_ms
        ordinals[source] = ordinals.get(source, 0) + 1
        obs = Observation(delta, seq, ordinals[source], head["sampled_at_unix_ms"], complete)
        bracket(nearby_polls.setdefault(source, [None, None]), obs)
        if complete:
            for sensor, value in values.items():
                bracket(nearby_values.setdefault((source, sensor), [None, None]), obs._replace(value=value))

    def describe(obs, unit):
        if obs is None:
            return "no poll"
        if not obs.complete:
            return f"incomplete poll ({obs.offset:+d} ms)"
        if obs.value is None:
            return f"missing ({obs.offset:+d} ms)"
        source_time = f", source {obs.sampled - first_utc:+d} ms" if obs.sampled is not None else ""
        return f"{obs.value:g} {unit} ({obs.offset:+d} ms{source_time})"

    yield "Offsets are from the check. Each line shows the preceding and following readings."
    for (source, sensor), (name, unit) in sorted(catalog.items()):
        polls = nearby_polls.get(source, (None, None))
        values = nearby_values.get((source, sensor), (None, None))
        before, after = (value or poll for value, poll in zip(values, polls))
        gaps = [describe(poll, unit) for value, poll in zip(values, polls) if value and poll and value.seq != poll.seq]
        if before and after:
            lost_between = (after.seq - before.seq) - (after.ordinal - before.ordinal)
            if lost_between > 0:
                gaps.append(f"{lost_between} missing poll" + ("s" if lost_between != 1 else ""))
        gap = f" [{', '.join(gaps)}]" if gaps else ""
        yield f"{source} {name} [{sensor}]  {describe(before, unit)} -> {describe(after, unit)}{gap}"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("recording", type=Path)
    args = parser.parse_args()
    try:
        with args.recording.open("rb") as recording:
            for line in report(recording):
                print(line)
    except (OSError, ValueError, KeyError, TypeError) as error:
        parser.exit(1, f"{args.recording}: {error}\n")
