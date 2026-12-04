"""Mentis as a Linux server: release, install, switch, update, roll back, and its systemd unit.

    python tools/linux/mentis_linux.py build --root R --mars-bin FILE [--commit C] [--describe TEXT]
                                             [--front-bin DIR] [--dist-from DIR --dist-reason TEXT]
    python tools/linux/mentis_linux.py releases --root R
    python tools/linux/mentis_linux.py verify   --root R ID
    python tools/linux/mentis_linux.py switch   --root R ID          point R/current at ID (no restart)
    python tools/linux/mentis_linux.py service-install --root R --instance NAME --brain B --port P
                                             [--workspace W] [--run-dir D] [--enable]
    python tools/linux/mentis_linux.py update   --root R --instance NAME ID [--full-backup]
    python tools/linux/mentis_linux.py rollback --root R --instance NAME

WHAT A RELEASE IS, as tools/env/mentis_env.py makes one on Windows, and with its helpers (the
digests, the manifest's file list and the schema probe are the same code): one folder
`R/releases/<id>/`, never changed after it is made, its files read-only.

    code/                     `git archive` of one commit, with code/BUILD.json (the server then
                              reports the release: mentis/web/identity.py)
    code/apps/fluid-web/dist  the interface, built from that commit (or adopted bytes, said so)
    bin/                      mentis-launch, mentis-server (built here from the commit, or given)
                              and mars (given: MARS is its own repository)
    runtime/                  a Python venv holding pyproject's dependencies as binary wheels, so the
                              machine it runs on needs python3 of the same minor version and no
                              compiler, pip or network
    route-table.json
    RELEASE.json              id, platform, commit, each component's digest, Brain schema, and every
                              file's sha256

`R/current` and `R/previous` are symlinks to releases. Switching is one atomic rename of a new
symlink over `current`. The unit (packaging/linux/mentis@.service) resolves `current` once at each
start, so a switch takes effect at the next restart and never under a running server.

UPDATE (one release to another, systemd user unit `mentis@<instance>`): verify the new release;
refuse while a run this server holds is open, or that can't be read (`/api/working`, with
`MENTIS_OWNER_TOKEN` where the instance asks for it); stop
the unit (the front drains, Python closes the Brain); back the Brain up with the CURRENT release
(`python -m mentis.brain backup`, `--portable` with --full-backup); plan and apply the new
release's migrations (`python -m mentis.migrate`); switch; start (systemd returns once both
answer); check `/api/server` names the new release. If the start or the check fails it switches
back and starts the old one, unless a migration was applied that the old one can't read: then it
says so and leaves it stopped, with the restore command. Nothing restores by itself.

ROLLBACK is the same to `previous`, with no migration, refused when that release can't read the
Brain as it is.

Exit: 0 done, 2 refused (nothing changed), 1 failed (said what state it left).
"""

from __future__ import annotations

import argparse
import hashlib
import http.client
import io
import json
import os
import pathlib
import platform
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.request

HERE = pathlib.Path(__file__).resolve().parent
REPO = HERE.parents[1]
UNIT = REPO / "packaging" / "linux" / "mentis@.service"
#: The opt-in bounded recovery drop-in (owner decision 2026-11-28). Not installed by default.
RECOVERY = REPO / "packaging" / "linux" / "recovery.conf"
#: How long an update or rollback watches a new release after it answers healthy, when bounded
#: recovery is on: past the first restart delay (RestartSec=10s), so a release that crashes
#: straight after starting is rolled back by the update and not left to systemd's restarts.
RECOVERY_SETTLE_S = 20.0
sys.path.insert(0, str(REPO / "tools" / "env"))
import mentis_env as shared  # noqa: E402  (the release helpers Windows uses, unchanged)

FORMAT = 1
BINARIES = ("mentis-launch", "mentis-server")


class Refused(Exception):
    """Nothing was changed."""


class Failed(Exception):
    """Something was changed and the words say what state it left."""


def say(text: str) -> None:
    print(text, flush=True)


def run(args, **kw) -> subprocess.CompletedProcess:
    try:
        return shared.run(args, **kw)
    except shared.Failed as exc:
        raise Failed(str(exc)) from None


# ---------------------------------------------------------------- the install's layout

