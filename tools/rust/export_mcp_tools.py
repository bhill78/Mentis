"""Export what an agent is shown by Mentis's MCP bridge, for the Rust bridge (M3).

    python -I tools/rust/export_mcp_tools.py            # rewrite crates/mentis-mcp/tools.json
    python -I tools/rust/export_mcp_tools.py --check    # exit 1 if it is out of date

THE TOOL SURFACE IS DERIVED, NEVER RETYPED. `mentis.worker.ALL_TOOLS` is what every agent
prompt has been written against; the Rust bridge (`crates/mentis-mcp`) embeds this file, so its
`tools/list` is byte for byte what `mentis.worker.serve` answers. A change to a tool's
description in Python changes this file, and `tests/test_mcp_tools_export.py` fails until it is
regenerated -- so the two cannot drift silently.

Alongside the tools: the sets the bridge itself decides by (which operations are reads, which
writes are keyed by their content) and the constants whose words it says.
"""

from __future__ import annotations

import json
import os
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
TARGET = os.path.join(ROOT, "crates", "mentis-mcp", "tools.json")


def exported() -> str:
    sys.path.insert(0, ROOT)
    from mentis import worker
    from mentis.spine.held import MAX_BYTES
    not_writes = sorted(set(worker.READ_ONLY) | set(worker.READS) | set(worker.SOURCE_READS)
                        | {"read_artifact", worker.WORKSPACE_READ})
    payload = {
        "format": 1,
        "source": "mentis/worker.py ALL_TOOLS, by tools/rust/export_mcp_tools.py",
        "protocol": worker.PROTOCOL,
        "server_info": {"name": "mentis-mark-iv", "version": "1"},
        "instructions": worker.MCP_INSTRUCTIONS,
        "reads": list(worker.READS),
        "not_writes": not_writes,
        "content_keyed": list(worker.CONTENT_KEYED),
        "not_resent": list(worker.NOT_RESENT),
        "not_resent_words": worker.NOT_RESENT_WORDS,
        "max_bytes": MAX_BYTES,
        "ask_timeout_s": worker.ASK_TIMEOUT_S,
        "replayed_why": worker.REPLAYED_WHY,
        "capability_header": worker.CAPABILITY_HEADER,
        "session_permits": list(worker.permitted(worker.SESSION_SCOPE)),
        "session_needs_under": list(worker.SESSION_NEEDS_UNDER),
        "needs_under_words": worker._NEEDS_UNDER_WORDS,
        "session_under_optional": dict(worker.SESSION_UNDER_OPTIONAL),
        "session_route": worker.SESSION_ROUTE,
        "tools": worker.ALL_TOOLS,
    }
    return json.dumps(payload, indent=1) + "\n"


def main(argv: list[str]) -> int:
    text = exported()
    if "--check" in argv:
        try:
            with open(TARGET, encoding="ascii") as fh:
                held = fh.read()
        except FileNotFoundError:
            held = ""
        if held != text:
            print(f"{TARGET} is out of date: run tools/rust/export_mcp_tools.py", file=sys.stderr)
            return 1
        return 0
    with open(TARGET, "w", encoding="ascii", newline="\n") as fh:
        fh.write(text)
    print(f"wrote {TARGET}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
