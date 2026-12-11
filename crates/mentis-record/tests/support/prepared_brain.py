"""Shared, dependency-keyed prepared Brain cache for tests.

Builds a verified, migrated, WAL-checkpointed template once per `(source Brain content, migration
schema code)` key under an OS file lock, then gives each caller its own isolated mutable copy.
"""

from __future__ import annotations

import argparse
import contextlib
import hashlib
import json
import os
import pathlib
import shutil
import sqlite3
import stat
import subprocess
import sys
import tempfile
import time


REPO_ROOT = pathlib.Path(__file__).resolve().parents[4]


def _sha256_file(path: pathlib.Path) -> str:
    with path.open("rb") as fh:
        return hashlib.file_digest(fh, "sha256").hexdigest()


def _make_writable_tree(root: pathlib.Path) -> None:
    if not root.exists():
        return
    os.chmod(root, stat.S_IRWXU)
    for dirpath, dirnames, filenames in os.walk(root):
        for d in dirnames:
            os.chmod(os.path.join(dirpath, d), stat.S_IRWXU)
        for f in filenames:
            os.chmod(os.path.join(dirpath, f), stat.S_IWUSR | stat.S_IRUSR)


def _remove_tree(root: pathlib.Path) -> None:
    if not root.exists():
        return
    _make_writable_tree(root)
    shutil.rmtree(root)


def _copy_tree_writable(src: pathlib.Path, dst: pathlib.Path) -> None:
    if dst.exists():
        _remove_tree(dst)
    dst.parent.mkdir(parents=True, exist_ok=True)
    shutil.copytree(src, dst)
    _make_writable_tree(dst)


def _default_cache_root() -> pathlib.Path:
    for env_name in ("MENTIS_PREPARED_BRAIN_CACHE", "CARGO_TARGET_TMPDIR"):
        raw = os.environ.get(env_name)
        if not raw:
            continue
        p = pathlib.Path(raw).resolve()
        if env_name == "MENTIS_PREPARED_BRAIN_CACHE":
            return p
        # Walk up from `<target>/tmp` (or `<target>/<profile>/...`) to `<target>`
        for anc in (p, *p.parents):
            if anc.name == "target" or (anc / "CACHEDIR.TAG").is_file():
                return anc / "mentis-prepared-brains"
        return p.parent / "mentis-prepared-brains"
    return pathlib.Path(tempfile.gettempdir()) / "mentis-prepared-brains"


def _migration_code_digest() -> str:
    import mentis

    pkg_root = pathlib.Path(mentis.__file__).resolve().parent
    h = hashlib.sha256()
    # The whole package: migrations and the seed import beyond mentis/spine (mentis.conversation,
    # mentis.operational.work, ...), and a template made by other code is not this build's.
    candidates = sorted(pkg_root.rglob("*.py"))
    for path in candidates:
        if path.is_file():
            rel = path.relative_to(pkg_root).as_posix()
            h.update(f"{rel}:{_sha256_file(path)}\n".encode("utf-8"))
    ledger_rs = REPO_ROOT / "crates" / "mentis-record" / "src" / "lib.rs"
    if ledger_rs.is_file():
        h.update(f"mentis-record/lib.rs:{_sha256_file(ledger_rs)}\n".encode("utf-8"))
    return h.hexdigest()


@contextlib.contextmanager
def _file_lock(lock_path: pathlib.Path, timeout_s: float = 600.0):
    lock_path.parent.mkdir(parents=True, exist_ok=True)
    fh = open(lock_path, "a+b")
    try:
        fh.seek(0)
        if fh.tell() == 0:
            fh.write(b"0")
            fh.flush()
        fh.seek(0)
        if os.name == "nt":
            import msvcrt

            deadline = time.monotonic() + timeout_s
            while True:
                try:
                    fh.seek(0)
                    msvcrt.locking(fh.fileno(), msvcrt.LK_NBLCK, 1)
                    break
                except OSError:
                    if time.monotonic() >= deadline:
                        raise TimeoutError(f"timed out waiting for {lock_path}")
                    time.sleep(0.1)
            try:
                yield
            finally:
                fh.seek(0)
                msvcrt.locking(fh.fileno(), msvcrt.LK_UNLCK, 1)
        else:
            import fcntl

            fcntl.flock(fh.fileno(), fcntl.LOCK_EX)
            try:
                yield
            finally:
                fcntl.flock(fh.fileno(), fcntl.LOCK_UN)
    finally:
        fh.close()


def _finalize_migrated_brain(staged_brain: pathlib.Path) -> int:
    from mentis.spine import migrations

    _make_writable_tree(staged_brain)
    if migrations.plan(str(staged_brain)).get("migrations"):
        migrations.apply(str(staged_brain), allow_breaking=True)
    db_path = staged_brain / "corpus.db"
    conn = sqlite3.connect(str(db_path))
    try:
        conn.execute("PRAGMA wal_checkpoint(TRUNCATE)")
        conn.commit()
    finally:
        conn.close()
    for sidecar in ("corpus.db-wal", "corpus.db-shm", ".mentis.lock", ".mentis.writer.lock"):
        sp = staged_brain / sidecar
        if sp.exists():
            os.chmod(sp, stat.S_IWUSR | stat.S_IRUSR)
            sp.unlink()
    return db_path.stat().st_size