class Root:
    def __init__(self, root: str):
        self.root = pathlib.Path(root).resolve()
        self.releases = self.root / "releases"
        self.current_link = self.root / "current"
        self.previous_link = self.root / "previous"

    def release(self, rid: str) -> pathlib.Path:
        if not rid or "/" in rid or rid.startswith("."):
            raise Refused(f"{rid!r} is not a release id")
        return self.releases / rid

    def manifest(self, rid: str) -> dict:
        doc = shared.read_json(self.release(rid) / "RELEASE.json")
        if not doc:
            raise Refused(f"release {rid} is not in {self.releases}")
        return doc

    def all(self) -> list[dict]:
        found = []
        if self.releases.is_dir():
            for d in sorted(self.releases.iterdir()):
                doc = shared.read_json(d / "RELEASE.json")
                if doc and not d.name.startswith("."):
                    found.append(doc)
        return found

    def _named(self, link: pathlib.Path) -> str | None:
        try:
            return pathlib.Path(os.readlink(link)).name
        except OSError:
            return None

    def current(self) -> str | None:
        return self._named(self.current_link)

    def previous(self) -> str | None:
        return self._named(self.previous_link)

    def point(self, current: str, previous: str | None) -> None:
        """`previous` first, `current` last, each an atomic rename of a new symlink: a kill anywhere
        here leaves `current` naming a release that is there."""
        for link, rid in ((self.previous_link, previous), (self.current_link, current)):
            if rid is None:
                link.unlink(missing_ok=True)
                continue
            tmp = link.with_name(f".{link.name}.{os.getpid()}")
            tmp.unlink(missing_ok=True)
            os.symlink(pathlib.Path("releases") / rid, tmp)
            os.replace(tmp, link)

    def python(self, rid: str) -> str:
        return str(self.release(rid) / "runtime" / "bin" / "python")


def verify(root: Root, rid: str) -> list[str]:
    top = root.release(rid)
    doc = root.manifest(rid)
    if doc.get("id") != rid:
        return [f"the folder is named {rid} and its manifest says {doc.get('id')}"]
    have = shared.tree_files(top)
    have.pop("RELEASE.json", None)
    problems = [f"{rel} is {'missing' if rel not in have else 'changed'}"
                for rel, want in doc["files"].items() if have.get(rel) != want]
    problems += [f"{rel} was added" for rel in have if rel not in doc["files"]]
    return problems


def make_readonly(top: pathlib.Path) -> None:
    """Every file loses its write bits and keeps its execute bits (shared._make_readonly is
    Windows's: S_IREAD alone would make bin/ unrunnable here)."""
    for p in top.rglob("*"):
        if p.is_file() and not p.is_symlink():
            mode = p.stat().st_mode
            os.chmod(p, stat.S_IMODE(mode) & ~(stat.S_IWUSR | stat.S_IWGRP | stat.S_IWOTH))


def remove_tree(top: pathlib.Path) -> None:
    def writable(func, path, _exc):
        os.chmod(path, stat.S_IWUSR | stat.S_IRUSR | stat.S_IXUSR)
        func(path)
    shutil.rmtree(top, onexc=writable)


# ---------------------------------------------------------------- build

def _git(*args: str) -> str:
    return run(["git", "-C", REPO, *args]).stdout.strip()


