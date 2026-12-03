"""Assemble a transferable, network-independent Mentis application package.

The target machine only needs an archive extractor.  Installation and update are
performed by the packaged ``bin/mentis`` binary and never invoke this build-time
Python program.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import pathlib
import shutil
import subprocess
import tarfile
import tempfile


ROOT = pathlib.Path(__file__).resolve().parent.parent
BINARIES = ("mentis", "mentis-server", "mentis-mcp")


def sha256(path: pathlib.Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as source:
        for block in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def copy_tree(source: pathlib.Path, target: pathlib.Path) -> None:
    if not source.is_dir():
        raise ValueError(f"Fluid distribution is missing: {source}")
    shutil.copytree(source, target)


def source_commit() -> str | None:
    """The commit this checkout is at, or None where git cannot say."""
    try:
        done = subprocess.run(["git", "-C", str(ROOT), "rev-parse", "HEAD"],
                              capture_output=True, text=True, timeout=30)
    except (OSError, subprocess.TimeoutExpired):
        return None
    return done.stdout.strip() or None if done.returncode == 0 else None


def build(
    *,
    output: pathlib.Path,
    version: str,
    target: pathlib.Path,
    fluid: pathlib.Path,
    route_table: pathlib.Path,
) -> dict[str, object]:
    if not version or any(character.isspace() for character in version):
        raise ValueError("version must be non-empty and contain no whitespace")
    output = output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    package_name = f"mentis-offline-{version}"
    package = output / package_name
    archive = output / f"{package_name}.tar.gz"
    if package.exists() or archive.exists():
        raise ValueError(f"output already exists for {version}")

    with tempfile.TemporaryDirectory(prefix="mentis-offline-", dir=output) as temporary:
        stage = pathlib.Path(temporary) / package_name
        (stage / "bin").mkdir(parents=True)
        for name in BINARIES:
            executable = target / name
            if not executable.is_file():
                raise ValueError(f"built executable is missing: {executable}")
            shutil.copy2(executable, stage / "bin" / name)
        copy_tree(fluid, stage / "share" / "fluid")
        if not route_table.is_file():
            raise ValueError(f"no-Python route table is missing: {route_table}")
        shutil.copy2(route_table, stage / "share" / "route-table.json")
        # What the installed server says it runs (`GET /api/server`).
        stamp = {"version": version, "commit": source_commit()}
        (stage / "BUILD.json").write_text(json.dumps(stamp, indent=2) + "\n", encoding="utf-8")

        description = {
            "format": 1,
            "kind": "offline-install-and-update",
            "version": version,
            "requires_on_target": ["POSIX tar extractor"],
            "install_or_update_network_fetches": [],
            "contains": {
                "bin/mentis": "installer, updater, backup, owner-auth and Brain maintenance CLI",
                "bin/mentis-server": "Rust Mentis core and HTTP application server",
                "bin/mentis-mcp": "Rust agent tool bridge (usable when a local MARS runtime is installed)",
                "BUILD.json": "the version and source commit this package was built from",
                "share/fluid": "pre-built Fluid web application",
                "share/route-table.json": "no-Python route table; absent optional hosts answer unavailable",
            },
            "not_included": [
                "Brain or owner credentials",
                "Python, Rust, Node.js or Git",
                "MARS or an agent/model runtime",
                "remote identity-provider material",
                "telemetry, licensing or online-update clients",
            ],
        }
        contents_path = stage / "OFFLINE-CONTENTS.json"
        contents_path.write_text(json.dumps(description, indent=2) + "\n", encoding="utf-8")

        files = {
            path.relative_to(stage).as_posix(): sha256(path)
            for path in sorted(stage.rglob("*"))
            if path.is_file()
        }
        manifest = {"format": 1, "version": version, "files": files}
        (stage / "MENTIS-PACKAGE.json").write_text(
            json.dumps(manifest, indent=2) + "\n", encoding="utf-8"
        )
        shutil.copytree(stage, package)
        with tarfile.open(archive, "w:gz", format=tarfile.PAX_FORMAT) as packed:
            packed.add(stage, arcname=package_name)

    checksum = archive.with_suffix(archive.suffix + ".sha256")
    checksum.write_text(f"{sha256(archive)}  {archive.name}\n", encoding="ascii")
    return {
        "package": str(package),
        "archive": str(archive),
        "archive_sha256": sha256(archive),
        "checksum": str(checksum),
        "version": version,
        "files": len(files),
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", required=True, type=pathlib.Path)
    parser.add_argument("--version", required=True)
    parser.add_argument("--target", type=pathlib.Path, default=ROOT / "target" / "release")
    parser.add_argument("--fluid", type=pathlib.Path, default=ROOT / "apps" / "fluid-web" / "dist")
    parser.add_argument(
        "--route-table",
        type=pathlib.Path,
        default=ROOT / "crates" / "mentis-server" / "route-table.no-python.json",
    )
    arguments = parser.parse_args()
    try:
        result = build(
            output=arguments.out,
            version=arguments.version,
            target=arguments.target,
            fluid=arguments.fluid,
            route_table=arguments.route_table,
        )
    except (OSError, ValueError) as error:
        parser.error(str(error))
    print(json.dumps(result, indent=2))
    return 0


if __name__ == "__main__":
    os.umask(0o022)
    raise SystemExit(main())
