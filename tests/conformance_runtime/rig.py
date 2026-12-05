"""The runtime-conformance rig: one fixture Mentis server, one runtime, the native Rust dispatch.

TWO MODES, ONE SET OF BEHAVIOURAL TESTS (round 2, O9 / program §12; post-migration native rig):

  * OFFLINE (default; pytest and CI): launches the real native Rust `mentis-server`
    (`MENTIS_DISPATCH=rust`, `route-table.no-python.json`) with `--mars` pointing at
    `mars_standin.py`, a separate-process ACP stand-in for MARS serving one runtime PROFILE
    (`profiles.py`): its `_mars/backends` entry with the capability contract, and how that
    runtime resumes, cancels and reports. Its agent follows the task's STEP lines by calling
    each Mentis operation over the real HTTP `/api/worker` door with the native grant token
    `mentis-server` passed in `session/new` `mcpServers`.
  * LIVE (`MENTIS_RUNTIME_CONFORMANCE=<runtime>[:<model>]`, with `MENTIS_CONFORMANCE_MARS`
    the MARS command): launches the same native Rust `mentis-server` with `--mars` pointing at
    the real MARS binary, and the agent is the real runtime through MARS + `mentis-mcp`.

Everything else is real in both: the Rust HTTP server, owner auth, posting, native dispatch,
selection, native grants, the Rust worker door, acts, completion reconciliation, leases,
consent narrowing and continuity.
"""

from __future__ import annotations

import json
import os
import re
import secrets
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from dataclasses import dataclass, field
from pathlib import Path
from types import SimpleNamespace
from typing import Any

from mentis.execution import RunEvent, RunResult

LIVE_ENV = "MENTIS_RUNTIME_CONFORMANCE"
MARS_ENV = "MENTIS_CONFORMANCE_MARS"
FRONT_ENV = "MENTIS_CONFORMANCE_FRONT"
ROOT_ENV = "MENTIS_CONFORMANCE_ROOT"
PORT_ENV = "MENTIS_CONFORMANCE_PORT"

REPO_ROOT = Path(__file__).resolve().parents[2]
NO_PYTHON_TABLE = REPO_ROOT / "crates" / "mentis-server" / "route-table.no-python.json"
STANDIN_SCRIPT = Path(__file__).resolve().parent / "mars_standin.py"

#: Complete native write set matching `crates/mentis-install/src/runtime.rs::CORE_WRITES`.
CORE_WRITES = (
    "leases,artifacts,discovered_work,respond,decisions,contribute,"
    "record_request,take_up,request_input,record_outcome,session_grant,ladder_writes,"
    "conversation_writes,review_evidence,summon_participant,follow_ups,workflow_writes,"
    "conversation_interactions,detached,posting,waits,delegation,resume_intake,detached_report,"
    "participants,governance,fills,write_source"
)

#: Minimal stub `render-check.js` (same as `crates/mentis-server/tests/new_brain_agent.rs`) so
#: the server's reply render check works even in a fresh checkout without `apps/fluid-web/dist`.
_STUB_RENDER_CHECK = (
    "var MentisRenderCheck = {"
    "extractPost: function () { return {objects: []} },"
    "checkRendering: function () { return {blocks: 0, errors: 0, warnings: 0, "
    "problems: [], types: [], about: []} }};"
)

STEP = re.compile(r"^STEP (\d+): call the Mentis tool `([a-z_]+)` with (\{.*\})\s*$", re.M)
FINISH = "FINISH: end your final reply with exactly this block:"
CODEWORD = re.compile(r"CODEWORD:\s*([A-Z]{6})")
_ANSWERING_RE = re.compile(r"answering on ([^,\s]+),")


def live_selection() -> tuple[str, str | None] | None:
    """`(runtime, model)` when the live mode is selected, else None."""
    raw = os.environ.get(LIVE_ENV, "").strip()
    if not raw:
        return None
    runtime, _, model = raw.partition(":")
    return runtime.strip(), (model.strip() or None)


def _exe_name(stem: str) -> str:
    return f"{stem}.exe" if os.name == "nt" else stem


