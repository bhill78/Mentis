"""A non-deploying release-tool stand-in for governed_release_front.rs.

Everything it keeps goes in MENTIS_RELEASE_STUB_DIR: one line per invocation (its arguments and
working folder), and -- for the deploy itself -- a marker written only after the test has created
`proceed` there, so the deploy demonstrably outlives whatever the test did in between (ending the
front's serving task, or killing the front's whole process tree). The marker is written to a
temporary name and renamed, so a reader never sees it half-written.
"""

import json
import os
import pathlib
import sys
import time


top = pathlib.Path(os.environ["MENTIS_RELEASE_STUB_DIR"])
args = sys.argv[1:]
with (top / "release-invocations.jsonl").open("a", encoding="utf-8") as out:
    out.write(json.dumps({"args": args, "cwd": os.getcwd()}) + "\n")

if "integrate-test" in args:
    # demonstration E: the governed integration, waited for; its answer is the tool's JSON
    commit = args[args.index("--commit") + 1]
    if commit == "badbadb":
        print("refused: badbadb is not integrated into test/integration: badbadb has no current "
              "ACCEPT. Nothing was pushed", file=sys.stderr)
        raise SystemExit(2)
    print(json.dumps({"result": "integrated", "to": commit, "pushed": True}, indent=1))
    raise SystemExit(0)

if "release-test" in args and args[-1:] != ["--check-only"]:
    partial = top / "build-finished.partial"
    partial.write_text("stub build finished\n", encoding="utf-8")
    os.replace(partial, top / "build-finished.txt")
    print("stub build finished", flush=True)
    raise SystemExit(0)

if args[-1:] == ["--check-only"]:
    if "slow-ready" in args:
        # Longer than the bridge's ordinary 30 s ask timeout.
        time.sleep(31)
    if "missing-gate" in args:
        print(
            "refused: release missing-gate is not deployed to test: it is not qualified: "
            "qualification: no tests recorded for tree abcdef123456 (release missing-gate): "
            "run the gate and `mentis_env.py record missing-gate tests --result pass --by WHO "
            "--evidence <gate log naming the tree>`. Nothing was changed",
            file=sys.stderr,
        )
        raise SystemExit(2)
    if "tool-broken-once" in args and not (top / "broken-once-seen").exists():
        # N9: a tool failure (exit 1 -> the front's 503) the first time, a pass after: a bridge
        # that resends the call by itself would start this deploy during a later call.
        (top / "broken-once-seen").write_text("", encoding="utf-8")
        print("the stub release tool broke this once (exit 1)", file=sys.stderr)
        raise SystemExit(1)
    raise SystemExit(0)

print("stub deploy started", flush=True)
deadline = time.monotonic() + 60
while not (top / "proceed").exists():
    if time.monotonic() > deadline:
        raise SystemExit("the test never said proceed")
    time.sleep(0.05)
partial = top / "detached-finished.partial"
partial.write_text(f"detached release tool survived {os.getpid()}\n", encoding="utf-8")
os.replace(partial, top / "detached-finished.txt")
print("stub deploy finished", flush=True)
