"""The load acceptance: the load harness at 1/4/8/16 agents with its UI probes, compared with the
M0 baseline (`m0-load-baseline.json`: TEST before the Rust-first increments).

    # on a quiet machine, against TEST (never DAY-TO-DAY; the harness refuses it):
    python tools/acceptance/load_check.py run --out <dir>
    # a report already made:
    python tools/acceptance/load_check.py compare <report.json> [--out <dir>]
    # a dry run of the whole thing against a throw-away server this starts and removes:
    python tools/acceptance/load_check.py disposable --binaries <dir with mentis-server,
        mentis-launch> --dist <Fluid's dist> --out <dir> [--duration 60]

Passes when every level and lane measured holds: p95 no worse than M0's (plus `--slack`),
failures nobody asked for at most 1%, the record's hash chain and keyed writes intact, and the
production guard not tripped. Run with the Python that serves the release (3.12).
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import socket
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
HARNESS = REPO / "tools" / "load" / "run_load.py"
BASELINE = HERE / "m0-load-baseline.json"
LANES = ("agent", "ui", "api")
ERROR_MOST = 0.01
#: the harness's own words for failures the workload asked for
DELIBERATE = (":abandoned", "invalid:", ":contended")


def error_rate(lane: dict) -> float | None:
    n = bad = 0
    for name, x in lane["by_name"].items():
        if any(d in name for d in DELIBERATE):
            continue
        n += x["count"]
        bad += sum(x["failures"].values())
    return round(bad / n, 4) if n else None


def compare(report: dict, baseline: dict, slack: float) -> dict:
    base = {lv["agents"]: lv["lanes"] for lv in baseline["levels"]}
    rows, failures = [], []
    for level in report.get("levels") or []:
        agents = level["agents"]
        if agents not in base:
            failures.append(f"{agents} agents: M0 has no such level")
            continue
        for lane in LANES:
            now = level["lanes"][lane]["all"]
            was = base[agents][lane]
            row = {"agents": agents, "lane": lane, "requests": now["count"],
                   "m0_p95_ms": was["p95_ms"], "p95_ms": now["p95_ms"],
                   "m0_error_rate": was["error_rate"],
                   "error_rate": error_rate(level["lanes"][lane])}
            why = []
            if not now["count"] or now["p95_ms"] is None:
                why.append("nothing was measured")
            elif now["p95_ms"] > was["p95_ms"] * (1 + slack):
                why.append(f"p95 {now['p95_ms']} ms over M0's {was['p95_ms']} ms")
            if row["error_rate"] is not None and row["error_rate"] > ERROR_MOST:
                why.append(f"failures {row['error_rate']:.1%}")
            row["ok"] = not why
            rows.append(row)
            failures += [f"{agents} agents, {lane}: {w}" for w in why]
        correct = level.get("correctness") or {}
        if not (correct.get("hash_chain") or {}).get("ok"):
            failures.append(f"{agents} agents: the hash chain was not confirmed intact")
        if not (correct.get("keyed_writes") or {}).get("ok"):
            failures.append(f"{agents} agents: keyed writes {correct.get('keyed_writes')}")
        if level.get("stopped_by_guard"):
            failures.append(f"{agents} agents: the production guard stopped the run")
    if not report.get("levels"):
        failures.append("the report holds no level")
    tripped = (report.get("production_guard") or {}).get("tripped")
    if tripped:
        failures.append(f"production guard: {tripped}")
    missing = sorted(set(base) - {lv["agents"] for lv in report.get("levels") or []})
    return {"passed": not failures, "slack": slack, "baseline": baseline["source"],
            "target": report.get("target"), "levels_not_run": missing, "rows": rows,
            "failures": failures}


def markdown(result: dict) -> str:
    lines = [f"# Load against M0: {'PASSED' if result['passed'] else 'FAILED'}", "",
             f"Baseline: {result['baseline']}. p95 slack {result['slack']:.0%}; levels not run: "
             f"{result['levels_not_run'] or 'none'}.", "",
             "| agents | lane | requests | M0 p95 ms | p95 ms | M0 failures | failures | |",
             "|---|---|---|---|---|---|---|---|"]
    for r in result["rows"]:
        lines.append(f"| {r['agents']} | {r['lane']} | {r['requests']} | {r['m0_p95_ms']} | "
                     f"{r['p95_ms']} | {r['m0_error_rate']} | {r['error_rate']} | "
                     f"{'ok' if r['ok'] else 'WORSE'} |")
    lines += [""] + [f"- {f}" for f in result["failures"]]
    return "\n".join(lines) + "\n"


def judge(report_file: Path, out: Path | None, slack: float) -> int:
    result = compare(json.loads(report_file.read_text(encoding="utf-8")),
                     json.loads(BASELINE.read_text(encoding="utf-8")), slack)
    out = out or report_file.parent
    out.mkdir(parents=True, exist_ok=True)
    (out / "against-m0.json").write_text(json.dumps(result, indent=1) + "\n", encoding="utf-8")
    (out / "against-m0.md").write_text(markdown(result), encoding="utf-8")
    print(markdown(result))
    return 0 if result["passed"] else 1


def harness(a, base: str, env_dir: Path, extra: list[str]) -> Path:
    """One harness run into `a.out`; its report."""
    a.out.mkdir(parents=True, exist_ok=True)
    before = set(a.out.glob("*/report.json"))
    done = subprocess.run(
        [sys.executable, "-I", "-B", str(HARNESS), "--base", base, "--env-dir", str(env_dir),
         "--levels", a.levels, "--duration", str(a.duration), "--out-root", str(a.out),
         "--workload", "mix", *extra])
    made = sorted(set(a.out.glob("*/report.json")) - before)
    if not made:
        raise SystemExit(f"the harness wrote no report (exit {done.returncode})")
    return made[-1]


# -- the throw-away server ---------------------------------------------------------------------

SETUP = """
import sys
from mentis import owner_auth
owner_auth.Credential(sys.argv[1]).trust_local(owner_auth.TRUSTED_LOCAL_ACCEPTANCE)
"""


def free_port() -> int:
    for port in range(8791, 8899):
        with socket.socket() as a, socket.socket() as b:
            try:
                a.bind(("127.0.0.1", port))
                b.bind(("127.0.0.1", port + 10000))
                return port
            except OSError:
                continue
    raise SystemExit("no free port pair")


def disposable(a) -> int:
    root = a.out / "server"
    if root.exists():
        raise SystemExit(f"{root} exists")
    root.mkdir(parents=True)
    (root / ".disposable").write_text("load_check disposable server\n", encoding="utf-8")
    brain, run = root / "brain", root / "run"
    credential = root / "owner-auth.json"
    environments = json.loads((REPO / "tools" / "env" / "environments.json").read_text("utf-8"))
    like_test = environments["environments"]["test"]["env"]
    env = {**os.environ,
           "PYTHONDONTWRITEBYTECODE": "1",
           "MENTIS_WRITE_DOOR": like_test["MENTIS_WRITE_DOOR"],
           "MENTIS_RUST_WRITES": like_test["MENTIS_RUST_WRITES"],
           "MENTIS_DISPATCH": like_test["MENTIS_DISPATCH"],
           "MENTIS_OWNER_AUTH_FILE": str(credential),
           "MENTIS_SOURCE_BINDINGS": str(root / "source-bindings.json"),
           "MENTIS_SOURCE_CACHE": str(root / "source-cache"),
           "MARS_DATA_DIR": str(root / "mars-data"),
           "MENTIS_PROTECTED_PATHS": str(brain)}
    for name in ("MENTIS_OWNER_TOKEN", "MENTIS_MARS_COMMAND"):
        env.pop(name, None)
    launch = a.binaries / "mentis-launch.exe" if os.name == "nt" else a.binaries / "mentis-launch"
    front = launch.with_name(launch.name.replace("mentis-launch", "mentis-server"))
    port = free_port()
    started = False
    try:
        # the Brain is made before there is a front to write through
        alone = {k: v for k, v in env.items()
                 if k not in ("MENTIS_WRITE_DOOR", "MENTIS_RUST_WRITES", "MENTIS_DISPATCH")}
        subprocess.run([sys.executable, "-B", "-m", "mentis.bootstrap", str(brain),
                        "--owner", "@owner"], cwd=REPO, env=alone, check=True,
                       stdout=subprocess.DEVNULL)
        subprocess.run([sys.executable, "-B", "-c", SETUP, str(credential)], cwd=REPO, env=alone,
                       check=True)
        # agents off, as an environment with `"agents": false` runs them
        shutil.copy2(REPO / "tools" / "env" / "agents_off.py", root / "agents_off.py")
        (root / "workspace").mkdir()
        command = [str(launch), str(brain), "--port", str(port), "--private-port",
                   str(port + 10000), "--workspace", str(root / "workspace"),
                   "--python", sys.executable, "--code", str(REPO), "--front", str(front),
                   "--dist", str(a.dist), "--route-table",
                   str(REPO / "tools" / "release_modernize" / "route-table.json"),
                   "--run-dir", str(run),
                   "--mars", f'"{sys.executable}" "{root / "agents_off.py"}"']
        with open(root / "launcher.log", "wb") as log:
            subprocess.run(command, env=env, check=True, stdout=log, stderr=subprocess.STDOUT,
                           timeout=300)
        started = True
        report = harness(a, f"http://127.0.0.1:{port}", root,
                         ["--no-pyspy", "--ui-think-min", "2", "--ui-think-max", "5",
                          "--gap-cap", "5"])
    finally:
        if started or (run / "launch.json").is_file():
            stop(launch, run, port, env)
        for name in ("launcher.log", "run/front.log", "run/python.log"):
            if (root / name).is_file():
                shutil.copy2(root / name, a.out / Path(name).name)
        if (root / ".disposable").is_file():
            for _ in range(20):
                shutil.rmtree(root, ignore_errors=True)
                if not root.exists():
                    break
                time.sleep(0.5)
        print(f"disposable server removed: {not root.exists()}")
    result = judge(report, a.out, a.slack)
    print("(a dry run: a new Brain, debug binaries or a busy machine measure nothing)")
    # the dry run passes when it ran through and the record held; its timings judge nothing
    held = json.loads(report.read_text(encoding="utf-8"))["levels"]
    intact = all((lv["correctness"].get("hash_chain") or {}).get("ok")
                 and lv["correctness"]["keyed_writes"]["ok"] for lv in held)
    measured = all(lv["lanes"][lane]["all"]["count"] for lv in held for lane in LANES)
    print(f"dry run: levels {len(held)}, every lane measured {measured}, record intact {intact}")
    del result
    return 0 if held and intact and measured and not root.exists() else 1


def stop(launch: Path, run: Path, port: int, env: dict) -> None:
    """The front through its own stop, then Python's process tree, as the contract says."""
    state = json.loads((run / "launch.json").read_text(encoding="utf-8"))
    subprocess.run([str(launch), "stop", "--run-dir", str(run), "--port", str(port), "--front"],
                   env=env, check=False, timeout=120)
    pid = (state.get("python") or {}).get("pid")
    if not pid:
        return
    if os.name == "nt":
        subprocess.run([os.path.join(os.environ["SystemRoot"], "System32", "taskkill.exe"),
                        "/PID", str(pid), "/T", "/F"], check=False, capture_output=True)
    else:
        subprocess.run(["kill", str(pid)], check=False)
    time.sleep(2)


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = ap.add_subparsers(dest="mode", required=True)
    for mode in ("run", "compare", "disposable"):
        p = sub.add_parser(mode)
        p.add_argument("--slack", type=float, default=0.10,
                       help="how much worse than M0 a p95 may be")
        p.add_argument("--out", type=Path, required=mode != "compare")
        if mode == "compare":
            p.add_argument("report", type=Path)
            continue
        p.add_argument("--levels", default="1,4,8,16" if mode == "run" else "1")
        p.add_argument("--duration", type=float, default=300 if mode == "run" else 60)
        if mode == "run":
            p.add_argument("--base", default="http://127.0.0.1:8780")
            p.add_argument("--env-dir", type=Path, default=Path(r"C:\Work\Mentis-env\test"))
        else:
            p.add_argument("--binaries", type=Path, required=True)
            p.add_argument("--dist", type=Path, required=True)
    a = ap.parse_args(argv)
    if a.out is not None:
        a.out = a.out.resolve()
    if a.mode == "compare":
        return judge(a.report, a.out, a.slack)
    if a.mode == "disposable":
        a.binaries, a.dist = a.binaries.resolve(), a.dist.resolve()
        return disposable(a)
    return judge(harness(a, a.base, a.env_dir, []), None, a.slack)


if __name__ == "__main__":
    sys.exit(main())