def _ready_valid(entry_dir: pathlib.Path) -> bool:
    ready = entry_dir / "READY.json"
    db = entry_dir / "brain" / "corpus.db"
    if not (ready.is_file() and db.is_file()):
        return False
    try:
        meta = json.loads(ready.read_text(encoding="utf-8"))
        return db.stat().st_size == meta.get("prepared_db_size")
    except Exception:  # noqa: BLE001
        return False


def _verify_source_against_manifest(source_brain: pathlib.Path, manifest: pathlib.Path) -> None:
    r1_dir = str(REPO_ROOT / "tools" / "r1")
    if r1_dir not in sys.path:
        sys.path.insert(0, r1_dir)
    import common  # type: ignore[import-not-found]
    import copy_brain  # type: ignore[import-not-found]

    db = source_brain / "corpus.db"
    marker = source_brain / "mentis-corpus.json"
    want = json.loads(manifest.read_text(encoding="utf-8"))
    if want.get("format") != copy_brain.FORMAT:
        raise copy_brain.Mismatch(f"manifest format {want.get('format')!r}")
    wrong = []
    if common.sha256_file(db) != want["digests"]["corpus_db"]:
        wrong.append("master corpus.db's digest")
    if not marker.is_file() or common.sha256_file(marker) != want["digests"]["files"]["mentis-corpus.json"]:
        wrong.append("master mentis-corpus.json's digest")
    have = copy_brain._positions(db)
    for k in ("advance", "rows", "heads"):
        if have[k] != want[k]:
            wrong.append(f"master {k}")
    if wrong:
        raise copy_brain.Mismatch(f"{source_brain}: {', '.join(wrong)} != {manifest}")


def ensure_prepared_database(
    source_brain: pathlib.Path,
    cache_root: pathlib.Path,
    manifest: pathlib.Path | None = None,
) -> pathlib.Path:
    source_brain = source_brain.resolve()
    src_db = source_brain / "corpus.db"
    if not src_db.is_file():
        raise SystemExit(f"no corpus.db at {src_db}")

    h = hashlib.sha256()
    h.update(f"db-v1\nsource_db:{_sha256_file(src_db)}\n".encode("utf-8"))
    src_wal = source_brain / "corpus.db-wal"
    if src_wal.is_file() and src_wal.stat().st_size > 0:
        h.update(f"source_wal:{_sha256_file(src_wal)}\n".encode("utf-8"))
    src_marker = source_brain / "mentis-corpus.json"
    if src_marker.is_file():
        h.update(f"marker:{_sha256_file(src_marker)}\n".encode("utf-8"))
    h.update(f"migrations:{_migration_code_digest()}\n".encode("utf-8"))
    key = f"db-{h.hexdigest()[:24]}"

    manifest_sha = None
    if manifest is not None:
        manifest = manifest.resolve()
        manifest_sha = _sha256_file(manifest)

    entry_dir = cache_root / key
    with _file_lock(cache_root / f"{key}.lock"):
        if not _ready_valid(entry_dir):
            _remove_tree(entry_dir)
            staging = cache_root / f"{key}.staging-{os.getpid()}"
            _remove_tree(staging)
            staged_brain = staging / "brain"
            if manifest is not None:
                r1_dir = str(REPO_ROOT / "tools" / "r1")
                if r1_dir not in sys.path:
                    sys.path.insert(0, r1_dir)
                import copy_brain  # type: ignore[import-not-found]

                copy_brain.fresh_database(staged_brain, source_brain, manifest)
            else:
                staged_brain.mkdir(parents=True, exist_ok=True)
                src_conn = sqlite3.connect(src_db.as_uri() + "?mode=ro", uri=True)
                dst_conn = sqlite3.connect(str(staged_brain / "corpus.db"))
                try:
                    src_conn.backup(dst_conn)
                finally:
                    dst_conn.close()
                    src_conn.close()
                if src_marker.is_file():
                    dst_marker = staged_brain / "mentis-corpus.json"
                    shutil.copyfile(src_marker, dst_marker)
                    os.chmod(dst_marker, stat.S_IWUSR | stat.S_IRUSR)
                for subdir in ("artifacts", "instances", "presentation", "derived"):
                    (staged_brain / subdir).mkdir(exist_ok=True)
            size = _finalize_migrated_brain(staged_brain)
            ready_doc = {"key": key, "prepared_db_size": size}
            if manifest_sha is not None:
                ready_doc["verified_manifests"] = [manifest_sha]
            (staging / "READY.json").write_text(
                json.dumps(ready_doc),
                encoding="utf-8",
            )
            os.replace(staging, entry_dir)
        elif manifest is not None and manifest_sha is not None:
            ready_path = entry_dir / "READY.json"
            ready_doc = json.loads(ready_path.read_text(encoding="utf-8"))
            verified = list(ready_doc.get("verified_manifests") or [])
            if manifest_sha not in verified:
                _verify_source_against_manifest(source_brain, manifest)
                verified.append(manifest_sha)
                ready_doc["verified_manifests"] = verified
                ready_path.write_text(json.dumps(ready_doc), encoding="utf-8")
    return entry_dir / "brain"