def find_front() -> Path:
    """Locate the native `mentis-server` binary built for this checkout.

    Explicit env vars (`MENTIS_CONFORMANCE_FRONT`, `MENTIS_R3_FRONT`) must name an existing
    binary; we never silently fall back to another build's binary (e.g. `/build/targets/coord`
    or `front-<merge-base>`), which could test stale code instead of HEAD.
    """
    exe = _exe_name("mentis-server")
    for var in (FRONT_ENV, "MENTIS_R3_FRONT"):
        val = os.environ.get(var, "").strip()
        if val:
            p = Path(val)
            cand = p / exe if p.is_dir() else p
            if cand.is_file():
                return cand
            raise RuntimeError(
                f"{var}={val!r} does not name an existing {exe} binary ({cand})"
            )

    roots: list[Path] = []
    cargo_target = os.environ.get("CARGO_TARGET_DIR", "").strip()
    if cargo_target:
        roots.append(Path(cargo_target))
    roots.append(REPO_ROOT / "target")
    for target_root in roots:
        found = [
            target_root / profile / exe
            for profile in ("release", "debug")
            if (target_root / profile / exe).is_file()
        ]
        if found:
            return max(found, key=lambda p: p.stat().st_mtime)

    raise RuntimeError(
        f"cannot find native {exe} for this checkout (checked {FRONT_ENV}, MENTIS_R3_FRONT, "
        f"CARGO_TARGET_DIR, {REPO_ROOT / 'target' / '{release,debug}'}); "
        "build with `cargo build --release -p mentis-server --bin mentis-server` "
        f"or set {FRONT_ENV}"
    )


def _quote_mars_words(argv: list[str]) -> str:
    """Format an argv list for `mentis-server --mars` (`mars::command_words`)."""
    out = []
    for word in argv:
        if any(ch.isspace() for ch in word) or not word:
            out.append(f'"{word}"')
        else:
            out.append(word)
    return " ".join(out)


# -- the scripted stand-in log observer -----------------------------------------------------

class StandInLog:
    """Read-only view of what `mentis-server` actually sent to `mars_standin.py` over ACP."""

    def __init__(self, log_path: Path) -> None:
        self.log_path = log_path

    def _events(self) -> list[dict[str, Any]]:
        if not self.log_path.is_file():
            return []
        events: list[dict[str, Any]] = []
        for line in self.log_path.read_text(encoding="utf-8").splitlines():
            line = line.strip()
            if not line:
                continue
            try:
                events.append(json.loads(line))
            except json.JSONDecodeError:
                continue
        return events

    @property
    def performed(self) -> list[SimpleNamespace]:
        return [
            SimpleNamespace(
                run_id=ev.get("run_id"),
                backend=ev.get("backend"),
                options=ev.get("options") or {},
                limits=ev.get("limits") or {},
                resume=ev.get("resume"),
                consent=ev.get("consent"),
                cwd=ev.get("cwd"),
            )
            for ev in self._events()
            if ev.get("event") == "new_session"
        ]

    @property
    def sent(self) -> list[tuple[str, str]]:
        return [
            (str(ev.get("run_id") or ""), str(ev.get("sent") or ""))
            for ev in self._events()
            if ev.get("event") == "prompt"
        ]


# -- the in-process scripted execution (retained for direct Python oracle unit tests) --------

@dataclass
class _Session:
    """What a scripted runtime remembers of one session: what it said."""
    said: list[str] = field(default_factory=list)


