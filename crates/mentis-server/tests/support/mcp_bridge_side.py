"""Both MCP bridges against one recording door: Python's `mentis.worker.serve` and `mentis-mcp`.

    python mcp_bridge_side.py <mentis-mcp executable> <work dir>

Prints one JSON report: for each scenario, each bridge's stdout bytes and the requests the door
received (op, args, grant header), with fresh uuid4 keys numbered in order of appearance so two
runs can be compared. The Rust test (`tests/mcp_bridge.rs`) requires the two to be equal.

THE DOOR IS SCRIPTED BY WHAT IT IS ASKED, never by timing: an answer is chosen from the op and its
arguments (`args.say`), and a per-run count of sends per key, so both bridges meet the same door.
"""

from __future__ import annotations

import base64
import hashlib
import http.server
import json
import os
import re
import socketserver
import subprocess
import sys
import threading

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", "..", "..", ".."))
sys.path.insert(0, ROOT)

from mentis import worker  # noqa: E402

GRANT = "grant-token-for-parity"
ART = b"# held\nline \xe2\x80\x94 two\n"
ART_DIGEST = hashlib.sha256(ART).hexdigest()
PNG = b"\x89PNG\r\n\x1a\nfake"
PNG_DIGEST = hashlib.sha256(PNG).hexdigest()


class Door:
    """What one bridge run met: the requests in order, and per-key send counts."""

    def __init__(self):
        self.seen: list[dict] = []
        self.sends: dict[str, int] = {}


def session_answer(door: Door, path: str, body: dict):
    """`/api/worker/session` and its `/end`: a grant per ask, the execution continued if named."""
    door.seen.append({"route": path, "body": body})
    if path.endswith("/end"):
        return 200, json.dumps({"ok": True}).encode()
    door.grants = getattr(door, "grants", 0) + 1
    return 200, json.dumps({"grant": f"session-grant-{door.grants}",
                            "execution": body.get("continues") or "exec-new"}).encode()


def answer(door: Door, body: dict, grant: str):
    """(status, body bytes | None to close without answering)."""
    op, args = body.get("op"), body.get("args") or {}
    door.seen.append({"op": op, "args": args, "grant": grant, "corpus": body.get("corpus")})
    key = args.get("op_key") if isinstance(args, dict) else None
    n = door.sends[key] = door.sends.get(key, 0) + 1 if key else 1
    say = args.get("say") if isinstance(args, dict) else None
    js = lambda v: json.dumps(v).encode()  # noqa: E731
    if say == "cut":
        return None
    if say == "expire-first" and grant == "session-grant-1":
        return 403, js({"error": "this question needs a live worker grant for this corpus",
                        "kind": "PermissionError"})
    if say == "cut-once" and n == 1:
        return None
    if say == "fail500-once" and n == 1:
        return 500, js({"error": "busy for now", "kind": "Busy"})
    if say == "fail500":
        return 500, js({"error": "always busy"})
    if say == "refuse-on-resend" and n >= 2:
        return 403, js({"error": "no longer admissible", "kind": "PermissionError"})
    if say == "refuse-on-resend" and n == 1:
        return 503, js({"error": "front restarting"})
    if say == "refuse":
        return 403, js({"error": "'x' is not admissible for this execution.",
                        "kind": "PermissionError",
                        "refusal": {"op": "x", "boundary": "scope",
                                    "why": "'x' is not among the operations scope 'worker' admits",
                                    "recovery": ["delegate the work", "return the need"],
                                    "who": "the owner"}})
    if say == "refuse-plain":
        return 403, js({"error": "nope \u2014 not here", "kind": "PermissionError"})
    if say == "refuse-badfields":
        return 403, js({"error": "odd", "refusal": {"boundary": "nowhere"}})
    if say == "only-error":
        return 200, js({"error": "the record is not open"})
    if say == "400":
        return 400, b"not json at all \xe2\x80\x94 here"
    if say == "replay":
        return 200, js({"turn": "ent-1", "replayed": True, "op_key": key})
    if say == "empty-200-unframed":
        return 200, b""
    if say == "long-error":
        return 418, js({"error": "x" * 1500})
    if op == "read_artifact":
        view = args.get("view") or "text"
        data, digest, ext, served = ((PNG, PNG_DIGEST, ".png", "image/png") if view == "image"
                                     else (ART, ART_DIGEST, ".md", "text/markdown"))
        if say == "bad-digest":
            digest = "0" * 64
        out = {"ref": args.get("ref"), "digest": digest, "size": len(data), "view": view,
               "served_as": served, "name_metadata": {"name": "a.md"}, "door": "artifact",
               "ext": ext, "bytes_b64": base64.b64encode(data).decode(), "collection": "c1"}
        if say == "no-bytes":
            del out["bytes_b64"]
        return 200, js(out)
    value = {"op": op, "echo": args,
             "floats": [1.0, 0.1, 1e16, 1e-05, 2.5, 1796212627.14453125, -1796212627.14453125],
             "big": 123456789012345678901234567890, "text": "caf\u00e9 \u2014 \U0001F600 \"q\" \\ \t",
             "empty": {}, "none": None, "nested": [[], {"a": [1, {"b": True}]}]}
    if op == "return_artifact" and not (isinstance(key, str) and key.strip()):
        # as the native door (`front/door.rs artifact_answer`): a return is a keyed write
        return 400, js({"error": "a write with no op_key", "kind": "NotPermitted"})
    if op == "return_artifact":
        value = {"returned": True, "got": {k: v for k, v in args.items() if k != "bytes_b64"},
                 "bytes_len": len(args.get("bytes_b64") or "")}
    return 200, js(value)


