"""Two environments, immutable releases, one way to say what is served.

    python tools/env/mentis_env.py status                       what each environment ACTUALLY serves
    python tools/env/mentis_env.py build --commit C --describe "plain words" [--node-from linux-x86_64=DIR]...
    python tools/env/mentis_env.py releases | verify ID
    python tools/env/mentis_env.py deploy test ID                candidate -> TEST
    python tools/env/mentis_env.py record ID review|browser|owner --result pass|fail --by WHO --evidence TEXT
    python tools/env/mentis_env.py record ID tests --result pass|fail --by WHO --evidence TEXT
    python tools/env/mentis_env.py production ID --owner-approved "the owner's words"  THE WHOLE LIFECYCLE
    python tools/env/mentis_env.py promote ID --owner-approved "the owner's words"     promotion alone, same checks
    python tools/env/mentis_env.py lifecycle ID                  the eight conditions, from evidence
    python tools/env/mentis_env.py build-binaries --component mars|front --commit C
    python tools/env/mentis_env.py rollback ENV [--owner-approved "..."]
    python tools/env/mentis_env.py start ENV | stop ENV
    python tools/env/mentis_env.py snapshot --owner-authorized "the owner's words"     production data -> TEST, once

    Build -> TEST -> Accept -> DAY-TO-DAY.

WHAT A RELEASE IS. One folder, `<root>/releases/<id>/`, never changed after it is made:

    code/                     `git archive` of one commit; `code/BUILD.json` makes the server
                              itself report the release (mentis/web/identity.py)
    code/apps/fluid-web/dist  the interface, built from that commit (or adopted bytes, said so)
    bin/                      mentis-launch.exe, mentis-server.exe, mars.exe, with provenance
    route-table.json
    RELEASE.json              the identity: commit, each component's digest, Brain schema, every
                              file's sha256

Promotion starts DAY-TO-DAY from the SAME folder TEST ran: nothing is rebuilt. Rollback starts
the environment's previous release folder: nothing is reconstructed and Git is not touched.

WHAT IS SERVED IS OBSERVED, NOT REMEMBERED. `status` asks each running server what it is
(`/api/server`, `/build-identity.json`, the page it serves), hashes what its processes run
from, and names the release whose components match BY CONTENT. A checkout's HEAD is never
the answer. `serving.json` only records what a deploy verified; status says when the two
disagree.

DATA IS NOT SOFTWARE. Nothing here but `snapshot` writes a Brain, and `snapshot` refuses when
TEST already has one: refreshing TEST's data is the owner's separate decision.

PRODUCTION IS GATED. Any change to an environment whose role is `production` needs
`--owner-approved`, and `promote` also needs the release to have been served and verified in
a `test` environment with review, tests, browser and owner acceptance recorded as passed,
every source commit on its REMOTE main, and every artifact shown to be built from its commit
("the deployment contract", below). A promotion never interrupts a run.

Exit: 0 done, 2 refused (nothing changed), 1 failed (said what state it left).
"""

from __future__ import annotations

import argparse
import hashlib
import io
import json
import os
import pathlib
import re
import shutil
import sqlite3
import tomllib
import stat
import subprocess
import sys
import tarfile
import time
import urllib.error
import urllib.request

HERE = pathlib.Path(__file__).resolve().parent
REPO = HERE.parents[1]
GATES = ("review", "tests", "browser", "owner")
ENVIRONMENT_LOCAL_PATH_SETTINGS = frozenset({
    # These values must point at each environment's own state, so their literal values
    # cannot match. Their presence is still part of the accepted launch contract.
    "MARS_DATA_DIR",
    "MARS_RESUME_KEY_FILE",
    "MENTIS_PROTECTED_PATHS",
    "MENTIS_SOURCE_BINDINGS",
    "MENTIS_SOURCE_CACHE",
    # Each environment's own node-only listener (its own port): environment-local like its
    # state, so its presence is compared and its value is not (distributed execution, 2026-12-06).
    "MENTIS_NODE_LISTEN",
})
# These settings are meaningful by their presence as well as their local value
# (MENTIS_PROTECTED_PATHS is inert and kept only for launch parity: see PATH_LIST_SETTINGS). MARS
# data paths are intentionally explicit in TEST and implicit in the desktop environment, so only
# their literal values are local; requiring both environments to spell them would be false parity.
ENVIRONMENT_LOCAL_PRESENCE_SETTINGS = frozenset({
    "MENTIS_PROTECTED_PATHS",
    "MENTIS_SOURCE_BINDINGS",
    "MENTIS_SOURCE_CACHE",
    # Each environment's own node-only listener (its own port): environment-local like its
    # state, so its presence is compared and its value is not (distributed execution, 2026-12-06).
    "MENTIS_NODE_LISTEN",
})
ENVIRONMENT_LOCAL_PATH = "<environment-local>"
# Isolation fails safe the other way round: every env value that is one absolute path is taken to
# be a place an environment keeps state in, whatever its name, except these. Each names a program
# that environments run and never write, so two of them may give the same setting the same path.
SHARED_EXECUTABLE_SETTINGS = frozenset({"MENTIS_CAPABILITY_HOST"})
SCHEMA = ("import json,sys\nsys.path.insert(0, sys.argv[1])\n"
          "from mentis.spine import migrations as m\nms = m.migrations()\n"
          "print(json.dumps({'schema_target': m.target(), 'migrations': [x.id for x in ms],"
          "'min_reader_after': max(x.min_reader for x in ms)}))\n")


class Refused(Exception):
    """Nothing was changed."""


class Failed(Exception):
    """Something was changed and did not finish; the words say what is left."""


# -- the search index and permanent deletion ----------------------------------------
#
# OWNER, 2026-11-30 (release-blocking): from `0004-entry-fts` until `0006-entry-fts-upkeep`
# permanently deleted words stayed in the database file. A serving release never exposes 0004
# or 0005 without 0006: such a release is not built, deployed, promoted, rolled back to or
# started, and no release goes onto a Brain left at 0004/0005 unless it brings 0006. The Linux
# tool (`tools/linux/mentis_linux.py`) uses these same rules.

FTS_MIGRATIONS = ("0004-entry-fts", "0005-entry-fts-plan")
FTS_UPKEEP = "0006-entry-fts-upkeep"
#: the Brain schema versions that hold the index without its upkeep, and the one that has it
FTS_UNREPAIRED_VERSIONS = (4, 5)
FTS_UPKEEP_VERSION = 6


def release_exposes_unrepaired_index(migrations) -> str | None:
    """Why a release declaring these migrations may never serve, or None."""
    got = set(migrations or ())
    if got & set(FTS_MIGRATIONS) and FTS_UPKEEP not in got:
        return (f"it declares {', '.join(sorted(got & set(FTS_MIGRATIONS)))} without "
                f"{FTS_UPKEEP}: under it permanently deleted words stay in the database "
                f"file, so no release like it is ever served (merge {FTS_UPKEEP} and build "
                f"from that commit)")
    return None


def brain_erasure_findings(migrations, plan: dict | None, applying: bool,
                           accept_incomplete: str | None = None) -> list[str]:
    """What stops a release declaring `migrations` from serving a Brain whose
    `mentis.migrate --plan` is `plan`, applying its pending migrations when `applying`.
    `accept_incomplete` (the owner's words) admits only the last case: going back to a release
    that predates the erasure fix, on a Brain that is repaired."""
    why = release_exposes_unrepaired_index(migrations)
    if why:
        return [why]
    plan = plan or {}
    at = plan.get("from_version")
    if not isinstance(at, int):
        return []
    after = plan.get("to_version") if applying and plan.get("migrations") else at
    if after in FTS_UNREPAIRED_VERSIONS:
        return [f"the Brain is at schema version {at} ({', '.join(FTS_MIGRATIONS)[:60]} without "
                f"{FTS_UPKEEP}) and this switch would leave it there: only a release that brings "
                f"{FTS_UPKEEP} may serve it, applying it with the switch; then run `python -m "
                f"mentis.brain remediate-erasure <brain>` with the server stopped"]
    if (after or 0) >= FTS_UPKEEP_VERSION and migrations and FTS_UPKEEP not in set(migrations)             and not (accept_incomplete or "").strip():
        return [f"the Brain has the search index ({FTS_MIGRATIONS[0]}) and this release predates "
                f"{FTS_UPKEEP}: while it serves, a permanent deletion would leave the erased words "
                f"in the database file. Fix forward; going back anyway needs "
                f"--accept-incomplete-erasure \"why\", and `remediate-erasure` afterwards"]
    return []


def declared_migrations(manifest: dict) -> list:
    """The migrations a release's manifest declares. A manifest from before they were listed
    says only its schema target: the list that target implies, as far as these rules read it."""
    listed = ((manifest.get("components") or {}).get("backend") or {}).get("migrations")
    if listed:
        return listed
    target = (manifest.get("migration") or {}).get("schema_target") or 0
    named = {1: "0001-adopt", 4: FTS_MIGRATIONS[0], 5: FTS_MIGRATIONS[1], 6: FTS_UPKEEP}
    return [name for version, name in named.items() if target >= version]


def release_migrations(cfg: "Config", rid: str) -> list:
    """The migrations release `rid` declares, from its manifest."""
    return declared_migrations(cfg.release(rid))


# -- small things -------------------------------------------------------------------

def now() -> str:
    return time.strftime("%Y-%m-%d %H:%M:%S")