class ScriptedExecution:
    """In-process stand-in for `Execution` (retained for direct unit tests like `test_contract.py`)."""

    generation = 1

    def __init__(self, profile: dict, svc_ref: dict) -> None:
        self.profile = profile
        self._svc = svc_ref
        self._sessions: dict[str, _Session] = {}
        self._cancel: dict[str, threading.Event] = {}
        self._running: set[str] = set()
        self._lock = threading.Lock()
        self.sent: list[tuple[str, str]] = []
        self.performed: list = []

    def backends(self) -> list[dict]:
        return [dict(self.profile["backend"])]

    def capacity(self) -> dict:
        return dict(self.profile.get("capacity") or {})

    def running(self) -> set[str]:
        with self._lock:
            return set(self._running)

    def cancel(self, run_id: str) -> bool:
        with self._lock:
            ev = self._cancel.get(run_id)
            live = run_id in self._running
        if ev is not None:
            ev.set()
        return live

    def close(self) -> None:
        pass

    def perform(self, spec, on_event=None, on_permission=None) -> RunResult:
        prof = self.profile
        now = time.time()
        with self._lock:
            self.performed.append(spec)
            self._running.add(spec.run_id)
            ev = self._cancel.setdefault(spec.run_id, threading.Event())
        try:
            model = (spec.options or {}).get("model")
            if model and model not in prof["backend"].get("models", []):
                return RunResult(run_id=spec.run_id, backend=spec.backend, started=False,
                                 error_kind="backend_unavailable", option="model",
                                 offered=list(prof["backend"].get("models", [])),
                                 error=f"backend {spec.backend!r} does not offer model {model!r}",
                                 started_at=now, finished_at=time.time())
            session, token, resumed = self._open(spec)
            sent = (spec.continuation if resumed and resumed.get("resumed") and spec.continuation
                    else spec.prompt)
            self.sent.append((spec.run_id, sent))
            if on_event is not None:
                on_event(RunEvent("agent_message_chunk", {"text": "working"}, time.time()))
            remembered = "\n".join(session.said)
            session.said.append(sent)
            text = self._agent(spec, sent, session, ev, remembered)
            if ev.is_set():
                return RunResult(run_id=spec.run_id, backend=spec.backend, started=True,
                                 stop_reason="cancelled", text=text, started_at=now,
                                 finished_at=time.time(), runtime_session=token,
                                 resumed=resumed)
            if "[[runtime-error]]" in sent:
                return RunResult(run_id=spec.run_id, backend=spec.backend, started=True,
                                 error_kind="backend_exited", error="the runtime exited 1",
                                 text=text, started_at=now, finished_at=time.time(),
                                 runtime_session=token, resumed=resumed)
            session.said.append(text)
            return RunResult(run_id=spec.run_id, backend=spec.backend, started=True,
                             stop_reason="end_turn", text=text, started_at=now,
                             finished_at=time.time(), runtime_session=token, resumed=resumed)
        finally:
            with self._lock:
                self._running.discard(spec.run_id)

    def _open(self, spec):
        mode = self.profile["resume"]
        asked = (spec.resume or {}).get("token")
        resumed = None
        if mode == "on-new":
            if asked and asked in self._sessions:
                resumed = {"asked": True, "resumed": True,
                           "why": "session/resume loaded the runtime's own session"}
                return self._sessions[asked], {"token": asked, "backend": spec.backend,
                                               "supported": True}, resumed
            if asked:
                resumed = {"asked": True, "resumed": False,
                           "why": "the token is unknown here; a fresh session was opened"}
            token = f"scripted-{spec.backend}-{len(self._sessions)}"
            self._sessions[token] = _Session()
            return self._sessions[token], {"token": token, "backend": spec.backend,
                                           "supported": True}, resumed
        if asked:
            resumed = {"asked": True, "resumed": False,
                       "why": "this runtime offers no resume; a fresh session was opened"}
        if mode == "per-prompt":
            token = f"scripted-{spec.backend}-turn-{len(self._sessions)}"
            self._sessions[token] = _Session()
            return self._sessions[token], {"token": token, "backend": spec.backend,
                                           "supported": False}, resumed
        return _Session(), None, resumed

    def _agent(self, spec, sent: str, session: _Session, cancelled: threading.Event,
               remembered: str = "") -> str:
        from mentis.worker import NotPermitted, _over
        svc = self._svc["svc"]
        token = svc.authority.grant_of(spec.run_id)
        lines = []
        if "[[reply-exactly]]" in sent:
            given = re.search(r"^BEGIN REPLY\n(.*?)\nEND REPLY$", sent, re.S | re.M)
            if given:
                return given.group(1)
        if "[[hold-until-cancelled]]" in sent:
            cancelled.wait(timeout=120)
            return "started counting: 1 2 3"
        resuming = "Resuming the work you were carrying" in sent
        if resuming and "[[hold-on-resume]]" in remembered + sent:
            cancelled.wait(timeout=120)
            return "counting: one, two, three"
        steps = [] if resuming else STEP.findall(sent)
        for n, op, raw in steps:
            args = json.loads(raw)
            try:
                got = _over(svc._answers_at, svc._record, op, args, capability=token)
                lines.append(f"step {n}: ok" + (f" {got.get('lease')}" if isinstance(got, dict)
                                                 and got.get("lease") else ""))
            except NotPermitted as exc:
                d = exc.as_dict() if hasattr(exc, "as_dict") else {}
                lines.append(f"step {n}: refused boundary={d.get('boundary')} "
                             f"recovery={len(d.get('recovery') or [])} why={str(exc)[:160]}")
            except Exception as exc:                      # noqa: BLE001
                lines.append(f"step {n}: error {type(exc).__name__}: {str(exc)[:200]}")
        if "[[invent-codeword]]" in sent and not resuming:
            lines.append(f"CODEWORD: {self.profile['codeword']}")
        if resuming:
            memory = remembered + "\n" + sent
            found = CODEWORD.findall(memory)
            chose = re.findall(r"chose '([^']+)'", sent)
            lines.append(f"REMEMBERED: {found[-1] if found else 'NONE'}"
                         f" CHOSEN: {chose[-1] if chose else 'NONE'}")
        if "[[invent-codeword]]" in sent and not resuming:
            return "\n".join(lines)
        told = remembered + "\n" + sent
        block = told.rsplit(FINISH, 1)[1] if FINISH in told else ""
        fence = re.search(r"```outcome.*?```", block, re.S)
        if fence:
            lines.append("")
            lines.append(fence.group(0))
        return "\n".join(lines) or "done"