def build(root: Root, a) -> str:
    commit = _git("rev-parse", f"{a.commit}^{{commit}}")
    subject = _git("log", "-1", "--format=%s", commit)
    commit_time = _git("log", "-1", "--format=%ct", commit)
    mars = pathlib.Path(a.mars_bin).resolve()
    if not mars.is_file():
        raise Refused(f"--mars-bin {mars} is not a file (MARS is built from its own repository)")
    if a.dist_from and not (a.dist_reason or "").strip():
        raise Refused("--dist-from adopts bytes this tool did not build: --dist-reason says why")
    root.releases.mkdir(parents=True, exist_ok=True)
    stage = root.releases / f".staging-{os.getpid()}"
    if stage.exists():
        remove_tree(stage)
    work = pathlib.Path(tempfile.mkdtemp(prefix=f"mentis-build-{commit[:12]}-", dir=root.root))
    try:
        code = stage / "code"
        code.mkdir(parents=True)
        tar = subprocess.run(["git", "-C", str(REPO), "archive", "--format=tar", commit],
                             capture_output=True, check=True).stdout
        with tarfile.open(fileobj=io.BytesIO(tar)) as t:
            t.extractall(code, filter="data")
        need_tree = not a.dist_from or not a.front_bin
        if need_tree:
            run(["git", "-C", REPO, "worktree", "add", "--detach", work / "src", commit])
        # -- interface
        dist = code / "apps" / "fluid-web" / "dist"
        if a.dist_from:
            shutil.copytree(a.dist_from, dist)
            dist_how = {"how": "adopted", "from": str(a.dist_from), "reason": a.dist_reason}
        else:
            web = work / "src" / "apps" / "fluid-web"
            env = {**os.environ, "SOURCE_DATE_EPOCH": commit_time}
            say("building the interface: npm ci && npm run build")
            run(["npm", "ci", "--no-audit", "--no-fund"], cwd=web, env=env, timeout=1800)
            run(["npm", "run", "build"], cwd=web, env=env, timeout=1800)
            shutil.copytree(web / "dist", dist)
            dist_how = {"how": "built", "command": "npm ci && npm run build",
                        "node": run(["node", "--version"]).stdout.strip()}
        if not (dist / "index.html").is_file():
            raise Failed("the interface build holds no index.html")
        # -- binaries
        bindir = stage / "bin"
        bindir.mkdir()
        if a.front_bin:
            src = pathlib.Path(a.front_bin)
            front_how = {"how": f"given: {src}", "source_commit": None,
                         "note": "this tool did not build these; their source commit is not proven"}
        else:
            target = root.root / "build" / "cargo-target"
            say("building the launcher and the front: cargo build --release --locked -p mentis-server")
            run(["cargo", "build", "--release", "--locked", "-p", "mentis-server"],
                cwd=work / "src", env={**os.environ, "CARGO_TARGET_DIR": str(target)}, timeout=3600)
            src = target / "release"
            front_how = {"how": f"built by this tool: git worktree {commit}; cargo build --release "
                                "--locked -p mentis-server", "source_commit": commit}
        for name in BINARIES:
            if not (src / name).is_file():
                raise Refused(f"{src / name} does not exist")
            shutil.copy2(src / name, bindir / name)
        shutil.copy2(mars, bindir / "mars")
        table = code / "tools" / "release_modernize" / "route-table.json"
        if not table.is_file():
            table = code / "crates" / "mentis-server" / "route-table.default.json"
        shutil.copy2(table, stage / "route-table.json")
        # -- runtime: binary wheels only, so the target needs no compiler
        python = a.python
        say(f"making the runtime: {python} -m venv; pip install --only-binary=:all: <pyproject dependencies>")
        run([python, "-m", "venv", stage / "runtime"], timeout=600)
        rt = stage / "runtime" / "bin" / "python"
        # pyproject.toml's [project].dependencies, the install's own list: requirements.txt
        # leaves out agent-client-protocol, and so pydantic.
        import tomllib
        wanted = tomllib.loads((code / "pyproject.toml").read_text("utf-8"))["project"]["dependencies"]
        run([rt, "-m", "pip", "install", "-q", "--no-cache-dir", "--disable-pip-version-check",
             "--only-binary=:all:", *wanted], timeout=1800)
        run([rt, "-c", "import acp, pydantic, regex, psutil, pypdf"], cwd=code)
        frozen = run([rt, "-m", "pip", "freeze", "--all"]).stdout.split()
        schema = json.loads(run([rt, "-B", "-X", "utf8", "-c", shared.SCHEMA, code]).stdout)
        why = shared.release_exposes_unrepaired_index(schema.get("migrations"))
        if why:
            raise Refused(f"no release is built from {commit[:12]}: {why}")
        components = {
            "backend": {"commit": commit, "digest": shared.backend_digest(code), **schema},
            "frontend": {"commit": commit, "digest": shared.dist_digest(dist), **dist_how,
                         "build_identity": shared.read_json(dist / "build-identity.json"),
                         "index_sha256": shared.sha_file(dist / "index.html")},
            "front": {"sha256": shared.sha_file(bindir / "mentis-server"), **front_how},
            "launcher": {"sha256": shared.sha_file(bindir / "mentis-launch"), **front_how},
            "mars": {"sha256": shared.sha_file(bindir / "mars"), "how": f"given: {mars}",
                     "commit": a.mars_commit},
            "route_table": {"sha256": shared.sha_file(stage / "route-table.json")},
            "runtime": {"python": run([rt, "-c", "import sys;print(sys.version.split()[0])"]).stdout.strip(),
                        "base": os.path.realpath(rt), "packages": frozen},
        }
        key = "|".join(str(components[c].get("digest") or components[c].get("sha256"))
                       for c in sorted(components) if c != "runtime")
        rid = (f"{time.strftime('%Y%m%d', time.localtime(int(commit_time)))}-{commit[:7]}-"
               f"{hashlib.sha256(key.encode()).hexdigest()[:8]}")
        if root.release(rid).exists():
            raise Refused(f"release {rid} already exists: the same commit and the same components")
        shared.write_json(code / "BUILD.json", {"version": rid, "release": rid, "commit": commit,
                                                "built_at": shared.now(), **schema})
        # Read-only once made, so it compiles now and never writes __pycache__ later.
        run([rt, "-m", "compileall", "-q", code / "mentis"], check=False)
        doc = {"format": FORMAT, "id": rid, "created_at": shared.now(),
               "platform": f"{platform.system().lower()}-{platform.machine()}",
               "description": (a.describe or subject).strip(),
               "source": {"commit": commit, "subject": subject, "commit_time": int(commit_time)},
               "components": components,
               "migration": {"schema_target": schema["schema_target"],
                             "min_reader_after": schema["min_reader_after"]},
               "files": shared.tree_files(stage)}
        shared.write_json(stage / "RELEASE.json", doc)
        make_readonly(stage)
        os.rename(stage, root.release(rid))
    except BaseException:
        if stage.exists():
            remove_tree(stage)
        raise
    finally:
        if (work / "src").exists():
            run(["git", "-C", REPO, "worktree", "remove", "--force", work / "src"], check=False)
        shutil.rmtree(work, ignore_errors=True)
    say(json.dumps({"built": rid, "path": str(root.release(rid)), "commit": commit}, indent=1))
    return rid


