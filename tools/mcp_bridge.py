"""Start Mentis's MCP bridge from the release the running server is serving.

    python -I mcp_bridge.py --session claude
    python -I mcp_bridge.py --session codex --server http://127.0.0.1:8760
    python -I mcp_bridge.py --session claude --participant @Builder-CLI --host WORKSTATION

WHY THIS EXISTS. Every agent CLI used to be registered with a command naming one
release directory (`releases/<sha12>`). A deploy changed the server and left every
registration pointing at old code: on 2026-10-27 Claude Code and Antigravity were
starting the bridge from a 13 Oct release against a 27 Oct server. This file names no
release. On each start it asks the server which commit it is running
(`GET /api/server`) and imports `mentis.worker` from that commit's release, so the
bridge an agent talks through is always the server's own code, with nothing to update
on deploy.

It is installed once, outside every release, at `%LOCALAPPDATA%\\Mentis\\Mark-IV\\
mcp_bridge.py`, and registered in each CLI by that path. It decides nothing about
authority: it starts the existing `mentis.worker.serve` in hand-started-session mode
(`session=<runtime>`), which asks the server for its grant and is shown exactly what
the server's door admits.

stdout is the MCP channel, so everything this file says goes to stderr.
"""

from __future__ import annotations

import argparse
import json
import os
import sys
import urllib.error
import urllib.request

DEFAULT_SERVER = "http://127.0.0.1:8760"
#: Set once a launcher has handed over to the running release's own launcher, so that one
#: does not hand over again.
HANDED_ENV = "MENTIS_BRIDGE_HANDED"
DEFAULT_HOME = os.path.join(os.environ.get("LOCALAPPDATA", os.path.expanduser("~")),
                            "Mentis", "Mark-IV")


def fail(message: str) -> int:
    print(f"mentis mcp bridge: {message}", file=sys.stderr, flush=True)
    return 1


def wrong_brain(info: dict, expected: str | None) -> str | None:
    """Why the server's Brain is not the one this bridge was started for, or None.

    ``expected`` is a corpus id, or a corpus path. A COPY KEEPS ITS ORIGINAL'S
    ID -- a test copy of the day-to-day Brain answers with production's id -- so
    an id says WHICH RECORD and a path says WHICH COPY. Name a test or rehearsal
    copy by its path: then only that path is accepted, and the original,
    holding the same id, is refused. A server too old to report its id is
    refused when an id was asked for, because the point of naming a Brain is
    that nothing connects to another one silently.
    """
    if not expected:
        return None
    held_id, held_path = info.get("corpus_id"), info.get("corpus")
    if expected == held_id:
        return None
    if held_path and os.path.normcase(os.path.abspath(expected)) == \
            os.path.normcase(os.path.abspath(str(held_path))):
        return None
    return (f"this bridge was started for Brain {expected!r}, but the server holds "
            f"{held_id or 'an unreported id'} at {held_path or 'an unreported path'}; "
            "refusing to connect to a different Brain")


def running_release(server: str, home: str, timeout: float = 10.0,
                    brain: str | None = None) -> tuple[str, str]:
    """(release directory, corpus path) of the server answering at ``server``."""
    req = urllib.request.Request(server.rstrip("/") + "/api/server",
                                 headers={"X-Mentis-Client": "1"})
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        info = json.load(resp)
    corpus = info.get("corpus")
    if not corpus:
        raise LookupError(f"the server at {server} did not say which Brain it holds")
    refused = wrong_brain(info, brain)
    if refused:
        raise LookupError(refused)
    # TWO KINDS OF RELEASE. An installed one (`mentis update`, `releases/<semver>+
    # <commit12>`) reports its own code root as `release.path`, and its `code.commit`
    # is usually None because it is no checkout. One published by `tools/release.py`
    # (`releases/<commit12>`, the day-to-day server on 2026-10-27) carries no
    # RELEASE.json, so `release` is None and the commit names the folder.
    installed = info.get("release") or {}
    code = info.get("code") or {}
    if installed.get("path"):
        release = str(installed["path"])
        named = f"{installed.get('version')} ({str(installed.get('commit') or '')[:12]})"
    elif code.get("root"):
        # A server running from a checkout (headless Mentis in development) says
        # where its code is; the bridge imports from exactly there.
        release = str(code["root"])
        named = f"checkout {release} ({str(code.get('commit') or '')[:12]})"
    else:
        commit = str((info.get("code") or {}).get("commit") or "")
        if len(commit) < 12:
            raise LookupError(f"the server at {server} did not say which release or commit it runs")
        release = os.path.join(home, "releases", commit[:12])
        named = commit[:12]
    if not os.path.isfile(os.path.join(release, "mentis", "worker.py")):
        raise LookupError(f"the server runs {named} but {release} holds no release")
    return release, str(corpus)


