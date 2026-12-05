"""A non-deploying release-tool stand-in for governed_release_front.rs."""

import json
import os
import pathlib
import subprocess
import sys
import time


log = pathlib.Path(os.environ["MENTIS_RELEASE_STUB_LOG"])
marker = pathlib.Path(os.environ["MENTIS_RELEASE_STUB_MARKER"])
args = sys.argv[1:]
with log.open("a", encoding="utf-8") as out:
    out.write(json.dumps(args) + "\n")

if args[-1:] == ["--check-only"]:
    if "missing-gate" in args:
        print(
            "refused: release missing-gate is not deployed to test: it is not qualified: "
            "qualification: no tests recorded for tree abcdef123456 (release missing-gate): "
            "run the gate and `mentis_env.py record missing-gate tests --result pass --by WHO "
            "--evidence <gate log naming the tree>`. Nothing was changed",
            file=sys.stderr,
        )
        raise SystemExit(2)
    raise SystemExit(0)

# The actual deploy stand-in deliberately outlives the HTTP exchange and front serving task.
time.sleep(0.8)
marker.write_text("detached release tool survived\n", encoding="utf-8")