def serve_door(door: Door):
    class H(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *a):
            pass

        def do_POST(self):
            n = int(self.headers.get("Content-Length") or 0)
            body = json.loads(self.rfile.read(n).decode("utf-8"))
            if self.path.startswith(worker.SESSION_ROUTE):
                got = session_answer(door, self.path, body)
            else:
                got = answer(door, body, self.headers.get(worker.CAPABILITY_HEADER) or "")
            if got is None:
                self.close_connection = True
                self.connection.shutdown(2)
                return
            status, data = got
            self.send_response(status)
            if body.get("args", {}).get("say") != "empty-200-unframed":
                self.send_header("Content-Length", str(len(data)))
            self.send_header("Content-Type", "application/json")
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(data)
            self.close_connection = True

    class S(socketserver.ThreadingMixIn, http.server.HTTPServer):
        daemon_threads = True

    server = S(("127.0.0.1", 0), H)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


def rpc(i, method, params=None):
    msg = {"jsonrpc": "2.0", "id": i, "method": method}
    if params is not None:
        msg["params"] = params
    return json.dumps(msg)


def call(i, name, args=None):
    p = {"name": name}
    if args is not None:
        p["arguments"] = args
    return rpc(i, "tools/call", p)


ORGANISING = worker.permitted("organising")
WORKER = worker.permitted("worker")
MAGNET = worker.permitted("magnet:mag-1234", ["open_conversation"])