# -- the native rig -------------------------------------------------------------------------

class Rig:
    """One fixture Brain, one native Rust `mentis-server` over it (`MENTIS_DISPATCH=rust`),
    one runtime (via scripted ACP MARS stand-in offline, or real MARS live)."""

    def __init__(self, runtime: str, *, root: Path, model: str | None = None,
                 profile: dict | None = None, mars: list[str] | None = None,
                 port: int = 0) -> None:
        from mentis import owner_auth
        from mentis.api import open_corpus
        from mentis.conversation import Conversations
        from mentis.web import fixture

        self.runtime, self.model, self.profile = runtime, model, profile
        self.live = mars is not None
        self.protocol_consent: dict[str, Any] | None = None
        self.root = Path(root)
        corpus = self.root / "corpus"
        self.corpus_path = corpus
        self.workspace = self.root / "workspace"
        self.workspace.mkdir(parents=True, exist_ok=True)
        built = fixture.build(str(corpus))
        self.who = built["who"]
        self.owner = self.who["@brian"]
        # Expose `.state.path` for read-only helpers like `scenarios._entries_with_text`.
        self.state = SimpleNamespace(path=str(corpus))

        # Minimal static dist so `mentis-server` starts and runs its reply render check cleanly.
        dist = self.root / "dist"
        dist.mkdir(parents=True, exist_ok=True)
        (dist / "index.html").write_text("<index>", encoding="utf-8")
        (dist / "render-check.js").write_text(_STUB_RENDER_CHECK, encoding="utf-8")

        # Owner credential beside the Brain (or the suite's credential when under pytest).
        # Under pytest-xdist, reuse the suite's already-issued bearer token read-only rather
        # than mutating the shared credential file concurrently from parallel workers.
        self.credential = owner_auth.for_brain(str(corpus))
        self.owner_passphrase = None
        if not self.credential.configured():
            self.owner_passphrase = secrets.token_urlsafe(24)
            self.credential.set_passphrase(self.owner_passphrase)
            self.owner_token = None
        elif os.environ.get("MENTIS_TEST_OWNER_TOKEN") and os.environ.get(
            owner_auth.CREDENTIAL_ENV
        ):
            self.owner_token = os.environ["MENTIS_TEST_OWNER_TOKEN"]
        else:
            self.owner_token, _ = self.credential.issue(kind="bearer", label="conformance rig")

        # MARS command: real MARS in live mode, or our ACP stand-in serving `profile` offline.
        self._standin_log = self.root / "mars-standin.jsonl"
        if self.live:
            mars_cmd = _quote_mars_words(list(mars))
            self.execution: Any = None
        else:
            if profile is None:
                raise ValueError("offline Rig requires a runtime profile")
            mars_argv = [
                sys.executable,
                str(STANDIN_SCRIPT),
                "--profile",
                runtime,
                "--log",
                str(self._standin_log),
            ]
            mars_cmd = _quote_mars_words(mars_argv)
            self.execution = StandInLog(self._standin_log)

        self.front_exe = find_front()
        self._front_exe = self.front_exe
        self._secret = secrets.token_urlsafe(24)
        self._stderr_lines: list[str] = []
        self._bound_event = threading.Event()
        self._bound_addr: str | None = None
        self._setup_grant: str | None = None
        self._holder_grants: list[str] = []
        self._corpus = None

        env = dict(os.environ)
        env["MENTIS_BOOT_SECRET"] = self._secret
        env["MENTIS_DISPATCH"] = "rust"
        env["MENTIS_RUST_WRITES"] = CORE_WRITES
        env["MENTIS_OWNER_AUTH_FILE"] = str(self.credential.path)
        env["PYTHONIOENCODING"] = "utf-8"
        env["PYTHONDONTWRITEBYTECODE"] = "1"
        existing_pp = env.get("PYTHONPATH", "")
        env["PYTHONPATH"] = (
            f"{REPO_ROOT}{os.pathsep}{existing_pp}" if existing_pp else str(REPO_ROOT)
        )

        cmd = [
            str(self._front_exe),
            str(corpus),
            "--workspace", str(self.workspace),
            "--host", "127.0.0.1",
            "--port", str(port),
            "--upstream", "http://127.0.0.1:9",
            "--dist", str(dist),
            "--route-table", str(NO_PYTHON_TABLE),
            "--mars", mars_cmd,
        ]
        self._proc = subprocess.Popen(
            cmd,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
            env=env,
        )
        self._stderr_thread = threading.Thread(target=self._drain_stderr, daemon=True)
        self._stderr_thread.start()

        try:
            self.base = self._wait_ready(timeout=30.0)
            if self.owner_token is None:
                self.owner_token = self.owner_login()
            # Read-only Python observer over the SQLite WAL Brain that `mentis-server` writes.
            self._corpus = open_corpus(str(corpus), access="read")
            self.cv = Conversations(self._corpus)
        except BaseException:
            self.close()
            raise

    def _drain_stderr(self) -> None:
        assert self._proc.stderr is not None
        for line in self._proc.stderr:
            text = line.rstrip("\r\n")
            self._stderr_lines.append(text)
            if self._bound_addr is None:
                m = _ANSWERING_RE.search(text)
                if m:
                    self._bound_addr = m.group(1)
                    self._bound_event.set()
        self._bound_event.set()

    def _wait_ready(self, timeout: float = 30.0) -> str:
        deadline = time.time() + timeout
        if not self._bound_event.wait(timeout=timeout):
            raise RuntimeError(
                f"mentis-server did not bind within {timeout}s:\n" + self.server_log()
            )
        if self._bound_addr is None:
            rc = self._proc.poll()
            raise RuntimeError(
                f"mentis-server exited ({rc}) before binding:\n" + self.server_log()
            )
        base = f"http://{self._bound_addr}"
        while time.time() < deadline:
            if self._proc.poll() is not None:
                raise RuntimeError(
                    f"mentis-server exited ({self._proc.returncode}) during startup:\n"
                    + self.server_log()
                )
            try:
                req = urllib.request.Request(
                    base + "/api/pulse",
                    headers={"X-Mentis-Client": "1"},
                    method="GET",
                )
                with urllib.request.urlopen(req, timeout=2) as r:
                    if r.status == 200:
                        return base
            except Exception:  # noqa: BLE001
                time.sleep(0.05)
        raise RuntimeError(
            f"mentis-server on {base} did not answer /api/pulse within {timeout}s:\n"
            + self.server_log()
        )

    def server_log(self) -> str:
        return "\n".join(self._stderr_lines[-80:])

    def close(self) -> None:
        try:
            for grant in list(self._holder_grants):
                try:
                    self.post("/api/worker/session/end", {"grant": grant})
                except Exception:  # noqa: BLE001
                    pass
            self._holder_grants.clear()
            if self._setup_grant:
                try:
                    self.post("/api/worker/session/end", {"grant": self._setup_grant})
                except Exception:  # noqa: BLE001
                    pass
                self._setup_grant = None
        finally:
            try:
                if getattr(self, "_proc", None) is not None and self._proc.poll() is None:
                    if getattr(self, "base", None):
                        try:
                            req = urllib.request.Request(
                                self.base + "/private/stop",
                                data=b"",
                                headers={"X-Mentis-Boot-Secret": self._secret},
                                method="POST",
                            )
                            with urllib.request.urlopen(req, timeout=5):
                                pass
                        except Exception:  # noqa: BLE001
                            pass
                    try:
                        self._proc.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        self._proc.terminate()
                        try:
                            self._proc.wait(timeout=5)
                        except subprocess.TimeoutExpired:
                            self._proc.kill()
                            self._proc.wait(timeout=5)
            finally:
                if self._corpus is not None:
                    try:
                        self._corpus.close()
                    except Exception:  # noqa: BLE001
                        pass
                    self._corpus = None

    # HTTP -------------------------------------------------------------------------------
    def owner_login(self) -> str:
        """A bearer session from the owner's passphrase, through `POST /api/owner/login`."""
        return self.post("/api/owner/login", {"passphrase": self.owner_passphrase,
                                              "token": True, "label": "conformance rig"},
                         owner=False)["token"]

    def get(self, path: str, *, owner: bool = True) -> dict:
        headers = {"X-Mentis-Client": "1"}
        if owner and self.owner_token:
            headers["Authorization"] = f"Bearer {self.owner_token}"
        req = urllib.request.Request(self.base + path, headers=headers, method="GET")
        with urllib.request.urlopen(req, timeout=60) as r:
            return json.loads(r.read())

    def post(self, path: str, payload: dict, *, owner: bool = True,
             grant: str | None = None) -> dict:
        headers = {"Content-Type": "application/json",
                   # the owner's interface (mentis/web CLIENT_HEADER)
                   "X-Mentis-Client": "1"}
        if grant is not None:
            headers["X-Mentis-Worker"] = grant
        elif owner and self.owner_token:
            headers["Authorization"] = f"Bearer {self.owner_token}"
        req = urllib.request.Request(self.base + path, data=json.dumps(payload).encode(),
                                     headers=headers, method="POST")
        with urllib.request.urlopen(req, timeout=60) as r:
            return json.loads(r.read())

    def backends(self, *, timeout: float = 15.0) -> list[dict]:
        """The runtimes the native server's MARS knows (`_mars/backends` over `POST /private/mars`).

        Queries the live `mentis-server` MARS relay directly in both offline (ACP stand-in) and
        live (real MARS) modes, and fails visibly (`RuntimeError`) if the relay refuses, errors,
        or returns an unexpected shape.
        """
        where = urllib.parse.urlsplit(self.base)
        host = where.hostname or "127.0.0.1"
        port = where.port or 80
        sock = socket.create_connection((host, port), timeout=timeout)
        try:
            sock.settimeout(timeout)
            head_req = (
                f"POST /private/mars HTTP/1.1\r\n"
                f"Host: {host}:{port}\r\n"
                f"X-Mentis-Boot-Secret: {self._secret}\r\n"
                "Upgrade: mentis-acp\r\n"
                "Connection: Upgrade\r\n"
                "Content-Length: 0\r\n"
                "\r\n"
            ).encode("latin-1")
            sock.sendall(head_req)

            buf = bytearray()
            while b"\r\n\r\n" not in buf:
                chunk = sock.recv(4096)
                if not chunk:
                    raise RuntimeError(
                        f"MARS relay /private/mars closed before response headers ({buf!r})"
                    )
                buf.extend(chunk)
            sep = buf.index(b"\r\n\r\n")
            raw_head = bytes(buf[:sep])
            del buf[:sep + 4]
            status_line = raw_head.split(b"\r\n", 1)[0].decode("latin-1", "replace")
            if status_line.split(" ")[1:2] != ["101"]:
                tail = bytes(buf[:2000]).decode("utf-8", "replace")
                if not tail:
                    sock.settimeout(1.0)
                    try:
                        tail = sock.recv(2000).decode("utf-8", "replace")
                    except OSError:
                        tail = ""
                raise RuntimeError(
                    f"MARS relay /private/mars refused: {status_line} {tail}".rstrip()
                )

            def rpc(req_id: int, method: str, params: dict[str, Any]) -> Any:
                line = json.dumps(
                    {"jsonrpc": "2.0", "id": req_id, "method": method, "params": params}
                ) + "\n"
                sock.sendall(line.encode("utf-8"))
                while True:
                    while b"\n" not in buf:
                        chunk = sock.recv(65536)
                        if not chunk:
                            raise RuntimeError(
                                f"MARS relay /private/mars closed before answering {method}"
                            )
                        buf.extend(chunk)
                    nl = buf.index(b"\n")
                    raw_line = bytes(buf[:nl]).strip()
                    del buf[:nl + 1]
                    if not raw_line:
                        continue
                    msg = json.loads(raw_line.decode("utf-8"))
                    if msg.get("id") != req_id:
                        continue
                    if "error" in msg:
                        raise RuntimeError(
                            f"MARS relay {method} failed: {msg['error']!r}"
                        )
                    return msg.get("result")

            rpc(1, "initialize", {"protocolVersion": 1})
            result = rpc(2, "_mars/backends", {})
            if not isinstance(result, dict) or not isinstance(result.get("backends"), list):
                raise RuntimeError(
                    f"MARS relay _mars/backends returned unexpected result: {result!r}"
                )
            return result["backends"]
        finally:
            sock.close()

    def _ensure_setup_grant(self) -> str:
        if self._setup_grant is None:
            session = self.post(
                "/api/worker/session",
                {"runtime": "codex", "host": "conformance-setup"},
            )
            self._setup_grant = session["grant"]
        return self._setup_grant

    # the owner ------------------------------------------------------------------------------
    def conversation(self, name: str) -> str:
        """Open a fresh Conversation through the native production owner door."""
        opened = self.post(
            "/api/conversations",
            {"name": name, "author": self.owner,
             "op": f"conv-{secrets.token_hex(8)}"},
        )
        return opened["conversation"]

    def participant(self, cid: str, alias: str) -> str:
        out = self.post(
            f"/api/conversations/{cid}/participants",
            {"alias": alias, "author": self.owner},
        )
        return out["participant"]

    def claim_lease(self, *, kind: str, name: str, purpose: str,
                    host_tag: str = "holder") -> dict:
        """Claim a resource lease natively as a separate live session participant."""
        session = self.post(
            "/api/worker/session",
            {"runtime": "codex", "host": host_tag},
        )
        grant = session["grant"]
        self._holder_grants.append(grant)
        return self.post(
            "/api/worker",
            {"op": "claim_resource",
             "args": {"kind": kind, "name": name, "purpose": purpose,
                      "op_key": f"lease-{secrets.token_hex(8)}"}},
            owner=False,
            grant=grant,
        )

    def ask(self, cid: str, who: str, work: str, *, model: str | None = ...) -> str:
        """The owner asks `who` for `work`, bound to this rig's runtime (and model); the native
        Rust dispatcher runs it. Returns the request (expectation)."""
        spec: dict[str, Any] = {"participant": who, "runtime": self.runtime}
        m = self.model if model is ... else model
        if m:
            spec["model"] = m
        if self.protocol_consent is not None:
            spec["consent"] = dict(self.protocol_consent)
        out = self.post(f"/api/conversations/{cid}/turns",
                        {"author": self.owner, "text": work, "action": "ask-participant",
                         "dispatch": [spec]})
        return out["expectations"][0]

    def assert_containment_then_enable_protocol_behavior(self) -> None:
        """Prove fail-closed asking consent, then use consent this profile can enforce.

        This is offline profile setup, not product policy.  The profile's reported
        ``unasked`` tools decide both halves through ``protocol_behavior_consent``.
        """
        if self.live or self.profile is None:
            return
        from tests.conformance_runtime.profiles import protocol_behavior_consent

        enforceable = protocol_behavior_consent(self.profile)
        if enforceable is None:
            return
        permission = (self.profile["backend"]["contract"]["capabilities"]
                      ["permission_enforcement"])
        tools = [row["tool"] for row in permission["unasked"]]
        cid = self.conversation(f"Conformance {self.runtime} R1.1 containment")
        agent = self.participant(cid, "@ContainmentProbe")
        exp = self.ask(cid, agent, "R1.1 containment probe under asking consent.")
        assert self.wait_runs_ended(exp, 1) == [], "contained runtime unexpectedly started"
        failures = self.failures(exp)
        assert len(failures) == 1, failures
        refused = failures[0]
        detail = refused.get("detail") or {}
        reason = refused.get("because") or ""
        assert refused["act"] == "delivery-failed" and detail.get(
            "stage") == "selection-or-summon", refused
        assert detail.get("before_execution_started") is True, refused
        assert ("lacks enforce_consent" in reason
                and "without a permission request" in reason), reason
        assert all(tool in reason for tool in tools), reason
        self.protocol_consent = enforceable

    # the record ------------------------------------------------------------------------------
    def acts(self, caused_by: str) -> list[dict]:
        return list(self.cv.history(caused_by=caused_by))

    def runs(self, expectation: str) -> list[dict]:
        return [a for a in self.acts(expectation) if a["act"] == "execution-started"]

    def end_of(self, start: dict) -> dict | None:
        return self.cv.run_end(start["id"])

    def failures(self, expectation: str) -> list[dict]:
        return [a for a in self.acts(expectation)
                if a["act"] in ("execution-failed", "dispatch-failed", "run-failed")
                or a["act"].endswith("-failed")]

    def _claim_settled(self, expectation: str, start: dict) -> bool:
        """Native dispatch commits `result-returned` first, then `claim_after_end` (`outcome-claimed`
        + reconciliation) in the immediately following writer transaction (~5 ms later). When a run's
        reply carries a valid outcome block, wait for that second transaction to land before
        returning from `wait_runs_ended` so callers never observe the mid-transaction gap."""
        end = self.end_of(start)
        if not end:
            return False
        if end.get("act") != "result-returned":
            return True
        detail = end.get("detail") or {}
        if detail.get("outcome_unclaimed"):
            return True
        reply = self.reply_of(start)
        if "```outcome" not in (reply or ""):
            return True
        from mentis.operational import completion as C
        if C.inspect(reply).get("claim") is None:
            return True
        exe = start.get("execution")
        return any(
            (c.get("detail") or {}).get("claimed_by") == exe
            for c in C.claims_of(self.cv, expectation)
        )

    def wait_runs_ended(self, expectation: str, n: int = 1, timeout: float = 600,
                        allow_failed: bool = True) -> list[dict]:
        """The first `n` runs of `expectation`, once each has ended (or the work failed before
        any started). Raises on timeout."""
        deadline = time.time() + timeout
        while time.time() < deadline:
            runs = self.runs(expectation)
            if len(runs) >= n and all(self._claim_settled(expectation, r) for r in runs[:n]):
                return runs[:n]
            if not runs and allow_failed and self.failures(expectation):
                return []
            time.sleep(0.05 if not self.live else 1.0)
        raise TimeoutError(f"{expectation}: {n} run(s) did not end within {timeout:g} s "
                           f"({len(self.runs(expectation))} started)\n"
                           f"server stderr:\n{self.server_log()}")

    def wait_live(self, expectation: str, timeout: float = 300) -> dict:
        """The run of `expectation` while it is live. Raises `EndedBeforeLive` AT ONCE
        when its run already ended, or the work failed before any run started: there is
        nothing left to wait for (N2: a failed dispatch no longer costs the full timeout)."""
        deadline = time.time() + timeout
        while time.time() < deadline:
            runs = self.runs(expectation)
            if runs and not self.end_of(runs[-1]):
                return runs[-1]
            if runs:
                raise EndedBeforeLive(runs[-1], self.end_of(runs[-1]))
            failed = self.failures(expectation)
            if failed:
                raise EndedBeforeLive(None, failed[-1])
            time.sleep(0.1 if not self.live else 0.5)
        raise TimeoutError(f"{expectation}: no live run within {timeout:g} s\n"
                           f"server stderr:\n{self.server_log()}")

    def reply_of(self, start: dict) -> str:
        """The text the run said, as its end act records it, else the posted reply."""
        end = self.end_of(start) or {}
        d = end.get("detail") or {}
        if isinstance(d.get("final_text"), str) and d["final_text"]:
            return d["final_text"]
        if isinstance(d.get("collected_text"), str) and d["collected_text"]:
            return d["collected_text"]
        return self.turn_text(end.get("turn"))

    def turn_text(self, turn: str | None) -> str:
        if not turn:
            return ""
        try:
            entry = self.cv.corpus.read([turn])[0]
        except Exception:                                 # noqa: BLE001
            return ""
        return " ".join(p.get("text") or "" for p in ((entry.get("body") or {}).get("parts") or ()))


