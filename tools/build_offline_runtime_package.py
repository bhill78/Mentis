"""Build the optional, separately transferred MARS + local-runtime acceptance package."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import pathlib
import shutil
import tarfile
import tempfile


INSTALL_ROOT = "/opt/mentis-runtime"


def sha256(path: pathlib.Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as source:
        for block in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def build(
    *,
    output: pathlib.Path,
    version: str,
    mars: pathlib.Path,
    runtime: pathlib.Path,
    notices: pathlib.Path,
    mars_revision: str,
) -> dict[str, object]:
    if not version or any(character.isspace() for character in version):
        raise ValueError("version must be non-empty and contain no whitespace")
    for label, path in (("MARS", mars), ("mentis-test runtime", runtime), ("notices", notices)):
        if not path.is_file():
            raise ValueError(f"{label} is missing: {path}")
    output = output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    name = f"mentis-runtime-offline-{version}"
    package = output / name
    archive = output / f"{name}.tar.gz"
    if package.exists() or archive.exists():
        raise ValueError(f"output already exists for {version}")

    with tempfile.TemporaryDirectory(prefix="mentis-runtime-", dir=output) as temporary:
        stage = pathlib.Path(temporary) / name
        (stage / "bin").mkdir(parents=True)
        (stage / "etc").mkdir()
        (stage / "share" / "licenses").mkdir(parents=True)
        shutil.copy2(mars, stage / "bin" / "mars")
        shutil.copy2(runtime, stage / "bin" / "mentis-test")
        shutil.copy2(notices, stage / "share" / "licenses" / "MARS-THIRD-PARTY-NOTICES.md")
        (stage / "etc" / "backends.json").write_text(
            json.dumps(
                {
                    "backends": [
                        {
                            "id": "mentis-test",
                            "command": [f"{INSTALL_ROOT}/bin/mentis-test"],
                            "permissions": "none",
                            "version": "1.0",
                            "capabilities": [],
                            "lacks": {
                                "native_resume": "the deterministic acceptance runtime keeps no sessions",
                                "capacity_reporting": "the deterministic acceptance runtime has no quota",
                            },
                        }
                    ]
                },
                indent=2,
            )
            + "\n",
            encoding="utf-8",
        )
        description = {
            "format": 1,
            "kind": "optional-offline-runtime",
            "version": version,
            "install_root": INSTALL_ROOT,
            "optional": True,
            "core_package_dependency": False,
            "contains": {
                "bin/mars": f"Rust MARS at revision {mars_revision}",
                "bin/mentis-test": "deterministic local ACP acceptance runtime",
                "etc/backends.json": "MARS declaration for the local mentis-test runtime",
                "share/licenses/MARS-THIRD-PARTY-NOTICES.md": "MARS dependency notices and license texts",
            },
            "runtime_requirements": ["Linux x86_64", "glibc compatible with Debian 12 Bookworm"],
            "network_fetches": [],
            "licensing": {
                "Mentis_and_MARS_project_code": "No project license is declared in either source tree; this is an internal acceptance transfer, not a grant for external redistribution.",
                "third_party": "MIT, Apache-2.0 and BSD-family dependencies; exact notices are included.",
            },
            "not_included": [
                "Mentis core application",
                "Brain or credentials",
                "remote runtime credentials",
                "Python, Node.js, Rust, Git or a compiler",
                "model weights or a general-purpose local model runtime",
            ],
        }
        (stage / "RUNTIME-CONTENTS.json").write_text(
            json.dumps(description, indent=2) + "\n", encoding="utf-8"
        )
        files = {
            path.relative_to(stage).as_posix(): sha256(path)
            for path in sorted(stage.rglob("*"))
            if path.is_file()
        }
        (stage / "RUNTIME-PACKAGE.json").write_text(
            json.dumps({"format": 1, "version": version, "files": files}, indent=2) + "\n",
            encoding="utf-8",
        )
        shutil.copytree(stage, package)
        with tarfile.open(archive, "w:gz", format=tarfile.PAX_FORMAT) as packed:
            packed.add(stage, arcname=name)

    checksum = archive.with_suffix(archive.suffix + ".sha256")
    digest = sha256(archive)
    checksum.write_text(f"{digest}  {archive.name}\n", encoding="ascii")
    return {
        "package": str(package),
        "archive": str(archive),
        "archive_sha256": digest,
        "checksum": str(checksum),
        "version": version,
        "files": len(files),
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", required=True, type=pathlib.Path)
    parser.add_argument("--version", required=True)
    parser.add_argument("--mars", required=True, type=pathlib.Path)
    parser.add_argument("--runtime", required=True, type=pathlib.Path)
    parser.add_argument("--notices", required=True, type=pathlib.Path)
    parser.add_argument("--mars-revision", required=True)
    arguments = parser.parse_args()
    try:
        result = build(
            output=arguments.out,
            version=arguments.version,
            mars=arguments.mars,
            runtime=arguments.runtime,
            notices=arguments.notices,
            mars_revision=arguments.mars_revision,
        )
    except (OSError, ValueError) as error:
        parser.error(str(error))
    print(json.dumps(result, indent=2))
    return 0


if __name__ == "__main__":
    os.umask(0o022)
    raise SystemExit(main())