def scenarios(work: str) -> dict[str, dict]:
    inside = os.path.join(work, "made.md")
    with open(inside, "wb") as fh:
        fh.write(b"made here \xe2\x80\x94 ok\n")
    os.makedirs(os.path.join(work, "sub"), exist_ok=True)
    outside = os.path.join(os.path.dirname(work), "outside-parity.txt")
    with open(outside, "w") as fh:
        fh.write("no")
    common = [
        rpc(1, "initialize", {"protocolVersion": "2024-11-05", "capabilities": {}}),
        json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        rpc(2, "tools/list"),
    ]
    return {
        "reads-only-surface": {"permits": None, "lines": common + [
            "", "   ", "not json",
            rpc(3, "no/such"), rpc(None, "no/such"), json.dumps({"jsonrpc": "2.0", "method": "x"}),
            rpc("str-id", "tools/list"), rpc(4.5, "initialize"),
            call(5, "find", {"q": "caf\u00e9 \u2014 \U0001F600"}),
            call(6, "history"), call(7, "resolve", {"ref": "ent-1", "say": "only-error"}),
            call(8, "find", {"say": "refuse"}), call(9, "find", {"say": "refuse-plain"}),
            call(10, "find", {"say": "refuse-badfields"}), call(11, "find", {"say": "400"}),
            call(12, "find", {"say": "fail500"}), call(13, "find", {"say": "long-error"}),
            call(14, "find", {"say": "cut"}), call(15, "find", {"say": "empty-200-unframed"}),
            rpc(16, "tools/call", {"arguments": {"a": 1}}),
        ]},
        "organising-writes": {"permits": ORGANISING, "lines": common + [
            call(3, "respond", {"text": "hello \u00e9", "z": 1, "a": [2, 1]}),
            call(4, "respond", {"text": "hello \u00e9", "a": [2, 1], "z": 1}),
            call(5, "respond", {"text": "again", "say": "replay"}),
            call(6, "claim_resource", {"kind": "port", "name": "8790", "op_key": "mine-1"}),
            call(7, "claim_resource", {"kind": "port", "name": "8791", "say": "replay"}),
            call(8, "record_discovered_work", {"text": "t", "say": "fail500-once"}),
            call(9, "find", {"q": "after the kept write"}),
            call(10, "request_decision", {"q": "?", "say": "refuse-on-resend"}),
            call(11, "history"),
            call(12, "delegate", {"to": "@Builder", "work": "w", "say": "cut-once"}),
            call(13, "orient"),
            call(14, "respond", {"text": "refused", "say": "refuse"}),
            call(15, "claim_resource", {"kind": "port", "name": "1", "op_key": ""}),
            call(16, "claim_resource", "not-an-object"),
        ]},
        "worker-artifacts": {"permits": WORKER, "lines": common + [
            call(3, "return_artifact", {"path": "made.md", "media_type": "text/markdown",
                                        "because": "the report"}),
            call(4, "return_artifact", {"path": inside}),
            call(5, "return_artifact", {"path": outside}),
            call(6, "return_artifact", {"path": "../outside-parity.txt"}),
            call(7, "return_artifact", {"path": "sub"}),
            call(8, "return_artifact", {"path": "missing 'q'.md"}),
            call(9, "return_artifact", {}),
            call(10, "read_artifact", {"ref": "ent-art"}),
            call(11, "read_artifact", {"ref": "ent-img", "view": "image"}),
            call(12, "read_artifact", {"ref": "ent-bad", "say": "bad-digest"}),
            call(13, "read_artifact", {"ref": "ent-none", "say": "no-bytes"}),
        ]},
        "magnet-surface": {"permits": MAGNET, "lines": common},
        "session": {"session": True, "lines": common + [
            call(3, "orient"),
            call(4, "history", {"say": "expire-first"}),
            call(5, "record_request", {"text": "asked é"}),
            call(6, "contribute", {"kind": "finding", "text": "kept", "say": "cut-once"}),
            call(7, "find", {"q": "after"}),
            call(8, "contribute", {"kind": "finding", "text": "kept twice", "say": "cut"}),
            call(9, "contribute", {"kind": "finding", "text": "kept twice", "say": "cut"}),
            call(10, "contribute", {"kind": "x", "say": "refuse"}),
        ]},
        "session-recovers": {"session": True, "recover": True, "lines": common + [
            call(3, "orient"),
        ]},
        "empty-permits": {"permits": [], "lines": common},
    }


UUID = re.compile(r"[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}")


def numbered(text: str, seen: dict) -> str:
    return UUID.sub(lambda m: seen.setdefault(m.group(0), f"<uuid{len(seen)}>"), text)


def scratch_named(text: str, cwd: str) -> str:
    """`text` with the run's scratch named `<work>`, however deeply JSON-encoded it appears: a tool
    result is JSON inside a JSON-RPC line, so a Windows path's backslashes are doubled once per
    level (`C:\\x`, `C:\\\\x`). Without backslashes every level is the same string."""
    spelt = cwd
    for _ in range(3):
        spelt = json.dumps(spelt)[1:-1]
        text = text.replace(spelt, "<work>")
    # the order is free: one level's spelling is never inside another's (`C:` then a different
    # number of backslashes)
    return text.replace(cwd, "<work>")


