"""MEASUREMENT ONLY. Draw the agents' tool-call mix from a Brain's operational record, read-only.

    sample_mix.py --brain <brain dir> [--days 7] [--out tools/load/mix.json]

What it reads, and nothing else: `operations-observed` acts (the calls MARS saw a run make; only
Claude names Mentis tools there, as `mcp__mentis__<op>`) and `operation-keyed` acts (one per keyed
worker write, any runtime, `worker:<op>:<key>`), over the last `--days`. The connection is
`mode=ro` with `query_only`, so this is safe against DAY-TO-DAY's live Brain: it takes no write
lock and writes no file beside it. It finds the window's first row by binary search on `seq`
(the table has no index on `at`), so it reads only that window.

What it writes (`mix.json`):
- `ops`: per Mentis op, how often agents called it (observed) and how many keyed writes the
  record holds (keyed). `weight` is observed where Claude saw it, else keyed.
- `gaps_s`: the time between one Mentis call and the next in the same execution (what an agent
  spends between calls: thinking, shell work), as a sorted sample the harness draws from.
- `arg_shapes`: what the keyed results say about arguments (claim_resource kind/mode/ttl).
- `executions_per_day` and calls per execution: how much a run does.
"""
import argparse, collections, json, pathlib, random, sqlite3, statistics, time

ACTS = ("operation-keyed", "operations-observed")
PREFIX = "mcp__mentis__"
GAP_CAP_S = 600.0          # a longer gap is a run waiting on something, not pacing
GAP_SAMPLE = 400


def first_seq_after(c, t):
    lo, hi = c.execute("SELECT min(seq), max(seq) FROM operational").fetchone()
    while lo < hi:
        m = (lo + hi) // 2
        at = c.execute("SELECT at FROM operational WHERE seq >= ? ORDER BY seq LIMIT 1", (m,)).fetchone()[0]
        if at < t:
            lo = m + 1
        else:
            hi = m
    return lo


def sample(brain, days):
    db = pathlib.Path(brain) / "corpus.db"
    c = sqlite3.connect(f"file:{db.as_posix()}?mode=ro", uri=True, timeout=5)
    c.execute("PRAGMA query_only=1")
    since = time.time() - days * 86400
    seq = first_seq_after(c, since)
    observed, keyed = collections.Counter(), collections.Counter()
    per_exec = collections.defaultdict(list)      # execution -> [(at, op)]
    shapes = collections.defaultdict(collections.Counter)
    executions, seen = set(), set()
    for act, detail, execution, at in c.execute(
            "SELECT act, detail, execution, at FROM operational WHERE seq >= ? AND act IN (?, ?)",
            (seq, *ACTS)):
        try:
            d = json.loads(detail)
        except ValueError:
            continue
        if act == "operation-keyed":
            parts = str(d.get("op") or "").split(":")
            if len(parts) >= 2 and parts[0] == "worker":
                keyed[parts[1]] += 1
                r = d.get("result") or {}
                if parts[1] == "claim_resource" and isinstance(r, dict):
                    shapes["claim_resource"][f"kind={r.get('kind')} mode={r.get('mode')} ttl_s={r.get('ttl_s')}"] += 1
            continue
        for call in d.get("calls") or ():
            title = call.get("title") or ""
            # A call is reported as it starts (titled, `pending`) and again as it ends, often
            # untitled: each call id is counted once, at its first titled sighting.
            if not title.startswith(PREFIX) or call.get("id") in seen:
                continue
            seen.add(call.get("id"))
            op = title[len(PREFIX):]
            observed[op] += 1
            if execution:
                executions.add(execution)
                per_exec[execution].append((call.get("first_at") or at, op))
    c.close()
    gaps, calls_per_exec = [], []
    for calls in per_exec.values():
        calls.sort()
        calls_per_exec.append(len(calls))
        gaps += [min(b[0] - a[0], GAP_CAP_S) for a, b in zip(calls, calls[1:]) if b[0] >= a[0]]
    rnd = random.Random(7)
    gaps_sample = sorted(rnd.sample(gaps, GAP_SAMPLE) if len(gaps) > GAP_SAMPLE else gaps)
    ops = {}
    for op in sorted(set(observed) | set(keyed)):
        ops[op] = {"observed": observed[op], "keyed": keyed[op],
                   "weight": observed[op] or keyed[op]}

    def q(xs, p):
        return round(xs[min(len(xs) - 1, int(p / 100 * len(xs)))], 2) if xs else None
    sg = sorted(gaps)
    return {
        "format": 1,
        "drawn_at": time.strftime("%Y-%m-%dT%H:%M:%S"),
        "window_days": days,
        "source": "operations-observed (Claude: mcp__mentis__*) and operation-keyed (worker:*) acts, read-only",
        "ops": ops,
        "gaps_s": gaps_sample,
        "gap_summary": {"count": len(gaps), "p25": q(sg, 25), "p50": q(sg, 50), "p75": q(sg, 75),
                        "p95": q(sg, 95), "mean": round(statistics.fmean(gaps), 2) if gaps else None,
                        "capped_at_s": GAP_CAP_S},
        "executions_observed": len(executions),
        "executions_per_day": round(len(executions) / days, 1),
        "calls_per_execution": {"p50": q(sorted(calls_per_exec), 50), "p95": q(sorted(calls_per_exec), 95)},
        "arg_shapes": {k: dict(v.most_common(8)) for k, v in shapes.items()},
    }


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--brain", required=True)
    ap.add_argument("--days", type=float, default=7)
    ap.add_argument("--out", default=str(pathlib.Path(__file__).with_name("mix.json")))
    a = ap.parse_args()
    mix = sample(a.brain, a.days)
    pathlib.Path(a.out).write_text(json.dumps(mix, indent=1) + "\n", encoding="utf-8")
    top = sorted(mix["ops"].items(), key=lambda kv: -kv[1]["weight"])[:15]
    print(f"wrote {a.out}: {sum(v['weight'] for v in mix['ops'].values())} calls, "
          f"{mix['executions_observed']} executions, gaps {mix['gap_summary']}")
    for op, v in top:
        print(f"  {op:24} {v}")


if __name__ == "__main__":
    main()
