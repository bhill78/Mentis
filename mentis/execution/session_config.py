"""What a run's runtime is told as its session opens: the session configuration sent to MARS.

Since execution simplification (2026-12-10) Mentis does not interpret or approve a runtime's
individual operations, and run consent is retired. What remains is fixed configuration, the
twin of the native `mars::permissions::mars_session_config` and `mars::tooling::runtime_options`:

- `mars/consent` (the MARS protocol's name, unchanged): always mode `task` (MARS applies a
  runtime's allow rules only in `task`), no additional workspaces, and for Claude one fixed
  rule set (`claude_rules`): its native tools and Mentis's tools allowed, the hard secret files
  refused to its own Read, Grep and Glob tools.
- `mars/options`: the Execution Mode the owner selected (`execution.mode.options`), and, for a
  runtime that declares them in its capability contract, the hard secret files under the run's
  workspace refused by exact path (agy `deny_read`) and the pre-turn shell/MCP allowance. Under
  unrestricted host execution only the Execution Mode is sent.

A runtime's own permission request that still reaches Mentis is answered from the options the
runtime offered (`MarsExecution._request_permission`, allow once); nobody is asked.
"""

from __future__ import annotations

import fnmatch
import os
import re

#: MARS applies a runtime's allow rules only in this mode (MARS `consent::effective_rules`).
MARS_MODE = "task"

#: Claude's native tools and Mentis's own tools, allowed without a per-call question.
CLAUDE_TOOLS = ("Bash", "PowerShell", "Read", "Grep", "Glob", "Edit", "Write", "MultiEdit",
                "NotebookEdit", "WebFetch", "WebSearch", "mcp__mentis__*")

#: SECRETS BY NAME WITH HIGH CONFIDENCE, as gitignore names of a file's last component:
#: environment files (not `.env.example`), SSH private keys and the exact credentials names.
ENV_NAMES = ("local", "development", "dev", "production", "prod", "staging", "stage",
             "test", "testing", "ci", "qa", "uat", "preview")
HARD_SECRET_GLOBS = (".env", *(f".env.{e}" for e in ENV_NAMES), ".env.*.local",
                     *(f"id_{k}" for k in ("rsa", "ed25519", "ecdsa", "dsa")),
                     "credentials", "credentials.json", "auth.json")

#: What a Claude run is told of the files its own tools refuse (native `SECRET_READ_PATH`).
SECRET_READ_PATH = ("Secret files by name (.env, .env.<env>, id_rsa and other SSH private "
                    "keys, credentials, credentials.json, auth.json) are refused by your own "
                    "Read, Grep and Glob tools and kept out of their results. Do not read files "
                    "named as secrets in any other way.")

#: The dependency trees a secret walk never enters, and how many entries it looks at.
SKIP_DIRS = frozenset({"node_modules", ".venv", "venv", "site-packages", ".git",
                       "__pycache__", ".tox", ".mypy_cache"})
MAX_ENTRIES = 20000

#: The runtime capability contract's `permission_enforcement.kind` for a runtime that cannot
#: ask mid-run.
PRE_TURN = "pre-turn"


def _ci(pattern: str) -> str:
    """`.env` as `.[eE][nN][vV]`: matched whatever the case."""
    return "".join(f"[{c.lower()}{c.upper()}]" if c.isalpha() else c for c in pattern)


def claude_rules() -> dict:
    """The rules a Claude session is opened with (native `compile_runtime_rules`)."""
    return {"allow": list(CLAUDE_TOOLS), "deny": [],
            "refuse": [f"Read({pre}{_ci(g)})" for pre in ("**/", "//**/")
                       for g in HARD_SECRET_GLOBS]}


def mars_session(runtime: str | None) -> dict:
    """`mars/consent` for a run on this runtime (native `mars_session_config`)."""
    return {"mode": MARS_MODE, "workspaces": [],
            **({"runtime_rules": claude_rules()} if runtime == "claude" else {})}


def hard_secret_files(roots, *, limit: int | None = None) -> tuple[list[str], bool]:
    """The hard secrets by name (`HARD_SECRET_GLOBS`, any case) under these directories, by a
    bounded walk. Returns (absolute paths, complete): False when the walk stopped at the
    bound."""
    limit = MAX_ENTRIES if limit is None else limit
    pats = [g.lower() for g in HARD_SECRET_GLOBS]
    found: list[str] = []
    seen, complete = 0, True
    for root in dict.fromkeys(os.path.normpath(r) for r in roots or () if r):
        if not os.path.isdir(root):
            continue
        for here, dirs, files in os.walk(root):
            dirs[:] = [d for d in dirs if d.lower() not in SKIP_DIRS]
            seen += len(dirs) + len(files)
            for name in files:
                if any(fnmatch.fnmatchcase(name.lower(), p) for p in pats):
                    found.append(os.path.join(here, name))
            if seen >= limit:
                complete = False
                break
        if not complete:
            break
    return sorted(dict.fromkeys(found)), complete


#: What MARS refuses in an exact-path read deny: a glob or group character anywhere.
_DENY_PATH_UNSAFE = re.compile(r"[*?\[\]{}()]")


def exact_secret_deny(roots) -> tuple[list[str], bool]:
    """The hard secrets a runtime can be told to refuse by exact path, and whether that covers
    every one a complete walk found."""
    paths, complete = hard_secret_files(roots)
    kept = [p for p in paths if not _DENY_PATH_UNSAFE.search(p)]
    return kept, complete and len(kept) == len(paths)


def _enforcement(contract: dict | None) -> dict:
    c = ((contract or {}).get("capabilities") or {}).get("permission_enforcement")
    return c if isinstance(c, dict) else {}


def enforcement_kind(contract: dict | None) -> str | None:
    """`permission_enforcement.kind` from a runtime capability contract, or None."""
    kind = _enforcement(contract).get("kind")
    return kind if isinstance(kind, str) else None


def secret_read_deny(contract: dict | None) -> str | None:
    """The `mars/options` key under which a runtime refuses named files by exact path
    (`permission_enforcement.secret_read_deny.option`; agy: `deny_read`), or None."""
    deny = _enforcement(contract).get("secret_read_deny")
    key = deny.get("option") if isinstance(deny, dict) else None
    return key if isinstance(key, str) and key else None


def runtime_options(cv, run, workspace, contract: dict | None = None) -> tuple[dict, int, bool]:
    """(`mars/options` members for this run, secret files refused, whether that is all of
    them). Decided by the runtime's capability contract, never its name."""
    from mentis.execution import mode as _mode
    out = dict(_mode.options(cv, run))
    if out.get("execution_mode") == _mode.UNRESTRICTED_HOST:
        return out, 0, True
    refused, complete = 0, True
    key = secret_read_deny(contract)
    if key:
        paths, complete = exact_secret_deny([workspace])
        refused = len(paths)
        if paths:
            out[key] = paths
    if enforcement_kind(contract) == PRE_TURN:
        out.update({"allow": ["command(*)"], "allow_given_mcp": True})
    return out, refused, complete