def sha_file(path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


#: The Visual C++ runtime's DLLs. A clean Windows may have none of them, and nothing Mentis
#: installs puts one there, so a shipped binary imports none (it is built with a static CRT).
VC_RUNTIME_DLL = re.compile(r"(?i)^(vcruntime|msvcp|concrt|vccorlib).*\.dll$")


def pe_imports(path) -> "list[str] | None":
    """The DLLs a Windows executable names in its import and delay-import tables, or None for a
    file that is not a PE image."""
    data = pathlib.Path(path).read_bytes()

    def number(at: int, size: int = 4) -> int:
        if at < 0 or at + size > len(data):
            raise Refused(f"{path} is a Windows executable this tool cannot read (offset {at})")
        return int.from_bytes(data[at:at + size], "little")

    if data[:2] != b"MZ":
        return None
    pe = number(0x3C)
    if data[pe:pe + 4] != b"PE\0\0":
        return None
    optional = pe + 24
    directories = optional + (112 if number(optional, 2) == 0x20B else 96)
    first_section = optional + number(pe + 20, 2)
    sections = [tuple(number(first_section + 40 * i + at) for at in (12, 8, 16, 20))
                for i in range(number(pe + 6, 2))]

    def offset(rva: int) -> int:
        for address, size, raw_size, raw in sections:
            if address <= rva < address + max(size, raw_size):
                return raw + rva - address
        raise Refused(f"{path} is a Windows executable this tool cannot read (address {rva:#x})")

    names = []
    # (data directory, size of one descriptor, where in it the DLL's name is)
    for directory, entry_size, name_at in ((1, 20, 12), (13, 32, 4)):
        if directory >= number(directories - 4) or not number(directories + 8 * directory):
            continue
        entry = offset(number(directories + 8 * directory))
        while number(entry + name_at):
            start = offset(number(entry + name_at))
            names.append(data[start:data.find(b"\0", start)].decode("ascii", "replace"))
            entry += entry_size
    return names


def vc_runtime_imports(path) -> list:
    return sorted(name for name in pe_imports(path) or () if VC_RUNTIME_DLL.match(name))


def tree_files(top: pathlib.Path, only=None) -> dict:
    """{posix relative path: sha256} of every file under top (never __pycache__)."""
    out = {}
    for p in sorted(top.rglob("*")):
        if p.is_file() and "__pycache__" not in p.parts:
            rel = p.relative_to(top).as_posix()
            if only is None or only(rel):
                out[rel] = sha_file(p)
    return out


def digest_of(files: dict) -> str:
    h = hashlib.sha256()
    for rel in sorted(files):
        h.update(f"{rel}\0{files[rel]}\n".encode("utf-8"))
    return h.hexdigest()


def backend_digest(code: pathlib.Path) -> str:
    """The server's own code by content: mentis/**/*.py, identity.py's CODE_SCOPE."""
    return digest_of(tree_files(code / "mentis", only=lambda r: r.endswith(".py")))


def dist_digest(dist: pathlib.Path) -> str:
    return digest_of(tree_files(dist))


def read_json(path, default=None):
    try:
        return json.loads(pathlib.Path(path).read_text("utf-8-sig"))
    except (OSError, ValueError):
        return default


def write_json(path, doc) -> None:
    path = pathlib.Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(path.name + ".tmp")
    tmp.write_text(json.dumps(doc, indent=1), "utf-8")
    os.replace(tmp, path)


def run(args, cwd=None, env=None, check=True, timeout=None) -> subprocess.CompletedProcess:
    r = subprocess.run([str(a) for a in args], cwd=cwd, env=env, text=True, capture_output=True,
                       encoding="utf-8", errors="replace", timeout=timeout)
    if check and r.returncode != 0:
        raise Failed(f"{' '.join(str(a) for a in args[:4])} ... exit {r.returncode}: "
                     f"{(r.stderr or r.stdout).strip()[-1500:]}")
    return r


def ps(script: str, check=True, timeout=None) -> str:
    r = run(["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", script], check=check,
            timeout=timeout)
    return r.stdout.strip()


#: How long asking Windows what a process is may take (`process_facts`). It answers in about a
#: second; this is the bound, so that nothing which depends on the answer waits without one.
IDENTITY_CHECK_TIMEOUT_S = 20.0


def http(url: str, timeout=15.0) -> bytes:
    req = urllib.request.Request(url, headers={"X-Mentis-Client": "1"})
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return resp.read()


def write_door_env(env: dict) -> dict:
    """What a process that writes or backs up `env`'s Brain from outside its server needs
    in its environment, when that environment's front holds the one writer
    (`MENTIS_WRITE_DOOR=rust`; `docs/rust/contracts/write-door.md`): the door's address and the
    boot secret, from the run directory's `launch.json`, once the door itself has answered. Then
    `Store` writes through the door, and a backup (`mentis.brain backup`) is the writer's stepped
    copy, which holds no snapshot across the copy. `{}` when the front isn't up or has no door:
    Python's local `Store`, as before."""
    launch = read_json(pathlib.Path(env["run_dir"]) / "launch.json") or {}
    port, secret = launch.get("public_port"), launch.get("secret")
    if not port or not secret:
        return {}
    host = launch.get("public_host") or "127.0.0.1"
    if host in ("0.0.0.0", "::", "[::]", "localhost"):
        host = "127.0.0.1"
    req = urllib.request.Request(f"http://{host}:{port}/private/write", data=b"", method="POST",
                                 headers={"X-Mentis-Boot-Secret": secret})
    try:
        with urllib.request.urlopen(req, timeout=5) as r:
            if r.status != 200:
                return {}
    except (OSError, urllib.error.URLError, ValueError):
        return {}
    return {"MENTIS_WRITE_DOOR": "rust", "MENTIS_WRITE_DOOR_AT": f"{host}:{port}",
            "MENTIS_BOOT_SECRET": secret}


def http_json(url: str, timeout=15.0):
    return json.loads(http(url, timeout).decode("utf-8"))


#: The addresses whose listener on a port clashes with an environment's server, which binds the
#: loopback: the loopback itself and the wildcards. A listener on another address only shares the
#: number (fleet recovery 2026-12-07: `tailscale serve` holds TEST's 8780 on the tailnet address,
#: and taking the first listener of any address made TEST's front unrecognisable, so a deploy was
#: refused as "serving something no recorded release matches").
CLASHING_ADDRESSES = ("127.0.0.1", "0.0.0.0", "::1", "::")


def port_owner(port: int):
    addrs = ",".join(f"'{a}'" for a in CLASHING_ADDRESSES)
    out = ps(f"(Get-NetTCPConnection -LocalPort {int(port)} -State Listen -ErrorAction "
             f"SilentlyContinue | Where-Object {{ @({addrs}) -contains $_.LocalAddress }} | "
             f"Select-Object -First 1).OwningProcess", check=False)
    return int(out) if out.isdigit() else None


def process_facts(pid: int) -> dict | None:
    out = ps(f"$p = Get-CimInstance Win32_Process -Filter 'ProcessId={int(pid)}'; if ($p) {{ "
             f"$g = Get-Process -Id {int(pid)}; @{{ pid = $p.ProcessId; parent = $p.ParentProcessId; "
             f"exe = $p.ExecutablePath; start_time = [string]$g.StartTime.ToFileTimeUtc() }} | "
             f"ConvertTo-Json -Compress }}", check=False, timeout=IDENTITY_CHECK_TIMEOUT_S)
    return json.loads(out) if out.startswith("{") else None


def children(pid: int) -> list[dict]:
    out = ps(f"@(Get-CimInstance Win32_Process -Filter 'ParentProcessId={int(pid)}' | ForEach-Object "
             f"{{ @{{ pid = $_.ProcessId; exe = $_.ExecutablePath; name = $_.Name }} }}) | "
             f"ConvertTo-Json -Compress", check=False)
    if not out:
        return []
    got = json.loads(out)
    return got if isinstance(got, list) else [got]


# -- configuration ------------------------------------------------------------------

#: What production IS on this machine, whatever a configuration file calls it. An environment
#: that touches any of these must have the role `production`, so no file can relabel
#: DAY-TO-DAY as a test environment and get the ungated commands.
PRODUCTION_PORTS = (8760, 18760)
#: characters that would change the meaning of a generated cmd or PowerShell line
UNSAFE_IN_PATH = set('%"\'&^`$;|<>\n\r')
#: env settings that hold SEVERAL absolute paths joined by `;` (Windows). Each path is checked for
#: safety and form; the joining `;` sits inside the generated `set "NAME=..."` line's quotes.
#: MENTIS_PROTECTED_PATHS IS INERT SINCE 2026-12-11: it named the protected roots of the retired run
#: consent (`consent.rs` / `operations.protected_roots`, both deleted) and no code reads it now. It
#: stays in the launch contract only because DAY-TO-DAY's current launch carries it and launch
#: parity compares it; drop it here, in environments.json and in the tests when DAY-TO-DAY is next
#: promoted. Its paths name another environment's Brain, so they never make an environment
#: production and are not counted as shared state.
PATH_LIST_SETTINGS = ("MENTIS_PROTECTED_PATHS",)


def path_list_problem(value: str) -> str | None:
    """Why a `;`-joined path list is not safe or not a list of absolute paths, or None."""
    parts = value.split(";")
    if any(not p for p in parts):
        return "an empty entry"
    for p in parts:
        if UNSAFE_IN_PATH & set(p):
            return f"{p!r} holds a character that is not safe in a generated command line"
        if not os.path.isabs(p) or any(c.isspace() for c in p):
            return f"{p!r} is not one absolute path without spaces"
    return None


def production_roots() -> list[str]:
    local = os.environ.get("LOCALAPPDATA") or os.path.join(os.path.expanduser("~"), "AppData", "Local")
    return [os.path.normcase(os.path.abspath(os.path.join(local, "Mentis"))),
            os.path.normcase(os.path.abspath(os.path.join(local, "mars")))]


def _under(path: str, root: str) -> bool:
    p = os.path.normcase(os.path.abspath(path))
    return p == root or p.startswith(root + os.sep)


class Config:
    def __init__(self, path: pathlib.Path):
        doc = read_json(path)
        if not doc or doc.get("format") != 1:
            raise Refused(f"{path} is not an environments file this tool reads")
        self.path = path
        self.root = pathlib.Path(doc["root"])
        self.python = doc["python"]
        self.mars_local_python = doc.get("mars_local_python")
        self.envs = doc["environments"]
        self.repo = pathlib.Path(doc.get("repo") or REPO)
        #: the repositories a production release's commits must be on the remote main of
        said = doc.get("sources") or {}
        self.sources = {"mentis": {"repo": str(self.repo), "remote": "origin", "branch": "main",
                                   **(said.get("mentis") or {})}}
        if said.get("mars"):
            self.sources["mars"] = {"remote": "origin", "branch": "main", **said["mars"]}
        #: a rehearsal's own state beside the real releases: same artifacts, separate records
        self._releases = pathlib.Path(doc["releases"]) if doc.get("releases") else None
        #: who has accepted which commits (tools/env/acceptance.py); None: no gate configured
        #: (Mentis's own review verdicts count from the Brain of the environment `mentis_reviews`
        #: names: resolved here as the gate's hook resolves it)
        self.acceptance_doc = _acceptance_module().resolve_section(doc)
        #: per-tree test qualification (opsmech item 4, owner section 8); None: no gate configured
        self.qualification_doc = doc.get("qualification")
        #: machine limits: disk floors, how many backups each environment keeps
        self.resources = doc.get("resources") or {}
        self._validate()

    def _validate(self) -> None:
        for value in (str(self.root), str(self.python), str(self.releases), str(self.repo),
                      str(self.mars_local_python or ""),
                      *(str(v) for src in self.sources.values() for v in src.values()),
                      *(str((self.acceptance_doc or {}).get(k) or "") for k in ("verdicts", "overrides")),
                      str((self.qualification_doc or {}).get("records") or "")):
            if UNSAFE_IN_PATH & set(value):
                raise Refused(f"{self.path}: {value!r} is not safe in a generated command line")
        for value in (str(self.root), str(self.releases)):
            if any(_under(value, root) for root in production_roots()):
                raise Refused(f"{self.path}: {value} is inside DAY-TO-DAY's own folders; this tool's "
                              f"state and releases live outside them")
        for name, e in self.envs.items():
            for key in ("port", "private_port"):
                port = e.get(key)
                if type(port) is not int or not 1 <= port <= 65535:
                    raise Refused(f"{self.path}: {name}.{key} is not a port number (an integer): {port!r}")
            if not re.fullmatch(r"[a-z0-9][a-z0-9-]{0,30}", name):
                raise Refused(f"{self.path}: environment name {name!r} is not lower-case letters, digits and -")
            for var in list(e.get("env") or {}) + list(e.get("unset") or []):
                if not re.fullmatch(r"[A-Z][A-Z0-9_]{0,60}", str(var)):
                    raise Refused(f"{self.path}: {name}: {var!r} is not an environment variable name")
            if UNSAFE_IN_PATH & set(str(e.get("label", ""))) or not str(e.get("label", "")).strip():
                raise Refused(f"{self.path}: {name}: its label is empty or not safe to write")
        roles = [e.get("role") for e in self.envs.values()]
        if roles.count("production") != 1 or "test" not in roles or set(roles) - {"production", "test"}:
            raise Refused(f"{self.path}: exactly one environment is `production` and the rest are `test`")
        seen: dict[str, list] = {}        # path or port -> every (environment, setting) that has it
        for name, e in self.envs.items():
            paths = {k: e.get(k) for k in ("brain", "workspace", "run_dir", "mars_data", "backends",
                                           "start_script")}
            # an env value is a place when it is one absolute path, under any name; flags
            # ("rust"), lists and command lines are settings two environments may share
            # (owner-approved 2026-12-03: DAY-TO-DAY needs the same cutover flags TEST accepted
            # the release with). The comparison of launch settings names its local paths instead.
            for k in PATH_LIST_SETTINGS:
                v = (e.get("env") or {}).get(k)
                if isinstance(v, str) and ";" in v:
                    why = path_list_problem(v)
                    if why:
                        raise Refused(f"{self.path}: {name}.env.{k} is a ';'-joined list of paths: {why}")
                elif isinstance(v, str) and v and UNSAFE_IN_PATH & set(v):
                    raise Refused(f"{self.path}: {name}.env.{k} holds a character that is not safe in "
                                  f"a generated command line: {v!r}")
            paths.update({f"env.{k}": v for k, v in (e.get("env") or {}).items()
                          if isinstance(v, str) and os.path.isabs(v) and not any(c.isspace() for c in v)
                          and k not in PATH_LIST_SETTINGS})
            paths["its state folder"] = str(self.state(name))
            for key, value in paths.items():
                if value and UNSAFE_IN_PATH & set(str(value)):
                    raise Refused(f"{self.path}: {name}.{key} holds a character that is not safe in a "
                                  f"generated command line: {value!r}")
            touches = (e["port"] in PRODUCTION_PORTS or e["private_port"] in PRODUCTION_PORTS or any(
                _under(str(v), root) for v in paths.values() if v for root in production_roots()))
            if touches and e["role"] != "production":
                raise Refused(f"{self.path}: {name} uses DAY-TO-DAY's ports or folders, so it is "
                              f"production whatever this file calls it; nothing was done")
            if e["role"] != "production":
                if e.get("agents") and not e.get("mars_data"):
                    raise Refused(f"{self.path}: {name} has agents on but no MARS data folder of its own")
            # every path an environment writes to, or keeps state in, is its alone
            for key, value in paths.items():
                if value:
                    k = os.path.normcase(os.path.abspath(str(value)))
                    program = key.removeprefix("env.") in SHARED_EXECUTABLE_SETTINGS
                    for owner, held in seen.get(k, ()):
                        if owner != name and not (program and held == key):
                            raise Refused(f"{self.path}: {name} and {owner} share {value} ({key})")
                    for other, holders in seen.items():
                        if other == k or other.isdigit() or not (_under(k, other) or _under(other, k)):
                            continue
                        for owner, _held in holders:
                            if owner != name:
                                raise Refused(f"{self.path}: {name}.{key} ({value}) and a path of "
                                              f"{owner} ({other}) are inside one another")
                    seen.setdefault(k, []).append((name, key))
            for port in (e["port"], e["private_port"]):
                for owner, _held in seen.get(str(port), ()):
                    if owner != name:
                        raise Refused(f"{self.path}: {name} and {owner} share port {port}")
                seen.setdefault(str(port), []).append((name, "port"))

    def env(self, name: str) -> dict:
        if name not in self.envs:
            raise Refused(f"no environment {name!r}: {', '.join(self.envs)}")
        return {**self.envs[name], "name": name}

    def state(self, name: str) -> pathlib.Path:
        return self.root / name

    @property
    def releases(self) -> pathlib.Path:
        return self._releases or self.root / "releases"

    def release_dir(self, rid: str) -> pathlib.Path:
        return self.releases / rid

    def release(self, rid: str) -> dict:
        doc = read_json(self.release_dir(rid) / "RELEASE.json")
        if not doc:
            raise Refused(f"no release {rid!r} under {self.releases}")
        return doc

    def all_releases(self) -> list[dict]:
        out = []
        if self.releases.is_dir():
            for d in sorted(self.releases.iterdir()):
                doc = read_json(d / "RELEASE.json")
                if doc and doc.get("id") == d.name:
                    out.append(doc)
        return sorted(out, key=lambda r: r["created_at"])

    def index(self) -> dict:
        """{release id: sha256 of its RELEASE.json}, kept OUTSIDE every release folder, so a
        manifest edited inside one no longer matches what was recorded when it was built."""
        return read_json(self.releases / "INDEX.json", {})

    def serving(self, name: str) -> dict:
        return read_json(self.state(name) / "serving.json", {"environment": name, "current": None,
                                                              "history": []})

    def acceptance(self, rid: str) -> dict:
        return read_json(self.root / "acceptance" / f"{rid}.json",
                         {"release": rid, "served_in": [], "records": []})

    def save_acceptance(self, rid: str, doc: dict) -> None:
        write_json(self.root / "acceptance" / f"{rid}.json", doc)


def gates_standing(acc: dict) -> dict:
    """`gate_state`, except that a pass recorded before TEST first verified the release is not
    a pass: it was said about something TEST had not run."""
    out = gate_state(acc)
    verified = [s for s in acc.get("served_in", []) if s["role"] == "test" and s.get("verified")]
    for gate, result in out.items():
        if result == "pass":
            last = [r for r in acc["records"] if r["gate"] == gate][-1]
            if not verified or last["at"] < verified[0]["at"]:
                out[gate] = "recorded before TEST verified the release"
    return out


def gate_state(acc: dict) -> dict:
    """The LATEST record of each gate decides it; none recorded is `missing`, never passed."""
    out = {}
    for gate in GATES:
        recs = [r for r in acc.get("records", []) if r["gate"] == gate]
        out[gate] = recs[-1]["result"] if recs else "missing"
    return out


_PACKAGES = r"""
import hashlib, importlib.metadata as md, json, os, sys
def sha(path):
    h = hashlib.sha256()
    with open(path, 'rb') as f:
        for chunk in iter(lambda: f.read(1 << 20), b''):
            h.update(chunk)
    return h.hexdigest()
def binaries(top):
    return {n: sha(os.path.join(top, n)) for n in sorted(os.listdir(top))
            if n.lower().endswith(('.exe', '.dll', '.pyd'))}
out = {'version': sys.version, 'executable': sha(sys.executable),
       'base': binaries(getattr(sys, 'base_prefix', sys.prefix)), 'dists': {}}
dlls = os.path.join(getattr(sys, 'base_prefix', sys.prefix), 'DLLs')
if os.path.isdir(dlls):
    out['dlls'] = binaries(dlls)
for d in md.distributions():
    files = {}
    for f in d.files or ():
        if '__pycache__' in f.parts or f.suffix == '.pyc':
            continue
        p = d.locate_file(f)
        try:
            files[str(f).replace(os.sep, '/')] = sha(p)
        except OSError:
            files[str(f).replace(os.sep, '/')] = None
    out['dists'][f"{d.metadata['Name']}=={d.version}"] = files
print(hashlib.sha256(json.dumps(out, sort_keys=True).encode('utf-8')).hexdigest())
"""

_PACKAGES_SEEN: dict = {}


def packages_digest(python: str) -> str:
    """The shared interpreter and what is installed in it, BY CONTENT: the configured
    executable, the base interpreter's binaries, and every file each installed distribution
    lists (not its RECORD's word for them; compiled caches left out). A release is only the
    tested thing while this is what it was tested with. Read once per run of this tool."""
    if python not in _PACKAGES_SEEN:
        _PACKAGES_SEEN[python] = run([python, "-I", "-c", _PACKAGES], timeout=600).stdout.strip()
    return _PACKAGES_SEEN[python]


def expected_packages(cfg: "Config", rid: str):
    """The runtime digest release `rid` must run on: what TEST verified it with, else what it
    was built with. None when neither was ever recorded."""
    verified = [s for s in cfg.acceptance(rid).get("served_in", [])
                if s["role"] == "test" and s.get("verified") and s.get("python_packages")]
    if verified:
        return verified[-1]["python_packages"]
    return (cfg.release(rid).get("runtime") or {}).get("packages_sha256")


def non_path_launch_settings(cfg: "Config", name: str) -> dict:
    """The configured launch settings that must be identical across acceptance and production.

    Environment-local paths are deliberately different (Brain, workspace, caches and bindings).
    They are named explicitly above. Isolation controls are represented by a marker so their
    presence is compared but their local value is not; local MARS state paths are omitted because
    TEST spells them explicitly while the desktop uses its default. Every other variable is
    compared literally, even when its value looks like an absolute path; in particular both a bare
    executable and a command line in ``MENTIS_CAPABILITY_HOST`` are settings, not local state.

    The key set comes from every environment, making an omitted flag effective as ``None`` and
    therefore different from an explicitly configured value. ``unset``-only secrets are not
    release settings and are not recorded in acceptance evidence.
    """
    configured = {key for env in cfg.envs.values() for key in (env.get("env") or {})}
    values = cfg.env(name).get("env") or {}
    compared = ((configured - ENVIRONMENT_LOCAL_PATH_SETTINGS)
                | (configured & ENVIRONMENT_LOCAL_PRESENCE_SETTINGS))
    settings = {key: values.get(key) for key in sorted(compared)}
    for key in ENVIRONMENT_LOCAL_PRESENCE_SETTINGS & values.keys():
        settings[key] = ENVIRONMENT_LOCAL_PATH
    # Turning agents off replaces MARS with agents_off.py, which is launch behaviour even
    # though it is not written in the environment's `env` object.
    settings["$agents"] = bool(cfg.env(name).get("agents", False))
    return settings


def _launch_settings_changes(expected: dict, actual: dict) -> str:
    changed = []
    for key in sorted(set(expected) | set(actual)):
        if expected.get(key) != actual.get(key):
            changed.append(f"{key}: accepted {expected.get(key)!r}, configured {actual.get(key)!r}")
    return "; ".join(changed)


def _acceptance_module():
    """tools/env/acceptance.py beside this file (also when this file was imported as a module)."""
    if str(HERE) not in sys.path:
        sys.path.insert(0, str(HERE))
    import acceptance
    return acceptance


def acceptance_blockers(cfg: "Config", rid: str, role: str = "production") -> list[str]:
    """Why release `rid`'s commit is not covered by current reviewer ACCEPTs (owner, 2026-12-04:
    a rejected or unaccepted candidate is never deployed; an agent's judgment does not substitute
    for this). [] when it is covered. With no acceptance section configured (a rehearsal's own
    environments file) nothing is required, and that is said on stderr every time."""
    if getattr(cfg, "acceptance_doc", None) is None:
        print(f"note: {cfg.path} configures no acceptance gate: reviewer acceptance is not checked",
              file=sys.stderr)
        return []
    acc_mod = _acceptance_module()
    try:
        s = acc_mod.Settings(cfg.acceptance_doc, str(cfg.path))
    except acc_mod.NotCovered as exc:
        return [f"acceptance: {exc}"]
    rel = cfg.release(rid)
    commit = str((rel.get("source") or {}).get("commit") or "")
    if not commit:
        return [f"acceptance: release {rid} names no source commit"]
    # the release's own commit, and the commit each component was built from (MARS from its own
    # repository; a reused front from an earlier Mentis commit): every one is covered
    wanted = [("mentis", commit)]
    known = binaries(cfg)
    for comp, src in components_of(rel.get("components") or {}).items():
        if comp not in (rel.get("components") or {}):
            continue                     # a missing component is verify_release's to refuse
        entry = known.get(str(((rel.get("components") or {}).get(comp) or {}).get("sha256")).lower()) or {}
        if src != "mentis" and not entry.get("commit"):
            return [f"acceptance: release {rid}'s {comp} binary has no recorded commit "
                    f"(build-binaries or attest-binary records it), so its acceptance cannot be checked"]
        if entry.get("commit") and (src, entry["commit"]) not in wanted:
            wanted.append((src, entry["commit"]))
    out = []
    full = s.requires(role)
    if not full:
        print(f"note: {cfg.path} requires no reviewer acceptance or local CI for {role}: only a recorded "
              f"rejection refuses", file=sys.stderr)
    for src, c in wanted:
        where = (cfg.sources.get(src) or {}).get("repo") or str(cfg.repo)
        out += [f"acceptance ({src} {c[:12]}): {w}"
                for w in acc_mod.uncovered(s, where, c, rejections_only=not full)]
        if full:
            out += [f"local CI ({src} {c[:12]}): {w}" for w in acc_mod.ci_blockers(s, where, c)]
    return out


def _acceptance_required(cfg: "Config", role: str) -> bool:
    """Whether the acceptance section requires full acceptance and local CI for `role` (no
    section at all: nothing is checked, acceptance_blockers says so)."""
    doc = getattr(cfg, "acceptance_doc", None)
    if doc is None:
        return False
    req = doc.get("required_for")
    return role in (["test", "production"] if req is None else req)


def acceptance_gate(cfg: "Config", rid: str, what: str, override: str | None,
                    role: str = "production") -> list[str]:
    """acceptance_blockers, unless the owner's override words are given: then they are recorded
    (before anything is done; a failure to record refuses) and the blockers are returned as
    waived on the record."""
    why = acceptance_blockers(cfg, rid, role)
    if not why or not (override or "").strip():
        return why
    acc_mod = _acceptance_module()
    commit = str(cfg.release(rid)["source"]["commit"])
    # the words name this release (its id carries the commit) or its commit, and every commit
    # the refusal names (acceptance.py `override_unmet`)
    unmet = acc_mod.override_unmet(override, commit, why)
    if unmet:
        return [f"acceptance override not applied: {u}" for u in unmet] + why
    try:
        acc_mod.record_override(acc_mod.Settings(cfg.acceptance_doc, str(cfg.path)), what,
                                commit, override, " | ".join(why),
                                [c for c, _ in acc_mod.refused_commits(why)])
    except acc_mod.NotCovered as exc:
        return [f"acceptance: {exc}"]
    lifecycle_log(cfg, rid, what, "ACCEPTANCE OVERRIDDEN on the owner's recorded words",
                  {"words": override, "waived": why})
    print(f"ACCEPTANCE OVERRIDDEN on the owner's recorded words: {'; '.join(why)}", file=sys.stderr)
    return []


def promotion_blockers(cfg: "Config", rid: str, seen: dict | None = None, *,
                       main_ahead_ok: str | None = None, emergency: str | None = None,
                       before_integration: bool = False, acceptance_checked: bool = False) -> list[str]:
    """Everything that stands between release `rid` and production, in words. `status` and
    `promote` both read THIS, so status never says ready when promote would refuse.

    `main_ahead_ok` is the stated reason for running a commit that main has since moved past.
    `emergency` is the owner's words for an emergency exception: it waives ONLY that a source
    commit is not yet on its remote main, never an artifact, a gate or TEST.
    `before_integration` is `production` asking whether everything ELSE holds, so that nothing
    is pushed to main for a release that could not be promoted anyway.
    `acceptance_checked`: the caller has already applied `acceptance_gate` (with the owner's
    override, if any); otherwise reviewer acceptance of the commit is one of the blockers."""
    out = [] if acceptance_checked else acceptance_blockers(cfg, rid)
    acc = cfg.acceptance(rid)
    verified = [s for s in acc.get("served_in", []) if s["role"] == "test" and s.get("verified")]
    if not verified:
        return out + [f"release {rid} was never served and verified in a test environment"]
    first = verified[0]["at"]
    gates = gate_state(acc)
    for gate in GATES:
        if gates[gate] != "pass":
            out.append(f"{gate} is {gates[gate]}")
            continue
        last = [r for r in acc["records"] if r["gate"] == gate][-1]
        if last["at"] < first:
            out.append(f"{gate} was recorded before the release was ever verified in TEST")
    problems = verify_release(cfg, rid)
    if problems:
        out.append(f"the release folder is not intact: {problems[:2]}")
    tested_with = verified[-1].get("python_packages")
    if not tested_with:
        out.append("TEST's verification of this release did not record the Python and packages it "
                   "ran on: deploy it to TEST again")
    elif tested_with != packages_digest(cfg.python):
        out.append("the shared Python or its installed packages changed since TEST verified this "
                   "release: what would be promoted is no longer what was tested")
    accepted_settings = verified[-1].get("non_path_launch_settings")
    accepted_on = verified[-1].get("environment")
    if not isinstance(accepted_settings, dict):
        out.append("TEST's verification of this release did not record its non-path launch settings: "
                   "deploy it to TEST again")
    elif accepted_on not in cfg.envs or cfg.env(accepted_on)["role"] != "test":
        out.append(f"the test environment that accepted this release is no longer configured: "
                   f"{accepted_on!r}")
    else:
        test_changes = _launch_settings_changes(
            accepted_settings, non_path_launch_settings(cfg, accepted_on))
        if test_changes:
            out.append(f"{accepted_on}'s non-path launch settings changed since it accepted this "
                       f"release: {test_changes}; deploy it there again")
    tests = [n for n, e in cfg.envs.items() if e["role"] == "test"]
    looks = seen if seen is not None else {t: observe(cfg, t) for t in tests}
    serving = [t for t in tests if (looks.get(t) or {}).get("serves_release") == rid
               and (looks[t].get("launched_from_release_folder"))]
    if not serving:
        why = "; ".join(f"{t}: {(looks.get(t) or {}).get('why_no_release') or (looks.get(t) or {}).get('serves_release') or 'down'}"
                        for t in tests)
        out.append(f"no test environment is serving {rid} from its release folder now ({why})")
    # production's side: what `switch` would refuse on that can be known without touching it
    prod_name = next(n for n, e in cfg.envs.items() if e["role"] == "production")
    prod = cfg.env(prod_name)
    if isinstance(accepted_settings, dict):
        prod_changes = _launch_settings_changes(
            accepted_settings, non_path_launch_settings(cfg, prod_name))
        if prod_changes:
            out.append(f"{prod_name}'s non-path launch settings differ from the configuration "
                       f"this release was accepted with on TEST: {prod_changes}")
    prod_look = looks.get(prod_name) if prod_name in looks else observe(cfg, prod_name)
    if (prod_look or {}).get("up") and not prod_look.get("serves_release"):
        out.append(f"{prod_name} is serving something no recorded release matches "
                   f"({prod_look.get('why_no_release')}), so a failed promotion would have nothing "
                   f"verified to go back to")
    if prod.get("start_script"):
        why = _start_script_problem(prod["start_script"])
        if why:
            out.append(why)
    if not os.path.isfile(os.path.join(prod["brain"], "corpus.db")):
        out.append(f"{prod_name} has no Brain at {prod['brain']}")
    # NOTHING HERE RUNS THE CANDIDATE AGAINST PRODUCTION. Whether the release would migrate
    # production's Brain is read from the two manifests (`_schema_step`); the migration is only
    # ever planned on the real Brain inside `switch`, after the owner's words and the gates.
    step = _schema_step(cfg, rid, (prod_look or {}).get("serves_release"))
    if step["known"] and step["backwards"]:
        out.append(f"the release reads Brain schema {step['to']}, older than the {step['from']} "
                   f"{prod_name} is on: it could not open that Brain")
    # the contract: source on the remote main, artifacts from their commits
    for f in contract_findings(cfg, rid):
        if f["kind"] == "main" and ((emergency or "").strip() or before_integration):
            continue
        if f["kind"] == "ahead" and ((main_ahead_ok or "").strip() or (emergency or "").strip()):
            continue
        out.append(f["text"])
    # an emergency exception is a debt: nothing ordinary is promoted over it until main has it
    cur = cfg.serving(prod_name).get("current") or {}
    if cur.get("emergency") and cur.get("release") != rid and not (emergency or "").strip():
        try:
            owed = [f["text"] for f in contract_findings(cfg, cur["release"]) if f["kind"] == "main"]
        except Refused:
            owed = [f"release {cur['release']} is no longer on record"]
        if owed:
            out.append(f"{prod_name} is on {cur['release']} under an emergency exception whose source is "
                       f"still not on its remote main ({owed[0]}): reconcile main first")
    return out


def _schema_step(cfg: "Config", rid: str, serving: str | None) -> dict:
    """What going from the release an environment serves to release `rid` means for its Brain,
    from the two RELEASE.json manifests alone. No Brain is opened and no release code runs."""
    to = cfg.release(rid)["migration"]
    if not serving:
        return {"known": False, "to": to["schema_target"]}
    cur = cfg.release(serving)["migration"]
    new = [m for m in ((cfg.release(rid)["components"].get("backend") or {}).get("migrations") or [])
           if m not in ((cfg.release(serving)["components"].get("backend") or {}).get("migrations") or [])]
    return {"known": True, "from": cur["schema_target"], "to": to["schema_target"],
            "migrates": to["schema_target"] != cur["schema_target"] or bool(new),
            "new_migrations": new,
            "breaking": to["min_reader_after"] > cur["min_reader_after"],
            "backwards": to["schema_target"] < cur["min_reader_after"]}


def promotion_needs(cfg: "Config", rid: str) -> list[str]:
    """What a promotion of `rid` would additionally have to be TOLD, in words: the flags that
    are the owner's to give. Not blockers, and never silently assumed."""
    out = []
    prod_name = next(n for n, e in cfg.envs.items() if e["role"] == "production")
    prod = cfg.env(prod_name)
    if _answering(prod):
        runs = _open_runs(prod)
        if runs is None:
            out.append(f"--interrupt-runs (whether runs are in flight on {prod_name} could not be read)")
        elif runs:
            out.append(f"--wait-for-runs SECONDS or --interrupt-runs ({runs} run(s) are in flight "
                       f"on {prod_name} now: a wait holds new work for its last "
                       f"{int(DRAIN_HOLD_MAX_S)} s at most; "
                       f"--interrupt-runs ends them, with the owner's words)")
    serving = observe(cfg, prod_name).get("serves_release") if _answering(prod) else \
        (cfg.serving(prod_name).get("current") or {}).get("release")
    step = _schema_step(cfg, rid, serving)
    if not step["known"]:
        out.append("possibly --migrate (what production serves is not a recorded release, so whether "
                   "its Brain would be migrated is not known until the promotion plans it)")
    elif step["migrates"]:
        out.append(f"--migrate (the release would migrate the production Brain from schema "
                   f"{step['from']} to {step['to']}"
                   + (", after which the release it serves now could not open it" if step["breaking"] else "")
                   + ")")
    return out


def _start_script_problem(path) -> str | None:
    p = pathlib.Path(path)
    if not p.is_file():
        return f"{p} (the start-after-reboot script) does not exist"
    try:
        text = p.read_text("utf-8-sig")
    except (OSError, UnicodeError) as exc:
        return f"{p} (the start-after-reboot script) cannot be read: {exc}"
    n1 = len(re.findall(r"(?m)^\$Launcher\s*=.*$", text))
    n2 = len(re.findall(r"(?m)^\$WorkingDirectory\s*=.*$", text))
    if n1 != 1 or n2 != 1:
        return (f"{p} does not have exactly one $Launcher and one $WorkingDirectory line "
                f"({n1}, {n2}), so it could not be repointed")
    return None


# -- the deployment contract ---------------------------------------------------------
#
# "Deploy to DAY-TO-DAY" is the whole lifecycle (owner, 2026-11-19), and it is not complete
# until every one of these holds for the release production runs:
#
#   1 committed        2 integrated into main        3 main pushed, confirmed on the remote
#   4 artifacts built from those exact commits       5 tests and independent review passed
#   6 verified on TEST 7 promoted without interrupting work   8 production health and identity verified
#
# Everything below READS: the remote itself (`git ls-remote`, never a remembered
# `origin/main`), the commit's own tree, the release folder, the records. A label is never
# the evidence. TEST takes candidates from any branch; only production requires 2 and 3.

STAGES = ("committed", "integrated into main", "main pushed and confirmed on the remote",
          "artifacts built from those exact commits", "tests and independent review passed",
          "verified on TEST", "promoted to production without interrupting work",
          "production health and release identity verified")

#: how each binary is built from its source, and which components of a release it is
BINARIES = {
    "mars": {"source": "mars", "dir": "rust", "package": "mars", "files": {"mars": "mars.exe"}},
    "front": {"source": "mentis", "dir": ".", "package": "mentis-server",
              "files": {"front": "mentis-server.exe", "launcher": "mentis-launch.exe",
                        # M3: the dispatched run's MCP bridge, a bin of the same package
                        "mcp": "mentis-mcp.exe"}},
}
COMPONENT_SOURCE = {"front": "mentis", "launcher": "mentis", "mars": "mars"}
#: Built with the front but optional in a release: a release without it gives runs the
#: Python bridge (`core.service.rust_bridge`), as every release before M3 did.
OPTIONAL_BINARIES = {"mcp": "mentis-mcp.exe"}
MARS_ADAPTER_BINARIES = {"agy_adapter": "agy-adapter.exe", "gemini_adapter": "mars-gemini-adapter.exe", "kimi_adapter": "mars-kimi-adapter.exe"}


def has_agy_adapter(manifest: pathlib.Path) -> bool:
    """Old commits may contain the experimental prototype, not the distributable bin."""
    if not manifest.is_file():
        return False
    data = tomllib.loads(manifest.read_text(encoding="utf-8"))
    return (data.get("package", {}).get("name") == "agy-adapter"
            or any(entry.get("name") == "agy-adapter" for entry in data.get("bin", [])))


def has_gemini_adapter(manifest: pathlib.Path) -> bool:
    if not manifest.is_file():
        return False
    data = tomllib.loads(manifest.read_text(encoding="utf-8"))
    return (data.get("package", {}).get("name") == "mars-gemini-adapter"
            or any(entry.get("name") == "mars-gemini-adapter" for entry in data.get("bin", [])))


def has_kimi_adapter(manifest: pathlib.Path) -> bool:
    """A prototype manifest alone does not opt a Kimi adapter into release builds."""
    if not manifest.is_file():
        return False
    data = tomllib.loads(manifest.read_text(encoding="utf-8"))
    package = data.get("package", {})
    opted_in = package.get("metadata", {}).get("mentis-release", {}).get("include") is True
    return opted_in and (package.get("name") == "mars-kimi-adapter"
                         or any(entry.get("name") == "mars-kimi-adapter" for entry in data.get("bin", [])))


def components_of(comps: dict) -> dict:
    """{component: source} for what a release holds: the required ones, and each optional
    one it carries, which is then held to the same provenance rules."""
    return {**COMPONENT_SOURCE, **{c: "mentis" for c in OPTIONAL_BINARIES if c in comps},
            **{c: "mars" for c in MARS_ADAPTER_BINARIES if c in comps}}

_REMOTE_SEEN: dict = {}


def _gitr(repo, *args, timeout=600) -> subprocess.CompletedProcess:
    return run(["git", "-C", repo, *args], check=False, timeout=timeout)


def remote_head(src: dict) -> str | None:
    """The commit the REMOTE's main is at now, asked of the remote. None when it cannot be read."""
    r = _gitr(src["repo"], "ls-remote", src["remote"], f"refs/heads/{src['branch']}", timeout=120)
    words = r.stdout.split()
    if r.returncode != 0 or not words or not re.fullmatch(r"[0-9a-f]{40}", words[0]):
        return None
    head = words[0]
    if _gitr(src["repo"], "cat-file", "-e", head + "^{commit}").returncode != 0:
        _gitr(src["repo"], "fetch", "--quiet", src["remote"], src["branch"])
    return head


def on_remote_main(src: dict | None, commit) -> dict:
    """Whether `commit` is on the remote's main: {'on_main': True | False | None (not known),
    'head', 'ahead' (what main has that the commit does not), 'why'}. Read once per run."""
    if not src:
        return {"on_main": None, "why": "no repository is configured for this source (`sources` in the environments file)"}
    where = f"{src['remote']}/{src['branch']} of {src['repo']}"
    if not commit or not re.fullmatch(r"[0-9a-f]{40}", str(commit)):
        return {"on_main": None, "why": f"no exact source commit is recorded ({commit!r})"}
    key = (os.path.normcase(str(src["repo"])), src["remote"], src["branch"], commit)
    if key in _REMOTE_SEEN:
        return _REMOTE_SEEN[key]
    head = remote_head(src)
    if not head:
        out = {"on_main": None, "why": f"{where} could not be read from the remote"}
    elif _gitr(src["repo"], "cat-file", "-e", commit + "^{commit}").returncode != 0:
        out = {"on_main": False, "head": head, "why": f"commit {commit[:12]} is not in {src['repo']}"}
    elif _gitr(src["repo"], "cat-file", "-e", head + "^{commit}").returncode != 0:
        out = {"on_main": None, "head": head, "why": f"{where} is at {head[:12]}, which could not be fetched"}
    else:
        r = _gitr(src["repo"], "merge-base", "--is-ancestor", commit, head)
        if r.returncode == 0:
            ahead = _gitr(src["repo"], "log", "--format=%h %s", f"{commit}..{head}").stdout.strip().splitlines()
            out = {"on_main": True, "head": head, "ahead": ahead}
        elif r.returncode == 1:
            out = {"on_main": False, "head": head,
                   "why": f"commit {commit[:12]} is not on {where} (the remote's main is at {head[:12]})"}
        else:
            out = {"on_main": None, "head": head, "why": f"git could not compare {commit[:12]} with {where}"}
    _REMOTE_SEEN[key] = out
    return out


def binaries(cfg: "Config") -> dict:
    """{sha256: where that binary came from}, kept beside the releases and written only by
    `build-binaries` (built here from one commit) and `attest-binary` (the owner's words)."""
    return read_json(cfg.releases / "BINARIES.json", {})


#: What a release front (mentis-server, mentis-launch) is built from, when the build did not
#: record it: crates/ alone is not it -- the workspace manifest and lock file, Cargo's
#: configuration (crt-static), the toolchain pin, and the bootstrap screenshots mentis-install
#: embeds (include_bytes!) change the binary too. A build that recorded its inputs (Cargo's
#: dep-info, `build-binaries` since 2026-12-10) is compared by exactly those instead.
FRONT_INPUTS = ("crates", "Cargo.toml", "Cargo.lock", ".cargo", "rust-toolchain.toml", "mentis/bootstrap")

#: Always part of a recorded front's inputs, whatever dep-info lists: what Cargo reads to decide
#: how to build (manifests, lock file, configuration, toolchain) and the build scripts.
FRONT_ALWAYS = ("Cargo.toml", "Cargo.lock", ".cargo/", "rust-toolchain.toml")


def _dep_info_inputs(d_file: pathlib.Path, src_root: pathlib.Path) -> list[str] | None:
    """The files under `src_root` a binary was compiled from, from Cargo's dep-info (`<bin>.d`:
    `<binary>: <dep> <dep> ...`, a space inside a path escaped as `\\ `), as repository-relative
    POSIX paths. Files outside `src_root` (the registry, pinned by Cargo.lock) are not listed.
    None when the file is missing or not dep-info."""
    try:
        first = d_file.read_text("utf-8").splitlines()[0]
    except (OSError, IndexError, UnicodeDecodeError):
        return None
    head, sep, deps = first.partition(".exe: ")
    if not sep:
        return None
    root = os.path.normcase(os.path.normpath(str(src_root)))
    out = set()
    for raw in re.split(r"(?<!\\) ", deps.strip()):
        if not raw:
            continue
        q = os.path.normcase(os.path.normpath(raw.replace("\\ ", " ")))
        if q == root or q.startswith(root + os.sep):
            out.add(os.path.relpath(q, root).replace(os.sep, "/"))
    return sorted(out) or None


def _blobs(repo, commit: str) -> dict | None:
    """{path: blob id} of every file at `commit`; None when it cannot be read."""
    r = _gitr(repo, "ls-tree", "-r", "-z", commit)
    if r.returncode != 0:
        return None
    out = {}
    for rec in r.stdout.split("\0"):
        if "\t" in rec:
            meta, path = rec.split("\t", 1)
            out[path] = meta.split()[2]
    return out


def _always(blobs: dict) -> dict:
    return {p: b for p, b in blobs.items() if p in FRONT_ALWAYS or p.startswith(".cargo/")
            or (p.startswith("crates/") and p.rsplit("/", 1)[-1] in ("Cargo.toml", "build.rs"))}


def front_inputs(repo, commit: str) -> tuple | None:
    """The git object ids of FRONT_INPUTS at `commit` ('' for a path the commit lacks); None when
    the commit cannot be read."""
    if not commit or _gitr(repo, "cat-file", "-e", f"{commit}^{{commit}}").returncode != 0:
        return None
    out = []
    for path in FRONT_INPUTS:
        r = _gitr(repo, "rev-parse", "--verify", "--quiet", f"{commit}:{path}")
        out.append(r.stdout.strip() if r.returncode == 0 else "")
    return tuple(out)


def same_front_inputs(repo, a: str, b: str, inputs: list | None = None) -> bool | None:
    """True when a front built from `a` is the front `b` builds; None when either is unreadable.
    `inputs`: the files the build of `a` recorded (dep-info): then exactly those, plus every
    manifest and build script (FRONT_ALWAYS), must be the same files at `b`; without them, the
    FRONT_INPUTS trees."""
    if inputs:
        ba, bb = _blobs(repo, a), _blobs(repo, b)
        if ba is None or bb is None:
            return None
        if _always(ba) != _always(bb):
            return False
        return all(ba.get(p) == bb.get(p) for p in inputs)
    ia, ib = front_inputs(repo, a), front_inputs(repo, b)
    if ia is None or ib is None or not ia[0]:
        return None
    return ia == ib


def _front_entry_inputs(cfg: "Config", commit: str) -> list | None:
    """The inputs the front build of `commit` recorded (BINARIES.json): the union over every
    binary that build made (server, launcher, ...), since they are taken as one folder. None
    when any of them recorded none (built before 2026-12-10): then the FRONT_INPUTS trees."""
    comps = set(BINARIES["front"]["files"])
    got, union = set(), set()
    for entry in binaries(cfg).values():
        if entry.get("commit") == commit and entry.get("component") in comps:
            if not entry.get("inputs"):
                return None
            got.add(entry["component"])
            union.update(entry["inputs"])
    return sorted(union) if "front" in got else None


def matching_front(cfg: "Config", commit: str) -> pathlib.Path | None:
    """A front this tool already built (`build-binaries`, in BINARIES.json) from a commit whose
    FRONT_INPUTS are `commit`'s, with both binaries still in its folder: this commit's own first."""
    repo = cfg.sources["mentis"]["repo"] if (cfg.sources.get("mentis") or {}).get("repo") else cfg.repo
    want = front_inputs(repo, commit)
    if want is None or not want[0]:
        return None
    seen = []
    for entry in binaries(cfg).values():
        c = str(entry.get("commit") or "")
        if entry.get("component") == "front" and re.fullmatch(r"[0-9a-f]{40}", c) and c not in seen:
            seen.append(c)
    seen.sort(key=lambda c: c != commit)
    for c in seen:
        folder = cfg.root / "binaries" / f"front-{c[:12]}"
        if not ((folder / "mentis-server.exe").is_file() and (folder / "mentis-launch.exe").is_file()):
            continue
        if c == commit or same_front_inputs(repo, c, commit, _front_entry_inputs(cfg, c)) is True:
            return folder
    return None


def code_matches_commit(cfg: "Config", rid: str) -> list[str]:
    """The release's `code/` against `git archive` of its commit, file by file. Only the built
    interface and BUILD.json may be there beyond the commit, and nothing may be missing."""
    rel = cfg.release(rid)
    commit = (rel.get("source") or {}).get("commit")
    repo = cfg.sources["mentis"]["repo"]
    if not commit or not re.fullmatch(r"[0-9a-f]{40}", str(commit)):
        return [f"the release records no exact source commit ({commit!r})"]
    r = subprocess.run(["git", "-C", str(repo), "archive", "--format=tar", commit], capture_output=True)
    if r.returncode != 0:
        return [f"commit {commit[:12]} could not be read from {repo}"]

    def ours(rel_path: str) -> bool:
        return not (rel_path == "code/BUILD.json" or rel_path.startswith("code/apps/fluid-web/dist/"))
    want = {}
    with tarfile.open(fileobj=io.BytesIO(r.stdout)) as t:
        for m in t:
            if m.isfile() and ours("code/" + m.name):
                want["code/" + m.name] = hashlib.sha256(t.extractfile(m).read()).hexdigest()
    have = {k: v for k, v in (rel.get("files") or {}).items() if k.startswith("code/") and ours(k)}
    out = []
    for path in sorted(set(want) | set(have)):
        if want.get(path) != have.get(path):
            out.append(f"{path} is " + ("not in the commit" if path not in want else
                                        "missing from the release" if path not in have else
                                        "not the commit's content"))
    return [f"the release's code is not commit {commit[:12]}: {out[:3]}"
            + (f" and {len(out) - 3} more" if len(out) > 3 else "")] if out else []


def frontend_matches_commit(cfg: "Config", rid: str) -> list[str]:
    """The interface was built here from the release's commit, clean; or it is byte-for-byte
    the interface an intact release built from a commit whose apps/fluid-web is the same tree."""
    rel = cfg.release(rid)
    commit = (rel.get("source") or {}).get("commit")
    fe = (rel.get("components") or {}).get("frontend") or {}

    def built_clean(r: dict) -> bool:
        f = (r.get("components") or {}).get("frontend") or {}
        bi = f.get("build_identity") or {}
        return f.get("how") == "built" and bi.get("commit") == (r.get("source") or {}).get("commit") \
            and bi.get("dirty") is False
    if fe.get("how") == "built":
        return [] if built_clean(rel) else [
            "the interface's own build identity does not say it was built from a clean tree at "
            f"the release's commit ({(fe.get('build_identity') or {}).get('commit')!r})"]
    repo = cfg.sources["mentis"]["repo"]
    mine = _gitr(repo, "rev-parse", f"{commit}:apps/fluid-web").stdout.strip()
    for other in cfg.all_releases():
        of = (other.get("components") or {}).get("frontend") or {}
        if other["id"] == rid or of.get("digest") != fe.get("digest") or not built_clean(other):
            continue
        theirs = _gitr(repo, "rev-parse", f"{other['source']['commit']}:apps/fluid-web").stdout.strip()
        if mine and mine == theirs and not verify_release(cfg, other["id"]):
            return []
    return [f"the interface was {'reused from another release' if fe.get('how') == 'reused' else 'adopted (--dist-from)'}, "
            "and no intact release built those bytes from "
            "a commit whose apps/fluid-web is the same tree as this release's"]


def contract_findings(cfg: "Config", rid: str) -> list[dict]:
    """Everything the contract requires of release `rid`'s SOURCE and ARTIFACTS that does not
    hold, each {'kind', 'text'}:

      main      a source commit is not on its remote main (or that could not be established)
      ahead     the remote main has commits the release does not
      artifact  an artifact is not shown to be built from its commit

    Only `main` and `ahead` can be waived, and only by an explicit emergency exception."""
    rel = cfg.release(rid)
    comps = rel.get("components") or {}
    commit = (rel.get("source") or {}).get("commit")
    out = []

    def source(label: str, name: str, c) -> None:
        got = on_remote_main(cfg.sources.get(name), c)
        if got["on_main"] is not True:
            out.append({"kind": "main", "text": f"{label}: {got['why']}"})
        elif got["ahead"] and (label == "the release's source" or name != "mentis"):
            # for Mentis the release's own commit is what is compared (its front is allowed to be
            # older, by the crates/ rule below); every other repository is compared by its binary
            out.append({"kind": "ahead", "text":
                        f"{name}: {cfg.sources[name]['remote']}/{cfg.sources[name]['branch']} has {len(got['ahead'])} "
                        f"commit(s) this release does not ({'; '.join(got['ahead'][:3])}"
                        + (" ..." if len(got["ahead"]) > 3 else "") + "): it was verified without them. "
                        "Build a release from main as it is and verify that on TEST, or say that this "
                        "older commit is the one to run with --main-ahead-ok"})
    source("the release's source", "mentis", commit)
    out += [{"kind": "artifact", "text": t} for t in code_matches_commit(cfg, rid)]
    out += [{"kind": "artifact", "text": t} for t in frontend_matches_commit(cfg, rid)]
    known = binaries(cfg)
    for comp, name in components_of(comps).items():
        sha = (comps.get(comp) or {}).get("sha256")
        entry = known.get(str(sha).lower()) if sha else None
        if not entry or entry.get("component") != comp:
            out.append({"kind": "artifact", "text":
                        f"{comp} ({str(sha)[:12]}) is not a binary this tool built from a commit "
                        f"(`build-binaries`), and the owner has not attested where it came from"})
            # with no commit known for it, nothing shows it to be on any main either
            out.append({"kind": "main", "text": f"{comp} ({str(sha)[:12]}): no source commit is known for "
                                                f"it, so it is not shown to be on any remote main"})
            continue
        source(f"{comp} (built from {str(entry.get('commit'))[:12]})", name, entry.get("commit"))
        if name == "mentis" and commit and entry.get("commit"):
            repo = cfg.sources["mentis"]["repo"]
            if same_front_inputs(repo, entry["commit"], commit, _front_entry_inputs(cfg, entry["commit"])) is not True and not (
                    comps.get("front") or {}).get("differs_ok"):
                out.append({"kind": "artifact", "text":
                            f"{comp} was built from {entry['commit'][:12]}, and what a front is built from "
                            f"({', '.join(FRONT_INPUTS)}) at the release's commit is different, with no "
                            f"reason recorded for keeping the older one"})
    return out


def lifecycle_log(cfg: "Config", rid: str, stage: str, result: str, detail=None) -> None:
    """One line of what was attempted for a release and how it ended, appended and never rewritten."""
    path = cfg.root / "lifecycle" / f"{rid}.json"
    doc = read_json(path, {"release": rid, "events": []})
    doc["events"].append({"at": now(), "stage": stage, "result": result, "detail": detail})
    write_json(path, doc)


def lifecycle(cfg: "Config", rid: str, seen: dict | None = None) -> dict:
    """The eight stages for release `rid`, each established from evidence NOW: {'stages':
    [{'n', 'stage', 'done': True | False, 'evidence' | 'missing'}], 'complete', 'incomplete'}.
    Nothing here is remembered as done: a stage holds only while its evidence does."""
    rel = cfg.release(rid)
    acc = cfg.acceptance(rid)
    gates = gates_standing(acc)
    findings = contract_findings(cfg, rid)
    commit = (rel.get("source") or {}).get("commit")
    by = {k: [f["text"] for f in findings if f["kind"] == k] for k in ("main", "ahead", "artifact")}
    intact = verify_release(cfg, rid)
    prod_name = next(n for n, e in cfg.envs.items() if e["role"] == "production")
    cur = cfg.serving(prod_name).get("current") or {}
    served = [s for s in acc.get("served_in", []) if s["role"] == "test" and s.get("verified")]
    stages = []

    def stage(done: bool, evidence: str, missing) -> None:
        n = len(stages) + 1
        stages.append({"n": n, "stage": STAGES[n - 1], "done": bool(done),
                       **({"evidence": evidence} if done else {"missing": missing})})
    code = code_matches_commit(cfg, rid)
    stage(not code and not intact, f"the release's code is commit {str(commit)[:12]}, file for file",
          code or [f"the release folder is not intact: {intact[:2]}"])
    local = []
    for label, name, c in [("the release's source", "mentis", commit)] + [
            (comp, n, (binaries(cfg).get(str((rel["components"].get(comp) or {}).get("sha256")).lower()) or {}).get("commit"))
            for comp, n in components_of(rel["components"]).items()]:
        src = cfg.sources.get(name)
        ok = bool(src and c) and (
            _gitr(src["repo"], "merge-base", "--is-ancestor", str(c), f"refs/heads/{src['branch']}").returncode == 0
            or on_remote_main(src, c)["on_main"] is True)
        if not ok:
            local.append(f"{label}: {str(c)[:12] if c else 'no commit recorded'} is not on {name}'s main")
    stage(not local, "every source commit is on its repository's main", local)
    stage(not by["main"], "every source commit is on its remote main, asked of the remote now", by["main"])
    stage(not by["artifact"] and not intact,
          "code, interface and binaries are each shown to be built from their commits",
          by["artifact"] or [f"the release folder is not intact: {intact[:2]}"])
    need = [f"{g} is {gates[g]}" for g in ("tests", "review") if gates[g] != "pass"]
    stage(not need, "tests and independent review are recorded as passed", need)
    need = ([] if served else ["never served and verified in a test environment"]) + [
        f"{g} is {gates[g]}" for g in ("browser", "owner") if gates[g] != "pass"]
    stage(not need, f"served and verified in TEST ({served[-1]['at'] if served else ''}); browser and owner accepted", need)
    need = []
    if cur.get("release") != rid:
        need.append(f"{prod_name} is recorded as serving {cur.get('release')}")
    elif cur.get("runs_interrupted") is not False:
        need.append(f"the switch ended run(s) that were in flight: {cur.get('runs_ended_by_restart') or 'not listed'}"
                    if cur.get("runs_interrupted") else
                    "it could not be established from the record that the switch ended no run"
                    + (f" (open and unheld before the stop, and not older than the stopped server process: {cur['runs_not_excluded']})"
                       if cur.get("runs_not_excluded") else ""))
    stage(not need, f"promoted {cur.get('since')}, no run interrupted", need)
    look = (seen or {}).get(prod_name) or observe(cfg, prod_name)
    need = []
    if not look.get("up"):
        need.append(f"{prod_name} is not answering")
    elif look.get("serves_release") != rid:
        need.append(f"{prod_name} serves {look.get('serves_release') or 'no recorded release'}"
                    + (f" ({look.get('why_no_release')})" if look.get("why_no_release") else ""))
    elif not look.get("launched_from_release_folder") or look.get("notes"):
        need.append(f"{prod_name} is not running cleanly from the release folder: {look.get('notes')}")
    stage(not need, f"{prod_name} answers and its running content is this release, component by component", need)
    incomplete = [s["n"] for s in stages if not s["done"]]
    out = {"release": rid, "stages": stages, "complete": not incomplete, "incomplete": incomplete,
           "main_ahead": by["ahead"], "events": read_json(cfg.root / "lifecycle" / f"{rid}.json", {}).get("events", [])}
    if cur.get("release") == rid and cur.get("emergency"):
        out["emergency"] = {**cur["emergency"], "reconciled": not by["main"]}
    return out


def print_lifecycle(doc: dict) -> None:
    print(f"RELEASE LIFECYCLE {doc['release']}: "
          + ("COMPLETE: all eight conditions hold" if doc["complete"] else
             f"INCOMPLETE: {len(doc['incomplete'])} of 8 conditions do not hold "
             f"({', '.join(str(n) for n in doc['incomplete'])})"))
    for s in doc["stages"]:
        print(f"    {s['n']}. [{'done' if s['done'] else 'NOT DONE'}] {s['stage']}")
        for line in ([s["evidence"]] if s["done"] else s["missing"]):
            print(f"           {line}")
    for line in doc.get("main_ahead") or []:
        print(f"    NOTE: {line}")
    if doc.get("emergency"):
        e = doc["emergency"]
        print("    EMERGENCY EXCEPTION " + ("(since reconciled with main)" if e["reconciled"] else
                                            "IN FORCE: main reconciliation is still owed") + f": {e.get('words')}")


def cmd_lifecycle(cfg: "Config", a) -> int:
    doc = lifecycle(cfg, a.release)
    if a.json:
        print(json.dumps(doc, indent=1))
    else:
        print_lifecycle(doc)
    return 0 if doc["complete"] else 3


def can_integrate(cfg: "Config", name: str, commit: str) -> bool:
    """Whether `commit` still has to be pushed to its remote main (False: it is there already).
    Refuses, having changed nothing, when that could not be a fast-forward."""
    src = cfg.sources.get(name)
    was = on_remote_main(src, commit)
    where = f"{src['remote']}/{src['branch']} of {src['repo']}" if src else name
    if was["on_main"] is True:
        return False
    if was["on_main"] is None:
        raise Refused(f"{name}: {was['why']}")
    head = was["head"]
    if _gitr(src["repo"], "merge-base", "--is-ancestor", head, commit).returncode != 0:
        raise Refused(
            f"{where} is at {head[:12]}, which is not an ancestor of {commit[:12]}: main has advanced "
            f"since this candidate branched. Nothing was pushed. Merge with ordinary Git, build a "
            f"release from the merged commit and verify THAT on TEST: the merged code is not what "
            f"was tested")
    return True


def integrate(cfg: "Config", name: str, commit: str, pushed=None) -> dict:
    """Put exactly `commit` on its remote main, and only as a FAST-FORWARD: the remote's main
    must already be an ancestor of it. No merge is made and nothing else is pushed. When main
    has moved on, integrating means a merge, which makes a new commit nobody has tested: that
    is ordinary Git work followed by a new release and a new verification, never done here."""
    src = cfg.sources.get(name)
    where = f"{src['remote']}/{src['branch']} of {src['repo']}" if src else name
    if not can_integrate(cfg, name, commit):
        return {"source": name, "commit": commit, "already_on_remote_main": True}
    r = _gitr(src["repo"], "push", src["remote"], f"{commit}:refs/heads/{src['branch']}")
    if r.returncode != 0:
        raise Refused(f"the push to {where} was refused, nothing changed: {(r.stderr or r.stdout).strip()[-400:]}")
    if pushed:
        pushed({"source": name, "commit": commit, "pushed_to": where})   # on the record before anything else can fail
    _REMOTE_SEEN.clear()
    now_ = on_remote_main(src, commit)
    if now_["on_main"] is not True:
        raise Failed(f"{commit[:12]} WAS pushed to {where}, but the remote could not be read back to "
                     f"confirm it: {now_.get('why')}")
    # the local main follows only where that touches nobody's checkout: a main that is checked
    # out somewhere is that worktree's to move (`git merge --ff-only`), never this tool's
    branch = src["branch"]
    held = None
    for block in _gitr(src["repo"], "worktree", "list", "--porcelain").stdout.split("\n\n"):
        if f"branch refs/heads/{branch}" in block.splitlines():
            held = block.splitlines()[0].removeprefix("worktree ").strip()
    local = "left as it was"
    if held:
        local = f"left as it was: {branch} is checked out in {held}, which is that worktree's to fast-forward"
    elif _gitr(src["repo"], "merge-base", "--is-ancestor", f"refs/heads/{branch}", commit).returncode == 0:
        if _gitr(src["repo"], "branch", "-f", branch, commit).returncode == 0:
            local = "fast-forwarded"
    return {"source": name, "commit": commit, "pushed_to": where, "remote_main_now": now_["head"],
            "local_main": local}


def cmd_production(cfg: "Config", a) -> int:
    """The whole lifecycle for one release, in order, stopping at the first condition that does
    not hold and saying which: integrate and push (fast-forward only), confirm the remote,
    check artifacts, gates and TEST, promote without interrupting anything, verify production.
    It ends 0 only when all eight conditions hold."""
    rid = a.release
    cfg.release(rid)
    if not (a.owner_approved or "").strip():
        raise Refused("production: --owner-approved carries the owner's own words for this deployment")
    prod = next(n for n, e in cfg.envs.items() if e["role"] == "production")
    try:
        problems = verify_release(cfg, rid)
        if problems:
            raise Refused(f"release {rid} is not intact: {problems[:3]}")
        rel = cfg.release(rid)
        known = binaries(cfg)
        wanted = [("mentis", rel["source"]["commit"])]
        for comp, name in components_of(rel["components"]).items():
            entry = known.get(str((rel["components"].get(comp) or {}).get("sha256")).lower())
            if entry and entry.get("commit") and (name, entry["commit"]) not in wanted:
                wanted.append((name, entry["commit"]))
        # everything else first: nothing is pushed to main for a release that could not be
        # promoted anyway (an artifact, a gate, TEST), or while production has work in flight
        unaccepted = acceptance_gate(cfg, rid, "production", getattr(a, "acceptance_override", None))
        if unaccepted:
            raise Refused(f"release {rid} is not accepted, and nothing was pushed: " + "; ".join(unaccepted))
        early = promotion_blockers(cfg, rid, main_ahead_ok=a.main_ahead_ok, before_integration=True,
                                   acceptance_checked=True)
        if early:
            raise Refused(f"release {rid} is not ready, and nothing was pushed: " + "; ".join(early))
        prod_env = cfg.env(prod)
        # WITH A WAIT ASKED FOR, runs in flight are waited for by the switch's drain (child work
        # continuing, new work held), so they do not refuse here
        if _answering(prod_env) and not (getattr(a, "wait_for_runs", 0.0) or 0) > 0:
            runs = _open_runs(prod_env)
            if runs is None or runs:
                raise Refused(f"{prod}: " + ("could not read whether runs are in flight" if runs is None
                                             else f"{runs} run(s) are in flight and a restart ends them"
                                                  f" (in flight: {in_flight_words(prod_env)})")
                              + ". Nothing was pushed or stopped: wait for the work to finish, or "
                                "pass --wait-for-runs SECONDS to drain production and wait for it "
                                f"(new work is held for {int(DRAIN_HOLD_MAX_S)} s at most and resumes after the switch; "
                                "no run is ended)")
        # every repository is checked before anything is pushed to any of them, and each push
        # is on the record the moment it happens: a later failure cannot hide an earlier push
        for name, commit in wanted:
            can_integrate(cfg, name, commit)
        done, sent = [], []

        def pushed_now(what: dict) -> None:
            sent.append(what)
            lifecycle_log(cfg, rid, "integrate and push", "pushed, confirmation pending", what)
        for name, commit in wanted:
            try:
                done.append(integrate(cfg, name, commit, pushed_now))
            except (Refused, Failed) as exc:
                pushed = sent
                lifecycle_log(cfg, rid, "integrate and push", "PARTIAL" if pushed else "refused",
                              {"completed": done, "failed": {"source": name, "commit": commit, "why": str(exc)}})
                if pushed:
                    raise Failed("INTEGRATION IS PARTIAL: " + "; ".join(
                        f"{d['commit'][:12]} WAS pushed to {d['pushed_to']}" for d in pushed)
                        + f"; then {name} failed: {exc}. Nothing was switched") from exc
                raise
            lifecycle_log(cfg, rid, "integrate and push", "done", done[-1])
        blockers = promotion_blockers(cfg, rid, main_ahead_ok=a.main_ahead_ok, acceptance_checked=True)
        if blockers:
            raise Refused(f"release {rid} is not ready: " + "; ".join(blockers))
        lifecycle_log(cfg, rid, "checks before promotion", "passed", None)
        result = switch(cfg, prod, rid, why="promoted from TEST (full lifecycle)", approved=a.owner_approved,
                        interrupt_runs=False, migrate=a.migrate,
                        extra={**({"main_ahead_ok": a.main_ahead_ok} if a.main_ahead_ok else {}),
                               "deployment": deployment_record("production", dict.fromkeys(
                                   PREFLIGHT["production"], "")
                                   | ({"reviewer acceptance and local CI": "OWNER OVERRIDE recorded"}
                                      if (getattr(a, "acceptance_override", None) or "").strip() else {}))},
                        wait_for_runs=getattr(a, "wait_for_runs", 0.0))
        lifecycle_log(cfg, rid, "promote", "done", result)
    except Refused as exc:
        lifecycle_log(cfg, rid, "production", "refused, nothing was switched", str(exc))
        print_lifecycle(lifecycle(cfg, rid))
        raise
    except Failed as exc:
        lifecycle_log(cfg, rid, "production", "FAILED", str(exc))
        print_lifecycle(lifecycle(cfg, rid))
        raise
    _REMOTE_SEEN.clear()
    doc = lifecycle(cfg, rid)
    lifecycle_log(cfg, rid, "confirm", "complete" if doc["complete"] else "INCOMPLETE", doc["incomplete"])
    print(json.dumps(result, indent=1))
    print_lifecycle(doc)
    if not doc["complete"]:
        raise Failed(f"{prod} now serves {rid}, but the deployment is NOT complete: conditions "
                     f"{doc['incomplete']} do not hold (above)")
    return 0


def _sync_tree(source: pathlib.Path, dest: pathlib.Path) -> dict:
    """Make `dest` hold exactly `source`'s files: a file whose bytes differ (or is new) is written
    and given the current time; a file `source` does not have is removed; an identical file is left
    untouched, keeping its time. {'written', 'removed', 'kept'} counts."""
    want = {p.relative_to(source) for p in source.rglob("*") if p.is_file()}
    have = {p.relative_to(dest) for p in dest.rglob("*") if p.is_file()} if dest.exists() else set()
    # stale files first (review N1): a path that is a file in one commit and a directory in the
    # other is cleared before anything is written there
    for rel in have - want:
        p = dest / rel
        os.chmod(p, stat.S_IWRITE | stat.S_IREAD)
        p.unlink()
    for d in sorted((p for p in dest.rglob("*") if p.is_dir()), key=lambda p: len(p.parts), reverse=True):
        if not any(d.iterdir()):
            d.rmdir()
    # strictly newer than anything kept, even if the clock stepped back
    newest = max(((dest / r).stat().st_mtime for r in have & want), default=0.0)
    stamp = max(time.time(), newest + 1.0)
    written = kept = 0
    for rel in sorted(want):
        a, b = source / rel, dest / rel
        if b.is_file() and b.stat().st_size == a.stat().st_size and b.read_bytes() == a.read_bytes():
            kept += 1
            continue
        b.parent.mkdir(parents=True, exist_ok=True)
        if b.exists():
            os.chmod(b, stat.S_IWRITE | stat.S_IREAD)
        shutil.copyfile(a, b)
        os.utime(b, (stamp, stamp))
        written += 1
    return {"written": written, "removed": len(have - want), "kept": kept}


def cmd_build_binaries(cfg: "Config", a) -> int:
    """Build one component's binaries from exactly one commit of its repository and record,
    beside the releases, which commit each resulting file is. `git archive` of the commit,
    `cargo build --release --locked`: no working tree is involved."""
    spec = BINARIES[a.component]
    src = cfg.sources.get(spec["source"])
    if not src:
        raise Refused(f"no repository is configured for {spec['source']} (`sources` in the environments file)")
    r = _gitr(src["repo"], "rev-parse", f"{a.commit}^{{commit}}")
    if r.returncode != 0:
        raise Refused(f"{a.commit} is not a commit in {src['repo']}")
    commit = r.stdout.strip()
    out = cfg.root / "binaries" / f"{a.component}-{commit[:12]}"
    if out.exists():
        raise Refused(f"{out} already exists: {a.component} was already built from {commit[:12]}")
    cargo = shutil.which("cargo")
    if not cargo:
        raise Refused("cargo is not on PATH")
    cold = bool(getattr(a, "cold", False))
    # BUILD CACHE: by default one source copy and one target dir per component are kept between
    # builds, so what did not change is not compiled again. What is built is still exactly the
    # commit (`git archive`, `--locked`): the archive is SYNCED into the kept copy, writing only
    # the files whose bytes differ (and removing those the commit does not have), each written
    # file getting the current time. Cargo judges a local crate fresh by time, so a crate none of
    # whose files changed is reused, and one with any changed file is rebuilt -- including an
    # older commit built after a newer one (the archive's own commit times are never used).
    # The binaries are removed from the target dir before building, so a file that was not
    # rebuilt can never be taken. --cold builds in a throwaway dir, as before.
    cache = cfg.root / "build" / "cache" / a.component
    work = cfg.root / "build" / f"{a.component}-{commit[:12]}" if cold else cache
    target = work / "target"
    with _BuildLock(cfg.root / "build" / "cache" / f"{a.component}.lock", f"build-binaries {a.component} {commit[:12]}"):
        if cold and work.exists():
            _rm_tree(work)
        if cold and (work / "src").exists():
            _rm_tree(work / "src")
        (work / "src").mkdir(parents=True, exist_ok=True)
        entries = {}
        try:
            tar = subprocess.run(["git", "-C", str(src["repo"]), "archive", "--format=tar", commit],
                                 capture_output=True, check=True).stdout
            if cold:
                with tarfile.open(fileobj=io.BytesIO(tar)) as t:
                    t.extractall(work / "src", filter="data")
            else:
                incoming = work / "incoming"
                if incoming.exists():
                    _rm_tree(incoming)
                incoming.mkdir(parents=True)
                with tarfile.open(fileobj=io.BytesIO(tar)) as t:
                    t.extractall(incoming, filter="data")
                _sync_tree(incoming, work / "src")
                _rm_tree(incoming)
                for name in spec["files"].values():
                    (target / "release" / name).unlink(missing_ok=True)
            # The archive has no .git, so the commit is handed to build.rs (D8: a server and its linked
            # nodes compare the commit each binary was built from; without it nothing is compared).
            env = {**os.environ, "CARGO_TARGET_DIR": str(target), "MENTIS_BUILD_COMMIT": commit}
            run([cargo, "build", "--release", "--locked", "-p", spec["package"]],
                cwd=work / "src" / spec["dir"], env=env, timeout=7200)
            files = dict(spec["files"])
            adapter_manifest = work / "src" / "examples" / "agy-adapter" / "Cargo.toml"
            if a.component == "mars" and has_agy_adapter(adapter_manifest):
                # The independent adapter has its own Cargo workspace, but shares the
                # existing release cache and is archived from the same pinned commit.
                adapter_name = MARS_ADAPTER_BINARIES["agy_adapter"]
                (target / "release" / adapter_name).unlink(missing_ok=True)
                run([cargo, "build", "--release", "--locked", "--manifest-path", str(adapter_manifest),
                     "--bin", "agy-adapter"], cwd=work / "src", env=env, timeout=7200)
                files["agy_adapter"] = adapter_name
            gemini_manifest = work / "src" / "adapters" / "gemini" / "Cargo.toml"
            if a.component == "mars" and has_gemini_adapter(gemini_manifest):
                adapter_name = MARS_ADAPTER_BINARIES["gemini_adapter"]
                (target / "release" / adapter_name).unlink(missing_ok=True)
                run([cargo, "build", "--release", "--locked", "--manifest-path", str(gemini_manifest),
                     "--bin", "mars-gemini-adapter"], cwd=work / "src", env=env, timeout=7200)
                files["gemini_adapter"] = adapter_name
            kimi_manifest = work / "src" / "adapters" / "kimi" / "Cargo.toml"
            if a.component == "mars" and has_kimi_adapter(kimi_manifest):
                adapter_name = MARS_ADAPTER_BINARIES["kimi_adapter"]
                (target / "release" / adapter_name).unlink(missing_ok=True)
                run([cargo, "build", "--release", "--locked", "--manifest-path", str(kimi_manifest),
                     "--bin", "mars-kimi-adapter"], cwd=work / "src", env=env, timeout=7200)
                files["kimi_adapter"] = adapter_name
            for name in files.values():
                needs = vc_runtime_imports(target / "release" / name)
                if needs:
                    raise Refused(
                        f"{name} built from {commit[:12]} loads {', '.join(needs)}, which a clean Windows may "
                        f"lack. The commit's .cargo/config.toml must link the C runtime statically "
                        f"(`-C target-feature=+crt-static`), and RUSTFLAGS in the environment replaces that")
            stage = out.with_name(out.name + ".staging")
            if stage.exists():
                _rm_tree(stage)
            stage.mkdir(parents=True)
            how = (f"built by this tool: git archive {commit}; cargo build --release --locked -p {spec['package']}"
                   + ("" if cold else " (build cache: third-party artifacts reused, this commit's sources rebuilt)"))
            # WHAT EACH BINARY WAS BUILT FROM (Cargo's dep-info): lets a later commit that changes
            # none of these files (nor a manifest or build script) take this binary as its own
            inputs = {}
            for comp, name in files.items():
                d = target / "release" / (name[:-4] + ".d" if name.endswith(".exe") else name + ".d")
                inputs[comp] = _dep_info_inputs(d, work / "src")
            for comp, name in files.items():
                shutil.copy2(target / "release" / name, stage / name)
                entries[sha_file(stage / name)] = {
                    "component": comp, "file": name, "repository": str(src["repo"]), "commit": commit,
                    "how": (f"built by this tool: git archive {commit}; cargo build --release --locked "
                            "--manifest-path examples/agy-adapter/Cargo.toml --bin agy-adapter"
                            if comp == "agy_adapter" else
                            f"built by this tool: git archive {commit}; cargo build --release --locked "
                            "--manifest-path adapters/gemini/Cargo.toml --bin mars-gemini-adapter"
                            if comp == "gemini_adapter" else
                            f"built by this tool: git archive {commit}; cargo build --release --locked "
                            "--manifest-path adapters/kimi/Cargo.toml --bin mars-kimi-adapter"
                            if comp == "kimi_adapter" else how),
                    "cargo": run([cargo, "--version"]).stdout.strip(), "at": now(),
                    **({"inputs": inputs[comp]} if inputs.get(comp) else {})}
            write_json(stage / "PROVENANCE.json", {"commit": commit, "source_commit": commit, "files": entries})
            known = binaries(cfg)
            known.update(entries)
            write_json(cfg.releases / "BINARIES.json", known)
            os.rename(stage, out)
        finally:
            if cold and work.exists():
                _rm_tree(work)
            elif (work / "incoming").exists():
                _rm_tree(work / "incoming")
    print(json.dumps({"built": str(out), "commit": commit,
                      "files": {v["file"]: k for k, v in entries.items()}}, indent=1))
    return 0


def cmd_attest_binary(cfg: "Config", a) -> int:
    """Record, in the owner's own words, which commit an EXISTING binary was built from. It is
    kept as an attestation and every report says so: it is not a build this tool made."""
    if not (a.owner_approved or "").strip():
        raise Refused("attest-binary: --owner-approved carries the owner's own words")
    if a.component not in COMPONENT_SOURCE:
        raise Refused(f"component is one of {', '.join(COMPONENT_SOURCE)}")
    src = cfg.sources.get(COMPONENT_SOURCE[a.component])
    if not src:
        raise Refused(f"no repository is configured for {COMPONENT_SOURCE[a.component]}")
    r = _gitr(src["repo"], "rev-parse", f"{a.commit}^{{commit}}")
    if r.returncode != 0:
        raise Refused(f"{a.commit} is not a commit in {src['repo']}")
    if not os.path.isfile(a.file):
        raise Refused(f"{a.file} does not exist")
    sha = sha_file(a.file)
    known = binaries(cfg)
    if sha in known:
        raise Refused(f"{sha[:12]} is already recorded: {known[sha]['how']}")
    known[sha] = {"component": a.component, "file": os.path.basename(a.file), "repository": str(src["repo"]),
                  "commit": r.stdout.strip(), "at": now(),
                  "how": "ATTESTED by the owner, not built by this tool", "attested": a.owner_approved}
    write_json(cfg.releases / "BINARIES.json", known)
    print(json.dumps({sha: known[sha]}, indent=1))
    return 0


# -- build --------------------------------------------------------------------------

def _git(cfg: Config, *args, check=True) -> str:
    return run(["git", "-C", cfg.repo, *args], check=check).stdout.strip()


def _make_readonly(top: pathlib.Path) -> None:
    for p in top.rglob("*"):
        if p.is_file():
            os.chmod(p, stat.S_IREAD)


def _rm_tree(top: pathlib.Path) -> None:
    def on_error(func, path, _exc):
        os.chmod(path, stat.S_IWRITE)
        func(path)
    shutil.rmtree(top, onerror=on_error)


def _on_remote_branches(cfg: Config, commit: str) -> list[str]:
    r = _gitr(cfg.repo, "branch", "-r", "--contains", commit)
    return (sorted(x.strip() for x in r.stdout.splitlines() if x.strip() and "->" not in x)
            if r.returncode == 0 else [])


#: the platform this tool's releases are built for: their own bin/ is that platform's node binaries
OWN_PLATFORM = "windows-x86_64"
#: what a linked node runs (mars/node_update.rs): the server binary (required), MARS, the MCP bridge
NODE_FILES = ("mentis-server", "mars", "mentis-mcp")


def _node_names(platform: str) -> list[str]:
    exe = ".exe" if platform.startswith("windows-") else ""
    return [f"{name}{exe}" for name in NODE_FILES]


def node_binaries(stage: pathlib.Path, front_commit, mars_commit, given, base_dir=None,
                  base_doc=None) -> dict:
    """RELEASE.json `nodes`: per platform, the binaries a linked node of another build downloads
    from the serving release (`mars/node_update.rs`), `{commit, dir, files: {name: sha256}, ...}`.

    - This release's own platform is its own `bin/` (no copy).
    - `--node-from PLATFORM=DIR` (repeatable): DIR holds that platform's `mentis-server` and `mars`
      (`mentis-mcp` if built) and a `PROVENANCE.json` `{"commit", "mars_commit", "how"}`. The commit
      must be the front's and the MARS commit the release's MARS, and the server binary must embed
      the commit as a build does (checked here; MARS and the bridge do not embed one, so theirs is
      the stated provenance and their digest). They are copied into `nodes/<PLATFORM>/`.
    - A platform not given is carried over from the base release when its binaries are of the
      same commits (and still match their recorded digests); otherwise the release has none for
      it and such a node stays refused work, as before.
    Copies into `stage`; returns the `nodes` document."""
    nodes: dict = {}
    if not (isinstance(front_commit, str) and re.fullmatch(r"[0-9a-f]{40}", front_commit)):
        if given:
            raise Refused("node binaries need the front's source commit, and this release's front "
                          "has none on record")
        return nodes
    adapter_file = "agy-adapter.exe" if OWN_PLATFORM.startswith("windows-") else "agy-adapter"
    gemini_file = "mars-gemini-adapter.exe" if OWN_PLATFORM.startswith("windows-") else "mars-gemini-adapter"
    kimi_file = "mars-kimi-adapter.exe" if OWN_PLATFORM.startswith("windows-") else "mars-kimi-adapter"
    own = {name: sha_file(stage / "bin" / name) for name in [*_node_names(OWN_PLATFORM), adapter_file, gemini_file, kimi_file]
           if (stage / "bin" / name).is_file()}
    if "mentis-server.exe" in own:
        nodes[OWN_PLATFORM] = {"commit": front_commit, "mars_commit": mars_commit, "dir": "bin",
                               "files": own, "how": "this release's own binaries"}
    named: dict[str, pathlib.Path] = {}
    for item in given or []:
        platform, sep, folder = str(item).partition("=")
        if not sep or not re.fullmatch(r"[a-z0-9_]+-[a-z0-9_]+", platform) or not folder:
            raise Refused(f"--node-from {item!r} is not PLATFORM=DIR (e.g. linux-x86_64=/path)")
        if platform == OWN_PLATFORM:
            raise Refused(f"{OWN_PLATFORM} node binaries are this release's own bin/")
        if platform in named:
            raise Refused(f"--node-from names {platform} twice")
        named[platform] = pathlib.Path(folder)
    for platform, folder in named.items():
        server, mars, mcp = _node_names(platform)
        adapter = "agy-adapter.exe" if platform.startswith("windows-") else "agy-adapter"
        gemini = "mars-gemini-adapter.exe" if platform.startswith("windows-") else "mars-gemini-adapter"
        kimi = "mars-kimi-adapter.exe" if platform.startswith("windows-") else "mars-kimi-adapter"
        required = (server, mars, "PROVENANCE.json") + ((adapter,) if adapter_file in own else ()) + ((gemini,) if gemini_file in own else ()) + ((kimi,) if kimi_file in own else ())
        for need in required:
            if not (folder / need).is_file():
                raise Refused(f"--node-from {platform}: {folder / need} does not exist")
        prov = read_json(folder / "PROVENANCE.json") or {}
        if prov.get("commit") != front_commit:
            raise Refused(f"--node-from {platform}: its PROVENANCE.json says commit "
                          f"{prov.get('commit')!r}, but this release's front is {front_commit}")
        if prov.get("mars_commit") != mars_commit:
            raise Refused(f"--node-from {platform}: its PROVENANCE.json says MARS "
                          f"{prov.get('mars_commit')!r}, but this release's MARS is {mars_commit}")
        adapter_digest = prov.get("agy_adapter_sha256")
        if adapter_digest is not None:
            if (not isinstance(adapter_digest, str) or not re.fullmatch(r"[0-9a-fA-F]{64}", adapter_digest)
                    or not (folder / adapter).is_file()
                    or sha_file(folder / adapter) != adapter_digest.lower()):
                raise Refused(f"--node-from {platform}: Agy adapter does not match its stated SHA-256")
        gemini_digest = prov.get("gemini_adapter_sha256")
        if gemini_digest is not None:
            if (not isinstance(gemini_digest, str) or not re.fullmatch(r"[0-9a-fA-F]{64}", gemini_digest)
                    or not (folder / gemini).is_file() or sha_file(folder / gemini) != gemini_digest.lower()):
                raise Refused(f"--node-from {platform}: Gemini adapter does not match its stated SHA-256")
        kimi_digest = prov.get("kimi_adapter_sha256")
        if kimi_digest is not None:
            if (not isinstance(kimi_digest, str) or not re.fullmatch(r"[0-9a-fA-F]{64}", kimi_digest)
                    or not (folder / kimi).is_file() or sha_file(folder / kimi) != kimi_digest.lower()):
                raise Refused(f"--node-from {platform}: Kimi adapter does not match its stated SHA-256")
        if front_commit.encode() not in (folder / server).read_bytes():
            raise Refused(f"--node-from {platform}: {server} does not embed commit {front_commit} "
                          f"(a build from that commit does): it was built from something else")
        target = stage / "nodes" / platform
        target.mkdir(parents=True, exist_ok=True)
        files = {}
        for name in (server, mars, mcp, adapter, gemini, kimi):
            if (folder / name).is_file():
                shutil.copy2(folder / name, target / name)
                files[name] = sha_file(target / name)
                if name == adapter and adapter_digest is not None and files[name] != adapter_digest.lower():
                    raise Refused(f"--node-from {platform}: copied Agy adapter does not match its stated SHA-256")
                if name == gemini and gemini_digest is not None and files[name] != gemini_digest.lower():
                    raise Refused(f"--node-from {platform}: copied Gemini adapter does not match its stated SHA-256")
                if name == kimi and kimi_digest is not None and files[name] != kimi_digest.lower():
                    raise Refused(f"--node-from {platform}: copied Kimi adapter does not match its stated SHA-256")
        nodes[platform] = {"commit": front_commit, "mars_commit": mars_commit,
                           "dir": f"nodes/{platform}", "files": files,
                           "how": prov.get("how") or "given with --node-from",
                           "checked": "the server binary embeds the commit; other binaries' source commits "
                                      "are PROVENANCE.json assertions, and copied bytes are digested"}
    for platform, entry in ((base_doc or {}).get("nodes") or {}).items():
        if platform in nodes or platform == OWN_PLATFORM or not base_dir:
            continue
        if entry.get("commit") != front_commit or entry.get("mars_commit") != mars_commit:
            continue
        source = base_dir / str(entry.get("dir") or "")
        files = entry.get("files") or {}
        adapter = "agy-adapter.exe" if platform.startswith("windows-") else "agy-adapter"
        gemini = "mars-gemini-adapter.exe" if platform.startswith("windows-") else "mars-gemini-adapter"
        kimi = "mars-kimi-adapter.exe" if platform.startswith("windows-") else "mars-kimi-adapter"
        if (adapter_file in own and adapter not in files) or (gemini_file in own and gemini not in files) or (kimi_file in own and kimi not in files):
            continue
        if not files or any(not (source / n).is_file() or sha_file(source / n) != d
                            for n, d in files.items()):
            continue
        target = stage / "nodes" / platform
        target.mkdir(parents=True, exist_ok=True)
        for name in files:
            shutil.copy2(source / name, target / name)
        nodes[platform] = {**entry, "dir": f"nodes/{platform}",
                           "how": f"carried from {base_doc.get('id')}: {entry.get('how')}"}
    return nodes


def _reusable_dist(cfg: Config, commit: str) -> dict | None:
    """The newest intact release whose interface was built clean from a commit with the same
    apps/fluid-web tree as `commit`: {'release', 'built_from', 'apps_fluid_web_tree'}, or None."""
    mine = _git(cfg, "rev-parse", f"{commit}:apps/fluid-web", check=False)
    if not mine:
        return None
    for other in reversed(cfg.all_releases()):
        fe = (other.get("components") or {}).get("frontend") or {}
        bi = fe.get("build_identity") or {}
        src = (other.get("source") or {}).get("commit")
        if not (fe.get("how") == "built" and src and bi.get("commit") == src and bi.get("dirty") is False):
            continue
        if _git(cfg, "rev-parse", f"{src}:apps/fluid-web", check=False) != mine:
            continue
        if verify_release(cfg, other["id"]):
            continue
        if not (cfg.release_dir(other["id"]) / "code" / "apps" / "fluid-web" / "dist" / "index.html").is_file():
            continue
        return {"release": other["id"], "built_from": src, "apps_fluid_web_tree": mine}
    return None


def cmd_build(cfg: Config, a) -> int:
    commit = _git(cfg, "rev-parse", f"{a.commit}^{{commit}}")
    subject = _git(cfg, "log", "-1", "--format=%s", commit)
    commit_time = _git(cfg, "log", "-1", "--format=%ct", commit)
    if not a.describe.strip():
        raise Refused("--describe says in plain words what this release contains; it is required")
    prior = cfg.all_releases()
    # THE BINARIES TEST SERVES, by default -- not whichever release was built last, which may
    # be another assignment's candidate (A-reversions T8).
    test_name = next((n for n, e in cfg.envs.items() if e.get("role") == "test"), None)
    base = ((cfg.serving(test_name).get("current") or {}).get("release") if test_name else None) \
        or (prior[-1]["id"] if prior else None)
    # FRONT REUSE: unnamed, the front is one already built from these same inputs (FRONT_INPUTS),
    # if there is one; otherwise TEST's (then checked below, as before)
    front_from = pathlib.Path(a.front_from) if a.front_from else (
        matching_front(cfg, commit) or (cfg.release_dir(base) / "bin" if base else None))
    mars_from = pathlib.Path(a.mars_from) if a.mars_from else (
        cfg.release_dir(base) / "bin" / "mars.exe" if base else None)
    if not front_from or not mars_from:
        raise Refused("the first release names its binaries: --front-from DIR --mars-from FILE")
    for need in (front_from / "mentis-launch.exe", front_from / "mentis-server.exe", mars_from):
        if not need.is_file():
            raise Refused(f"{need} does not exist")

    cfg.releases.mkdir(parents=True, exist_ok=True)
    stage = cfg.releases / f".staging-{os.getpid()}"
    if stage.exists():
        _rm_tree(stage)
    code = stage / "code"
    code.mkdir(parents=True)
    try:
        # -- code: exactly the commit, no working tree involved
        tar = subprocess.run(["git", "-C", str(cfg.repo), "archive", "--format=tar", commit],
                             capture_output=True, check=True).stdout
        with tarfile.open(fileobj=io.BytesIO(tar)) as t:
            t.extractall(code, filter="data")

        # -- interface
        dist = code / "apps" / "fluid-web" / "dist"
        if a.dist_from:
            if not (a.dist_reason or "").strip():
                raise Refused("--dist-from adopts bytes this tool did not build: --dist-reason says why")
            shutil.copytree(a.dist_from, dist)
            dist_how = {"how": "adopted", "from": str(a.dist_from), "reason": a.dist_reason}
        elif not getattr(a, "rebuild_dist", False) and (reuse := _reusable_dist(cfg, commit)):
            # THE SAME INTERFACE SOURCE, ALREADY BUILT: the bytes an intact release built clean
            # from a commit whose apps/fluid-web is this commit's tree. Nothing outside
            # apps/fluid-web goes into the build, and frontend_matches_commit verifies exactly
            # this (a digest an intact release built clean from the same tree).
            shutil.copytree(cfg.release_dir(reuse["release"]) / "code" / "apps" / "fluid-web" / "dist", dist)
            dist_how = {"how": "reused", **reuse}
        else:
            work = cfg.root / "build" / commit[:12]
            if work.exists():
                run(["git", "-C", cfg.repo, "worktree", "remove", "--force", work], check=False)
            work.parent.mkdir(parents=True, exist_ok=True)
            run(["git", "-C", cfg.repo, "worktree", "add", "--detach", work, commit])
            try:
                web = work / "apps" / "fluid-web"
                npm = shutil.which("npm.cmd") or shutil.which("npm")
                env = {**os.environ, "SOURCE_DATE_EPOCH": commit_time}
                run([npm, "ci", "--no-audit", "--no-fund"], cwd=web, env=env, timeout=1800)
                run([npm, "run", "build"], cwd=web, env=env, timeout=1800)
                shutil.copytree(web / "dist", dist)
            finally:
                run(["git", "-C", cfg.repo, "worktree", "remove", "--force", work], check=False)
            dist_how = {"how": "built", "command": "npm ci && npm run build",
                        "node": run(["node", "--version"]).stdout.strip()}
        if not (dist / "index.html").is_file():
            raise Failed("the interface build holds no index.html")

        # -- binaries: reused bytes, with where they came from
        bindir = stage / "bin"
        bindir.mkdir()
        for name in ("mentis-launch.exe", "mentis-server.exe"):
            shutil.copy2(front_from / name, bindir / name)
        optional = {comp: name for comp, name in OPTIONAL_BINARIES.items()
                    if (front_from / name).is_file()}
        for name in optional.values():
            shutil.copy2(front_from / name, bindir / name)
        shutil.copy2(mars_from, bindir / "mars.exe")
        adapters = {comp: name for comp, name in MARS_ADAPTER_BINARIES.items()
                    if (mars_from.parent / name).is_file()}
        for name in adapters.values():
            shutil.copy2(mars_from.parent / name, bindir / name)
        front_prov = (read_json(front_from / "PROVENANCE.json")
                      or read_json(front_from / "FRONT-PROVENANCE.json") or {})
        mars_prov = (read_json(mars_from.parent / "PROVENANCE.json")
                     or read_json(mars_from.parent / "MARS-PROVENANCE.json") or {})
        if (mars_from.parent / "FRONT-PROVENANCE.json").is_file() and not read_json(
                mars_from.parent / "PROVENANCE.json"):
            mars_prov = read_json(mars_from.parent / "MARS-PROVENANCE.json") or {}
        write_json(bindir / "FRONT-PROVENANCE.json", front_prov)
        write_json(bindir / "MARS-PROVENANCE.json", mars_prov)
        # the front is THIS commit's front only if everything it is built from (FRONT_INPUTS) is the same
        known = binaries(cfg)
        named = {}
        for comp, name in (("front", "mentis-server.exe"), ("launcher", "mentis-launch.exe"),
                           ("mars", "mars.exe"), *optional.items(), *adapters.items()):
            entry = known.get(sha_file(bindir / name))
            if not entry or entry.get("component") != comp:
                raise Refused(
                    f"{name} ({sha_file(bindir / name)[:12]}) is not a binary this tool knows the source "
                    f"commit of: a release names the exact commit of everything in it. Build it with "
                    f"`build-binaries --component {'mars' if comp == 'mars' or comp in MARS_ADAPTER_BINARIES else 'front'} --commit C` and "
                    f"pass --front-from / --mars-from, or have the owner attest it (`attest-binary`)")
            named[comp] = entry
        for comp in adapters:
            if named[comp].get("commit") != named["mars"].get("commit"):
                raise Refused(f"{comp} was not built from this release's MARS commit")
        front_src = named["front"]["commit"]
        same = None
        if front_src:
            same = same_front_inputs(cfg.repo, front_src, commit, _front_entry_inputs(cfg, front_src))
        if same is not True and not (a.front_differs_ok or "").strip():
            raise Refused(
                f"the reused front was built from {front_src or 'an unrecorded commit'}, and what a front is "
                f"built from ({', '.join(FRONT_INPUTS)}) at "
                f"{commit[:12]} is {'different' if same is False else 'not comparable'}: build the front "
                f"from this commit and pass --front-from, or say why the older front is right with "
                f"--front-differs-ok")

        shutil.copy2(code / "tools" / "release_modernize" / "route-table.json", stage / "route-table.json")

        schema = json.loads(run([cfg.python, "-B", "-X", "utf8", "-c", SCHEMA, code]).stdout)
        why = release_exposes_unrepaired_index(schema.get("migrations"))
        if why:
            raise Refused(f"no release is built from {commit[:12]}: {why}")
        components = {
            "backend": {"commit": commit, "digest": backend_digest(code), **schema},
            "frontend": {"commit": commit, "digest": dist_digest(dist), **dist_how,
                         "build_identity": read_json(dist / "build-identity.json"),
                         "index_sha256": sha_file(dist / "index.html")},
            "front": {"sha256": sha_file(bindir / "mentis-server.exe"), "source_commit": front_src,
                      "crates_same_as_commit": same, "differs_ok": a.front_differs_ok or None,
                      "how": named["front"]["how"]},
            "launcher": {"sha256": sha_file(bindir / "mentis-launch.exe"),
                         "source_commit": named["launcher"]["commit"], "how": named["launcher"]["how"]},
            "mars": {"sha256": sha_file(bindir / "mars.exe"), "commit": named["mars"]["commit"],
                     "version": mars_prov.get("version"), "how": named["mars"]["how"]},
            "route_table": {"sha256": sha_file(stage / "route-table.json")},
        }
        for comp, name in optional.items():
            components[comp] = {"sha256": sha_file(bindir / name),
                                "source_commit": named[comp]["commit"], "how": named[comp]["how"]}
        for comp, name in adapters.items():
            components[comp] = {"sha256": sha_file(bindir / name),
                                "source_commit": named[comp]["commit"], "how": named[comp]["how"]}
        key = "|".join(str(components[c].get("digest") or components[c].get("sha256"))
                       for c in sorted(components))
        # what a linked node of another build downloads (mars/node_update.rs)
        base_doc = None
        if base:
            try:
                base_doc = cfg.release(base)
            except Exception:
                base_doc = None
        nodes = node_binaries(stage, front_src, named["mars"]["commit"],
                              getattr(a, "node_from", None) or [],
                              cfg.release_dir(base) if base else None, base_doc)
        others = {p: e["files"] for p, e in nodes.items() if p != OWN_PLATFORM}
        if others:
            key += "|nodes:" + json.dumps(others, sort_keys=True)
        rid = (f"{time.strftime('%Y%m%d', time.localtime(int(commit_time)))}-{commit[:7]}-"
               f"{hashlib.sha256(key.encode()).hexdigest()[:8]}")
        if cfg.release_dir(rid).exists():
            raise Refused(f"release {rid} already exists: the same commit and the same components")
        write_json(code / "BUILD.json", {"version": rid, "release": rid, "commit": commit,
                                         "built_at": now(), **schema})
        run([cfg.python, "-m", "compileall", "-q", code / "mentis"], check=False)
        doc = {
            "format": 1, "id": rid, "created_at": now(), "description": a.describe.strip(),
            "source": {"repository": str(cfg.repo), "commit": commit, "subject": subject,
                       "commit_time": int(commit_time),
                       # WHERE IT CAME FROM, for whoever reads the record later: which pushed
                       # branches held it when it was built, and who built it.
                       "on_remote": _on_remote_branches(cfg, commit),
                       "built_by": os.environ.get("MENTIS_BUILT_BY") or os.environ.get("USERNAME") or "",
                       "binaries_from": base},
            "components": components,
            "nodes": nodes,
            "runtime": {"python": cfg.python, "packages_sha256": packages_digest(cfg.python),
                        "note": "the interpreter and its installed packages are shared by every "
                                "environment and are not inside the release. This is their digest "
                                "at build time; TEST records the digest it verifies the release on, "
                                "and production is refused unless it matches that"},
            "migration": {"schema_target": schema["schema_target"],
                          "min_reader_after": schema["min_reader_after"],
                          "note": "deploy runs `mentis.migrate --plan` against the environment's Brain "
                                  "and says what it would apply before applying anything"},
            "files": tree_files(stage),
        }
        write_json(stage / "RELEASE.json", doc)
        _make_readonly(stage)
        # the index first: a folder under a release's name always has its digest on record
        index = cfg.index()
        index[rid] = sha_file(stage / "RELEASE.json")
        write_json(cfg.releases / "INDEX.json", index)
        try:
            os.rename(stage, cfg.release_dir(rid))
        except OSError:
            index.pop(rid, None)
            write_json(cfg.releases / "INDEX.json", index)
            raise
    except BaseException:
        if stage.exists():
            _rm_tree(stage)
        raise
    print(json.dumps({"built": rid, "path": str(cfg.release_dir(rid)), "commit": commit,
                      "description": doc["description"],
                      "frontend": components["frontend"]["digest"][:12],
                      "backend": components["backend"]["digest"][:12]}, indent=1))
    return 0


def verify_release(cfg: Config, rid: str) -> list[str]:
    top = cfg.release_dir(rid)
    manifest = top / "RELEASE.json"
    if not manifest.is_file():
        return [f"{manifest} does not exist"]
    recorded = cfg.index().get(rid)
    if not recorded:
        return [f"release {rid} is not in {cfg.releases / 'INDEX.json'}: it was not built by this tool here"]
    if sha_file(manifest) != recorded:
        return ["RELEASE.json is not the manifest recorded when the release was built"]
    doc = cfg.release(rid)
    if doc.get("id") != rid:
        return [f"the folder is named {rid} and its manifest says {doc.get('id')}"]
    have = tree_files(top)
    have.pop("RELEASE.json", None)
    problems = []
    for rel, want in doc["files"].items():
        if have.get(rel) != want:
            problems.append(f"{rel} is {'missing' if rel not in have else 'changed'}")
    for rel in have:
        if rel not in doc["files"]:
            problems.append(f"{rel} was added")
    return problems


def cmd_verify(cfg: Config, a) -> int:
    problems = verify_release(cfg, a.release)
    print(json.dumps({"release": a.release, "intact": not problems, "problems": problems[:20]}, indent=1))
    return 0 if not problems else 1


def cmd_releases(cfg: Config, a) -> int:
    for r in cfg.all_releases():
        gates = gate_state(cfg.acceptance(r["id"]))
        print(f"{r['id']}  {r['created_at']}  {r['description']}")
        print(f"    commit {r['source']['commit'][:12]}  schema {r['migration']['schema_target']}  "
              + "  ".join(f"{g}: {gates[g]}" for g in GATES))
    return 0


# -- observing an environment ---------------------------------------------------------

def observe(cfg: Config, name: str) -> dict:
    """What `name` is actually serving now, component by component, by content."""
    env = cfg.env(name)
    url = f"http://127.0.0.1:{env['port']}"
    out = {"environment": name, "label": env["label"], "role": env["role"], "url": url,
           "up": False, "components": {}, "notes": []}
    launch = read_json(pathlib.Path(env["run_dir"]) / "launch.json")
    try:
        server = http_json(url + "/api/server")
    except Exception as exc:                                    # noqa: BLE001
        out["why_down"] = f"{type(exc).__name__}: {exc}"
        return out
    out["up"] = True
    out["brain"] = server.get("corpus")
    out["reports_release"] = (server.get("release") or {}).get("release")
    if os.path.normcase(os.path.abspath(str(server.get("corpus")))) != os.path.normcase(
            os.path.abspath(env["brain"])):
        out["notes"].append(f"WRONG BRAIN: the server at {url} holds {server.get('corpus')}, and "
                            f"{name} is {env['brain']}")
    code_root = pathlib.Path((server.get("release") or {}).get("path")
                             or (server.get("code") or {}).get("root") or "")
    comp = out["components"]
    # backend: the code root the process says it runs from, by content, and whether it changed
    # under the process since it started
    now_tree = server.get("checkout_now") or {}
    comp["backend"] = {
        "from": str(code_root), "digest": backend_digest(code_root) if code_root.is_dir() else None,
        "commit_at_start": (server.get("code") or {}).get("commit"),
        "changed_since_start": now_tree.get("code_changed_since_start"),
        "pid": (server.get("process") or {}).get("pid"),
    }
    if now_tree.get("code_changed_since_start"):
        out["notes"].append("the backend's code on disk changed after the process started: the "
                            "process is not exactly what is on disk")
    # frontend: what the front serves from, by content, and the page it actually answers with
    dist_at = ((launch or {}).get("started_with") or {}).get("dist")
    dist = pathlib.Path(dist_at) if dist_at else HERE / "no-dist-known"
    served_index = None
    try:
        served_index = hashlib.sha256(http(url + "/quiet2")).hexdigest()
    except Exception:                                           # noqa: BLE001
        pass
    comp["frontend"] = {"from": str(dist), "digest": dist_digest(dist) if dist.is_dir() else None,
                        "disk_index_sha256": sha_file(dist / "index.html") if (dist / "index.html").is_file() else None,
                        "served_index_sha256": served_index}
    try:
        comp["frontend"]["build_identity"] = http_json(url + "/build-identity.json")
    except Exception:                                           # noqa: BLE001
        comp["frontend"]["build_identity"] = None
    if served_index and comp["frontend"]["disk_index_sha256"] and \
            served_index != comp["frontend"]["disk_index_sha256"]:
        out["notes"].append("the page served is not the index.html in the dist folder the front was started with")
    # the processes: the front and MARS by the executables they run
    front = (launch or {}).get("front") or {}
    front_alive = process_facts(front["pid"]) if front.get("pid") else None
    if front_alive and str(front_alive.get("start_time")) == str(front.get("start_time")):
        comp["front"] = {"from": front_alive["exe"], "sha256": sha_file(front_alive["exe"]), "pid": front["pid"]}
        owner = port_owner(env["port"])
        if owner != front["pid"]:
            out["notes"].append(f"port {env['port']} is held by pid {owner}, not the launcher's front {front['pid']}")
    else:
        comp["front"] = {"from": None, "sha256": None}
        out["notes"].append("launch.json names no living front process")
    started = (launch or {}).get("started_with") or {}
    table = started.get("route_table")
    comp["route_table"] = {"from": table, "sha256": sha_file(table) if table and os.path.isfile(table) else None}
    # MARS's parent: the front since M1 (it holds MARS and relays it to Python), the backend before
    mars = None
    for parent in (comp["front"].get("pid") or 0, comp["backend"]["pid"] or 0):
        for kid in children(parent) if parent else ():
            if "mars" in (kid.get("name") or "").lower() and kid.get("exe"):
                mars = kid
        if mars:
            break
    comp["mars"] = ({"from": mars["exe"], "sha256": sha_file(mars["exe"]), "pid": mars["pid"]} if mars
                    else {"from": None, "sha256": None,
                          "note": "no MARS process under this front or backend (none started yet, or agents are off)"})

    # which release is that? EVERY observation has to agree; anything that does not is the
    # reason no release is named, never a footnote under a release that is named anyway.
    env_agents = bool(env.get("agents", False))
    packages = packages_digest(cfg.python)
    out["python_packages"] = packages
    blocking = [n for n in out["notes"]]
    if now_tree.get("code_changed_since_start") is not False:
        blocking.append("whether the backend's code changed since the process started is not known to be no")
    if not served_index or served_index != comp["frontend"]["disk_index_sha256"]:
        blocking.append("the page served could not be matched to the dist folder on disk")
    if env_agents and not comp["mars"]["sha256"]:
        blocking.append("agents are on but no MARS process runs under this front or backend")
    if not env_agents and comp["mars"]["sha256"]:
        blocking.append("agents are off but a MARS process runs under this backend")
    matches, reasons = {}, {}
    for r in cfg.all_releases():
        c = r["components"]
        same = {
            "backend": c["backend"]["digest"] == comp["backend"]["digest"],
            "frontend": c["frontend"]["digest"] == comp["frontend"]["digest"]
                        and c["frontend"]["index_sha256"] == served_index
                        and (c["frontend"].get("build_identity") or {}).get("commit")
                        == (comp["frontend"].get("build_identity") or {}).get("commit"),
            "front": c["front"]["sha256"] == comp["front"]["sha256"],
            "route_table": c["route_table"]["sha256"] == comp["route_table"]["sha256"],
            "mars": (c["mars"]["sha256"] == comp["mars"]["sha256"]) if env_agents else True,
            # TEST is where a release's runtime is established, so nothing is required of it
            # there; production must be on what TEST last verified the release with
            "python_packages": (env["role"] != "production"
                                or expected_packages(cfg, r["id"]) in (None, packages)),
        }
        matches[r["id"]] = same
    whole = [rid for rid, same in matches.items() if all(same.values())]
    reported = out.get("reports_release")
    if reported and whole and reported not in whole:
        blocking.append(f"the server reports release {reported}, and its content is {whole[-1]}")
    if reported in whole:
        whole = [reported]
    out["serves_release"] = whole[-1] if whole and not blocking else None
    if not out["serves_release"]:
        out["why_no_release"] = "; ".join(blocking) if blocking else "its components match no one release"
        out["component_releases"] = {k: [rid for rid, same in matches.items() if same[k]]
                                     for k in ("backend", "frontend", "front", "route_table", "mars",
                                               "python_packages")}
    else:
        rdir = cfg.release_dir(out["serves_release"])
        out["launched_from_release_folder"] = (
            reported == out["serves_release"]
            and all(_under(str(p), os.path.normcase(os.path.abspath(str(rdir))))
                    for p in (code_root, dist, comp["front"]["from"] or "nowhere",
                              comp["route_table"]["from"] or "nowhere",
                              *([comp["mars"]["from"] or "nowhere"] if env_agents else []))))
    recorded = (cfg.serving(name).get("current") or {}).get("release")
    out["recorded_release"] = recorded
    if recorded and recorded != out["serves_release"]:
        out["notes"].append(f"serving.json says {recorded}, but what is running is "
                            f"{out['serves_release'] or 'no recorded release'}")
    return out


def cmd_status(cfg: Config, a) -> int:
    seen = {name: observe(cfg, name) for name in cfg.envs}
    releases = {r["id"]: r for r in cfg.all_releases()}
    report = {"observed_at": now(), "environments": seen, "candidate": None, "production_lifecycle": None}
    prod = [s for s in seen.values() if s["role"] == "production"]
    prod_release = prod[0].get("serves_release") if prod else None
    if prod_release:
        report["production_lifecycle"] = lifecycle(cfg, prod_release, seen)
    for s in seen.values():
        rid = s.get("serves_release")
        hist = [h["release"] for h in cfg.serving(s["environment"]).get("history", [])]
        s["can_roll_back_to"] = next((h for h in reversed(hist) if h != rid and h in releases), None)
        if s["role"] == "test" and rid and rid != prod_release:
            blockers = promotion_blockers(cfg, rid, seen)
            report["candidate"] = {
                "release": rid, "description": releases[rid]["description"],
                "gates": gate_state(cfg.acceptance(rid)),
                # never an unconditional "ready": the production Brain's own migration plan is
                # made only at promotion, after the owner's words, and can still refuse
                "checks_passed": not blockers, "waiting_on": blockers,
                "still_decided_at_promotion": [
                    "the owner's approval of this promotion",
                    "the migration plan of the production Brain, which is made only then and can refuse"],
                "promotion_would_need": promotion_needs(cfg, rid) if not blockers else []}
    if a.json:
        print(json.dumps(report, indent=1))
        return 0
    for s in seen.values():
        print(f"{s['label']}  {s['url']}  ({s['role']})")
        if not s["up"]:
            print(f"    NOT ANSWERING: {s.get('why_down')}")
            continue
        rid = s.get("serves_release")
        if rid:
            how = "" if s.get("launched_from_release_folder") else \
                "  [same content, started the older way, not from the release folder]"
            print(f"    serves release {rid}{how}")
            print(f"        {releases[rid]['description']}")
        else:
            print(f"    serves NO recorded release: {s.get('why_no_release')}")
            for k, ids in (s.get("component_releases") or {}).items():
                print(f"        {k}: {', '.join(ids) if ids else 'matches no release'}")
        c = s["components"]
        print(f"    backend   {str(c['backend']['digest'])[:12]}  started at commit "
              f"{str(c['backend']['commit_at_start'])[:12]}  pid {c['backend']['pid']}")
        bi = c["frontend"].get("build_identity") or {}
        print(f"    interface {str(c['frontend']['digest'])[:12]}  built from {str(bi.get('commit'))[:12]}")
        print(f"    front     {str(c['front']['sha256'])[:12]}    mars {str(c['mars']['sha256'])[:12]}"
              f"    python+packages {s.get('python_packages', '')[:12]}")
        print(f"    brain     {s['brain']}")
        print(f"    rollback  {s['can_roll_back_to'] or 'no earlier release recorded for this environment'}")
        for n in s["notes"]:
            print(f"    NOTE: {n}")
        if s["role"] == "production" and rid:
            life = report["production_lifecycle"]
            print("    release lifecycle: " + ("COMPLETE (all eight conditions hold)" if life["complete"] else
                  f"INCOMPLETE, conditions {', '.join(str(n) for n in life['incomplete'])} do not hold "
                  f"(`lifecycle {rid}` says which and why)"))
            if (life.get("emergency") or {}).get("reconciled") is False:
                print("    EMERGENCY EXCEPTION IN FORCE: its source is still not on the remote main")
    cand = report["candidate"]
    if cand:
        print(f"CANDIDATE under test: {cand['release']}: {cand['description']}")
        print("    " + "   ".join(f"{g}: {v}" for g, v in cand["gates"].items()))
        if cand["checks_passed"]:
            print("    EVERY CHECK THAT CAN BE MADE WITHOUT TOUCHING PRODUCTION HAS PASSED.")
            print("    Still decided at promotion, and able to refuse it:")
            for item in cand["still_decided_at_promotion"]:
                print(f"        {item}")
            for need in cand["promotion_would_need"]:
                print(f"        and the promotion would need {need}")
        else:
            print("    NOT READY:")
            for w in cand["waiting_on"]:
                print(f"        {w}")
    else:
        print("CANDIDATE under test: none (TEST serves what DAY-TO-DAY serves, or is down)")
    return 0


# -- starting and stopping ------------------------------------------------------------

#: what a test environment's front needs to start the governed TEST deploy (front/release.rs)
RELEASE_TOOLING_VARS = ("MENTIS_RELEASE_PYTHON", "MENTIS_RELEASE_TOOL", "MENTIS_RELEASE_CONFIG",
                        "MENTIS_RELEASE_LOGS")


def _release_tooling(cfg: Config, env: dict) -> dict:
    """The release tool, Python, environments file and log folder the governed TEST deploy uses,
    for a test environment's launcher; empty values for every other role."""
    if env.get("role") != "test":
        return {var: "" for var in RELEASE_TOOLING_VARS}
    return dict(zip(RELEASE_TOOLING_VARS, (
        os.path.abspath(cfg.python), os.path.abspath(__file__), os.path.abspath(cfg.path),
        os.path.abspath(cfg.state(env["name"]) / "governed-releases"))))


def _launch_cmd(cfg: Config, env: dict, rid: str) -> pathlib.Path:
    rdir = cfg.release_dir(rid)
    run_dir = env["run_dir"]
    mars = f'"{rdir / "bin" / "mars.exe"}"'
    if env.get("mars_data"):
        mars += f' --data-dir "{env["mars_data"]}"'
    lines = ["@echo off", "chcp 65001 >nul", 'set "PYTHONIOENCODING=utf-8"']
    # an environment's own machine-wide state (source bindings, caches, MARS data): without
    # these a copy of a Brain shares its original's, because they are keyed by the Brain's id
    for var, value in (env.get("env") or {}).items():
        lines.append(f'set "{var}={value}"')
    for var in env.get("unset") or ():
        lines.append(f'set "{var}="')
    # THE GOVERNED TEST DEPLOY (`initiate_release`, front/release.rs) runs exactly this release
    # tool, with this Python and this environments file -- the ones every other deploy of TEST
    # uses, so the environment it relaunches is the one this launcher describes -- and keeps its
    # output in the environment's own state folder. They are written here, by the tool that
    # starts the environment, never found on PATH or in the serving release's folder. Only a
    # test environment's front may start that deploy; every other front has them explicitly
    # empty, so the operation refuses there in words.
    for var, value in _release_tooling(cfg, env).items():
        lines.append(f'set "{var}={value}"')
    if env.get("agents", False):
        lines += [f'set "MARS_BACKENDS_FILE={env["backends"]}"',
                  f"set MENTIS_MARS_COMMAND={mars} stdio"]
        if cfg.mars_local_python:
            lines.append(f'set "MARS_LOCAL_PYTHON={cfg.mars_local_python}"')
    else:
        # AGENTS OFF, EXPLICITLY. An empty MENTIS_MARS_COMMAND falls back to `mars` on PATH,
        # which may be another environment's. What runs instead is a copy of agents_off.py in
        # the environment's own folder: it says agents are off and exits, so MARS is never reached, no
        # runtime is listed, and every dispatch fails and is recorded as failed. Nothing that
        # later appears on disk can turn it into a MARS.
        off = cfg.state(env["name"]) / "agents_off.py"
        off.parent.mkdir(parents=True, exist_ok=True)
        off.write_bytes((HERE / "agents_off.py").read_bytes())
        lines += [f'set MENTIS_MARS_COMMAND="{cfg.python}" -I "{off}"', 'set "MARS_BACKENDS_FILE="']
    lines += [
        f'if not exist "{run_dir}" mkdir "{run_dir}"',
        f'del /q "{run_dir}\\launcher.exit" 2>nul',
        f'cd /d "{rdir / "code"}"',
        f'"{rdir / "bin" / "mentis-launch.exe"}" "{env["brain"]}" --port {env["port"]} '
        f'--private-port {env["private_port"]} --workspace "{env["workspace"]}" '
        f'--python "{cfg.python}" --code "{rdir / "code"}" '
        f'--front "{rdir / "bin" / "mentis-server.exe"}" '
        f'--dist "{rdir / "code" / "apps" / "fluid-web" / "dist"}" --run-dir "{run_dir}" '
        f'--route-table "{rdir / "route-table.json"}" 1>>"{run_dir}\\launcher.log" 2>&1',
        f'echo %errorlevel% >"{run_dir}\\launcher.exit"', ""]
    path = cfg.state(env["name"]) / "launch.cmd"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("\r\n".join(lines), "utf-8")
    return path


def _answering(env: dict) -> bool:
    try:
        http(f"http://127.0.0.1:{env['port']}/api/server", timeout=5)
        return True
    except Exception:                                           # noqa: BLE001
        return False


def _open_runs(env: dict):
    """How many runs THIS server holds (a process is inside them), or None when that could not
    be read. Runs the record calls open but nobody holds -- a copied Brain is full of its
    original's -- are history a restart cannot end, and are not counted."""
    rows = _open_rows(env)
    return None if rows is None else sum(1 for r in rows if r.get("held_here"))


def _open_rows(env: dict):
    """The record's open runs as the server lists them, or None when it could not say. An
    answer that carries `why_not` is the server saying it could not ask: that is not zero."""
    try:
        got = http_json(f"http://127.0.0.1:{env['port']}/api/working")
    except Exception:                                           # noqa: BLE001
        return None
    if not isinstance(got, dict) or got.get("why_not") or not isinstance(got.get("open"), list):
        return None
    return got["open"]


def _activity_words(at) -> str:
    if isinstance(at, (int, float)) and at > 0:
        ago = max(0, int(time.time() - at))
        return (time.strftime("%Y-%m-%d %H:%M", time.localtime(at))
                + (f", {ago // 3600} h {ago % 3600 // 60} min ago" if ago >= 3600 else f", {ago // 60} min ago"))
    return str(at) if at else "not recorded"


def in_flight_words(env: dict, most: int = 20) -> str:
    """The runs this server holds, each with its runtime, state and LAST ACTIVITY (the record's
    `at`), for a refusal: the owner or the agent decides what to do about them (owner 12-05 09:20).
    Whether a run is stale is not judged here (longrun's Work lifecycle reports that)."""
    rows = _open_rows(env)
    if rows is None:
        return "the runs in flight could not be listed"
    held = [r for r in rows if r.get("held_here")]
    if not held:
        return "none is listed now"
    said = [f"{r.get('run')} ({r.get('runtime') or 'runtime ?'}, {r.get('state') or 'state ?'}, "
            f"last activity {_activity_words(r.get('at') or r.get('started_at'))})" for r in held[:most]]
    return "; ".join(said) + (f"; and {len(held) - most} more" if len(held) > most else "")


class _NoDrain(Exception):
    """The server was not asked to drain and is not draining: it has no such route (a release
    from before the drain), or the request never reached it."""


#: How often a waiting switch asks a draining server again. Each ask is the owner-authorized
#: call that keeps it draining (the server lets a drain go by itself after 120 s without one).
DRAIN_ASK_EVERY_S = 5.0

#: THE LONGEST A DEPLOYMENT'S DRAIN HOLDS NEW WORK (owner 12-05 09:20: a production deploy's
#: drain held every new owner post for 30 min while it waited for a stale run). A longer
#: `--wait-for-runs` waits WITHOUT holding anything until its last DRAIN_HOLD_MAX_S (or until no
#: run is in flight), and only then drains; a refusal lists the runs in flight with their last
#: activity (`in_flight_words`).
DRAIN_HOLD_MAX_S = 180.0
#: How often a wait that holds nothing looks again at the runs in flight.
QUIET_LOOK_EVERY_S = 5.0

#: WHAT `stop_env` MAY TAKE, EVERY STEP BY NAME. Each step between the server's last answer
#: and the kill of the backend (which is what starts runs) has its own timeout, and a step
#: that runs out FAILS the stop (`_bounded`): nothing here waits without a bound.
FRONT_STOP_TIMEOUT_S = 90.0         # the launcher's `stop --front` command
FRONT_EXIT_WAIT_S = 45.0            # then the front is given this long to exit, or is killed
FRONT_EXIT_POLL_S = 1.0             # between two looks at whether it has
TASKKILL_TIMEOUT_S = 30.0           # one `taskkill /T /F` of a recorded process tree
PORTS_FREE_WAIT_S = 30.0            # AFTER the backend is killed, for its ports to be free
#: THE LONGEST `stop_env` CAN TAKE BEFORE THE BACKEND HAS BEEN KILLED: the sum of every bound on
#: its slowest path, in the order the steps happen.
STOP_BEFORE_KILL_MAX_S = (
    IDENTITY_CHECK_TIMEOUT_S                                    # is the front still the recorded one
    + FRONT_STOP_TIMEOUT_S                                      # the front's stop command
    + FRONT_EXIT_WAIT_S + IDENTITY_CHECK_TIMEOUT_S + FRONT_EXIT_POLL_S   # the wait: its last look
                                                                # may begin just inside the wait
    + IDENTITY_CHECK_TIMEOUT_S + TASKKILL_TIMEOUT_S             # the front, killed if still there
    + IDENTITY_CHECK_TIMEOUT_S + TASKKILL_TIMEOUT_S)            # the backend tree, killed
#: Beyond the sum: starting each of those processes, and this tool's own steps between them.
STOP_MARGIN_S = 30.0
#: HOW LONG A SERVER BEING STOPPED IS ASKED TO STAY DRAINING (its `stopping` phase): strictly
#: longer than the stop can take to kill the backend, so the drain cannot run out before the
#: process that starts runs is gone. Still a bound: a stop that never happens frees the server.
STOP_DRAIN_S = STOP_BEFORE_KILL_MAX_S + STOP_MARGIN_S


def _bounded(args, timeout: float, what: str) -> subprocess.CompletedProcess:
    """One step of a stop, with its bound. A step that does not finish in time FAILS the stop,
    saying which: the stop is then not known to have happened, and is never reported as done."""
    try:
        return run(args, check=False, timeout=timeout)
    except subprocess.TimeoutExpired as exc:
        raise Failed(f"{what} did not finish within {timeout:.0f} s, so the stop was abandoned "
                     f"part way: what is still running is not known") from exc


def _drain_ask(env: dict, on: bool, reason: str = "", stopping_s: float | None = None,
               token: str | None = None, force: bool = False) -> dict:
    """Ask the server to stop starting runs (`on`), or to take work again, through its owner
    route. Returns its answer: the drain as it stands and `held`, the dispatches it has
    admitted and not finished, both read by the server in one moment. `token` is the id of
    the drain this tool set, sent with every later call about it (extend, stopping, clear):
    the server acts on that drain only. An answer with `ok: false` changed nothing.

    Raises `_NoDrain` when the server cannot have started draining (404: a release without the
    route; or the connection was refused), `Refused` when it will not take the request from
    this tool (the owner's authentication: `MENTIS_OWNER_TOKEN`, or trusted-local mode), and
    `Failed` when the request went out and no usable answer came back, which is not known
    either way."""
    headers = {"X-Mentis-Client": "1", "Content-Type": "application/json"}
    if os.environ.get("MENTIS_OWNER_TOKEN"):
        headers["Authorization"] = "Bearer " + os.environ["MENTIS_OWNER_TOKEN"]
    req = urllib.request.Request(
        f"http://127.0.0.1:{env['port']}/api/server/drain", method="POST", headers=headers,
        data=json.dumps({**({"on": True, "reason": reason,
                             **({"stopping": True, "seconds": stopping_s} if stopping_s else {})}
                            if on else {"on": False, **({"force": True} if force else {})}),
                         **({"drain": token} if token else {})}).encode("utf-8"))
    try:
        with urllib.request.urlopen(req, timeout=15.0) as resp:
            got = json.loads(resp.read().decode("utf-8"))
    except urllib.error.HTTPError as exc:
        if exc.code == 404:
            raise _NoDrain("the server has no drain route (a release from before it)") from exc
        if exc.code in (401, 403):
            raise Refused(f"{env['name']}: the server refused the request to drain (HTTP {exc.code}): "
                          f"draining is the owner's, so this tool needs the owner's session "
                          f"(MENTIS_OWNER_TOKEN) unless the installation is trusted-local. "
                          f"Nothing was stopped") from exc
        raise Failed(f"the drain request was answered HTTP {exc.code}") from exc
    except urllib.error.URLError as exc:
        if isinstance(exc.reason, ConnectionRefusedError):
            raise _NoDrain("the server did not accept the connection for a drain request") from exc
        raise Failed(f"the drain request was not answered: {exc.reason}") from exc
    except Exception as exc:                                    # noqa: BLE001
        raise Failed(f"the drain request's answer could not be read: {type(exc).__name__}: {exc}") from exc
    held = got.get("held") if isinstance(got, dict) else None
    if isinstance(held, bool) or not isinstance(held, int) or held < 0 \
            or not isinstance(got.get("ok"), bool) \
            or (on and got["ok"] and not (isinstance(got.get("draining"), dict)
                                         and isinstance(got.get("drain"), str) and got["drain"]
                                         and token in (None, got["drain"]))):
        raise Failed(f"the drain request's answer is not one this tool can read: {str(got)[:200]}")
    return got


def drain_for_the_stop(env: dict, reason: str, token: str) -> dict:
    """THE LAST THING BEFORE THE STOP: have the server mark this tool's drain (`token`) as
    `stopping`, which it does only if it holds nothing, deciding both in one moment, and then
    keeps draining for STOP_DRAIN_S -- longer than `stop_env` can take to kill the backend.
    Returns what the record keeps of it. Raises `Refused` (the caller clears the drain) when
    the server holds something after all, did not say it is stopping, or would not stay
    draining long enough.

    HOW LONG IT LASTS is the duration the server states (`lasts_s`, measured on its monotonic
    clock), never a difference of two wall-clock times."""
    asked = time.monotonic()
    try:
        got = _drain_ask(env, True, reason, stopping_s=STOP_DRAIN_S, token=token)
    except (_NoDrain, Failed) as exc:
        raise Refused(f"{env['name']}: could not read whether runs are in flight ({exc}). "
                      f"Nothing was stopped: wait for the work to finish") from exc
    d = got.get("draining") if isinstance(got.get("draining"), dict) else {}
    if got["ok"] is not True or got["held"] or d.get("phase") != "stopping":
        raise Refused(f"{env['name']}: " + (
            f"{got['held']} run(s) are in flight and a restart ends them" if got["held"] else
            f"the server did not enter its stopping phase "
            f"({got.get('refused') or 'it answered without one'})")
            + ". Nothing was stopped: wait for the work to finish")
    lasts = d.get("lasts_s")
    if isinstance(lasts, bool) or not isinstance(lasts, (int, float)) or lasts <= STOP_BEFORE_KILL_MAX_S:
        raise Refused(f"{env['name']}: the server would stay draining for {lasts} s while it is "
                      f"stopped, and stopping it can take {STOP_BEFORE_KILL_MAX_S:.0f} s before its "
                      f"backend is killed. Nothing was stopped")
    return {"phase": "stopping", "stopping_at": got.get("at"), "stopping_until": d.get("expires_at"),
            "stopping_lasts_seconds": round(lasts, 1),
            "stop_before_kill_max_seconds": STOP_BEFORE_KILL_MAX_S,
            "_asked": asked}


def _drain_clear(env: dict, token: str | None) -> str:
    """Tell the server to end THIS TOOL'S drain (`token`) and take work again; a drain that is
    not this one is not touched. Never raises: it is what a `finally` calls, and a server that
    cannot be told lets the drain go by itself (its bound) or is not running."""
    if not token:
        return "was never known to be set, so nothing was cleared"
    try:
        got = _drain_ask(env, False, token=token)
        if not got.get("cleared"):
            return f"was not this tool's to clear any more ({got.get('refused')})"
        # GRACEFUL DRAINING: what the drain held, the server released on clearing it
        rel = got.get("released") if isinstance(got.get("released"), dict) else {}
        started, not_started = rel.get("started") or 0, rel.get("not_started") or 0
        if not (started or not_started):
            return "cleared"
        return (f"cleared, and the server released what it held for the deployment: "
                f"{started} start(s) begun on it now"
                + (f", {not_started} not started (why is in the record)" if not_started else ""))
    except BaseException as exc:                                # noqa: BLE001
        return f"could not be cleared by this tool ({type(exc).__name__}: {exc}); the server ends it by itself"


def drain_to_quiet(env: dict, reason: str, wait_s: float = 0.0) -> dict:
    """Have the server stop starting runs, and return once it holds none: {"used": True, ...}
    with the server STILL DRAINING, so nothing can start before it is stopped. The caller
    stops it, or clears the drain (`_drain_clear`) if it does not.

    `held` is the server's own count, read in the moment it set (or extended) the drain, so
    zero means no dispatch is anywhere between starting and finished and none can begin. What
    it lists as held runs (`/api/working`) is read as well: both must be zero.

    With runs held it waits up to `wait_s`, asking again every DRAIN_ASK_EVERY_S (which is
    also what keeps the server draining), and then, like every other way of not reaching
    quiet, CLEARS THE DRAIN and refuses: nothing was stopped and work resumes.

    GRACEFUL DRAINING (a server with `holds` in its flag): while it drains, the child work of
    the runs it holds still starts (and is counted in `held`), and every other new dispatch is
    accepted and HELD in the record -- users can still post. Giving up releases those held
    starts on the same server, once; a switch that goes ahead leaves them to the next server's
    start. No run is ever ended by waiting: only `--interrupt-runs` with the owner's words
    does that.

    {"used": False, "why": ...} when the server cannot drain (`_NoDrain`): nothing is draining,
    and the caller falls back to counting.

    THE DRAIN IS THIS CALL'S OWN: the server's first answer names it (`id`), every later call
    here and by the caller names it back, and only it is ever cleared. A server already
    draining for somebody else is refused, untouched.

    THE HOLD IS BOUNDED (owner 12-05 09:20): nothing is held while the wait still has more than
    DRAIN_HOLD_MAX_S to go -- the runs in flight are only looked at, every QUIET_LOOK_EVERY_S, and
    the drain begins as soon as none is (or the last DRAIN_HOLD_MAX_S begins). Once draining, it
    holds new work for DRAIN_HOLD_MAX_S at most, whatever the wait asked for."""
    t0 = time.monotonic()
    unheld_until = t0 + max(0.0, wait_s - DRAIN_HOLD_MAX_S)
    while time.monotonic() < unheld_until:
        if _open_runs(env) == 0:
            break                        # nothing in flight now: drain (it reads `held` itself)
        time.sleep(max(0.0, min(QUIET_LOOK_EVERY_S, unheld_until - time.monotonic())))
    held_from = time.monotonic()
    deadline = min(t0 + wait_s, held_from + DRAIN_HOLD_MAX_S)
    try:
        got = _drain_ask(env, True, reason)
    except _NoDrain as exc:
        return {"used": False, "why": str(exc)}
    except Failed as exc:
        # whether a drain was set is not known, and its id is not either: it cannot be named,
        # so it is not cleared here and ends by its bound
        raise Refused(f"{env['name']}: could not read whether runs are in flight ({exc}; if a "
                      f"drain was set it ends by itself within 120 s). Nothing was stopped: wait "
                      f"for the work to finish") from exc
    if not got["ok"]:
        d = got.get("draining") or {}
        raise Refused(f"{env['name']}: the server would not drain for this deployment "
                      f"({got.get('refused')}" + (f": draining since {d.get('since')} for "
                      f"{d.get('by')}, {d.get('reason')!r}" if d else "") + "). Nothing was "
                      f"stopped, and that drain was not touched")
    token = got["drain"]
    quiet = False
    try:
        while True:
            held = got["held"]
            listed = _open_runs(env) if held == 0 else None
            if held == 0 and listed == 0:
                quiet = True
                d = got["draining"]
                return {"used": True, "id": token, "held": 0, "since": d.get("since"),
                        "by": d.get("by"),
                        "waited_seconds": round(time.monotonic() - t0, 1),
                        "starts_refused": d.get("refused"),
                        "starts_refused_listed": d.get("refused_starts"),
                        # GRACEFUL DRAINING: those starts are HELD in the record, and the
                        # next server starts them once; child work of held runs started
                        "starts_held": d.get("refused") if d.get("holds") else 0,
                        "children_admitted": d.get("children_admitted")}
            if held == 0 and listed is None:
                raise Refused(f"{env['name']}: could not read whether runs are in flight. Nothing was "
                              f"stopped: wait for the work to finish")
            left = deadline - time.monotonic()
            if left <= 0:
                n = held or listed
                d = got.get("draining") or {}
                # GIVING UP CLEANLY: the drain is cleared here (not again below), so what it
                # held is released on this server and the refusal can say so
                quiet = True
                said = _drain_clear(env, token)
                raise Refused(f"{env['name']}: {n} run(s) are in flight and a restart ends them"
                              + (f" (waited {int(time.monotonic() - t0)} s for them, the last "
                                 f"{int(time.monotonic() - held_from)} s with the server "
                                 + ("holding new work and letting their child work start)"
                                    if d.get("holds") else "starting nothing new)")
                                 if wait_s > 0 else "")
                              + f". In flight: {in_flight_words(env)}"
                              + ". Nothing was stopped: wait for the work to finish, or decide about "
                                f"those runs. No run was ended; the drain {said}")
            time.sleep(min(DRAIN_ASK_EVERY_S, left))
            try:
                got = _drain_ask(env, True, reason, token=token)
            except (_NoDrain, Failed) as exc:
                raise Refused(f"{env['name']}: could not read whether runs are in flight ({exc}). "
                              f"Nothing was stopped: wait for the work to finish") from exc
            if not got["ok"]:
                raise Refused(f"{env['name']}: the server is no longer draining for this "
                              f"deployment ({got.get('refused')}). Nothing was stopped")
    finally:
        if not quiet:
            _drain_clear(env, token)


def _unheld(env: dict):
    """{run id: when it started} for runs the record calls open and no process holds, or None
    when not known. A run that a restart ended is exactly this afterwards: open, held by nobody."""
    rows = _open_rows(env)
    return None if rows is None else {str(r.get("run")): r.get("started_at") for r in rows
                                      if not r.get("held_here")}


def _server_started(env: dict):
    """When the server process answering for `env` started (epoch seconds), or None."""
    try:
        at = (http_json(f"http://127.0.0.1:{env['port']}/api/server").get("process") or {}).get("started_at")
    except Exception:                                           # noqa: BLE001
        return None
    return at if isinstance(at, (int, float)) else None


def ended_by_restart(before: dict | None, after: dict | None, server_started):
    """What a restart did to runs, from the record read just before the stop and again after
    the start: (ended, not_excluded), or (None, None) when either could not be read.

    `ended`: open and unheld now, and not unheld before: they were held, or began, and the
    restart ended them.

    `not_excluded`: unheld before AND after, and started while the stopped server process was
    alive (or at no readable time, or that process's start is not known). A dispatch records
    its run as started BEFORE the process takes hold of it, so such a run may have been taken
    hold of after it was read and then killed, and nothing read from outside the server can say
    it was not. Only a run that started BEFORE that server process existed is excluded: nothing
    in that process can have been about to hold it."""
    if before is None or after is None:
        return None, None
    ended = sorted(r for r in after if r not in before)
    unsure = []
    for r in after:
        if r in before:
            at = before[r] if before[r] is not None else after[r]
            if not isinstance(at, (int, float)) or not isinstance(server_started, (int, float)) \
                    or at >= server_started:
                unsure.append(r)
    return ended, sorted(unsure)


def _still(pid, start_time) -> bool:
    """Whether `pid` is STILL the process the launcher recorded: a pid can be reused. Bounded
    (`process_facts`): an answer that does not come FAILS, it is never taken for yes or no."""
    try:
        facts = process_facts(pid)
    except subprocess.TimeoutExpired as exc:
        raise Failed(f"whether process {pid} is still the one the launcher recorded could not be "
                     f"established within {IDENTITY_CHECK_TIMEOUT_S:.0f} s") from exc
    return bool(facts) and str(facts["start_time"]) == str(start_time)


def _kill_recorded(recorded: dict) -> bool:
    """Kill the recorded process and its tree, only if it is still that process NOW. The tree
    is the server's own (its MARS and the workers it started)."""
    if not _still(recorded["pid"], recorded["start_time"]):
        return False
    _bounded(["taskkill", "/PID", recorded["pid"], "/T", "/F"], TASKKILL_TIMEOUT_S,
             f"killing the recorded process tree {recorded['pid']}")
    return True


def stop_env(cfg: Config, env: dict) -> list[str]:
    """Stop exactly the processes this environment's launcher recorded, and nothing else."""
    said = []
    run_dir = pathlib.Path(env["run_dir"])
    launch = read_json(run_dir / "launch.json")
    if not launch:
        if port_owner(env["port"]) or port_owner(env["private_port"]):
            raise Refused(f"{env['name']}: its ports are held but {run_dir} has no launch.json, so this "
                          f"tool cannot tell whose processes those are and stops nothing")
        return ["nothing was running"]
    if os.path.normcase(os.path.abspath(launch["brain"])) != os.path.normcase(os.path.abspath(env["brain"])):
        raise Refused(f"{run_dir}\\launch.json is for Brain {launch['brain']}, not {env['name']}'s")
    launcher = pathlib.Path(launch["front"]["executable"]).with_name("mentis-launch.exe")
    front, py = launch["front"], launch["python"]
    if _still(front["pid"], front["start_time"]):
        r = _bounded([launcher, "stop", "--run-dir", run_dir, "--front"], FRONT_STOP_TIMEOUT_S,
                     "the front's stop command")
        said.append(f"front stop exit {r.returncode}")
        # measured on the monotonic clock: a clock correction cannot lengthen the wait
        deadline = time.monotonic() + FRONT_EXIT_WAIT_S
        while time.monotonic() < deadline and _still(front["pid"], front["start_time"]):
            time.sleep(FRONT_EXIT_POLL_S)
        if _kill_recorded(front):
            said.append("front did not exit on its own and was killed")
    if _kill_recorded(py):
        said.append(f"backend tree {py['pid']} stopped")
    deadline = time.time() + PORTS_FREE_WAIT_S
    while time.time() < deadline and (port_owner(env["port"]) or port_owner(env["private_port"])):
        time.sleep(1)
    if port_owner(env["port"]) or port_owner(env["private_port"]):
        raise Failed(f"{env['name']}: a port is still held after stopping the recorded processes")
    (run_dir / "launch.json").replace(run_dir / "launch.stopped.json")
    return said


def detached_start(command_line: str, cwd) -> str:
    """The PowerShell that starts `command_line` outside this process tree and any job it is in,
    so it outlives the session that ran this; it prints Win32_Process.Create's return value.

    WITH ITS WINDOW HIDDEN (ShowWindow = 0, as docs/cutover/launch-common.ps1 always did). A
    process WMI creates has no console to inherit, so without this `cmd.exe` is given a new,
    visible one: a terminal window over whatever the owner is doing, taking the keyboard focus,
    for as long as the launcher takes to bring the server up. Hidden, the console is still a
    real one, so everything the launcher starts has it to inherit and opens none of its own."""
    return ("$s = New-CimInstance -ClassName Win32_ProcessStartup -ClientOnly -Property @{ ShowWindow = [uint16]0 }; "
            "$r = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{ "
            f"CommandLine = '{command_line}'; CurrentDirectory = '{cwd}'; ProcessStartupInformation = $s }}; "
            "$r.ReturnValue")


def start_env(cfg: Config, env: dict, rid: str, wait=300) -> None:
    problems = verify_release(cfg, rid)
    if problems:
        raise Refused(f"release {rid} is not intact: {problems[:3]}")
    expected = expected_packages(cfg, rid)
    if env["role"] == "production" and not expected:
        raise Refused(f"nothing records the Python and packages release {rid} was verified on, so it "
                      f"cannot be shown to be the tested thing: deploy it to TEST first")
    if env["role"] == "production" and expected != packages_digest(cfg.python):
        raise Refused(f"the shared Python or its installed packages are not what TEST last verified "
                      f"release {rid} on: it would not be the tested thing. Deploy it to TEST again "
                      f"(that verifies it on the Python as it is now), then promote")
    for port in (env["port"], env["private_port"]):
        if port_owner(port):
            raise Refused(f"port {port} is already held (pid {port_owner(port)})")
    if not os.path.isfile(os.path.join(env["brain"], "corpus.db")):
        raise Refused(f"{env['name']} has no Brain at {env['brain']}")
    for d in (env["workspace"], env["run_dir"], env.get("mars_data")):
        if d:
            os.makedirs(d, exist_ok=True)
    cmd = _launch_cmd(cfg, env, rid)
    out = ps(detached_start(f'cmd.exe /d /c "{cmd}"', cfg.release_dir(rid) / "code"))
    if out.strip() != "0":
        raise Failed(f"Win32_Process.Create returned {out}")
    deadline = time.time() + wait
    while time.time() < deadline:
        # the launcher says it is done by writing launch.json, a moment AFTER the server answers
        if _answering(env) and (pathlib.Path(env["run_dir"]) / "launch.json").is_file():
            return
        exit_file = pathlib.Path(env["run_dir"]) / "launcher.exit"
        if exit_file.is_file() and exit_file.read_text().strip() not in ("", "0"):
            log = pathlib.Path(env["run_dir"]) / "launcher.log"
            tail = log.read_text("utf-8", "replace")[-800:] if log.is_file() else ""
            raise Failed(f"the launcher exited {exit_file.read_text().strip()}: {tail}")
        time.sleep(2)
    raise Failed(f"{env['name']} did not answer /api/server within {wait} s")


def _verified_on(cfg: Config, name: str, rid: str) -> None:
    """What answers IS release `rid`, from its folder, on this environment's Brain: or Failed."""
    seen = observe(cfg, name)
    if seen.get("serves_release") != rid or not seen.get("launched_from_release_folder"):
        raise Failed(f"what answers is not {rid} from its release folder: "
                     f"{seen.get('why_no_release') or seen.get('serves_release')}")


def _migrate_plan(cfg: Config, env: dict, rid: str) -> dict:
    code = cfg.release_dir(rid) / "code"
    r = run([cfg.python, "-B", "-X", "utf8", "-m", "mentis.migrate", env["brain"], "--plan"],
            cwd=code, check=False)
    text = (r.stdout or "").strip()
    try:
        plan = json.loads(text)
    except ValueError:
        plan = {"raw": (text or r.stderr.strip())[-600:]}
    return {"exit": r.returncode, "plan": plan, "stderr": r.stderr.strip()[-400:]}


def _needs_migration(planned: dict) -> bool:
    """`mentis.spine.migrations.plan`: `migrations` is the pending list, empty when none."""
    return bool(planned["plan"].get("migrations"))


def switch(cfg: Config, name: str, rid: str, *, why: str, approved: str | None,
           interrupt_runs: bool, migrate: bool, extra: dict | None = None,
           wait_for_runs: float = 0.0, accept_incomplete_erasure: str | None = None,
           initiated_by: dict | None = None) -> dict:
    """Stop `name`, start it on release `rid`, verify what answers IS that release, record it.
    A start that does not verify goes back to the release that was OBSERVED before the stop.

    A server that is up is asked to DRAIN first (`drain_to_quiet`): it starts no new unrelated
    run -- it holds those in the record and the next server starts them -- while the child work
    of the runs it carries goes on, and it is stopped only once it holds none, while it is still
    draining, and marked as stopping for longer than the stop can take (`drain_for_the_stop`).
    `wait_for_runs` is how long to wait for quiet, in seconds; 0 refuses at once when runs are
    held, as it always did. Giving up, or failing before the stop, clears the drain, and the
    server starts what it held; no run is ended without `interrupt_runs`."""
    env = cfg.env(name)
    cfg.release(rid)
    problems = verify_release(cfg, rid)
    if problems:
        raise Refused(f"release {rid} is not intact: {problems[:3]}")
    if env["role"] == "production" and not (approved or "").strip():
        raise Refused(f"{name} is production: --owner-approved carries the owner's own words for this change")
    serving = cfg.serving(name)
    was_up = _answering(env)
    # what to go back to is what was actually running, not what a file remembers
    before = observe(cfg, name).get("serves_release") if was_up else \
        (serving.get("current") or {}).get("release")
    if was_up and not before and env["role"] == "production":
        raise Refused(f"{name} is serving something no recorded release matches, so there would be "
                      f"nothing verified to go back to: record what it serves as a release first")
    runs = 0
    wait_for_runs = 0.0 if interrupt_runs else max(0.0, float(wait_for_runs or 0))
    if was_up:
        runs = _open_runs(env)
        # with a wait asked for, runs that could be counted are waited for below, by the drain
        if (runs is None or (runs and not wait_for_runs)) and not interrupt_runs:
            raise Refused(f"{name}: " + ("could not read whether runs are in flight" if runs is None else
                                         f"{runs} run(s) are in flight and a restart ends them"
                                         f" (in flight: {in_flight_words(env)})")
                          + ". Nothing was stopped: wait for the work to finish. Interrupting it needs "
                            "--interrupt-runs AND --owner-approved with the owner's words for that")
        if interrupt_runs and (runs is None or runs) and not (approved or "").strip():
            raise Refused(f"{name}: --interrupt-runs would end "
                          + ("work that could not be counted" if runs is None else f"{runs} run(s)")
                          + ". That needs explicit authorization: --owner-approved with the owner's "
                            "words for interrupting them. Nothing was stopped")
    planned = _migrate_plan(cfg, env, rid) if os.path.isfile(os.path.join(env["brain"], "corpus.db")) else None
    if planned and planned["exit"] != 0:
        raise Refused(f"release {rid} cannot plan a migration of {name}'s Brain (exit {planned['exit']}): "
                      f"{planned['plan'].get('raw') or planned['stderr']}")
    if planned and planned["plan"].get("problems"):
        raise Refused(f"{name}'s Brain has problems release {rid} will not migrate over: "
                      f"{planned['plan']['problems']}")
    needs = bool(planned and _needs_migration(planned))
    exposed = brain_erasure_findings(release_migrations(cfg, rid),
                                     planned["plan"] if planned else None, needs and migrate,
                                     accept_incomplete_erasure)
    if exposed:
        raise Refused(f"release {rid} is not served on {name}: {'; '.join(exposed)}. Nothing was "
                      f"changed")
    if (accept_incomplete_erasure or "").strip():
        extra = {**(extra or {}), "accepted_incomplete_erasure": accept_incomplete_erasure}
    if needs and not migrate:
        raise Refused(f"release {rid} would migrate {name}'s Brain ({json.dumps(planned['plan'])[:400]}): "
                      f"pass --migrate to allow it. A migrated Brain may not open under the previous release")
    script_backup = None
    drain = None
    if was_up and not interrupt_runs:
        # planning took time. THE SERVER IS ASKED TO DRAIN at the last moment before anything
        # is stopped: it starts no new run from here, and says in the same moment how many it
        # holds. Zero, and it is stopped while still draining, so no run can begin in between.
        # Anything else clears the drain and refuses (inside `drain_to_quiet`)
        drain = drain_to_quiet(env, f"deployment of {rid}: {why}"
                               + (f"; initiated by {initiator_words(initiated_by)}" if initiated_by else ""),
                               wait_for_runs)
        if drain["used"] and initiated_by:
            # E-22: the server names its drain route's principal (the owner's route, which this
            # tool authenticates to); who INITIATED this deployment is the run
            drain["route_by"], drain["by"] = drain.get("by"), initiator_words(initiated_by)
        if drain["used"]:
            runs = 0
        else:
            # a server that cannot drain (a release from before it): count again, as before.
            # This narrows the window to the instant between this answer and the stop, and
            # what the restart ended is read back afterwards
            runs = _open_runs(env)
            if runs is None or runs:
                raise Refused(f"{name}: " + ("could not read whether runs are in flight" if runs is None else
                                             f"{runs} run(s) started while this was being prepared")
                              + f". Nothing was stopped: wait for the work to finish (no drain was "
                                f"available: {drain['why']})")
    drained = bool(drain and drain["used"])
    stop_asked = None
    try:
        # what the record already calls open and unheld, so that what the restart itself ends
        # can be told apart afterwards
        unheld_before = _unheld(env) if was_up else {}
        server_started = _server_started(env) if was_up else None
        if drained:
            # the last thing asked of it: nothing is held AND it stays draining until it is gone
            drain.update(drain_for_the_stop(env, f"deployment of {rid}: {why}", drain["id"]))
            stop_asked = drain.pop("_asked")
        t0 = time.time()
    except BaseException:
        # nothing was stopped: the server takes work again
        if drained:
            _drain_clear(env, drain["id"])
        raise
    try:
        said = stop_env(cfg, env) if (was_up or read_json(pathlib.Path(env["run_dir"]) / "launch.json")) else []
    except Refused:
        # it refused before touching anything: the server takes work again
        if drained:
            _drain_clear(env, drain["id"])
        raise
    except Exception as exc:
        # THE STOP BEGAN AND DID NOT FINISH (a step ran out of its time, a port still held, an
        # interruption): what is still running is not known. A server that is half stopped
        # is NOT told to take work again: its drain stands until its bound, and then ends
        if drained:
            raise Failed(f"{name}: the stop did not finish ({type(exc).__name__}: {exc}). What "
                         f"of {name} is still running is NOT KNOWN. If its backend is still "
                         f"alive it stays draining (stopping), starting no run, for at most "
                         f"{drain['stopping_lasts_seconds']:.0f} s from when the stop began, and "
                         f"then takes work again by itself. Nothing was started: look at "
                         f"`status`") from exc
        raise
    if drained:
        # how long the whole stop took, from before the stopping answer was asked for
        drain["stop_took_seconds"] = round(time.monotonic() - stop_asked, 1)
    migrated = False
    backup = None
    try:
        if needs:
            backup = _backup_before_migration(cfg, env, rid)
            breaking = ["--allow-breaking"] if planned["plan"].get("breaking") else []
            run([cfg.python, "-B", "-X", "utf8", "-m", "mentis.migrate", env["brain"], "--apply",
                 *breaking], cwd=cfg.release_dir(rid) / "code")
            migrated = True
        start_env(cfg, env, rid)
        _verified_on(cfg, name, rid)
        # the start-after-reboot script and the records are part of the switch: all of it
        # happens or the environment goes back to what it was running
        gap = round(time.time() - t0, 1)
        stamp = now()
        # THE DRAIN COVERED THE STOP only if the stop finished inside what the server said it
        # would stay draining for, counted from before that answer was asked for
        stopping = (drained and drain.get("phase") == "stopping"
                    and drain["stop_took_seconds"] < drain["stopping_lasts_seconds"])
        # WHAT THE RESTART ACTUALLY ENDED, read back from the record: a run that began in the
        # instant between the last count and the stop is open and held by nobody now. "No run
        # was interrupted" is said only when this could be read and found none
        if was_up:
            ended, unsure = ended_by_restart(unheld_before, _unheld(env), server_started)
        elif said and said != ["nothing was running"]:
            # it was not answering, so nothing could be read from it, and yet processes of its
            # were alive and were stopped: what they held is not known
            ended, unsure = None, None
        else:
            # nothing of it was running: no run could have been ended, whatever an old record holds
            ended, unsure = [], []
        entry = {"release": rid, "since": stamp, "why": why, "approved": approved,
                 "previous": before, "migrated": migrated, "gap_seconds": gap,
                 "backup_before_migration": backup,
                 "runs_in_flight": runs, "runs_ended_by_restart": ended,
                 # WITH A DRAIN, a run that was open and unheld before the stop cannot have been
                 # about to be taken hold of: the server held no dispatch and started none. It
                 # is excluded by the server's own answer, and listed under `drain` instead
                 "runs_not_excluded": [] if stopping and unsure else unsure,
                 # True: something was ended (or it was explicitly told to). False when the
                 # server was stopped in its STOPPING phase (nothing held, and draining until
                 # after it was gone) and the read-back found nothing ended; or, without that,
                 # ONLY when the record was read back, nothing was ended, and nothing young was
                 # left in doubt. Otherwise None: not known, which is never reported as "no
                 # run interrupted"
                 "runs_interrupted": True if (interrupt_runs and (runs is None or runs)) or ended
                 else (False if stopping or (ended is not None and not unsure) else None),
                 # WHAT THAT ANSWER RESTS ON, in words
                 "runs_interrupted_rests_on": (
                     "the owner's words to interrupt runs" if interrupt_runs and (runs is None or runs)
                     else "the record read back after the restart lists run(s) it ended" if ended
                     else (f"the server's own answer that it held no dispatch and, in the same "
                           f"moment, entered a stopping phase in which it starts none for "
                           f"{drain['stopping_lasts_seconds']} s by its monotonic clock unless "
                           f"this deployment's own drain is cleared; and this tool's stop having "
                           f"finished {drain['stop_took_seconds']} s after it asked for that "
                           f"answer, every step inside its timeout. It covers runs the server "
                           f"starts, not hand-started sessions"
                           + ("; the record read back agrees" if ended is not None
                              else "; the record could not be read back")) if stopping
                     else "the record read back after the restart" if ended is not None
                     else "nothing: the record could not be read back and no drain was used"),
                 # how the server was brought to quiet before the stop, or why it was not asked
                 "drain": ({**drain, "read_back": "could not be read" if ended is None else "read",
                            "excluded_by_drain": unsure or []} if drained
                           else drain or {"used": False, "why": (
                               "runs were interrupted on the owner's words" if was_up
                               else "the server was not answering")}),
                 **(extra or {})}
        acc = cfg.acceptance(rid)
        acc.setdefault("served_in", []).append({
            "environment": name, "role": env["role"], "at": stamp, "verified": True,
            "python_packages": packages_digest(cfg.python),
            "non_path_launch_settings": non_path_launch_settings(cfg, name)})
        history = list(serving.get("history", []))
        if before and before not in {h["release"] for h in history}:
            # what was observed serving before this tool first switched the environment is part
            # of its history: it is what a rollback goes back to
            history.append({"release": before, "since": None, "previous": None,
                            "why": "observed serving, by content, before this switch"})
        new_serving = {**serving, "current": entry, "history": [*history, entry]}
        script_backup = _repoint_start_script(cfg, env, rid)
        try:
            write_json(cfg.state(name) / "serving.json", new_serving)
            cfg.save_acceptance(rid, acc)
        except OSError as exc:
            raise Failed(f"the records could not be written: {exc}") from exc
    except BaseException as exc:                                # noqa: BLE001
        # ANY failure after the stop, of any kind, an interruption included: nothing
        # half-switched is left standing
        undone = []
        if script_backup:
            try:
                shutil.copy2(script_backup, env["start_script"])
            except OSError as exc_s:
                undone.append(f"THE START SCRIPT COULD NOT BE PUT BACK ({exc_s}): {env['start_script']} "
                              f"now starts {rid}; its previous text is {script_backup}")
        try:
            write_json(cfg.state(name) / "serving.json", serving)
        except OSError as exc_r:
            undone.append(f"serving.json could not be put back ({exc_r})")
        back = "nothing to go back to"
        try:
            stop_env(cfg, env)
        except Exception as exc2:                               # noqa: BLE001
            back = (f"COULD NOT STOP THE FAILED START ({type(exc2).__name__}: {exc2}): {name} may be "
                    f"running {rid} unverified")
        else:
            if before and not migrated:
                try:
                    start_env(cfg, env, before)
                    _verified_on(cfg, name, before)
                    back = f"went back to {before}, verified"
                except Exception as exc3:                       # noqa: BLE001
                    back = f"going back to {before} failed too: {exc3}. {name} may be DOWN"
            elif before:
                back = (f"the Brain was migrated, so {before} was NOT started over it: {name} is DOWN "
                        f"and needs a forward fix, or the Brain restored from the backup made before "
                        f"the migration ({(backup or {}).get('backup')}: bounded_backup.py restore "
                        f"<backup> <new folder>, then move it into place with the server stopped)")
        raise Failed(f"{name} did not come up on {rid}: {type(exc).__name__}: {exc}. {back}"
                     + ("".join(f". {u}" for u in undone))) from exc
    return {"environment": name, "now_serves": rid, "was": before, "gap_seconds": gap,
            "migrated": migrated, "backup_before_migration": backup, "stop": said, "runs_ended_by_restart": ended,
            "drain": entry["drain"]}


#: THE deployment sequence (tools/env/README.md "The deployment sequence"), versioned: every
#: deploy/promote/production records the version and the preflight checks it passed in its
#: serving.json entry (`deployment`), so what a release went through can be read back.
SEQUENCE_VERSION = 1
SEQUENCE = ("preflight", "drain", "stop", "backup when migrating", "migration", "start and verify",
            "record", "recovery on failure")


#: THE PREFLIGHT: one named, versioned list per kind of deploy (README "The deployment sequence",
#: step 1). Every check is a refusal before anything changes; a deploy records the list's version
#: and the names it passed (with a note where the owner's recorded words stood in for a check), and
#: `deployment_record` refuses to switch at all unless exactly this list, in this order, passed.
#: Change a list = change PREFLIGHT_VERSION and the README with it.
PREFLIGHT_VERSION = 1
PREFLIGHT = {
    "deploy test": ("release folder intact", "on the pushed integration branch", "this branch's release tool",
                    "reviewer acceptance and local CI", "qualified: passing tests recorded for this tree",
                    "no dropped tests", "no integrated work removed"),
    "deploy": ("release folder intact", "no integrated work removed"),
    "promote": ("release folder intact", "reviewer acceptance and local CI",
                "promotion gates: review, tests, browser, owner, TEST verification, deployment contract"),
    "production": ("release folder intact", "reviewer acceptance and local CI",
                   "promotion gates: review, tests, browser, owner, TEST verification, deployment contract",
                   "integrated and pushed to main",
                   "promotion gates after the push"),
}


def deployment_record(kind: str, passed: dict) -> dict:
    """What a deploy went through, for its serving.json entry. `passed` = {check name: note or ""}
    and must be exactly PREFLIGHT[kind], in order: a deploy that skipped or invented a check does
    not switch (the list, not the caller, defines the preflight)."""
    want = list(PREFLIGHT[kind])
    if list(passed) != want:
        raise Failed(f"preflight {kind!r} v{PREFLIGHT_VERSION}: passed {list(passed)}, the list is {want}. "
                     f"Nothing was switched")
    return {"sequence_version": SEQUENCE_VERSION, "sequence": list(SEQUENCE),
            "preflight": kind, "preflight_version": PREFLIGHT_VERSION, "preflight_passed": want,
            "preflight_notes": {k: v for k, v in passed.items() if v}}


# -- QUALIFICATION (owner section 8, 2026-12-04): "qualify a release" is the comprehensive test
# gate, run ONCE and recorded with the commit's TREE; "deploy a qualified release" only checks that
# record. The integration entry points (integrate.coord.sh / integrate.sh) run the gate, keep its
# log naming the tree, and write it with `mentis_env.py record <rid> tests` before `deploy test`;
# `deploy test` refuses a release whose tree has no passing record. Reuse: a record is per TREE,
# so an identical tree gated before (PRE_GATED_TREE) is qualified without a second gate run.
# Exception: only the owner's words (--qualification-override), recorded before use.

def _qual_dir(cfg: "Config") -> pathlib.Path:
    doc = getattr(cfg, "qualification_doc", None) or {}
    return pathlib.Path(doc.get("records") or (cfg.root / "qualification"))


def release_tree(cfg: "Config", rid: str) -> str:
    src = cfg.release(rid).get("source") or {}
    commit, repo = str(src.get("commit") or ""), str(src.get("repository") or "")
    r = _gitr(repo, "rev-parse", "--verify", "--quiet", commit + "^{tree}") if commit and repo else None
    tree = (r.stdout.strip() if r is not None and r.returncode == 0 else "")
    if not re.fullmatch(r"[0-9a-f]{40}", tree):
        raise Refused(f"release {rid}: the tree of its commit {commit[:12] or '(none)'} cannot be read in "
                      f"{repo or '(no repository)'}")
    return tree


def qualification_records(cfg: "Config", tree: str) -> list[dict]:
    path = _qual_dir(cfg) / f"{tree}.jsonl"
    if not path.is_file():
        return []
    out = []
    for n, line in enumerate(path.read_text("utf-8").splitlines(), 1):
        if line.strip():
            try:
                out.append(json.loads(line))
            except ValueError as exc:
                raise Refused(f"{path} line {n} is damaged ({exc}): no qualification can be read from it")
    return out


def record_qualification(cfg: "Config", rid: str, result: str, by: str, evidence: str,
                         basis: dict | None = None) -> dict:
    """Append a qualification record for release `rid`'s tree. The evidence is the gate's log: it
    must exist and name the full tree id (the integration scripts write it in the log's header),
    and a copy is kept beside the record, so a record cannot point at another tree's run or at
    nothing."""
    tree = release_tree(cfg, rid)
    log = pathlib.Path(evidence)
    if not log.is_file():
        raise Refused(f"a qualification's evidence is the gate log, a file: {evidence} is not one")
    body = log.read_bytes()
    if tree.encode() not in body:
        raise Refused(f"{evidence} does not name tree {tree} (release {rid}'s): a gate log is evidence only "
                      f"for the tree it ran on")
    top = _qual_dir(cfg)
    (top / "logs").mkdir(parents=True, exist_ok=True)
    stamp = time.strftime("%Y%m%d-%H%M%S")
    kept = top / "logs" / f"{tree}-{stamp}-{result}.log"
    kept.write_bytes(body)
    doc = {"at": now(), "release": rid, "commit": cfg.release(rid)["source"]["commit"], "tree": tree,
           "result": result, "by": by, "evidence": str(kept), "evidence_from": str(log),
           "evidence_sha256": hashlib.sha256(body).hexdigest()}
    if basis is not None:
        doc["basis"] = basis             # a focused qualification's references (demoE E2-5)
    with open(top / f"{tree}.jsonl", "a", encoding="utf-8", newline="\n") as f:
        f.write(json.dumps(doc, ensure_ascii=False) + "\n")
        f.flush()
        os.fsync(f.fileno())
    return doc


def qualification_blockers(cfg: "Config", rid: str, role: str) -> list[str]:
    """Why release `rid` is not qualified for an environment of `role`; [] when it is (the LATEST
    record for its tree is a pass whose kept log is intact) or when no gate is configured for
    the role (said on stderr every time)."""
    doc = getattr(cfg, "qualification_doc", None)
    if doc is None or role not in (doc.get("required_for") or []):
        print(f"note: {cfg.path} requires no qualification for {role}: recorded tests are not checked",
              file=sys.stderr)
        return []
    tree = release_tree(cfg, rid)
    recs = qualification_records(cfg, tree)
    if not recs:
        return [f"qualification: no tests recorded for tree {tree[:12]} (release {rid}): run the gate and "
                f"`mentis_env.py record {rid} tests --result pass --by WHO --evidence <gate log naming the tree>`"]
    last = recs[-1]
    if last.get("result") != "pass":
        return [f"qualification: the latest tests record for tree {tree[:12]} is {last.get('result')} "
                f"({last.get('at')}, {last.get('evidence')})"]
    kept = pathlib.Path(str(last.get("evidence") or ""))
    if not kept.is_file() or sha_file(kept) != last.get("evidence_sha256"):
        return [f"qualification: the gate log kept for tree {tree[:12]} ({kept}) is missing or changed"]
    return []


def qualification_gate(cfg: "Config", rid: str, role: str, what: str,
                       override: str | None) -> tuple[list[str], str]:
    """(qualification_blockers, note). With blockers and the owner's words, the words are recorded
    first (a failure to record refuses), then the blockers are waived and the note says so."""
    doc = getattr(cfg, "qualification_doc", None)
    if doc is None or role not in (doc.get("required_for") or []):
        qualification_blockers(cfg, rid, role)                     # says so on stderr
        return [], "not required by this configuration"
    why = qualification_blockers(cfg, rid, role)
    if not why or not (override or "").strip():
        return why, ""
    doc = {"at": now(), "what": what, "release": rid, "owner_words": override.strip(),
           "would_have_refused": " | ".join(why),
           "user": os.environ.get("USERNAME") or os.environ.get("USER")}
    try:
        top = _qual_dir(cfg)
        top.mkdir(parents=True, exist_ok=True)
        with open(top / "overrides.jsonl", "a", encoding="utf-8", newline="\n") as f:
            f.write(json.dumps(doc, ensure_ascii=False) + "\n")
            f.flush()
            os.fsync(f.fileno())
    except OSError as exc:
        return [f"qualification: the owner's override could not be recorded ({exc}): nothing done"], ""
    lifecycle_log(cfg, rid, what, "QUALIFICATION OVERRIDDEN on the owner's recorded words",
                  {"words": override, "waived": why})
    print(f"QUALIFICATION OVERRIDDEN on the owner's recorded words: {'; '.join(why)}", file=sys.stderr)
    return [], "OWNER OVERRIDE recorded"


BOUNDED_BACKUP = HERE.parent / "release_modernize" / "bounded_backup.py"
#: how many of this tool's own pre-migration backups each environment keeps (resources.backups_keep)
BACKUPS_KEEP = 3


def _backup_before_migration(cfg: Config, env: dict, rid: str) -> dict:
    """THE BACKUP STEP (opsmech item 4, 2026-12-04): before a release migrates an environment's
    Brain, with the server already stopped, a BOUNDED backup (tools/release_modernize/
    bounded_backup.py: corpus.db through SQLite's backup API, artifacts hard-linked, small folders
    copied) is made in the environment's own `backups/`, its restore is verified, and this tool's
    backups beyond `resources.backups_keep` are removed (never fewer than two verified ones; never
    another helper's). Any failure raises before the migration, so the switch goes back to the
    release that was running, on the Brain as it was."""
    root = cfg.state(env["name"]) / "backups"
    root.mkdir(parents=True, exist_ok=True)
    stamp = time.strftime("%Y%m%d-%H%M%S")
    dest = root / f"pre-{rid}-{stamp}"
    keep = int(cfg.resources.get("backups_keep") or BACKUPS_KEEP)
    py = [cfg.python, "-I", str(BOUNDED_BACKUP)]
    made = run([*py, "backup", env["brain"], str(dest), "--label", f"before {rid} on {env['name']}"],
               timeout=3600)
    run([*py, "verify-restore", str(dest), str(root / f".restore-check-{stamp}")], timeout=3600)
    kept = run([*py, "retain", str(root), "pre-", str(keep)], check=False, timeout=600)
    return {"backup": str(dest), "restore_verified": True, "made": (made.stdout or "").strip()[-600:],
            "retain": (kept.stdout or kept.stderr or "").strip()[-600:]}


def _repoint_start_script(cfg: Config, env: dict, rid: str):
    """The owner's start-after-reboot script must start what is now served, not what was.
    Exactly one `$Launcher` and one `$WorkingDirectory` line, or nothing is written and the
    switch fails. Returns the kept copy of the script as it was, or None when there is none."""
    if not env.get("start_script"):
        return None
    path = pathlib.Path(env["start_script"])
    if not path.is_file():
        raise Failed(f"{path} (the start script) does not exist")
    text = path.read_text("utf-8-sig")
    cmd = cfg.state(env["name"]) / "launch.cmd"
    new, n1 = re.subn(r"(?m)^\$Launcher\s*=.*$", lambda _m: f"$Launcher = '{cmd}'", text)
    new, n2 = re.subn(r"(?m)^\$WorkingDirectory\s*=.*$",
                      lambda _m: f"$WorkingDirectory = '{cfg.release_dir(rid) / 'code'}'", new)
    if n1 != 1 or n2 != 1:
        raise Failed(f"{path} does not have exactly one $Launcher and one $WorkingDirectory line "
                     f"({n1}, {n2}): it was not changed")
    if new == text:
        return None
    backup = path.with_name(path.name + f".before-{rid}-{time.strftime('%Y%m%d-%H%M%S')}")
    shutil.copy2(path, backup)
    tmp = path.with_name(path.name + ".tmp")
    tmp.write_text(new, "utf-8")
    os.replace(tmp, path)
    return str(backup)


# ---------------------------------------------------------------------------
# WHAT KEEPS INTEGRATED WORK ON TEST (owner, 2026-11-28; evidence:
# evidence/systemic-2026-11-28/A-reversions.md). The ancestry check below held since 11-19,
# yet work still went missing: releases were deployed from commits that existed only in one
# assignment's checkout (19 of 62 deploys), so the next assignment, building from the pushed
# integration branch, could not contain them; and two deploys could pass the check at once.
# So a TEST deploy serves only what is on the PUSHED integration branch, one switch at a time.

def integration_branch(env: dict) -> str:
    return env.get("integration_branch") or "test/integration"


def remote_integration_head(cfg: Config, env: dict) -> str | None:
    """The integration branch's head ON THE REMOTE, fetched so Git can compare with it."""
    branch = integration_branch(env)
    r = _gitr(cfg.repo, "ls-remote", "origin", f"refs/heads/{branch}", timeout=120)
    head = r.stdout.split()[0] if r.returncode == 0 and r.stdout.split() else None
    if head and _gitr(cfg.repo, "fetch", "--quiet", "origin", branch, timeout=600).returncode != 0:
        return None
    return head


def off_integration(cfg: Config, name: str, rid: str) -> str | None:
    """Why release `rid` may not be served by test environment `name`, or None. It must be
    built from a commit on the pushed integration branch, and that branch must still contain
    what `name` serves now (a rewound branch would carry the next deploy past the check)."""
    env = cfg.env(name)
    branch = integration_branch(env)
    head = remote_integration_head(cfg, env)
    if not head:
        return f"origin/{branch} could not be read, so it cannot be shown {rid} is integrated"
    commit = (cfg.release(rid).get("source") or {}).get("commit")
    if _gitr(cfg.repo, "merge-base", "--is-ancestor", str(commit), head).returncode != 0:
        return (f"{rid} is built from {str(commit)[:12]}, which is not on origin/{branch} "
                f"(at {head[:12]}). {name} serves only integrated, pushed work: merge it into "
                f"{branch}, push, build from that commit and deploy that. An experimental preview "
                f"belongs in a preview environment, not in {name}")
    serving = (cfg.serving(name).get("current") or {}).get("release")
    if serving and serving != rid:
        try:
            was = (cfg.release(serving).get("source") or {}).get("commit")
        except Refused:
            was = None
        if was and _gitr(cfg.repo, "merge-base", "--is-ancestor", str(was), head).returncode != 0:
            return (f"origin/{branch} no longer contains what {name} serves ({serving}, "
                    f"{str(was)[:12]}): the branch was rewound or work was deployed without being "
                    f"integrated. Integrate {str(was)[:12]} into {branch} first")
    return None


# -- INTEGRATION BY MENTIS (demonstration E, 2026-12-05): a governed, gated fast-forward ----------
# `integrate-test --commit C` moves the test environment's integration branch ON THE REMOTE forward
# to C, and nothing else: C must contain the branch's head (a fast-forward; never a merge, rebase or
# rewind made here), be covered by current reviewer ACCEPTs and pass local CI where configured
# (tools/env/acceptance.py, the same check as every protected push), and the push goes through the
# repository's INSTALLED pre-push hook, which checks once more at the moment of the push (no
# --no-verify; a repository without the hook in force refuses). It never touches main or any
# production branch: only the branch a TEST environment names. The run that asked is recorded
# (`--initiated-by`, as for a governed deploy). The governed operation is `initiate_release`
# with `action: "integrate"` (crates/mentis-server/src/front/release.rs), offered only to a Work
# whose owner-granted authority names initiate_release.

def _integrations_log(cfg: Config) -> pathlib.Path:
    return cfg.root / "lifecycle" / "integrations.jsonl"


def _log_integration(cfg: Config, doc: dict) -> None:
    path = _integrations_log(cfg)
    path.parent.mkdir(parents=True, exist_ok=True)
    with open(path, "a", encoding="utf-8", newline="\n") as f:
        f.write(json.dumps(doc, ensure_ascii=False) + "\n")
        f.flush()
        os.fsync(f.fileno())


def cmd_integrate_test(cfg: Config, a) -> int:
    name = a.environment or next((n for n, e in cfg.envs.items() if e.get("role") == "test"), None)
    if not name or cfg.env(name).get("role") != "test":
        raise Refused("integrate-test moves only a TEST environment's integration branch. Nothing was pushed")
    env = cfg.env(name)
    branch = integration_branch(env)
    guarded = {f"refs/heads/{(src or {}).get('branch') or 'main'}" for src in cfg.sources.values()} | {"refs/heads/main"}
    if f"refs/heads/{branch}" in guarded:
        raise Refused(f"{branch} is a production source branch: it is never moved from here. Nothing was pushed")
    who = initiator(getattr(a, "initiated_by", None))
    if not re.fullmatch(r"[0-9a-f]{7,40}", str(a.commit or "")):
        raise Refused("--commit is a commit id (7 to 40 hex digits). Nothing was pushed")
    repo = str(cfg.repo)
    acc_mod = _acceptance_module()
    hook = acc_mod.hook_installed(repo)
    if hook:
        raise Refused(f"the acceptance gate's pre-push hook is not in force in {repo} ({hook}): an "
                      f"integration is pushed only through it. Nothing was pushed")
    head = remote_integration_head(cfg, env)
    if not head:
        raise Refused(f"origin/{branch} could not be read. Nothing was pushed")
    full = acc_mod._resolve(repo, a.commit)
    if not full:
        _gitr(repo, "fetch", "--quiet", "origin", timeout=600)
        full = acc_mod._resolve(repo, a.commit)
    if not full:
        raise Refused(f"{a.commit} is not a commit in {repo}, even after fetching origin: push the "
                      f"branch that holds it first. Nothing was pushed")
    record = {"at": now(), "environment": name, "branch": branch, "from": head, "to": full,
              "initiated_by": who}
    if full == head:
        print(json.dumps({**record, "result": "already there", "pushed": False}, indent=1))
        return 0
    if _gitr(repo, "merge-base", "--is-ancestor", head, full).returncode != 0:
        raise Refused(f"{full[:12]} does not contain origin/{branch} ({head[:12]}): an integration from "
                      f"here is a fast-forward only. Merge {branch} into the work, have the result "
                      f"reviewed, and integrate that. Nothing was pushed")
    if getattr(cfg, "acceptance_doc", None) is None:
        raise Refused(f"{cfg.path} configures no acceptance gate: nothing is integrated without one. "
                      f"Nothing was pushed")
    try:
        s = acc_mod.Settings(cfg.acceptance_doc, str(cfg.path))
    except acc_mod.NotCovered as exc:
        raise Refused(f"acceptance: {exc}. Nothing was pushed") from exc
    need = s.requires("test")
    why = acc_mod.uncovered(s, repo, full, exclude=[head], rejections_only=not need) + (
        acc_mod.ci_blockers(s, repo, full) if need else [])
    if why:
        _log_integration(cfg, {**record, "result": "refused", "why": why})
        raise Refused(f"{full[:12]} is not integrated into {branch}: " + "; ".join(why)
                      + ". Nothing was pushed")
    r = _gitr(repo, "push", "--porcelain", "origin", f"{full}:refs/heads/{branch}", timeout=600)
    if r.returncode != 0:
        _log_integration(cfg, {**record, "result": "push refused", "said": (r.stderr or r.stdout)[-2000:]})
        raise Refused(f"the push of {full[:12]} to {branch} was refused (the installed hook checks at "
                      f"the moment of the push; the remote takes fast-forwards only): "
                      f"{' '.join((r.stderr or r.stdout).split())[:1500]}. Nothing was pushed")
    now_head = remote_integration_head(cfg, env)
    done = {**record, "result": "integrated" if now_head == full else "pushed, remote now at "
            + str(now_head), "pushed": True, "remote_now": now_head}
    _log_integration(cfg, done)
    print(json.dumps(done, indent=1))
    return 0 if now_head == full else 1


# -- BUILD AND QUALIFY A RELEASE FROM A MENTIS RUN (demonstration E, item 2, 2026-12-05) ----------
# `release-test --commit C [--qualification-job OP]...` is what the integration scripts did by
# hand between the push and `deploy test`, as one mechanical step a governed run can start
# (initiate_release, action "build"): C must be on the pushed integration line and covered by
# current acceptance; the release is built from exactly C (the front reused when crates/ is the
# same tree as the front TEST serves, else built from C; MARS from the head of its integration
# branch, which must be covered too, built when no binary from it exists); then it is QUALIFIED:
# an identical tree already qualified needs nothing, else the named node job's report (written by
# the server, `reported_by: mentis-job`, read from the Brain the test environment serves,
# read-only) must be the configured qualification gate (`qualification.job`: its repository, its
# steps word for word, its platform) run on a checkout of C's tree; its log, composed from the
# report and naming the tree, is recorded with `record_qualification` (a failed job records a
# failure). A release from C that exists already is reused, not built again.

def _quiet_call(fn, *args) -> tuple[int, str]:
    """Run one of this tool's commands, keeping what it prints (the command's JSON answer)."""
    import contextlib
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        rc = fn(*args)
    return rc, out.getvalue()


def _built(text: str) -> str:
    m = re.search(r'"built": "([^"]+)"', text)
    if not m:
        raise Failed(f"the build said nothing about what it built: {text[-400:]}")
    return m.group(1)


class _Args:
    def __init__(self, **kw):
        self.__dict__.update(kw)


def qualification_job_spec(cfg: Config) -> dict:
    doc = (getattr(cfg, "qualification_doc", None) or {}).get("job")
    if not isinstance(doc, dict) or not doc.get("repo") or not isinstance(doc.get("steps"), list) or not doc["steps"]:
        raise Refused(f"{cfg.path} names no qualification gate a node job may run (qualification.job: repo, "
                      f"steps): a job cannot qualify a release")
    return doc


def _job_brains(cfg: Config, env: dict) -> list[tuple[str, pathlib.Path]]:
    """Where a node job's report may be: the environment's own Brain first, then every Brain the
    acceptance section reads reviews from (mentis_reviews: Work is coordinated in DAY-TO-DAY, so a
    qualification job it dispatched is recorded there, not in TEST's Brain). Read-only."""
    out = [(env["name"], pathlib.Path(env["brain"]))]
    doc = getattr(cfg, "acceptance_doc", None) or {}
    mr = doc.get("mentis_reviews") or {}
    listed = mr.get("brains") or ([{"environment": mr.get("environment"), "brain": mr["brain"]}] if mr.get("brain") else [])
    for b in listed:
        if isinstance(b, dict) and b.get("brain"):
            path = pathlib.Path(b["brain"])
            if all(path.resolve() != p.resolve() for _n, p in out):
                out.append((str(b.get("environment") or path), path))
    return out


def import_qualification_job(cfg: Config, rid: str, op: str, env: dict, who: dict | None) -> dict:
    """Record release `rid`'s qualification from node job `op`'s report (see the section comment).
    Refused when the report is not the configured gate run on the release's tree."""
    import ci_from_job as cj                                    # tools/env/ci_from_job.py
    spec = qualification_job_spec(cfg)
    tree = release_tree(cfg, rid)
    con, reports, looked = None, [], []
    for name, brain in _job_brains(cfg, env):
        try:
            c = cj.open_brain(brain)
        except (SystemExit, sqlite3.Error) as exc:
            looked.append(f"{name} (not readable: {exc})")
            continue
        found = cj.job_reports(c, [op])
        if found:
            con, reports = c, found
            break
        c.close()
        looked.append(name)
    if con is None:
        raise Refused(f"{op}: no report of a node job by that operation on the Brains of {', '.join(looked)} "
                      f"(not ended yet, or not a job)")
    try:
        act_id, _seq, report = reports[-1]
        try:
            job = cj.armed_job(con, op)
        except cj.Refused as exc:
            raise Refused(str(exc)) from exc
    finally:
        con.close()
    want = [(str(s.get("name") or ""), list(s["argv"])) for s in spec["steps"]]
    got = [(str(s.get("name") or ""), s.get("argv")) for s in job.get("steps") or [] if isinstance(s, dict)]
    in_checkout = not any(str(s.get("cwd", ".")) != "." for s in job.get("steps") or [] if isinstance(s, dict))
    focused = None
    if [g[1] for g in got] != [w[1] for w in want] or not in_checkout:
        not_gate = (f"{op}: the job's steps are not the configured qualification gate (qualification.job.steps, "
                    f"word for word, in the checkout): {[w[1] for w in want]}")
        fdoc = (getattr(cfg, "qualification_doc", None) or {}).get("focused")
        if not isinstance(fdoc, dict):
            raise Refused(not_gate)
        if not in_checkout:
            raise Refused(f"{not_gate}; nor a focused qualification: a step runs outside the checkout")
        try:
            focused = _focused_basis(cfg, rid, job)
        except Refused as exc:
            raise Refused(f"{not_gate}; nor a focused qualification (qualification.focused): {exc}") from exc
        spec = {**spec, "requires": list(fdoc.get("requires") or [])}
        want = [(n, a) for n, a in got]
    env_set = job.get("env") or {}
    steering = sorted(k for k in env_set if str(k).upper() not in cj.QUIET_ENV) if isinstance(env_set, dict) else ["env"]
    if steering:
        raise Refused(f"{op}: the job sets {', '.join(steering)} for the gate's steps")
    ws = job.get("workspace") or {}
    if str(ws.get("repo") or "").casefold() != str(spec["repo"]).casefold():
        raise Refused(f"{op}: the job checked out {ws.get('repo')!r}, the gate is of {spec['repo']!r}")
    if spec.get("platform") and job.get("platform") != spec["platform"]:
        raise Refused(f"{op}: the job asked for platform {job.get('platform')!r}, the gate runs on {spec['platform']!r}")
    # B7a (2026-12-05): what the gate's tests need of the node (R1's Brain-data fixtures) is a
    # capability only a node holding it declares; a job that did not require it may have been placed
    # where those tests cannot pass, so it is not the configured gate.
    asked_req = job.get("requires") if isinstance(job.get("requires"), list) else []
    for need in spec.get("requires") or []:
        if need not in asked_req:
            raise Refused(f"{op}: the job does not require {need} (qualification.job.requires): it may have run on "
                          f"a node without what the gate's tests need")
    asked = str(ws.get("commit") or "")
    r = _gitr(cfg.repo, "rev-parse", "--verify", "--quiet", f"{asked}^{{tree}}") if re.fullmatch(
        r"[0-9a-f]{7,40}", asked) else None
    job_tree = r.stdout.strip() if r is not None and r.returncode == 0 else ""
    if job_tree != tree:
        raise Refused(f"{op}: the job checked out {asked or 'nothing'} (tree {job_tree[:12] or 'unknown'}), "
                      f"release {rid} is tree {tree[:12]}: a gate is evidence only for the tree it ran on")
    ran = report.get("job") or {}
    steps = [s for s in ran.get("steps") or [] if isinstance(s, dict)]
    result = str(report.get("result") or "").lower()
    passed = result == "succeeded" and str(ran.get("outcome") or result) == "succeeded" and steps and all(
        s.get("exitCode") == 0 for s in steps)
    lines = [f"== mentis gate log: commit {cfg.release(rid)['source']['commit']} tree {tree} "
             f"(job checkout {asked}) at {now()} on node {ran.get('node')} via node job {op}",
             f"report {act_id} (reported_by {report.get('reported_by')}), result {result}, "
             f"duration {ran.get('durationMs')} ms, node log {(ran.get('placed') or {}).get('log')}",
             "tests: " + " && ".join(" ".join(map(str, a)) for _n, a in want)]
    if focused is not None:
        b = focused["base"]
        lines += [f"FOCUSED qualification (qualification.focused, demoE E2-5): this job on tree {tree} plus the "
                  f"per-tree record of base tree {b['tree']} (commit {b['commit']}, {b['result']} {b['at']}, "
                  f"evidence {b['evidence']})",
                  "changed since the base, each covered by the job:"]
        lines += [f"  {p}  <- {focused['covered_by'][p]}" for p in focused["changed"]]
    for s in steps:
        lines.append(f"step {s.get('name')!r} ({s.get('program')}): exit {s.get('exitCode')}, "
                     f"{s.get('durationMs')} ms")
        for k in ("stdoutTail", "stderrTail", "tail", "outputTail"):
            if s.get(k):
                lines.append(f"--- {k}\n{s[k]}")
    if report.get("summary"):
        lines.append(f"summary: {report['summary']}")
    top = _qual_dir(cfg) / "from-jobs"
    top.mkdir(parents=True, exist_ok=True)
    log = top / f"{tree}-{op}.log"
    log.write_text("\n".join(lines) + "\n", "utf-8")
    by = f"node job {op} on {ran.get('node')}" + (f", started by {initiator_words(who)}" if who else "")
    basis = None if focused is None else {"form": "focused", "job": op, "report": act_id, **focused}
    return record_qualification(cfg, rid, "pass" if passed else "fail", by, str(log), basis=basis)


# -- FOCUSED QUALIFICATION (demoE E2-5, 2026-12-06) -----------------------------------------------
# With `qualification.focused` configured, a node job that is NOT the full gate still qualifies a
# tree when it passed on exactly that tree and its steps cover every path changed since the nearest
# first-parent ancestor whose tree has a passing, intact qualification record (the base). What a step
# covers is read from its words, never assumed: `cargo test` covers the directory of each package it
# names (-p/--package, found by the package's name in the tree's Cargo.toml files), and with
# --workspace/--all every package plus the workspace's own Cargo.toml/Cargo.lock (less each
# --exclude'd package, and then not Cargo.toml/Cargo.lock); `--no-run`, `-- --list` and the like run
# no test and cover nothing. A pytest step covers only the test files it runs: a named test file
# (test_*.py, *_test.py) and the test files and conftest.py beneath a named directory, less
# --ignore/--deselect; a named non-test module or a Rust crate is never covered by pytest (a Python
# source change is not focusable: it needs the full gate). Nothing else covers anything (a build or
# a `cat` runs no tests). Recorded with both references (the job and the base's record); a change the job did
# not cover is refused, naming it. `requires` of the focused form is `qualification.focused.requires`.

FOCUSED_BASE_DEPTH = 200


def tree_qualified(cfg: "Config", tree: str) -> dict | None:
    """The latest qualification record of `tree` when it is a pass whose kept log is intact."""
    recs = qualification_records(cfg, tree)
    if not recs or recs[-1].get("result") != "pass":
        return None
    kept = pathlib.Path(str(recs[-1].get("evidence") or ""))
    if not kept.is_file() or sha_file(kept) != recs[-1].get("evidence_sha256"):
        return None
    return recs[-1]


def _packages(repo: str, commit: str) -> dict:
    """{package name: its directory + "/"} from every Cargo.toml in `commit`'s tree."""
    import tomllib
    out = {}
    listed = _gitr(repo, "ls-tree", "-r", "--name-only", commit).stdout.splitlines()
    for path in listed:
        if path != "Cargo.toml" and not path.endswith("/Cargo.toml"):
            continue
        body = _gitr(repo, "show", f"{commit}:{path}").stdout
        try:
            name = (tomllib.loads(body).get("package") or {}).get("name")
        except tomllib.TOMLDecodeError:
            continue
        if isinstance(name, str) and name and path != "Cargo.toml":
            out[name] = path[: -len("Cargo.toml")]
    return out


# Words that make a `cargo test` run no test: compile only, list, help (cargo's own flags) and the
# test binary's list/ignored-only/help flags after `--`. A filter (`-- name`, `--lib`, `--test t`)
# still runs the package's selected tests and counts (owner: "the targets/tests the change touches").
CARGO_RUNS_NOTHING = {"--no-run", "--help", "-h", "--version", "-V"}
CARGO_HARNESS_RUNS_NOTHING = {"--list", "--ignored", "--help", "-h"}
# pytest options that run no test, read option values, or select tests by something the words cannot
# be checked against (an import name, a glob): such a step covers nothing.
PYTEST_RUNS_NOTHING = {"--collect-only", "--co", "--setup-plan", "--setup-only", "--fixtures", "--fixtures-per-test",
                       "--markers", "--help", "-h", "--version", "-V", "--pyargs", "--ignore-glob", "--trace-config"}
PYTEST_TAKES_VALUE = {"-k", "-m", "-p", "-c", "-o", "-n", "-W", "--rootdir", "--confcutdir", "--basetemp",
                      "--junitxml", "--junit-xml", "--maxfail", "--dist", "--tb", "--durations", "--log-level",
                      "--override-ini", "--ignore", "--deselect", "--import-mode", "--capture", "-r", "--timeout",
                      "--maxprocesses", "--numprocesses", "--cov", "--cov-report", "--log-file", "--color"}


def _pytest_test_file(path: str, under_dir: bool) -> bool:
    """A file pytest collects tests from by its default patterns; a conftest.py counts only inside
    a directory the step runs (pytest loads it for that directory's tests)."""
    name = path.rsplit("/", 1)[-1]
    if name.endswith(".py") and (name.startswith("test_") or name.endswith("_test.py")):
        return True
    return under_dir and name == "conftest.py"


def _step_covers(argv: list, packages: dict, files) -> tuple[list[str], str]:
    """(paths a job step covers: a directory ends in "/"; what it is, in words). `files` is the set
    of file paths of the tree the job ran on."""
    words = [str(a) for a in argv]
    prog = pathlib.PurePath(words[0]).name.lower() if words else ""
    if prog in ("cargo", "cargo.exe"):
        rest = [w for w in words[1:] if not w.startswith("+")]
        sub = next((w for w in rest if not w.startswith("-")), "")
        if sub != "test":
            return [], f"cargo {sub or '(nothing)'} runs no tests"
        harness = rest[rest.index("--") + 1:] if "--" in rest else []
        rest = rest[: rest.index("--")] if "--" in rest else rest
        stops = sorted({w.split("=", 1)[0] for w in rest} & CARGO_RUNS_NOTHING
                       | {w for w in harness} & CARGO_HARNESS_RUNS_NOTHING)
        if stops:
            return [], f"cargo test with {' '.join(stops)} runs no tests"
        named, excluded, whole = [], [], False
        for i, w in enumerate(rest):
            if w in ("-p", "--package") and i + 1 < len(rest):
                named.append(rest[i + 1])
            elif w.startswith("--package="):
                named.append(w.split("=", 1)[1])
            elif w.startswith("-p") and len(w) > 2:
                named.append(w[2:])
            elif w == "--exclude" and i + 1 < len(rest):
                excluded.append(rest[i + 1])
            elif w.startswith("--exclude="):
                excluded.append(w.split("=", 1)[1])
            elif w in ("--workspace", "--all"):
                whole = True
        if whole:
            if excluded:
                # cargo also excludes by glob (`al*`) and by spec (`name@ver`); only an exact package
                # name is known to remove exactly that package, anything else fails closed.
                odd = [x for x in excluded if x not in packages]
                if odd:
                    return [], ("cargo test --exclude " + ", ".join(odd)
                                + " is not exactly a package name of this tree (cargo also reads globs and "
                                "name@version specs), so what it leaves out cannot be told")
                kept = sorted(d for n, d in packages.items() if n not in excluded)
                return kept, "cargo test --workspace --exclude " + " --exclude ".join(excluded)
            return sorted(packages.values()) + ["Cargo.toml", "Cargo.lock"], "cargo test --workspace"
        unknown = [n for n in named if n not in packages]
        if unknown:
            return [], f"cargo test names packages not in this tree: {', '.join(unknown)}"
        if not named:
            return [], "cargo test names no package (-p) and is not --workspace"
        return [packages[n] for n in named], "cargo test -p " + " -p ".join(named)
    is_pytest = prog in ("pytest", "pytest.exe", "py.test") or (
        prog.startswith(("python", "py")) and "-m" in words and words[words.index("-m") + 1:][:1] == ["pytest"])
    if not is_pytest:
        return [], f"{words[0] if words else '(empty)'} is not a test run the focused form reads"
    args = words[words.index("-m") + 2:] if prog not in ("pytest", "pytest.exe", "py.test") else words[1:]
    stops = sorted({w.split("=", 1)[0] for w in args} & PYTEST_RUNS_NOTHING)
    if stops:
        return [], f"pytest with {' '.join(stops)} runs no test the words can be checked against"
    named, left_out, skip = [], [], False
    for i, w in enumerate(args):
        if skip:
            skip = False
            continue
        if w.startswith("-"):
            opt = w.split("=", 1)[0]
            value = w.split("=", 1)[1] if "=" in w else (args[i + 1] if i + 1 < len(args) else "")
            skip = "=" not in w and opt in PYTEST_TAKES_VALUE
            if opt in ("--ignore", "--deselect"):
                left_out.append(value.split("::", 1)[0].replace("\\", "/").strip("/"))
            continue
        named.append(w.split("::", 1)[0].replace("\\", "/").strip("/"))
    paths = set()
    for p in filter(None, named):
        if p in files:
            if _pytest_test_file(p, under_dir=False):
                paths.add(p)
        else:
            paths.update(f for f in files if f.startswith(p + "/") and _pytest_test_file(f, under_dir=True))
    paths = sorted(f for f in paths if not any(f == o or f.startswith(o + "/") for o in left_out if o))
    return paths, "pytest " + " ".join(paths) if paths else "pytest names no test file of this tree"


def _focused_basis(cfg: "Config", rid: str, job: dict) -> dict:
    """The focused form's basis for release `rid` from `job`'s steps, or Refused saying why not."""
    repo = str(cfg.repo)
    commit = cfg.release(rid)["source"]["commit"]
    base = None
    listed = _gitr(repo, "rev-list", "--first-parent", f"--max-count={FOCUSED_BASE_DEPTH}", f"{commit}^")
    for anc in listed.stdout.split() if listed.returncode == 0 else []:
        t = _gitr(repo, "rev-parse", f"{anc}^{{tree}}").stdout.strip()
        rec = tree_qualified(cfg, t) if re.fullmatch(r"[0-9a-f]{40}", t) else None
        if rec is not None:
            base = {"commit": anc, "tree": t, "release": rec.get("release"), "result": rec.get("result"),
                    "at": rec.get("at"), "by": rec.get("by"), "evidence": rec.get("evidence"),
                    "evidence_sha256": rec.get("evidence_sha256")}
            break
    if base is None:
        raise Refused(f"no ancestor of {commit} within {FOCUSED_BASE_DEPTH} first-parent commits has a passing, "
                      f"intact qualification record to build on")
    diff = _gitr(repo, "diff", "--no-renames", "--name-only", base["commit"], commit)
    if diff.returncode != 0:
        raise Refused(f"the change from {base['commit']} to {commit} could not be listed")
    changed = sorted(p for p in diff.stdout.splitlines() if p.strip())
    packages = _packages(repo, commit)
    files = set(_gitr(repo, "ls-tree", "-r", "--name-only", commit).stdout.splitlines())

    covers, said = [], []
    for s in job.get("steps") or []:
        if not isinstance(s, dict) or not isinstance(s.get("argv"), list):
            continue
        paths, words = _step_covers(s["argv"], packages, files)
        said.append(f"{s.get('name') or '?'}: {words}")
        covers += [(p, words) for p in paths]
    covered_by, uncovered = {}, []
    for p in changed:
        hit = next((w for c, w in covers if (p.startswith(c) if c.endswith("/") else p == c)), None)
        if hit is None:
            uncovered.append(p)
        else:
            covered_by[p] = hit
    if uncovered:
        raise Refused(f"changed since base {base['commit'][:12]} (tree {base['tree'][:12]}) and not covered by the "
                      f"job's steps: {', '.join(uncovered)} (the steps cover: {'; '.join(said) or 'nothing'})")
    return {"base": base, "changed": changed, "covered_by": covered_by, "steps": said}


def _mars_integration_head(cfg: Config, env: dict, s) -> str | None:
    """The head of MARS's integration branch a TEST release takes its MARS from, covered by current
    acceptance like Mentis (full acceptance and local CI where required_for names the role, else
    only a recorded rejection refuses); None when no MARS repository is configured."""
    mars = cfg.sources.get("mars") or {}
    if not mars.get("repo"):
        return None
    remote = mars.get("remote") or "origin"
    mb = env.get("mars_integration_branch") or "mars-integration"
    if _gitr(mars["repo"], "fetch", "--quiet", remote, mb).returncode != 0:
        raise Refused(f"MARS {mb} could not be fetched. Nothing was built")
    m = _gitr(mars["repo"], "rev-parse", f"{remote}/{mb}").stdout.strip()
    if not re.fullmatch(r"[0-9a-f]{40}", m):
        raise Refused(f"MARS {mb} could not be read. Nothing was built")
    if s is not None:
        acc_mod = _acceptance_module()
        need = s.requires(env.get("role") or "test")
        why = acc_mod.uncovered(s, mars["repo"], m, rejections_only=not need) + (
            acc_mod.ci_blockers(s, mars["repo"], m) if need else [])
        if why:
            raise Refused((f"MARS {mb} ({m[:12]}) is not covered by current acceptance: " if need else
                           f"a reviewer rejected a commit in MARS {mb} ({m[:12]}), unanswered: ")
                          + "; ".join(why) + ". Nothing was built")
    return m


def cmd_release_test(cfg: Config, a) -> int:
    name = a.environment or next((n for n, e in cfg.envs.items() if e.get("role") == "test"), None)
    if not name or cfg.env(name).get("role") != "test":
        raise Refused("release-test builds a release for a TEST environment only. Nothing was built")
    env = cfg.env(name)
    who = initiator(getattr(a, "initiated_by", None))
    if not re.fullmatch(r"[0-9a-f]{7,40}", str(a.commit or "")):
        raise Refused("--commit is a commit id (7 to 40 hex digits). Nothing was built")
    for op in a.qualification_job or []:
        if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.-]{0,199}", op):
            raise Refused(f"--qualification-job {op!r} is a job's operation id. Nothing was built")
    branch = integration_branch(env)
    head = remote_integration_head(cfg, env)
    if not head:
        raise Refused(f"origin/{branch} could not be read. Nothing was built")
    acc_mod = _acceptance_module()
    commit = acc_mod._resolve(str(cfg.repo), a.commit)
    if not commit or _gitr(cfg.repo, "merge-base", "--is-ancestor", commit, head).returncode != 0:
        raise Refused(f"{a.commit} is not on origin/{branch} (at {head[:12]}): a release for TEST is built "
                      f"only from the pushed integration line. Integrate it first. Nothing was built")
    if getattr(cfg, "acceptance_doc", None) is not None:
        s = acc_mod.Settings(cfg.acceptance_doc, str(cfg.path))
        # as `deploy test` (review B1): full acceptance and local CI only where the section's
        # required_for names the role; elsewhere only a recorded, unanswered rejection refuses
        need = s.requires(env.get("role") or "test")
        why = acc_mod.uncovered(s, str(cfg.repo), commit, rejections_only=not need) + (
            acc_mod.ci_blockers(s, str(cfg.repo), commit) if need else [])
        if why:
            raise Refused((f"{commit[:12]} is not covered by current acceptance: " if need else
                           f"a reviewer rejected a commit in {commit[:12]}, unanswered: ") + "; ".join(why)
                          + ". Nothing was built")
    else:
        s = None
    existing = [r for r in cfg.all_releases() if (r.get("source") or {}).get("commit") == commit
                and not verify_release(cfg, r["id"])]
    mars_head = None if existing else _mars_integration_head(cfg, env, s)
    if getattr(a, "check_only", False):
        # CHECKS ONLY: the governed operation's preflight (initiate_release action build); the
        # build itself repeats every check
        print(json.dumps({"ok": True, "commit": commit, "environment": name, "preflight": "release-test",
                          "reuses": existing[-1]["id"] if existing else None}, indent=1))
        return 0
    if existing:
        rid = existing[-1]["id"]
        how = "reused: a release from exactly this commit exists and is intact"
    else:
        # the front: reused when one was already built from the same inputs (FRONT_INPUTS), else built
        front = matching_front(cfg, commit)
        if front is None:
            front = cfg.root / "binaries" / f"front-{commit[:12]}"
            if not front.is_dir():
                _quiet_call(cmd_build_binaries, cfg, _Args(component="front", commit=commit))
        # MARS: the head of its integration branch, covered like Mentis
        m = mars_head or _mars_integration_head(cfg, env, s)
        mars_from = None
        if m:
            mars_dir = cfg.root / "binaries" / f"mars-{m[:12]}"
            if not (mars_dir / "mars.exe").is_file():
                _quiet_call(cmd_build_binaries, cfg, _Args(component="mars", commit=m))
            mars_from = str(mars_dir / "mars.exe")
        subject = _git(cfg, "log", "-1", "--format=%s", commit)
        rc, said = _quiet_call(cmd_build, cfg, _Args(
            commit=commit, describe=(getattr(a, "describe", None) or f"TEST release of {branch} at {commit[:12]}: "
                                     f"{subject}"),
            front_from=str(front), mars_from=mars_from, front_differs_ok=None, dist_from=None, dist_reason=None))
        rid = _built(said)
        how = "built"
    lifecycle_log(cfg, rid, "release-test", how, {"commit": commit, "initiated_by": who})
    qualified, records = not qualification_blockers(cfg, rid, "test"), []
    for op in a.qualification_job or []:       # every named job is imported, even for a tree qualified before
        records.append(import_qualification_job(cfg, rid, op, env, who))
    qualified = not qualification_blockers(cfg, rid, "test")
    answer = {"built": rid, "commit": commit, "how": how, "qualified": qualified,
              "qualification": records or ("an identical tree was qualified before" if qualified else
                                           "not qualified: run the configured qualification gate as a node "
                                           "job on this commit (qualification.job), or (qualification.focused "
                                           "configured) a node job on this commit whose tests cover what "
                                           "changed since the last qualified ancestor, and name its operation "
                                           "with --qualification-job"),
              "initiated_by": who}
    print(json.dumps(answer, indent=1))
    return 0 if qualified else 3