def accepted(serve, wanted: dict) -> dict:
    """The keyword arguments of `wanted` that this release's `serve` takes, set.

    A release from before WS-I has no `participant`, `host` or `outbox`: it is
    started exactly as before, as the shared session participant, and says so."""
    import inspect
    try:
        params = inspect.signature(serve).parameters
    except (TypeError, ValueError):
        return {}
    open_kw = any(p.kind is inspect.Parameter.VAR_KEYWORD for p in params.values())
    got = {k: v for k, v in wanted.items()
           if v is not None and (open_kw or k in params)}
    dropped = [k for k, v in wanted.items() if v is not None and k not in got]
    if dropped:
        print(f"mentis mcp bridge: this release does not take {', '.join(dropped)}; "
              "started without them", file=sys.stderr, flush=True)
    return got


def rust_bridge_of(release: str) -> str | None:
    """`bin/mentis-mcp[.exe]` beside the release's code, or what `MENTIS_MCP_BRIDGE` names
    (`python`: none). None means the Python bridge, as before M3."""
    named = os.environ.get("MENTIS_MCP_BRIDGE", "").strip()
    if named.lower() == "python":
        return None
    if named:
        return named if os.path.isfile(named) else None
    exe = "mentis-mcp.exe" if os.name == "nt" else "mentis-mcp"
    found = os.path.join(os.path.dirname(os.path.abspath(release)), "bin", exe)
    return found if os.path.isfile(found) else None


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--session", required=True,
                        help="the runtime this session runs on (claude, codex, antigravity, local, kimi, ...)")
    parser.add_argument("--server", default=os.environ.get("MENTIS_BRIDGE_SERVER", DEFAULT_SERVER))
    parser.add_argument("--home", default=DEFAULT_HOME, help="the install holding releases/")
    parser.add_argument("--brain", default=os.environ.get("MENTIS_BRIDGE_BRAIN") or None,
                        help="the Brain (corpus id or path) this session must reach; "
                             "the bridge refuses a server holding any other")
    # WHO THIS SESSION IS AND WHERE (WS-I). Default: the runtime's own Participant on
    # this host, `@<Runtime>-CLI-<HOST>`, created on first use.
    parser.add_argument("--participant", default=None,
                        help="the Participant this session is recorded as: an alias or an "
                             "ent- reference (default: one per runtime and host)")
    parser.add_argument("--host", default=None,
                        help="the host label written on every act (default: this machine's name)")
    parser.add_argument("--outbox", default=None,
                        help="where unanswered writes are kept to be sent again "
                             "(default: %%LOCALAPPDATA%%/Mentis/outbox)")
    args = parser.parse_args(argv)
    try:
        release, corpus = running_release(args.server, args.home, brain=args.brain)
    except (urllib.error.URLError, OSError) as exc:
        return fail(f"Mentis is not answering at {args.server} ({exc}); start it, then reconnect")
    except (LookupError, ValueError) as exc:
        return fail(str(exc))
    # THE INSTALLED COPY HANDS OVER TO THE RELEASE'S OWN LAUNCHER. The copy at
    # `%LOCALAPPDATA%\Mentis\Mark-IV\mcp_bridge.py` is installed once and every CLI is
    # registered by its path; on 2026-12-11 it was a 27 Oct copy that predated `--brain`,
    # `--participant`, `--host`, `--outbox` and the native bridge, because nothing ever
    # replaced it. Now, once it knows which release the server runs, it runs that release's
    # `tools/mcp_bridge.py` with the same arguments, so the launcher that starts the bridge
    # is always the server's own. The release's copy finds itself already handed to and
    # goes on below; a release that ships none is started by this copy, as before.
    own = os.path.join(release, "tools", "mcp_bridge.py")
    if (os.path.isfile(own) and not os.environ.get(HANDED_ENV)
            and os.path.normcase(os.path.abspath(own))
            != os.path.normcase(os.path.abspath(__file__))):
        import runpy
        os.environ[HANDED_ENV] = release
        sys.argv = [own, *(sys.argv[1:] if argv is None else argv)]
        try:
            runpy.run_path(own, run_name="__main__")
        except SystemExit as done:
            return int(done.code or 0) if not isinstance(done.code, str) else fail(done.code)
        return 0
    print(f"mentis mcp bridge: {os.path.basename(release)} for session {args.session!r}",
          file=sys.stderr, flush=True)
    import socket
    host = args.host or socket.gethostname()
    # THE RELEASE'S OWN RUST BRIDGE (M3, `mentis-mcp`) when it ships one: the same session
    # grant, file outbox and words as `mentis.worker.serve` (held byte for byte by
    # `crates/mentis-server/tests/mcp_bridge.rs`), with no Python behind the session.
    # `MENTIS_MCP_BRIDGE=python` keeps the Python bridge; a path names another binary.
    rust = rust_bridge_of(release)
    if rust:
        command = [rust, "--record", corpus, "--via", args.server, "--session", args.session,
                   "--host", host]
        if args.participant:
            command += ["--participant", args.participant]
        if args.outbox:
            command += ["--outbox", args.outbox]
        if os.name != "nt":
            os.execv(rust, command)          # this process becomes the bridge
        import subprocess
        return subprocess.call(command)      # stdin and stdout are the session's, inherited
    sys.path.insert(0, release)
    from mentis.worker import serve  # the release's own code, the server's commit

    wanted = {"participant": args.participant,
              "host": host,
              "outbox": args.outbox}
    serve(corpus, via=args.server, capability=None, permits=None, scratch=None,
          project=None, session=args.session, **accepted(serve, wanted))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