# ---------------------------------------------------------------- the service

def unit_name(instance: str) -> str:
    return f"mentis@{instance}.service"


def systemctl(*args: str, check=True, timeout=400) -> subprocess.CompletedProcess:
    return run(["systemctl", "--user", *args], check=check, timeout=timeout)


def env_file(instance: str) -> pathlib.Path:
    home = pathlib.Path(os.environ.get("XDG_CONFIG_HOME") or pathlib.Path.home() / ".config")
    return home / "mentis" / f"{instance}.env"


def instance_env(instance: str) -> dict:
    values = {}
    path = env_file(instance)
    if not path.is_file():
        raise Refused(f"no {path}: `service-install --instance {instance}` writes it")
    for line in path.read_text("utf-8").splitlines():
        line = line.strip()
        if line and not line.startswith("#") and "=" in line:
            k, v = line.split("=", 1)
            values[k.strip()] = v.strip().strip('"')
    return values


def service_install(root: Root, a) -> None:
    for what, path in (("--brain", a.brain), ("--root", str(root.root))):
        if not pathlib.Path(path).is_absolute():
            raise Refused(f"{what} must be absolute")
    state = pathlib.Path(os.environ.get("XDG_STATE_HOME") or pathlib.Path.home() / ".local" / "state")
    values = {
        "MENTIS_ROOT": str(root.root),
        "MENTIS_BRAIN": a.brain,
        "MENTIS_WORKSPACE": a.workspace or str(pathlib.Path(a.brain).parent / "workspace"),
        "MENTIS_PORT": str(a.port),
        "MENTIS_PRIVATE_PORT": str(a.private_port or a.port + 10000),
        "MENTIS_RUN_DIR": a.run_dir or str(state / "mentis" / a.instance / "run"),
    }
    for extra in a.env or []:
        k, _, v = extra.partition("=")
        values[k] = v
    if pathlib.Path(values["MENTIS_RUN_DIR"]).resolve().is_relative_to(pathlib.Path(a.brain).resolve()):
        raise Refused("the run directory must never be in the Brain")
    pathlib.Path(values["MENTIS_WORKSPACE"]).mkdir(parents=True, exist_ok=True)
    path = env_file(a.instance)
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(path.name + ".tmp")
    tmp.write_text("# written by tools/linux/mentis_linux.py service-install\n"
                   + "".join(f"{k}={v}\n" for k, v in values.items()), "utf-8")
    os.chmod(tmp, 0o600)
    os.replace(tmp, path)
    units = pathlib.Path(os.environ.get("XDG_CONFIG_HOME") or pathlib.Path.home() / ".config") / "systemd" / "user"
    units.mkdir(parents=True, exist_ok=True)
    source = root.release(root.current()) / "code" / "packaging" / "linux" / "mentis@.service" \
        if root.current() else UNIT
    if not source.is_file():
        source = UNIT
    shutil.copyfile(source, units / "mentis@.service")
    dropin = recovery_dropin(a.instance)
    recovery = getattr(a, "recovery", None)
    if recovery == "bounded":
        conf = source.with_name("recovery.conf")
        dropin.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(conf if conf.is_file() else RECOVERY, dropin)
    elif recovery == "off" and dropin.exists():
        dropin.unlink()
    systemctl("daemon-reload")
    if a.enable:
        systemctl("enable", unit_name(a.instance))
    say(json.dumps({"unit": str(units / "mentis@.service"), "env": str(path),
                    "recovery": "bounded" if dropin.exists() else "off", **values}, indent=1))