class OracleRig(Rig):
    """The PYTHON ORACLE's rig, for tests that call `mentis.web.dispatch` themselves: a Python
    server and a writable Brain in this process, with `ScriptedExecution`. It proves nothing
    about native production dispatch (`Rig` does), and its HTTP door cannot start work:
    Python dispatch is retired there."""

    def __init__(self, runtime: str, *, root: Path, profile: dict) -> None:
        from http.server import ThreadingHTTPServer

        from mentis import owner_auth
        from mentis.web import _Handler, _State, fixture

        self.runtime, self.model, self.profile = runtime, None, profile
        self.live = False
        self.root = Path(root)
        corpus = self.root / "corpus"
        self.workspace = self.root / "workspace"
        self.workspace.mkdir(parents=True, exist_ok=True)
        self.who = fixture.build(str(corpus))["who"]
        self.owner = self.who["@brian"]
        svc_ref: dict = {}
        self.execution = ScriptedExecution(profile, svc_ref)
        handler = type("OracleHandler", (_Handler,), {})
        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), handler)
        self.base = f"http://127.0.0.1:{self.httpd.server_address[1]}"
        self.state = _State(str(corpus), str(self.workspace), answers_at=self.base,
                            execution=self.execution)
        handler.state = self.state
        svc_ref["svc"] = self.state.agents
        self.cv = self.state.cv
        self.credential = owner_auth.for_brain(str(corpus))
        self.owner_passphrase = None
        if not self.credential.configured():
            self.owner_passphrase = secrets.token_urlsafe(24)
            self.credential.set_passphrase(self.owner_passphrase)
            self.owner_token = None
        else:   # the suite's credential: a session from it, as conftest does
            self.owner_token, _ = self.credential.issue(kind="bearer", label="oracle rig")
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()
        if self.owner_token is None:
            self.owner_token = self.owner_login()

    def close(self) -> None:
        try:
            self.httpd.shutdown()
            self.httpd.server_close()
        finally:
            try:
                self.state.agents.close()
            finally:
                self.state.corpus.close()

    def conversation(self, name: str) -> str:
        return self.post("/api/conversations", {"name": name})["conversation"]

    def participant(self, cid: str, alias: str) -> str:
        pid = self.cv.create_participant(alias)
        self.cv.join(pid, cid, attributed_to=self.owner)
        return pid


class EndedBeforeLive(RuntimeError):
    """The work's run ended (or the work failed) before it was seen live."""

    def __init__(self, start: dict | None, end: dict | None):
        self.start, self.end = start, end
        end = end or {}
        super().__init__(f"ended before it was seen live: {end.get('act')} "
                         f"({(end.get('because') or '')[:200]})")


def fresh_root(base: str | None, label: str) -> Path:
    if base:
        p = Path(base) / f"{label}-{int(time.time() * 1000) % 10_000_000}"
        p.mkdir(parents=True, exist_ok=False)
        return p
    return Path(tempfile.mkdtemp(prefix=f"conf-{label}-"))
