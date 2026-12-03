"""R1's Python changes, on real Python and BRAIN-SEED, with no front: `--answers-at`, the trusted
peer, the private guard (`/private/live` itself is gone: a front holding MARS asks Python for no live
state, M1), and the worker's transport wording.

P1.5's own tests, and not a frozen row. `docs/rust/contracts/launcher.md`, "R1's Python changes".
What matters as much is that each leaves Python alone as it was, so rows L and M stand beside these.
"""

from __future__ import annotations

import contextlib
import json
import os
import pathlib
import shutil
import socket
import struct
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request

import pytest

from mentis import worker
from tests.front import restart_messages
from tests.front.pair_harness import SPARE_PORTS

REPO = pathlib.Path(__file__).resolve().parent.parent.parent
#: Beside the launcher's own, and moved with everything else by `MENTIS_R1_PORTS`.
PRIVATE, PUBLIC = SPARE_PORTS[3:5] if os.environ.get("MENTIS_R1_PORTS") else (8874, 8875)
SECRET = "the-secret-of-this-boot"
PEER = "X-Mentis-Peer"
BOOT_SECRET = "X-Mentis-Boot-Secret"
READINESS = "X-Mentis-Readiness"


@contextlib.contextmanager
def python(brain: pathlib.Path, *extra: str, secret: str | None = None):
    run = brain.parent / f"{brain.name}.run"
    (run / "ws").mkdir(parents=True, exist_ok=True)
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith("MENTIS")}
    env.update(PYTHONDONTWRITEBYTECODE="1", PYTHONIOENCODING="utf-8",
               MENTIS_FLUID_DIST=str(REPO / "no-fluid-build-here"))
    if secret:
        env["MENTIS_BOOT_SECRET"] = secret
    with open(run / "server.log", "ab") as log:
        proc = subprocess.Popen(
            [sys.executable, "-m", "mentis.web", str(brain), "--port", str(PRIVATE),
             "--workspace", str(run / "ws"), "--mars", "workload-no-mars-here", *extra],
            cwd=REPO, env=env, stdout=log, stderr=subprocess.STDOUT)
    try:
        deadline = time.monotonic() + 120
        while True:
            assert proc.poll() is None, (run / "server.log").read_text(encoding="utf-8")
            try:
                if ask("/api/server")[0] == 200:
                    break
            except OSError:
                pass
            assert time.monotonic() < deadline
            time.sleep(0.1)
        yield proc
    finally:
        subprocess.run(["taskkill", "/T", "/F", "/PID", str(proc.pid)], capture_output=True)
        proc.wait(timeout=30)


def ask(path: str, headers: dict | None = None, method: str = "GET",
        data: bytes | None = None) -> tuple[int, bytes]:
    req = urllib.request.Request(f"http://127.0.0.1:{PRIVATE}{path}", method=method,
                                 headers=headers or {}, data=data)
    try:
        with urllib.request.urlopen(req, timeout=20) as fh:
            return fh.status, fh.read()
    except urllib.error.HTTPError as exc:
        return exc.code, exc.read()


CLIENT = {"X-Mentis-Client": "1"}


@pytest.fixture
def brain(brain_seed, tmp_path) -> pathlib.Path:
    copy = tmp_path / "brain"
    shutil.copytree(brain_seed, copy)
    return copy


def test_answers_at_is_told_and_python_alone_keeps_its_own_address(brain):
    with python(brain):
        server = json.loads(ask("/api/server")[1])
        assert server["process"]["port"] == PRIVATE
    with python(brain, "--answers-at", f"http://127.0.0.1:{PUBLIC}"):
        server = json.loads(ask("/api/server")[1])
        assert server["process"]["port"] == PUBLIC, "agents and bridges are told the public one"


def test_the_launcher_readiness_probe_does_not_compute_or_return_identity(brain):
    with python(brain):
        assert ask("/api/server", {READINESS: "1"}) == (200, b'{"ready": true}')
        full = json.loads(ask("/api/server")[1])
        assert full["process"]["pid"] and full["checkout_now"], \
            "the ordinary owner-visible diagnostic stays whole"