def tool_differs(cfg: Config, env: dict) -> str | None:
    """Why this copy of the tool may not switch a test environment, or None: it must be the
    copy on the integration branch, so an old checkout's tool is never the one deciding
    (A-reversions T9)."""
    branch = integration_branch(env)
    shown = subprocess.run(["git", "-C", str(cfg.repo), "show",
                            f"origin/{branch}:tools/env/mentis_env.py"], capture_output=True)
    if shown.returncode != 0:
        return None                      # the branch predates this file: nothing to compare
    def norm(b):
        return b.replace(b"\r\n", b"\n")
    if norm(pathlib.Path(__file__).read_bytes()) == norm(shown.stdout):
        return None
    return (f"this copy of the release tool ({__file__}) is not the one on origin/{branch}. "
            f"Run the tool from a checkout of {branch} at its pushed head")


class _EnvLock:
    """ONE SWITCH OF AN ENVIRONMENT AT A TIME (A-reversions T4): an exclusive file in the
    environment's state folder, naming who holds it. A holder that is no longer running is
    said and replaced; a live one refuses the second switch."""

    def __init__(self, cfg: Config, name: str, what: str):
        self.path = cfg.state(name) / "switch.lock"
        self.what = what
        self.busy = "another switch of this environment is in progress"

    def __enter__(self):
        self.path.parent.mkdir(parents=True, exist_ok=True)
        for attempt in (1, 2):
            try:
                fd = os.open(self.path, os.O_CREAT | os.O_EXCL | os.O_WRONLY)
            except FileExistsError:
                held = read_json(self.path, {}) or {}
                pid = held.get("pid")
                if attempt == 1 and pid and not _pid_alive(int(pid)):
                    print(f"note: replacing a switch lock left by process {pid}, no longer running: "
                          f"{held}", file=sys.stderr)
                    stale = self.path.with_name(f"{self.path.name}.stale-{os.getpid()}")
                    try:
                        os.rename(self.path, stale)      # one process wins this
                        stale.unlink(missing_ok=True)
                    except OSError:
                        pass
                    continue
                raise Refused(f"{self.busy}: {held or self.path}. "
                              f"Nothing was changed; try again when it has finished")
            with os.fdopen(fd, "w", encoding="utf-8") as f:
                json.dump({"pid": os.getpid(), "since": now(), "what": self.what}, f)
            return self
        raise Refused(f"could not take {self.path}")

    def __exit__(self, *exc):
        self.path.unlink(missing_ok=True)
        return False