def recovery_dropin(instance: str) -> pathlib.Path:
    units = pathlib.Path(os.environ.get("XDG_CONFIG_HOME") or pathlib.Path.home() / ".config") / "systemd" / "user"
    return units / f"{unit_name(instance)}.d" / "recovery.conf"


def recovery_log(instance: str) -> pathlib.Path:
    return pathlib.Path.home() / ".local" / "state" / "mentis" / instance / "recovery.log"


def unit_show(unit: str) -> dict:
    got = systemctl("show", unit, "-p", "ActiveState,SubState,Result,NRestarts,ExecMainStatus,"
                    "Restart,StartLimitBurst,StartLimitIntervalUSec", check=False)
    return dict(line.split("=", 1) for line in (got.stdout or "").splitlines() if "=" in line)


def recovery_status(instance: str) -> dict:
    """What the owner needs to see of recovery: whether it is on, the unit's state and restart
    count, and the last lines of what was recorded."""
    unit = unit_name(instance)
    log = recovery_log(instance)
    lines = log.read_text("utf-8").splitlines()[-20:] if log.is_file() else []
    return {"unit": unit, "recovery": "bounded" if recovery_dropin(instance).exists() else "off",
            **unit_show(unit), "log": str(log), "recent": lines}


#: `_get`'s code when nothing is listening, and when the request failed any other way.
NOT_LISTENING, NO_ANSWER = 0, -1


def _get(url: str, timeout: float = 10.0) -> tuple[int, bytes]:
    headers = {"X-Mentis-Client": "1"}
    # an exposed instance gates every read on an owner session (`mentis.owner_auth`)
    if os.environ.get("MENTIS_OWNER_TOKEN"):
        headers["Authorization"] = "Bearer " + os.environ["MENTIS_OWNER_TOKEN"]
    req = urllib.request.Request(url, headers=headers)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as r:
            return r.status, r.read()
    except urllib.error.HTTPError as e:
        return e.code, e.read()
    except (OSError, http.client.HTTPException) as e:
        refused = isinstance(getattr(e, "reason", e), ConnectionRefusedError)
        return (NOT_LISTENING if refused else NO_ANSWER), str(e).encode()


def held_runs(base: str) -> list | None:
    """Runs this server holds that haven't ended, as the Windows updater asks (`_open_rows`).
    None when nothing is listening: a stopped server holds nothing. Every other way of not
    getting the list refuses: an unread list is not an empty one."""
    code, body = _get(f"{base}/api/working")
    if code == NOT_LISTENING:
        return None
    unread = f"can't tell what is running, so nothing was changed: {base}/api/working"
    if code in (401, 403):
        raise Refused(f"{unread} refused the read (HTTP {code}). This instance asks for the "
                      "owner's session: put a token in MENTIS_OWNER_TOKEN (`python -m "
                      "mentis.owner_auth token --brain <brain>`) and run this again")
    if code != 200:
        raise Refused(f"{unread} " + (f"answered HTTP {code}" if code != NO_ANSWER else
                                      f"did not answer ({body.decode(errors='replace')[:200]})"))
    try:
        doc = json.loads(body)
    except ValueError:
        raise Refused(f"{unread} did not answer in JSON") from None
    if isinstance(doc, dict) and doc.get("why_not"):
        raise Refused(f"{unread} says {doc['why_not']}")
    if not isinstance(doc, dict) or not isinstance(doc.get("open"), list):
        raise Refused(f"{unread} answered without a list of open runs")
    return [r for r in doc["open"]
            if r.get("held_here") and r.get("state") != "runtime-ended"]