def test_python_alone_answers_private_paths_as_it_always_did(brain):
    with python(brain):
        for path in ("/private/live", "/private/stop", "/private/anything"):
            status, body = ask(path)
            assert status == 404 and b"Fluid is not built" in body, "as `_static` with no build"
        assert ask("/private/live", {BOOT_SECRET: "anything"})[0] == 404
        # A POST is answered as one to any path Python doesn't know: owner authentication comes
        # first (no credential beside this copy), so both are the same 401.
        posted = {**CLIENT, "Content-Type": "application/json"}
        assert ask("/private/live", posted, "POST") == ask("/no-such/live", posted, "POST")


def test_behind_a_front_private_live_is_gone_and_nothing_else_is_private(brain):
    """M1: a front holding MARS asks Python for no live state, so `/private/live` is no route."""
    with python(brain, secret=SECRET):
        for headers in ({}, {BOOT_SECRET: SECRET}, {BOOT_SECRET: "wrong"}):
            status, body = ask("/private/live", headers)
            assert status == 404 and json.loads(body) == {"error": "no such semantic surface"}
        for path in ("/private/stop", "/private/live/", "/private/x"):
            status, body = ask(path, {BOOT_SECRET: SECRET})
            assert status == 404 and json.loads(body) == {"error": "no such semantic surface"}
        assert ask("/private/live", {BOOT_SECRET: SECRET, **CLIENT}, "POST")[0] == 404


@pytest.mark.parametrize("method", ["HEAD", "PUT", "DELETE"])
def test_methods_python_has_no_handler_for_keep_their_501(brain, method):
    """The guard is on the methods Python handles. No handler is added for the others."""
    with python(brain, secret=SECRET):
        for headers in ({}, {BOOT_SECRET: SECRET}):
            assert ask("/private/live", headers, method)[0] == 501
            assert ask("/private/x", headers, method)[0] == 501


def raw_status(target: str, *headers: str, method: str = "GET") -> int:
    """`target` exactly as sent, which urllib wouldn't do."""
    with socket.create_connection(("127.0.0.1", PRIVATE), timeout=20) as conn:
        lines = [f"{method} {target} HTTP/1.1", "Host: 127.0.0.1", "Connection: close",
                 "Content-Length: 0", *headers]
        conn.sendall(("\r\n".join(lines) + "\r\n\r\n").encode("latin-1"))
        return int(conn.makefile("rb").readline().split()[1])


#: A private route Python still has behind a front: a Magnet's activation's first step.
ACTIVATE = "/private/magnets/ent-000000000000/activate/preflight"


@pytest.mark.parametrize("target", [f"/{ACTIVATE}", f"//{ACTIVATE}", f"http://host{ACTIVATE}",
                                    f"{ACTIVATE}?x=1", f"{ACTIVATE};x"])
def test_the_guard_reads_the_path_python_will_act_on(brain, target):
    """The front keeps these from the public port, and this holds on the private port by itself."""
    with python(brain, secret=SECRET):
        assert raw_status(target, method="POST") == 403
        assert raw_status(target, f"{BOOT_SECRET}: {SECRET}", method="POST") not in (403, 404)


def picker_says(headers: dict) -> dict:
    return json.loads(ask("/api/sources", {**CLIENT, **headers})[1])["picker"]


def test_the_peer_is_believed_only_with_the_secret(brain):
    loopback_said = "The Windows picker is available only to a loopback peer."
    with python(brain, secret=SECRET):
        told = picker_says({PEER: "100.64.0.9", BOOT_SECRET: SECRET})
        assert told["why_not"] == loopback_said, "the front said who it was, and is believed"
        for headers in ({PEER: "100.64.0.9"}, {PEER: "100.64.0.9", BOOT_SECRET: "wrong"}):
            assert picker_says(headers)["why_not"] != loopback_said, "the socket peer is used"
        assert picker_says({PEER: "127.0.0.1", BOOT_SECRET: SECRET})["why_not"] != loopback_said