class _BuildLock(_EnvLock):
    """One build of a component at a time: its cache (source path and target dir) is shared."""

    def __init__(self, path: pathlib.Path, what: str):
        self.path, self.what = path, what
        self.busy = "another build of this component is in progress (its build cache is shared)"


def _pid_alive(pid: int) -> bool:
    return bool(process_facts(pid))


_TEST_DEF = re.compile(r"^[ \t]*(?:async\s+)?def\s+(test_\w+)\s*\(", re.M)


def tests_of(top: pathlib.Path) -> set[str]:
    """Every test a release's code carries: `file::name` for the Python suite and each client
    unit file. The record of delivered behaviour is the existing test suite, nothing else."""
    out = set()
    py = top / "tests"
    if py.is_dir():
        for f in py.rglob("test_*.py"):
            rel = f.relative_to(top).as_posix()
            out.update(f"{rel}::{n}" for n in _TEST_DEF.findall(f.read_text("utf-8", errors="replace")))
    ui = top / "apps" / "fluid-web" / "tests"
    if ui.is_dir():
        out.update(f.relative_to(top).as_posix() for f in ui.glob("*_unit.*"))
    return out


def dropped_tests(cfg: Config, rid: str, serving: str | None, removes=()) -> list[str]:
    """The tests release `serving` carries that `rid` no longer does (A-reversions: a change
    inside the integration line removed behaviour while every commit stayed in the history).
    Behaviour is protected by its tests, which the tests gate runs; a release that drops a test
    drops that protection, and is refused unless the deploy names it with --removes-test."""
    if not serving or serving == rid:
        return []
    theirs = tests_of(cfg.release_dir(serving) / "code")
    if not theirs:
        return []
    ours = tests_of(cfg.release_dir(rid) / "code")
    return sorted(t for t in theirs - ours if t not in removes and t.split("::")[0] not in removes)