def checkout_database(
    source_brain: pathlib.Path,
    dest_brain: pathlib.Path,
    cache_root: pathlib.Path,
    manifest: pathlib.Path | None = None,
) -> pathlib.Path:
    template = ensure_prepared_database(source_brain, cache_root, manifest=manifest)
    if dest_brain.exists():
        _remove_tree(dest_brain)
    dest_brain.mkdir(parents=True, exist_ok=True)
    for name in ("corpus.db", "mentis-corpus.json"):
        src_file = template / name
        if src_file.is_file():
            dst_file = dest_brain / name
            shutil.copyfile(src_file, dst_file)
            os.chmod(dst_file, stat.S_IWUSR | stat.S_IRUSR)
    for subdir in ("artifacts", "instances", "presentation", "derived"):
        if (template / subdir).is_dir():
            (dest_brain / subdir).mkdir(exist_ok=True)
    return dest_brain


def ensure_prepared_seed(cache_root: pathlib.Path) -> pathlib.Path:
    r1_dir = REPO_ROOT / "tools" / "r1"
    if str(r1_dir) not in sys.path:
        sys.path.insert(0, str(r1_dir))
    import common  # type: ignore[import-not-found]

    h = hashlib.sha256()
    h.update(b"seed-v1\n")
    for fname in ("seed_brain.py", "seed_data.json", "common.py"):
        fpath = r1_dir / fname
        h.update(f"{fname}:{_sha256_file(fpath)}\n".encode("utf-8"))
    h.update(f"py_commit:{common.head_of(common.code_dir())}\n".encode("utf-8"))
    h.update(f"migrations:{_migration_code_digest()}\n".encode("utf-8"))
    key = f"seed-{h.hexdigest()[:24]}"

    entry_dir = cache_root / key
    if not _ready_valid(entry_dir):
        with _file_lock(cache_root / f"{key}.lock"):
            if not _ready_valid(entry_dir):
                _remove_tree(entry_dir)
                staging = cache_root / f"{key}.staging-{os.getpid()}"
                _remove_tree(staging)
                staging.mkdir(parents=True, exist_ok=True)
                staged_brain = staging / "brain"
                env = os.environ.copy()
                env.setdefault("PYTHONDONTWRITEBYTECODE", "1")
                env.setdefault("PYTHONIOENCODING", "utf-8")
                done = subprocess.run(
                    [sys.executable, str(r1_dir / "seed_brain.py"), str(staged_brain)],
                    cwd=str(REPO_ROOT),
                    env=env,
                    capture_output=True,
                    text=True,
                )
                if done.returncode != 0:
                    raise SystemExit(f"seed_brain.py failed: {done.stderr}")
                size = _finalize_migrated_brain(staged_brain)
                (staging / "READY.json").write_text(
                    json.dumps({"key": key, "prepared_db_size": size}),
                    encoding="utf-8",
                )
                os.replace(staging, entry_dir)
    return entry_dir / "brain"


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="Shared prepared Brain cache helper")
    sub = ap.add_subparsers(dest="cmd", required=True)

    p_db = sub.add_parser("database", help="checkout an isolated copy of a migrated Brain database")
    p_db.add_argument("source", type=pathlib.Path)
    p_db.add_argument("dest", type=pathlib.Path)
    p_db.add_argument("--manifest", type=pathlib.Path, default=None)
    p_db.add_argument("--cache-root", type=pathlib.Path, default=None)

    p_seed = sub.add_parser("seed", help="prepare or checkout a migrated BRAIN-SEED")
    p_seed.add_argument("--dest", type=pathlib.Path, default=None)
    p_seed.add_argument("--template-only", action="store_true")
    p_seed.add_argument("--cache-root", type=pathlib.Path, default=None)

    args = ap.parse_args(argv)
    cache_root = (args.cache_root or _default_cache_root()).resolve()

    if args.cmd == "database":
        checkout_database(args.source, args.dest, cache_root, manifest=args.manifest)
        print(str(args.dest))
        return 0
    if args.cmd == "seed":
        template = ensure_prepared_seed(cache_root)
        if args.dest is not None and not args.template_only:
            _copy_tree_writable(template, args.dest)
        print(str(template))
        return 0
    raise SystemExit(f"unknown command {args.cmd}")


if __name__ == "__main__":
    raise SystemExit(main())