def run_one(argv: list[str], lines: list[str], cwd: str, door: Door) -> dict:
    data = ("\n".join(lines) + "\n").encode("utf-8")
    done = subprocess.run(argv, input=data, capture_output=True, cwd=cwd, timeout=120)
    seen: dict = {}
    # Paths differ only by which run's scratch they name.
    out = numbered(done.stdout.decode("utf-8", "replace"), seen)
    reqs = numbered(json.dumps(door.seen, sort_keys=True), seen)
    return {"stdout": scratch_named(out, cwd),
            "requests": scratch_named(reqs, cwd),
            "exit": done.returncode, "stderr": done.stderr.decode("utf-8", "replace")[-2000:]}


def outbox_of(box: str, cwd: str) -> str:
    """Every outbox file a run left, its lines with times and fresh keys normalised."""
    out = []
    for dirpath, _, names in sorted(os.walk(box)):
        for n in sorted(names):
            if n.endswith(".jsonl"):
                rel = os.path.relpath(os.path.join(dirpath, n), box)
                rel = re.sub(r"unbound-[0-9a-f-]{36}", "unbound-<uuid>", rel)
                with open(os.path.join(dirpath, n), encoding="utf-8") as fh:
                    lines = [re.sub(r'"at": [0-9.e+]+', '"at": <t>', ln) for ln in fh]
                out.append(rel + "\n" + "".join(lines))
            elif not n.endswith((".live", ".lock")):
                out.append(os.path.relpath(os.path.join(dirpath, n), box))
    seen: dict = {}
    return numbered("\n".join(out), seen)


def main(rust_exe: str, work: str) -> None:
    report = {}
    for name, sc in scenarios(work).items():
        both = {}
        for side in ("python", "rust"):
            cwd = os.path.join(work, side, name)
            os.makedirs(cwd, exist_ok=True)
            # The same files on both sides, in each side's own scratch.
            for f in ("made.md",):
                with open(os.path.join(work, f), "rb") as src, open(os.path.join(cwd, f), "wb") as dst:
                    dst.write(src.read())
            os.makedirs(os.path.join(cwd, "sub"), exist_ok=True)
            door = Door()
            server = serve_door(door)
            via = f"http://127.0.0.1:{server.server_address[1]}"
            permits = sc.get("permits")
            lines = [ln.replace(os.path.join(work, "made.md"), os.path.join(cwd, "made.md"))
                     for ln in sc["lines"]]
            box = os.path.join(cwd, "outbox")
            if sc.get("recover"):
                # A gone session's write, kept by Python's own Outbox: both bridges must resend it.
                from mentis.outbox import Outbox
                old = Outbox("@Tester", box, "exec-old")
                old.put("contribute", {"kind": "finding", "text": "left é",
                                       "op_key": "kept-by-a-gone-session"})
            if sc.get("session"):
                if side == "python":
                    boot = worker.boot_command("C:/brain/corpus-parity", via=via,
                                               session="claude", participant="@Tester",
                                               host="parity-host", outbox=box)
                    argv = [sys.executable, "-I", "-c", boot]
                else:
                    argv = [rust_exe, "--record", "C:/brain/corpus-parity", "--via", via,
                            "--session", "claude", "--participant", "@Tester",
                            "--host", "parity-host", "--outbox", box]
            elif side == "python":
                boot = worker.boot_command("C:/brain/corpus-parity", via=via, capability=GRANT,
                                           permits=permits, execution="inst-1:abcdef")
                argv = [sys.executable, "-I", "-c", boot]
            else:
                argv = [rust_exe, "--record", "C:/brain/corpus-parity", "--via", via,
                        "--capability", GRANT, "--execution", "inst-1:abcdef"]
                if permits:
                    argv += ["--permits", ",".join(permits)]
            got = run_one(argv, lines, cwd, door)
            server.shutdown()
            got["outbox"] = outbox_of(box, cwd)
            both[side] = {k: v.replace(via, "<via>") if isinstance(v, str) else v
                          for k, v in got.items()}
        report[name] = both
    print(json.dumps(report))


if __name__ == "__main__":
    main(sys.argv[1], os.path.realpath(sys.argv[2]))