def integration_dropped(cfg: Config, name: str, rid: str) -> dict | None:
    """What deploying `rid` to test environment `name` would REMOVE from it: None when the
    candidate contains everything the release serving there was built from, else what it lacks.

    TEST IS A PERSISTENT INTEGRATION ENVIRONMENT (owner, 2026-11-19). New work is merged into
    what TEST serves; a candidate built from somewhere else (main, a feature branch alone) drops
    whatever was integrated and is not on that line. This is asked of Git, about the two
    releases' own source commits: the serving release's commit must be an ancestor of the
    candidate's."""
    env = cfg.env(name)
    recorded = (cfg.serving(name).get("current") or {}).get("release")
    if _answering(env):
        # WHAT IS RUNNING decides, not what a file remembers. Something running that no
        # recorded release matches cannot be shown to be contained in anything: refused.
        look = observe(cfg, name)
        serving = look.get("serves_release")
        if not serving:
            return {"serving": None, "commits": [],
                    "why": f"{name} is serving something no recorded release matches "
                           f"({look.get('why_no_release')}), so it cannot be shown that nothing is dropped"}
    else:
        # down: what it last served, by its record. With no current entry, the last release
        # in its history is what was there; only an environment that never served anything
        # is a first deploy with nothing to drop
        history = [h.get("release") for h in cfg.serving(name).get("history", []) if h.get("release")]
        serving = recorded or (history[-1] if history else None)
        if not serving:
            return None
    if serving == rid:
        return None
    try:
        was = (cfg.release(serving).get("source") or {}).get("commit")
    except Refused:
        return {"serving": serving, "commits": [],
                "why": f"the release {name} serves ({serving}) is no longer on record, so it cannot be "
                       f"shown that nothing is dropped"}
    now_ = (cfg.release(rid).get("source") or {}).get("commit")
    repo = cfg.sources["mentis"]["repo"]
    if not was or not now_:
        return {"serving": serving, "why": "a source commit is not recorded, so it cannot be shown "
                                           "that nothing is dropped", "commits": []}
    if str(was) == str(now_):
        return None
    r = _gitr(repo, "merge-base", "--is-ancestor", str(was), str(now_))
    if r.returncode == 0:
        return None
    if r.returncode != 1:
        return {"serving": serving, "why": f"Git could not compare {str(was)[:12]} with {str(now_)[:12]} "
                                           f"in {repo}", "commits": []}
    lacks = _gitr(repo, "log", "--format=%h %s", f"{now_}..{was}").stdout.strip().splitlines()
    return {"serving": serving, "commits": lacks,
            "why": f"{len(lacks)} commit(s) of what {name} serves ({serving}) are not in it"}