def migrate_plan(root: Root, rid: str, brain: str) -> dict:
    r = run([root.python(rid), "-m", "mentis.migrate", brain, "--plan"],
            cwd=root.release(rid) / "code", check=False, timeout=600)
    try:
        doc = json.loads(r.stdout)
    except ValueError:
        doc = {}
    return {"exit": r.returncode, "doc": doc, "words": (r.stderr or r.stdout).strip()[-1500:]}


def can_read(root: Root, rid: str, brain: str) -> tuple[bool, str]:
    """Whether release `rid` opens this Brain as it is: its own `migrate --plan` says so (exit 0,
    nothing it would refuse). A Brain newer than the release refuses there."""
    plan = migrate_plan(root, rid, brain)
    status = plan["doc"].get("status")
    return plan["exit"] == 0 and status in ("open", "open-with-warning"),         f"{status}: {plan['doc'].get('explain') or plan['words']}"


def release_migrations(root: Root, rid: str) -> list:
    """The migrations release `rid` declares, from its manifest."""
    return shared.declared_migrations(shared.read_json(root.release(rid) / "RELEASE.json") or {})


def refuse_unrepaired_index(root: Root, rid: str, plan: dict, applying: bool,
                            accept_incomplete: str | None = None) -> None:
    """Refused unless release `rid` may serve this Brain under the search-index rules
    (`mentis_env.brain_erasure_findings`): never 0004 or 0005 without 0006."""
    found = shared.brain_erasure_findings(release_migrations(root, rid), plan, applying,
                                          accept_incomplete)
    if found:
        raise Refused(f"release {rid} is not served: {'; '.join(found)}. Nothing was changed")


def wait_closed(brain: str, limit: float = 60) -> None:
    sys.path.insert(0, str(REPO))
    from mentis.spine import brainlock
    deadline = time.monotonic() + limit
    while brainlock.is_open(brain):
        if time.monotonic() > deadline:
            raise Failed(f"something still has {brain} open after the stop")
        time.sleep(0.25)


def healthy(base: str, rid: str) -> str | None:
    code, body = _get(f"{base}/api/server")
    if code != 200:
        return f"/api/server answered {code}"
    try:
        release = (json.loads(body).get("release") or {}).get("release")
    except (ValueError, AttributeError):
        return "/api/server did not answer in JSON"
    if release != rid:
        return f"/api/server says release {release!r}, not {rid}"
    return None


def start(unit: str) -> subprocess.CompletedProcess:
    """A start the owner asked for, by update or rollback. Its start limit (StartLimitBurst) bounds
    a crash loop, and every stop and start of a move counts toward it, so a few moves in ten
    minutes would be refused as one: `reset-failed` first clears that count, and only that."""
    systemctl("reset-failed", unit, check=False)
    return systemctl("start", unit, check=False)


def local_base(env: dict) -> str:
    """Where this instance answers from its own machine: the address it is bound to
    (`MENTIS_HOST`, as the unit passes it), or loopback when it is bound to every address."""
    host = env.get("MENTIS_HOST") or "127.0.0.1"
    if host in ("0.0.0.0", "::"):
        host = "127.0.0.1"
    return f"http://{f'[{host}]' if ':' in host else host}:{env['MENTIS_PORT']}"