def test_holding_the_secret_gets_a_process_on_this_machine_nothing_its_socket_doesnt_have(brain):
    """Why a same-user process is outside what the secret defends (`contracts/launcher.md`, "The
    secret"): the peer reaches only the picker's loopback check, which its socket already passes,
    and the grant check doesn't look at either header."""
    with python(brain, secret=SECRET):
        forged = {PEER: "127.0.0.1", BOOT_SECRET: SECRET}
        assert picker_says(forged) == picker_says({})
        call = json.dumps({"corpus": str(brain), "op": "orient", "args": {}}).encode()
        json_call = {"Content-Type": "application/json"}
        plain = ask("/api/worker", json_call, "POST", call)
        with_secret = ask("/api/worker", {**json_call, **forged}, "POST", call)
        assert plain[0] == 403, plain
        assert with_secret == plain


def test_python_alone_ignores_the_peer_header(brain):
    with python(brain):
        for headers in ({PEER: "100.64.0.9"}, {PEER: "100.64.0.9", BOOT_SECRET: SECRET},
                        {PEER: "100.64.0.9", BOOT_SECRET: ""}):
            assert picker_says(headers)["why_not"] != (
                "The Windows picker is available only to a loopback peer.")


def test_the_secret_leaves_the_environment_so_nothing_python_starts_holds_it(monkeypatch):
    import mentis.spine.migrations as migrations
    import mentis.web as web

    class Stop(Exception):
        pass

    def refuse(path):
        raise Stop

    monkeypatch.setenv("MENTIS_BOOT_SECRET", SECRET)
    monkeypatch.setattr(migrations, "require_brain", refuse)
    monkeypatch.setattr(web._Handler, "boot_secret", None)
    with pytest.raises(Stop):
        web.serve("nowhere")
    assert "MENTIS_BOOT_SECRET" not in os.environ
    assert web._Handler.boot_secret == SECRET


# -- the worker's transport, against stand-ins --------------------------------

JSON_HEAD = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 15\r\n\r\n"
REFUSED_HEAD = (b"HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\n"
                b"Content-Length: 15\r\n\r\n")


def read_request(conn: socket.socket) -> None:
    data = b""
    while b"\r\n\r\n" not in data:
        data += conn.recv(65536)
    head, _, body = data.partition(b"\r\n\r\n")
    length = next(int(line.split(b":")[1]) for line in head.split(b"\r\n")
                  if line.lower().startswith(b"content-length:"))
    while len(body) < length:
        body += conn.recv(65536)


def reset(conn: socket.socket) -> None:
    conn.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("hh", 1, 0))
    conn.close()


def told(stand_in, args=None) -> tuple[str, str]:
    listener = socket.create_server(("127.0.0.1", 0))
    via = f"http://127.0.0.1:{listener.getsockname()[1]}"

    def serve():
        conn, _ = listener.accept()
        try:
            stand_in(conn)
        except OSError:
            pass
    thread = threading.Thread(target=serve, daemon=True)
    thread.start()
    try:
        with pytest.raises(Exception) as caught:  # noqa: PT011  which it is, is what's asserted
            worker._over(via, "C:\\b\\brain", "answer", args or {}, "grant")
        return caught.type.__name__, f"{caught.type.__name__}: {caught.value}"
    finally:
        thread.join(timeout=10)
        listener.close()


def answering(data: bytes, end):
    def stand_in(conn):
        read_request(conn)
        conn.sendall(data)
        end(conn)
    return stand_in


def nothing_then(end):
    def stand_in(conn):
        read_request(conn)
        end(conn)
    return stand_in