def reclaim_after_switch(cfg: Config, what: str) -> None:
    """RECLAMATION IS PART OF THE LIFECYCLE (owner, 2026-11-28): after a successful switch the
    dev host's disposable checkouts, branches and release folders are reclaimed by
    tools/reclaim.py `sweep` -- only what it classifies reclaimable at that moment (clean, fully
    on a pushed integrated branch, untouched for its grace period, not in use, not a serving,
    rollback or retained release). It never fails the switch; what it did is logged and said."""
    if os.environ.get("MENTIS_NO_RECLAIM"):
        return
    tool = HERE.parent / "reclaim.py"
    if not tool.is_file():
        return
    try:
        r = subprocess.run([sys.executable, str(tool), "sweep", "--yes", "--config", str(cfg.path)],
                           capture_output=True, text=True, timeout=900)
        line = next((l for l in reversed(r.stdout.splitlines()) if l.startswith("sweep:")), "")
        print(f"reclaim after {what}: {line or ('exit ' + str(r.returncode))}", file=sys.stderr)
    except Exception as exc:                              # noqa: BLE001
        print(f"reclaim after {what} did not run: {exc}", file=sys.stderr)


#: E-22 (demonstration E, 2026-12-05): WHO initiated a governed deploy. `initiate_release`
#: (crates/mentis-server/src/front/release.rs) passes the calling run's identity as
#: `--initiated-by <JSON object>`; the record names that run, never "the owner". It is a
#: statement of provenance from the server that checked the run's grant, not authority: it
#: carries no words and waives nothing.
INITIATOR_FIELDS = ("execution", "participant", "runtime", "work", "conversation", "run", "persona")