def move(root: Root, a, rid: str, *, migrate: bool) -> int:
    env = instance_env(a.instance)
    brain = env["MENTIS_BRAIN"]
    base = local_base(env)
    old = root.current()
    if rid == old:
        raise Refused(f"{rid} is already current")
    problems = verify(root, rid)
    if problems:
        raise Refused(f"release {rid} is damaged: {problems[:5]}")
    unit = unit_name(a.instance)
    held = held_runs(base)
    if held is None:
        state = unit_show(unit).get("ActiveState")
        if state not in ("inactive", "failed"):
            raise Refused(f"nothing listens at {base} but {unit} is {state or 'in an unread state'}, "
                          "so what it is running is not known; nothing was changed")
    if held:
        raise Refused(f"{len(held)} run(s) this server holds are still open; nothing was changed. "
                      "Let them finish (or stop them) and run this again")
    if not migrate:
        ok, words = can_read(root, rid, brain)
        if not ok:
            raise Refused(f"release {rid} can't read the Brain as it is, so it isn't a rollback "
                          f"target:\n{words}")
    # before anything is stopped, from the target release's own plan (read-only)
    refuse_unrepaired_index(root, rid, migrate_plan(root, rid, brain)["doc"], migrate,
                            getattr(a, "accept_incomplete_erasure", None))
    say(f"stopping {unit} (the front drains, then Python closes the Brain)")
    systemctl("stop", unit)
    wait_closed(brain)
    say("backing the Brain up with the current release")
    # `--dest` is the backup itself, and a backup never writes over anything: one per move.
    dest = root.root / "backups" / f"{time.strftime('%Y%m%d-%H%M%S')}-before-{rid}"
    dest.parent.mkdir(parents=True, exist_ok=True)
    backup = [root.python(old), "-m", "mentis.brain", "backup", brain,
              "--dest", str(dest)] + (["--portable"] if a.full_backup else [])
    got = run(backup, cwd=root.release(old) / "code", check=False, timeout=7200)
    if got.returncode != 0:
        start(unit)
        raise Failed(f"the backup failed, so nothing was switched; {unit} was started again on "
                     f"{old}:\n{(got.stderr or got.stdout)[-1500:]}")
    say(f"backup: {dest}")
    migrated = False
    if migrate:
        plan = migrate_plan(root, rid, brain)
        pending = plan["doc"].get("migrations") or []
        if plan["exit"] != 0 or plan["doc"].get("status") not in (
                "open", "open-with-warning", "needs-migrate", "unadopted"):
            start(unit)
            raise Failed(f"release {rid} refuses this Brain; {unit} was started again on {old}:\n"
                         f"{plan['words']}")
        if pending:
            say(f"applying {len(pending)} migration(s) with {rid}")
            done = run([root.python(rid), "-m", "mentis.migrate", brain, "--apply"],
                       cwd=root.release(rid) / "code", check=False, timeout=7200)
            if done.returncode != 0:
                start(unit)
                raise Failed(f"the migration failed and was rolled back; {unit} was started again "
                             f"on {old}:\n{(done.stderr or done.stdout)[-1500:]}")
            migrated = True
    root.point(rid, old)
    say(f"switched: current -> {rid}, previous -> {old}; starting {unit}")
    started = start(unit)
    why = (f"the start failed: {(started.stderr or started.stdout).strip()}"
           if started.returncode else healthy(base, rid))
    if why is None and recovery_dropin(a.instance).exists():
        # A FAILED DEPLOY IS ROLLED BACK, NOT RETRIED: with bounded recovery on, a release that
        # answered and then crashed would be restarted by systemd. Watch it past the first
        # restart delay; restarted or no longer healthy, it is a failed deploy.
        before = unit_show(unit).get("NRestarts", "0")
        time.sleep(RECOVERY_SETTLE_S)
        now = unit_show(unit)
        if not now.get("ActiveState"):
            now = unit_show(unit)          # a failed `systemctl show` is unknown, not a crash
        if not now.get("ActiveState"):
            why = healthy(base, rid)
        elif now.get("NRestarts", "0") != before or now.get("ActiveState") != "active":
            why = f"it stopped or was restarted within {RECOVERY_SETTLE_S:.0f} s of starting"
        else:
            why = healthy(base, rid)
    if why is None:
        say(json.dumps({"serving": rid, "previous": old, "migrated": migrated}, indent=1))
        return 0
    say(f"{rid} is not healthy ({why}); going back to {old}")
    systemctl("stop", unit, check=False)
    if migrated and not can_read(root, old, brain)[0]:
        raise Failed(f"{rid} migrated the Brain and isn't healthy, and {old} can't read it: "
                     f"{unit} is stopped on {rid}. The backup is {dest}; "
                     f"`python -m mentis.brain restore-plan {brain} <backup>` says what restoring "
                     f"it would do. Nothing was restored")
    root.point(old, rid)
    back = start(unit)
    raise Failed(f"{rid} wasn't healthy ({why}); switched back to {old}, which "
                 + ("is serving again" if back.returncode == 0 and healthy(base, old) is None
                    else "did not come back either: see journalctl --user -u " + unit))


