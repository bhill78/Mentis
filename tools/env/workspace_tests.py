"""The workspace's tests, several test targets at a time.

    python3 tools/env/workspace_tests.py [--jobs N] [cargo options, e.g. --locked]

`cargo test --workspace` builds every test target, then runs the test executables one after
another: 235 of them, so the whole run lasts as long as their sum while most cores wait
(VERIFICATION-PERFORMANCE-ASSESSMENT.md section 3.1). This runs exactly the same tests, the same
way, only side by side:

1. `cargo test --workspace --no-run` builds them all once (cargo's usual jobs).
2. Each test target is then an ordinary `cargo test -p <package> --lib | --bin | --test |
   --example <name>` (and `--doc` once per library package), N at a time. Cargo runs each the
   way it always does (its working directory, its environment, `--no-fail-fast`), with its share
   of the CPUs as test threads (RUST_TEST_THREADS = CPUs / N, unless set); it does not
   hold its build lock while tests run, so they do not wait for one another, and since all are
   built already, none of them compiles anything.

Every target runs whatever the others do; the exit is 0 only when every one passed. Each
target's output is printed whole when it ends, then the counts, the slowest targets and any that
failed. Nothing here chooses what is tested: the workspace's targets are what `cargo test
--workspace` would run.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import json
import os
import re
import subprocess
import sys
import time

RESULT = re.compile(r"test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored")


def targets(cargo_args: list) -> tuple[list, int]:
    """(each test target as cargo arguments, the build's exit code)."""
    cmd = ["cargo", "test", "--workspace", "--no-run", "--message-format=json-render-diagnostics",
           *cargo_args]
    p = subprocess.Popen(cmd, stdout=subprocess.PIPE, text=True, encoding="utf-8", errors="replace")
    names, out = {}, []
    libs = []
    for line in p.stdout:
        try:
            m = json.loads(line)
        except ValueError:
            continue
        if m.get("reason") != "compiler-artifact" or not m.get("executable") or not m["profile"].get("test"):
            continue
        pkg = names.setdefault(m["package_id"], _package_name(m))
        kinds, name = m["target"]["kind"], m["target"]["name"]
        if "lib" in kinds or "rlib" in kinds or "proc-macro" in kinds:
            out.append([pkg, "--lib"])
            libs.append(pkg)
        elif "bin" in kinds:
            out.append([pkg, "--bin", name])
        elif "test" in kinds:
            out.append([pkg, "--test", name])
        elif "example" in kinds:
            out.append([pkg, "--example", name])
        elif "bench" in kinds:
            out.append([pkg, "--bench", name])
    code = p.wait()
    out.extend([pkg, "--doc"] for pkg in dict.fromkeys(libs))
    return out, code


def _package_name(m: dict) -> str:
    """The package's name: the manifest's directory is not it, the id holds it
    (`path+file:///...#name@1.0` or `path+file:///.../name#1.0`)."""
    pid = m["package_id"]
    frag = pid.rsplit("#", 1)[-1]
    if "@" in frag:
        return frag.split("@", 1)[0]
    return pid.rsplit("#", 1)[0].rstrip("/").rsplit("/", 1)[-1]


def run_one(target: list, cargo_args: list, env: dict) -> tuple[list, int, float, str]:
    pkg, *which = target
    cmd = ["cargo", "test", "-q", "--no-fail-fast", "-p", pkg, *which, *cargo_args]
    start = time.monotonic()
    p = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
                       encoding="utf-8", errors="replace", env=env)
    return target, p.returncode, time.monotonic() - start, p.stdout


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--jobs", type=int, default=max(2, (os.cpu_count() or 4) // 4),
                    help="test targets at once (default: a quarter of the logical CPUs, at least 2)")
    a, cargo_args = ap.parse_known_args(argv)
    start = time.monotonic()
    found, built = targets(cargo_args)
    print(f"workspace_tests: {len(found)} test targets built in {time.monotonic() - start:.1f} s "
          f"(exit {built}); running {a.jobs} at a time", flush=True)
    if built != 0:
        print("workspace_tests: the build failed; nothing was run", flush=True)
        return built or 1
    # Each target gets its share of the CPUs (unless RUST_TEST_THREADS says otherwise), so the
    # machine runs as many tests at once as one `cargo test` binary would: the same load the serial
    # gate puts on it. With every target at full width (4 x 8 threads on 8 cores, devbox) a test
    # that bounds its own time failed under the load (door_query_plans, 2026-12-11).
    env = dict(os.environ)
    env.setdefault("RUST_TEST_THREADS", str(max(1, (os.cpu_count() or 4) // a.jobs)))
    print(f"workspace_tests: RUST_TEST_THREADS={env['RUST_TEST_THREADS']}", flush=True)
    done, totals = [], [0, 0, 0]
    with concurrent.futures.ThreadPoolExecutor(a.jobs) as pool:
        for fut in concurrent.futures.as_completed([pool.submit(run_one, t, cargo_args, env) for t in found]):
            target, code, seconds, text = fut.result()
            done.append((target, code, seconds))
            for m in RESULT.finditer(text):
                for i in range(3):
                    totals[i] += int(m.group(i + 1))
            print(f"==> cargo test -p {' '.join(target)}: exit {code}, {seconds:.1f} s", flush=True)
            sys.stdout.write(text if text.endswith("\n") or not text else text + "\n")
            sys.stdout.flush()
    failed = [d for d in done if d[1] != 0]
    print(f"\nworkspace_tests: {len(done)} targets in {time.monotonic() - start:.1f} s; "
          f"{totals[0]} passed, {totals[1]} failed, {totals[2]} ignored; {len(failed)} target(s) failed")
    print("slowest: " + ", ".join(f"{' '.join(t)} {s:.0f} s"
                                  for t, _, s in sorted(done, key=lambda d: -d[2])[:10]))
    for target, code, _ in failed:
        print(f"FAILED: cargo test -p {' '.join(target)} (exit {code})")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