def initiator(text: str | None) -> dict | None:
    """The `--initiated-by` object, checked; None when not given. Refused (nothing changed) when
    it is not an object of known text fields that names the run (`execution` or `participant`)."""
    if text is None or not str(text).strip():
        return None
    try:
        doc = json.loads(text)
    except ValueError:
        doc = None
    if not isinstance(doc, dict):
        raise Refused("--initiated-by is a JSON object naming the run that initiated this deploy. "
                      "Nothing was changed")
    unknown = sorted(k for k in doc if k not in INITIATOR_FIELDS)
    if unknown:
        raise Refused(f"--initiated-by names {', '.join(unknown)}: it holds only {', '.join(INITIATOR_FIELDS)} "
                      f"(provenance, never authority or words). Nothing was changed")
    out = {}
    for k, v in doc.items():
        if v is None:
            continue
        if not isinstance(v, str):
            raise Refused(f"--initiated-by {k} is text. Nothing was changed")
        if len(v) > 200:
            raise Refused(f"--initiated-by {k} is at most 200 characters. Nothing was changed")
        if v.strip():
            out[k] = v.strip()
    if not (out.get("execution") or out.get("participant")):
        raise Refused("--initiated-by names the run (its execution or participant). Nothing was changed")
    return {**out, "through": "initiate_release"}