# ---------------------------------------------------------------- commands

def main(argv=None) -> int:
    ap = argparse.ArgumentParser(prog="mentis_linux.py", description=__doc__.splitlines()[0])
    ap.add_argument("--root", required=True, help="the install: releases/, current, previous")
    sub = ap.add_subparsers(dest="cmd", required=True)
    b = sub.add_parser("build")
    b.add_argument("--commit", default="HEAD")
    b.add_argument("--describe", default=None)
    b.add_argument("--mars-bin", required=True)
    b.add_argument("--mars-commit", default=None)
    b.add_argument("--front-bin", default=None, help="a directory holding mentis-launch and mentis-server")
    b.add_argument("--dist-from", default=None)
    b.add_argument("--dist-reason", default=None)
    b.add_argument("--python", default=sys.executable if sys.prefix == sys.base_prefix else
                   os.path.join(sys.base_prefix, "bin", "python3"))
    sub.add_parser("releases")
    v = sub.add_parser("verify")
    v.add_argument("release")
    s = sub.add_parser("switch")
    s.add_argument("release")
    i = sub.add_parser("service-install")
    i.add_argument("--instance", required=True)
    i.add_argument("--brain", required=True)
    i.add_argument("--port", type=int, required=True)
    i.add_argument("--private-port", type=int, default=None)
    i.add_argument("--workspace", default=None)
    i.add_argument("--run-dir", default=None)
    i.add_argument("--env", action="append", help="KEY=VALUE for the env file; repeatable")
    i.add_argument("--enable", action="store_true")
    i.add_argument("--recovery", choices=("off", "bounded"), default=None,
                   help="opt-in bounded automatic recovery (packaging/linux/recovery.conf); "
                        "left as it is when not given, and off unless it was ever set")
    rs = sub.add_parser("recovery-status")
    rs.add_argument("--instance", required=True)
    u = sub.add_parser("update")
    u.add_argument("--instance", required=True)
    u.add_argument("release")
    u.add_argument("--full-backup", action="store_true")
    r = sub.add_parser("rollback")
    r.add_argument("--instance", required=True)
    r.add_argument("--full-backup", action="store_true")
    r.add_argument("--accept-incomplete-erasure", metavar="WHY",
                   help="go back to a release that predates 0006-entry-fts-upkeep on a Brain "
                        "with the search index: permanent deletions then leave words in the "
                        "database file until `remediate-erasure`")
    a = ap.parse_args(argv)
    root = Root(a.root)
    try:
        if a.cmd == "build":
            build(root, a)
        elif a.cmd == "releases":
            cur, prev = root.current(), root.previous()
            for doc in root.all():
                mark = "current " if doc["id"] == cur else "previous" if doc["id"] == prev else "        "
                say(f"{mark} {doc['id']}  {doc['platform']}  schema {doc['migration']['schema_target']}"
                    f"  {doc['description']}")
        elif a.cmd == "verify":
            problems = verify(root, a.release)
            say(json.dumps({"release": a.release, "intact": not problems, "problems": problems[:20]}))
            return 0 if not problems else 1
        elif a.cmd == "switch":
            problems = verify(root, a.release)
            if problems:
                raise Refused(f"release {a.release} is damaged: {problems[:5]}")
            why = shared.release_exposes_unrepaired_index(release_migrations(root, a.release))
            if why:
                raise Refused(f"release {a.release} is not served: {why}")
            old = root.current()
            root.point(a.release, old if old != a.release else root.previous())
            say(f"current -> {a.release}; it serves from the next start")
        elif a.cmd == "service-install":
            service_install(root, a)
        elif a.cmd == "recovery-status":
            say(json.dumps(recovery_status(a.instance), indent=1))
        elif a.cmd == "update":
            return move(root, a, a.release, migrate=True)
        elif a.cmd == "rollback":
            prev = root.previous()
            if not prev:
                raise Refused("there is no previous release to go back to")
            return move(root, a, prev, migrate=False)
    except Refused as e:
        print(f"refused: {e}", file=sys.stderr)
        return 2
    except Failed as e:
        print(f"failed: {e}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