@pytest.mark.parametrize("stand_in, entry", [
    (nothing_then(reset), "B-sent"),
    (nothing_then(socket.socket.close), "B-sent"),
    (answering(JSON_HEAD + b'{"a":', socket.socket.close), "B-reply"),
    (answering(JSON_HEAD + b'{"a":', reset), "B-reply"),
    (answering(REFUSED_HEAD + b'{"a":', socket.socket.close), "B-reply"),
    (answering(REFUSED_HEAD + b'{"a":', reset), "B-reply"),
], ids=["reset-after-sending", "closed-after-sending", "body-cut-by-close", "body-cut-by-reset",
        "refusal-body-cut-by-close", "refusal-body-cut-by-reset"])
def test_a_call_that_was_sent_is_told_the_result_is_unknown(stand_in, entry):
    kind, message = told(stand_in)
    assert kind == "OwnerError"
    assert entry in restart_messages.decide(message), message
    assert "nothing else to try" not in message and "IncompleteRead" not in message


CUT_IN_THE_STATUS_LINE = b"HTTP/1."
CUT_IN_THE_HEADERS = b"HTTP/1.1 200 OK\r\nContent-Type: appl"


@pytest.mark.parametrize("data", [
    CUT_IN_THE_STATUS_LINE, b"HT", b"HTTP/1.1 20", CUT_IN_THE_HEADERS, b"HTTP/1.1 200",
    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n", b"HTTP/1.1 200 OK\r\nContent-Len",
    b"HTTP/1.1 403 Forbidden\r\nContent-Ty", b"HTTP/1.1 500 Oops\r\n",
], ids=["status-line", "status-line-early", "status-code", "header", "status-whole-no-headers",
        "headers-whole-no-end", "content-length-cut", "refusal-header", "error-header"])
@pytest.mark.parametrize("end", [socket.socket.close], ids=["close"])
def test_a_reply_cut_in_its_head_is_told_the_result_is_unknown(data, end):
    kind, message = told(answering(data, end))
    assert kind == "OwnerError", message
    assert "B-reply" in restart_messages.decide(message), message


@pytest.mark.parametrize("data, kind", [
    (b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\nnot json", "JSONDecodeError"),
    (b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nnot json", "JSONDecodeError"),
    (b"not an answer\r\n", "BadStatusLine"),
], ids=["sized-body", "body-to-the-close", "status-line-whole"])
def test_a_whole_reply_that_makes_no_sense_is_not_called_a_cut(data, kind):
    """Framing is the evidence: each of these ended where it said it would."""
    got, message = told(answering(data, socket.socket.close))
    assert got == kind, message
    assert "result is unknown" not in message


def test_a_refused_connection_is_still_nobody_there():
    with socket.create_server(("127.0.0.1", 0)) as held:
        port = held.getsockname()[1]
    with pytest.raises(worker.NoOwner) as caught:
        worker._over(f"http://127.0.0.1:{port}", "C:\\b\\brain", "answer", {}, "grant")
    assert "A" in restart_messages.decide(f"NoOwner: {caught.value}")


def test_a_reset_while_sending_is_still_nobody_there():
    def while_sending(conn):
        conn.recv(1024)
        reset(conn)
    kind, message = told(while_sending, {"text": "x" * (64 << 20)})
    assert kind == "NoOwner"
    assert "B-sending" in restart_messages.decide(message), message


def test_a_whole_answer_and_a_whole_refusal_are_as_they_were():
    def replying(data):
        return answering(data, socket.socket.close)
    kind, message = told(replying(REFUSED_HEAD + b'{"error": "no"}'))
    assert (kind, message) == ("NotPermitted", "NotPermitted: no")
    listener = socket.create_server(("127.0.0.1", 0))
    thread = threading.Thread(target=lambda: replying(JSON_HEAD + b'{"answer": 42 }')(
        listener.accept()[0]), daemon=True)
    thread.start()
    via = f"http://127.0.0.1:{listener.getsockname()[1]}"
    assert worker._over(via, "x", "answer", {}, "g") == {"answer": 42}
    thread.join(timeout=10)
    listener.close()