def initiator_words(who: dict) -> str:
    parts = [f"the run {who['execution']}" if who.get("execution") else "a run"]
    if who.get("participant"):
        parts.append(f"of participant {who['participant']}")
    if who.get("runtime"):
        parts.append(f"on {who['runtime']}")
    if who.get("work"):
        parts.append(f"carrying Work {who['work']}")
    return " ".join(parts) + f", through {who.get('through') or 'initiate_release'}"


def release_of(cfg: Config, given: str) -> str:
    """A release id, or -- given a commit id (7 to 40 hex digits; release ids never are) -- the
    newest intact release built from exactly that commit, so a run that started `release-test`
    can deploy what it built without knowing its id."""
    if not re.fullmatch(r"[0-9a-f]{7,40}", given or "") or cfg.release_dir(given).is_dir():
        return given
    full = _gitr(cfg.repo, "rev-parse", "--verify", "--quiet", f"{given}^{{commit}}").stdout.strip()
    built = [r["id"] for r in cfg.all_releases()
             if full and (r.get("source") or {}).get("commit") == full and not verify_release(cfg, r["id"])]
    if not built:
        raise Refused(f"no intact release is built from commit {given} (release-test builds one). Nothing was changed")
    return built[-1]


def cmd_deploy(cfg: Config, a) -> int:
    env = cfg.env(a.environment)
    if env["role"] == "production":
        raise Refused("production takes releases through `promote`, which checks the gates")
    if env["role"] == "test":
        a.release = release_of(cfg, a.release)
    cfg.release(a.release)
    who = initiator(getattr(a, "initiated_by", None))
    if who and env["role"] != "test":
        raise Refused("only a TEST deploy is initiated by a run (--initiated-by). Nothing was changed")
    check_only = getattr(a, "check_only", False)
    if check_only:
        # CHECKS ONLY: the governed operation's preflight. It carries no owner's words (nothing
        # it could record) and is never followed by the reclaim sweep: it changes nothing.
        given = [flag for flag, value in (
            ("--acceptance-override", getattr(a, "acceptance_override", None)),
            ("--qualification-override", getattr(a, "qualification_override", None)),
            ("--owner-approved", getattr(a, "owner_approved", None)),
            ("--replaces-integration", getattr(a, "replaces_integration", None)),
            ("--removes-test", getattr(a, "removes_test", None)),
            ("--interrupt-runs", getattr(a, "interrupt_runs", False)),
            ("--migrate", getattr(a, "migrate", False))) if value]
        if given:
            raise Refused(f"--check-only only checks: it takes none of {', '.join(given)}. Nothing was changed")
    with _EnvLock(cfg, a.environment, f"deploy {a.release}"):
        rc = _deploy_locked(cfg, env, a)
    if rc == 0 and not check_only:
        reclaim_after_switch(cfg, f"deploy {a.environment} {a.release}")
    return rc


def _deploy_locked(cfg: Config, env: dict, a) -> int:
    passed = {"release folder intact": ""}
    kind = "deploy test" if env["role"] == "test" else "deploy"
    if env["role"] == "test":
        # the integration check fetches the branch, so the tool check reads it fresh
        for check in (lambda: off_integration(cfg, a.environment, a.release),
                      lambda: tool_differs(cfg, env)):
            why = check()
            if why:
                raise Refused(f"release {a.release} is not deployed to {a.environment}: {why}. "
                              f"Nothing was changed")
        unaccepted = acceptance_gate(cfg, a.release, f"deploy {a.environment}",
                                     getattr(a, "acceptance_override", None), env["role"])
        full = _acceptance_required(cfg, env["role"])
        if unaccepted:
            raise Refused(f"release {a.release} is not deployed to {a.environment}: "
                          + ("its commit is not covered by current reviewer ACCEPTs: " if full else
                             "a reviewer rejected a commit in it, unanswered: ") + "; ".join(unaccepted)
                          + ". Nothing was changed. Only the owner's words override this: "
                            "--acceptance-override \"the owner's words\" (recorded)")
        passed["on the pushed integration branch"] = ""
        passed["this branch's release tool"] = ""
        passed["reviewer acceptance and local CI"] = (
            "OWNER OVERRIDE recorded" if (getattr(a, "acceptance_override", None) or "").strip() else
            "" if full or getattr(cfg, "acceptance_doc", None) is None else
            "not required by this configuration: no recorded rejection")
        unqualified, q_note = qualification_gate(cfg, a.release, env["role"], f"deploy {a.environment}",
                                                 getattr(a, "qualification_override", None))
        if unqualified:
            raise Refused(f"release {a.release} is not deployed to {a.environment}: it is not qualified: "
                          + "; ".join(unqualified) + ". Nothing was changed. Only the owner's words override "
                            "this: --qualification-override \"the owner's words\" (recorded)")
        passed["qualified: passing tests recorded for this tree"] = q_note
        removes_tests = [x.strip() for x in (getattr(a, "removes_test", None) or []) if x.strip()]
        serving_now = (cfg.serving(a.environment).get("current") or {}).get("release")
        gone = dropped_tests(cfg, a.release, serving_now, removes_tests)
        if gone:
            raise Refused(f"release {a.release} drops {len(gone)} test(s) that what {a.environment} serves "
                          f"has: {'; '.join(gone[:6])}{' ...' if len(gone) > 6 else ''}. The behaviour they "
                          f"protect goes with them: restore them on the integration branch, or remove them "
                          f"explicitly with --removes-test FILE[::NAME]. Nothing was changed")
        if removes_tests:
            lifecycle_log(cfg, a.release, f"deploy {a.environment}", "REMOVES TESTS",
                          {"tests": removes_tests})
        passed["no dropped tests"] = "removals named" if removes_tests else ""
    dropped = integration_dropped(cfg, a.environment, a.release)
    replaces = (getattr(a, "replaces_integration", None) or "").strip()
    if dropped and not (replaces and (a.owner_approved or "").strip()):
        raise Refused(
            f"release {a.release} would REMOVE integrated work from {a.environment}: {dropped['why']}"
            + (": " + "; ".join(dropped["commits"][:3]) + (" ..." if len(dropped["commits"]) > 3 else "")
               if dropped["commits"] else "")
            + f". {a.environment} is a persistent integration environment: merge the new work into "
              f"what it serves (the integration branch) and deploy that. Nothing was changed. Removing "
              f"integrated work is the owner's decision: --replaces-integration \"what is removed and "
              f"why\" with --owner-approved \"the owner's words\"")
    if dropped:
        lifecycle_log(cfg, a.release, f"deploy {a.environment}", "REPLACES INTEGRATED WORK, on the owner's words",
                      {"dropped": dropped, "said": replaces, "approved": a.owner_approved})
    passed["no integrated work removed"] = "owner's words" if dropped else ""
    # The native governed operation asks the release tool itself to say whether this exact call
    # would be refused, then starts the same command detached. This check changes nothing and the
    # real deploy repeats every check under the environment lock before it switches anything.
    if getattr(a, "check_only", False):
        print(json.dumps({"ok": True, "release": a.release, "environment": a.environment,
                          "preflight": kind}, indent=1))
        return 0
    who = initiator(getattr(a, "initiated_by", None))
    extra = {"deployment": deployment_record(kind, passed)}
    if who:
        extra["initiated_by"] = who
        lifecycle_log(cfg, a.release, f"deploy {a.environment}", "initiated by a run", who)
    print(json.dumps(switch(cfg, a.environment, a.release, extra=extra,
                            why="candidate deployed for testing"
                                + (f" (REPLACES integrated work: {replaces})" if dropped else ""),
                            approved=a.owner_approved, interrupt_runs=a.interrupt_runs,
                            migrate=a.migrate,
                            wait_for_runs=getattr(a, "wait_for_runs", 0.0), initiated_by=who), indent=1))
    return 0


def cmd_promote(cfg: Config, a) -> int:
    name = a.environment or next(n for n, e in cfg.envs.items() if e["role"] == "production")
    env = cfg.env(name)
    if env["role"] != "production":
        raise Refused(f"{name} is not production: use deploy")
    cfg.release(a.release)
    if a.interrupt_runs:
        raise Refused("a promotion never interrupts runs: wait until production has none in flight")
    main_ahead_ok, emergency = getattr(a, "main_ahead_ok", None), getattr(a, "emergency", None)
    blockers = acceptance_gate(cfg, a.release, "promote", getattr(a, "acceptance_override", None))
    blockers += promotion_blockers(cfg, a.release, main_ahead_ok=main_ahead_ok, emergency=emergency,
                                   acceptance_checked=True)
    if blockers:
        lifecycle_log(cfg, a.release, "promote", "refused, nothing was switched", blockers)
        raise Refused(f"release {a.release} is not ready: " + "; ".join(blockers))
    extra = {}
    if (main_ahead_ok or "").strip():
        extra["main_ahead_ok"] = main_ahead_ok
    if (emergency or "").strip():
        # AN EXPLICIT EXCEPTION, on the record with what it waived; `status`, `lifecycle` and the
        # next promotion all keep saying so until the source is on its remote main
        extra["emergency"] = {"words": emergency, "at": now(), "waived": [
            f["text"] for f in contract_findings(cfg, a.release) if f["kind"] in ("main", "ahead")]}
    p_gates = PREFLIGHT["promote"][2]
    extra["deployment"] = deployment_record("promote", {
        "release folder intact": "",
        "reviewer acceptance and local CI": "OWNER OVERRIDE recorded"
        if (getattr(a, "acceptance_override", None) or "").strip() else "",
        p_gates: "EMERGENCY EXCEPTION" if extra.get("emergency") else ""})
    result = switch(cfg, name, a.release, why="promoted from TEST" + (" (EMERGENCY EXCEPTION)" if extra.get("emergency") else ""),
                    approved=a.owner_approved, interrupt_runs=False, migrate=a.migrate, extra=extra or None,
                    wait_for_runs=getattr(a, "wait_for_runs", 0.0))
    lifecycle_log(cfg, a.release, "promote", "done", result)
    print(json.dumps(result, indent=1))
    _REMOTE_SEEN.clear()
    doc = lifecycle(cfg, a.release)
    print_lifecycle(doc)
    if not doc["complete"]:
        raise Failed(f"{name} now serves {a.release}, but the deployment is NOT complete: conditions "
                     f"{doc['incomplete']} do not hold (above)")
    reclaim_after_switch(cfg, f"promote {name} {a.release}")
    return 0


def cmd_rollback(cfg: Config, a) -> int:
    cfg.env(a.environment)
    with _EnvLock(cfg, a.environment, "rollback"):
        return _rollback_locked(cfg, a)


def _rollback_locked(cfg: Config, a) -> int:
    env = cfg.env(a.environment)
    serving = cfg.serving(a.environment)
    recorded = (serving.get("current") or {}).get("release")
    # what it is rolling back FROM is what is actually running, when anything is
    current = observe(cfg, a.environment).get("serves_release") if _answering(env) else recorded
    if _answering(env) and not current:
        raise Refused(f"{a.environment} is serving something no recorded release matches, so what a "
                      f"rollback would be going back from is not known; look at `status` first")
    target = a.to or next((h["release"] for h in reversed(serving.get("history", []))
                           if h["release"] != current), None)
    if not target:
        raise Refused(f"{a.environment} has no earlier release recorded to go back to")
    if target == current:
        raise Refused(f"{a.environment} is already serving {target}")
    served_here = {h["release"] for h in serving.get("history", [])}
    if target not in served_here:
        raise Refused(f"{target} was never served and verified by {a.environment}: a rollback only goes "
                      f"back to a release this environment has run. A release it has not run goes "
                      f"through " + ("promote, with its gates" if env["role"] == "production" else "deploy"))
    rel, cur = cfg.release(target), (cfg.release(current) if current else None)
    if cur and cur["migration"]["min_reader_after"] > rel["migration"]["schema_target"]:
        raise Refused(f"{target} reads Brain schema {rel['migration']['schema_target']}, and the Brain "
                      f"under {current} needs a reader of at least {cur['migration']['min_reader_after']}: "
                      f"going back would not open it. Fix forward")
    removes = (getattr(a, "removes", None) or "").strip()
    if env["role"] == "test" and cur:
        dropped = integration_dropped(cfg, a.environment, target)
        # GOING BACK FROM WORK THAT WAS NEVER INTEGRATED is recovery, not removal: only commits
        # on the integration branch count. Where the branch cannot be read, all of them do.
        head = remote_integration_head(cfg, env) if dropped and dropped.get("commits") else None
        if head:
            kept = [c for c in dropped["commits"]
                    if _gitr(cfg.repo, "merge-base", "--is-ancestor", c.split()[0], head).returncode == 0]
            dropped = {**dropped, "commits": kept} if kept else None
        if dropped and not removes:
            raise Refused(
                f"rolling {a.environment} back to {target} REMOVES integrated work: {dropped['why']}"
                + (": " + "; ".join(dropped["commits"][:5]) if dropped.get("commits") else "")
                + ". Going back on a persistent integration environment is a removal, made "
                  "explicitly: --removes \"what is removed and why\", recorded with the release. "
                  "To keep the work, fix forward on the integration branch instead")
        if dropped:
            lifecycle_log(cfg, target, f"rollback {a.environment}", "REMOVES INTEGRATED WORK",
                          {"dropped": dropped, "said": removes, "from": current})
    print(json.dumps(switch(cfg, a.environment, target,
                            why=f"rolled back from {current}"
                                + (f" (REMOVES integrated work: {removes})" if removes else ""),
                            approved=a.owner_approved, interrupt_runs=a.interrupt_runs, migrate=False,
                            wait_for_runs=getattr(a, "wait_for_runs", 0.0),
                            accept_incomplete_erasure=getattr(a, "accept_incomplete_erasure", None)),
                     indent=1))
    return 0


def cmd_start(cfg: Config, a) -> int:
    env = cfg.env(a.environment)
    if env["role"] == "production" and not (a.owner_approved or "").strip():
        raise Refused(f"{a.environment} is production: --owner-approved carries the owner's own words")
    rid = (cfg.serving(a.environment).get("current") or {}).get("release")
    if not rid:
        raise Refused(f"{a.environment} has no release recorded: "
                      + ("it is still started the older way, by its own start script, until its first promotion"
                         if env["role"] == "production" else "deploy one"))
    if _answering(env):
        print(f"{env['label']} already answers at http://127.0.0.1:{env['port']}")
        return 0
    why = release_exposes_unrepaired_index(release_migrations(cfg, rid))
    if why:
        raise Refused(f"release {rid} is not started on {a.environment}: {why}")
    try:
        start_env(cfg, env, rid)
        _verified_on(cfg, a.environment, rid)
    except Refused:
        raise                                                   # refused before anything started
    except BaseException as exc:                                # noqa: BLE001
        try:
            left = "; it was stopped again: " + ", ".join(stop_env(cfg, env))
        except Exception as exc2:                               # noqa: BLE001
            left = f"; and it could NOT be stopped again: {exc2}"
        raise Failed(f"{type(exc).__name__}: {exc}{left}") from exc
    print(f"{env['label']} on http://127.0.0.1:{env['port']} serving {rid}, verified")
    return 0


def cmd_stop(cfg: Config, a) -> int:
    """Stop an environment. THE SAME RUN GATE AS A SWITCH (M1: the front is MARS's parent, so
    stopping it ends every run, a front-only stop included): with runs held it refuses, unless
    `--wait-for-runs SECONDS` drains to quiet first (child work continues, new work is held -- for
    DRAIN_HOLD_MAX_S at most -- and resumes on the next start) or `--interrupt-runs` with the owner's words ends them."""
    env = cfg.env(a.environment)
    approved = (a.owner_approved or "").strip()
    if env["role"] == "production" and not approved:
        raise Refused(f"{a.environment} is production: --owner-approved carries the owner's own words")
    interrupt = bool(getattr(a, "interrupt_runs", False))
    wait_s = 0.0 if interrupt else max(0.0, float(getattr(a, "wait_for_runs", 0.0) or 0))
    drain = None
    if _answering(env):
        runs = _open_runs(env)
        if (runs is None or runs) and not interrupt and not wait_s:
            raise Refused(f"{a.environment}: " + ("could not read whether runs are in flight" if runs is None
                                                  else f"{runs} run(s) are in flight and a stop ends them")
                          + ". Nothing was stopped: pass --wait-for-runs SECONDS to drain and wait for "
                            "them, or --interrupt-runs AND --owner-approved with the owner's words")
        if interrupt and (runs is None or runs) and not approved:
            raise Refused(f"{a.environment}: --interrupt-runs would end "
                          + ("work that could not be counted" if runs is None else f"{runs} run(s)")
                          + ". That needs --owner-approved with the owner's words. Nothing was stopped")
        if not interrupt:
            drain = drain_to_quiet(env, f"stop of {a.environment}", wait_s)
            if not drain["used"]:
                runs = _open_runs(env)
                if runs is None or runs:
                    raise Refused(f"{a.environment}: " + ("could not read whether runs are in flight"
                                                          if runs is None else f"{runs} run(s) are in flight")
                                  + f". Nothing was stopped (no drain was available: {drain['why']})")
                drain = None
            else:
                try:
                    drain.update(drain_for_the_stop(env, f"stop of {a.environment}", drain["id"]))
                except BaseException:
                    _drain_clear(env, drain["id"])
                    raise
    try:
        said = stop_env(cfg, env)
    except Refused:
        if drain:
            _drain_clear(env, drain["id"])
        raise
    print("\n".join(said))
    return 0


def cmd_record(cfg: Config, a) -> int:
    cfg.release(a.release)
    if len((a.by or "").strip()) < 2 or len((a.evidence or "").strip()) < 8:
        raise Refused("a gate is recorded by somebody, about something: --by names who (for `review`, "
                      "a reviewer other than the author; for `owner`, the owner), and --evidence says "
                      "what was run or read and where its output is. Neither can be blank")
    acc = cfg.acceptance(a.release)
    if a.gate == "tests" and not any(s["role"] == "test" and s.get("verified")
                                     for s in acc.get("served_in", [])):
        # before TEST: this IS the release's qualification (the gate run on its tree), which
        # `deploy test` requires; it is not the promotion `tests` gate (that is said about the
        # release as TEST ran it, below)
        doc = record_qualification(cfg, a.release, a.result, a.by, a.evidence)
        print(json.dumps({"release": a.release, "qualification": doc}, indent=1))
        return 0
    if not any(s["role"] == "test" and s.get("verified") for s in acc.get("served_in", [])):
        raise Refused(f"release {a.release} has not been served and verified in TEST yet: a gate is "
                      f"recorded about the release as TEST ran it, so deploy it there first")
    acc.setdefault("records", []).append({"gate": a.gate, "result": a.result, "by": a.by,
                                          "evidence": a.evidence, "at": now()})
    cfg.save_acceptance(a.release, acc)
    print(json.dumps({"release": a.release, "gates": gate_state(acc)}, indent=1))
    return 0


# -- TEST's data: once, from a supported backup ----------------------------------------

def cmd_snapshot(cfg: Config, a) -> int:
    from snapshot import populate                                # tools/env/snapshot.py
    return populate(cfg, a, sys.modules[__name__])


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(prog="mentis_env", description=__doc__.split("\n\n")[0])
    ap.add_argument("--config", default=str(HERE / "environments.json"))
    sub = ap.add_subparsers(dest="cmd", required=True)
    s = sub.add_parser("status")
    s.add_argument("--json", action="store_true")
    b = sub.add_parser("build")
    b.add_argument("--commit", required=True)
    b.add_argument("--describe", required=True)
    b.add_argument("--front-from")
    b.add_argument("--mars-from")
    b.add_argument("--front-differs-ok")
    b.add_argument("--rebuild-dist", action="store_true",
                   help="build the interface even when an intact release already built the same apps/fluid-web tree")
    b.add_argument("--dist-from")
    b.add_argument("--dist-reason")
    b.add_argument("--node-from", action="append", default=[], metavar="PLATFORM=DIR",
                   help="another platform's node binaries (mentis-server, mars, mentis-mcp + "
                        "PROVENANCE.json) for linked nodes to update from; repeatable")
    sub.add_parser("releases")
    sub.add_parser("verify").add_argument("release")

    def switching(p, env=True):
        if env:
            p.add_argument("environment")
        p.add_argument("--interrupt-runs", action="store_true")
        p.add_argument("--owner-approved")
        p.add_argument("--wait-for-runs", type=float, default=0.0, metavar="SECONDS",
                       help="how long to wait for runs in flight (and their child work) to "
                            "finish; the server holds new work only for the last "
                            f"{int(DRAIN_HOLD_MAX_S)} s of it at most (or once none is in flight); "
                            "held work starts after the switch, or at once if the wait runs out; "
                            "a refusal lists the runs in flight with their last activity "
                            "(default 0: refuse at once)")

    d = sub.add_parser("deploy")
    switching(d)
    d.add_argument("release")
    d.add_argument("--migrate", action="store_true")
    d.add_argument("--removes-test", action="append",
                   help="a test (FILE or FILE::NAME) this release removes on purpose (repeatable); recorded")
    d.add_argument("--acceptance-override", help="the owner's words for deploying a release whose "
                   "commit is not covered by current reviewer ACCEPTs; recorded before anything is done")
    d.add_argument("--qualification-override", help="the owner's words for deploying to TEST a release "
                   "whose tree has no passing recorded tests (`record RELEASE tests` before TEST); recorded first")
    d.add_argument("--check-only", action="store_true", help=argparse.SUPPRESS)
    d.add_argument("--initiated-by", help="TEST only: a JSON object naming the run that initiated this "
                   "deploy (initiate_release passes it); recorded as provenance, never authority")
    d.add_argument("--replaces-integration",
                   help="what integrated work this deploy removes from the test environment, and why; "
                        "needs --owner-approved with the owner's words")
    p = sub.add_parser("promote")
    p.add_argument("release")
    p.add_argument("--environment")
    switching(p, env=False)
    p.add_argument("--migrate", action="store_true")
    p.add_argument("--main-ahead-ok", help="why a commit that main has moved past is the one to run")
    p.add_argument("--acceptance-override", help="the owner's words: promote although the commit is "
                   "not covered by current reviewer ACCEPTs; recorded")
    p.add_argument("--emergency", help="the owner's words for an emergency exception: the source "
                                       "is not on its remote main yet, and main is reconciled after")
    pr = sub.add_parser("production")
    pr.add_argument("release")
    pr.add_argument("--owner-approved")
    pr.add_argument("--migrate", action="store_true")
    pr.add_argument("--main-ahead-ok")
    pr.add_argument("--wait-for-runs", type=float, default=0.0, metavar="SECONDS")
    pr.add_argument("--acceptance-override", help="the owner's words: deploy to production although "
                    "the commit is not covered by current reviewer ACCEPTs; recorded")
    lc = sub.add_parser("lifecycle")
    lc.add_argument("release")
    lc.add_argument("--json", action="store_true")
    bb = sub.add_parser("build-binaries")
    bb.add_argument("--component", required=True, choices=sorted(BINARIES))
    bb.add_argument("--commit", required=True)
    bb.add_argument("--cold", action="store_true",
                    help="build in a throwaway target dir instead of the component's build cache")
    ab = sub.add_parser("attest-binary")
    ab.add_argument("file")
    ab.add_argument("--component", required=True)
    ab.add_argument("--commit", required=True)
    ab.add_argument("--owner-approved")
    r = sub.add_parser("rollback")
    switching(r)
    r.add_argument("--to")
    r.add_argument("--removes", help="on a test environment, what integrated work going back "
                                     "removes and why; recorded with the release")
    r.add_argument("--accept-incomplete-erasure", metavar="WHY",
                   help="go back to a release that predates 0006-entry-fts-upkeep on a Brain "
                        "with the search index: permanent deletions then leave words in the "
                        "database file until `remediate-erasure`; recorded with the release")
    sa = sub.add_parser("start")
    sa.add_argument("environment")
    sa.add_argument("--owner-approved")
    st = sub.add_parser("stop")
    st.add_argument("environment")
    st.add_argument("--owner-approved")
    st.add_argument("--interrupt-runs", action="store_true")
    st.add_argument("--wait-for-runs", type=float, default=0.0, metavar="SECONDS")
    rec = sub.add_parser("record")
    rec.add_argument("release")
    rec.add_argument("gate", choices=GATES)
    rec.add_argument("--result", required=True, choices=("pass", "fail"))
    rec.add_argument("--by", required=True)
    rec.add_argument("--evidence", required=True)
    it = sub.add_parser("integrate-test", help="fast-forward a TEST environment's integration branch, "
                        "on the remote, to an accepted commit (the gate and the installed hook decide)")
    it.add_argument("--commit", required=True)
    it.add_argument("--environment")
    it.add_argument("--initiated-by", help="a JSON object naming the run that asked (initiate_release)")
    rt = sub.add_parser("release-test", help="build (or reuse) the release of an accepted commit on TEST's "
                        "integration line, and qualify it from a node job's gate report")
    rt.add_argument("--commit", required=True)
    rt.add_argument("--environment")
    rt.add_argument("--describe")
    rt.add_argument("--qualification-job", action="append", default=[], metavar="OPERATION",
                    help="a node job (its operation id on the test environment's Brain) that ran the "
                         "configured qualification gate on this commit's tree (repeatable)")
    rt.add_argument("--initiated-by", help="a JSON object naming the run that asked (initiate_release)")
    rt.add_argument("--check-only", action="store_true", help=argparse.SUPPRESS)
    sn = sub.add_parser("snapshot")
    sn.add_argument("--owner-authorized", required=True)
    sn.add_argument("--source", default=None)
    sn.add_argument("--target", default=None)
    a = ap.parse_args(argv)
    try:
        cfg = Config(pathlib.Path(a.config))
        sys.path.insert(0, str(HERE))
        return {"status": cmd_status, "build": cmd_build, "releases": cmd_releases,
                "verify": cmd_verify, "deploy": cmd_deploy, "promote": cmd_promote,
                "rollback": cmd_rollback, "start": cmd_start, "stop": cmd_stop,
                "record": cmd_record, "snapshot": cmd_snapshot, "production": cmd_production,
                "lifecycle": cmd_lifecycle, "build-binaries": cmd_build_binaries,
                "attest-binary": cmd_attest_binary,
                "integrate-test": cmd_integrate_test, "release-test": cmd_release_test}[a.cmd](cfg, a)
    except Refused as exc:
        print(f"refused: {exc}", file=sys.stderr)
        return 2
    except Failed as exc:
        print(f"FAILED: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
