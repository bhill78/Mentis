"""Build the optional, separately transferred runtime packages for an air-gapped installation.

Neither is part of the Mentis application package, and Mentis installs, starts and answers
without them. Both unpack into one directory on the target:

``runtime``      Rust MARS, the deterministic ``mentis-test`` ACP runtime and their declaration.
``local-model``  What MARS's built-in ``local`` backend needs on top of it: a relocatable
                 Python with the worker's packages, a CPU-only Ollama and one model.

This is a build-time program. The target needs a tar extractor (and, to check the transfer,
``sha256sum``); nothing here is run there and nothing is fetched.
"""

from __future__ import annotations

import argparse
import email.parser
import hashlib
import json
import os
import pathlib
import shutil
import tarfile
import tempfile


INSTALL_ROOT = "/opt/mentis-runtime"
LICENSE_PREFIXES = ("license", "licence", "copying", "notice", "unlicense", "copyright")
PROJECT_LICENSING = (
    "No project license is declared in either source tree; this is an internal acceptance "
    "transfer, not a grant for external redistribution."
)


def sha256(path: pathlib.Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as source:
        for block in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def _write_json(path: pathlib.Path, value: object) -> None:
    path.write_text(json.dumps(value, indent=2) + "\n", encoding="utf-8", newline="\n")


def _write_env(path: pathlib.Path, settings: dict[str, str]) -> None:
    path.write_text(
        "".join(f"{name}={value}\n" for name, value in settings.items()),
        encoding="utf-8",
        newline="\n",
    )


def _require(label: str, path: pathlib.Path, directory: bool = False) -> None:
    if not (path.is_dir() if directory else path.is_file()):
        raise ValueError(f"{label} is missing: {path}")


def _checked_version(version: str) -> None:
    if not version or any(character.isspace() for character in version):
        raise ValueError("version must be non-empty and contain no whitespace")


def crate_licenses(metadata: pathlib.Path, sources: pathlib.Path, target: pathlib.Path) -> int:
    """Copy the license texts of every crate linked into ``mars``.

    ``metadata`` is ``cargo metadata`` of the build and ``sources`` a copy of that build's
    registry ``src`` directory.
    """
    document = json.loads(metadata.read_text(encoding="utf-8"))
    packages = {package["id"]: package for package in document["packages"]}
    nodes = {node["id"]: node for node in document["resolve"]["nodes"]}
    roots = [key for key, package in packages.items() if package["name"] == "mars"]
    if len(roots) != 1:
        raise ValueError("cargo metadata does not name exactly one mars package")
    linked, waiting = set(), list(roots)
    while waiting:
        key = waiting.pop()
        if key in linked:
            continue
        linked.add(key)
        for dependency in nodes[key]["deps"]:
            if any(kind.get("kind") != "dev" for kind in dependency["dep_kinds"]):
                waiting.append(dependency["pkg"])
    index = []
    for package in sorted((packages[key] for key in linked), key=lambda p: (p["name"], p["version"])):
        if package.get("source") is None:
            continue  # this project's own crates
        label = f"{package['name']}-{package['version']}"
        found = [path for path in sources.glob(f"*/{label}") if path.is_dir()]
        if len(found) != 1:
            raise ValueError(f"the sources of crate {label} are missing under {sources}")
        texts = sorted(
            path
            for path in found[0].iterdir()
            if path.is_file() and path.name.lower().startswith(LICENSE_PREFIXES)
        )
        if texts:
            (target / label).mkdir(parents=True)
            for text in texts:
                shutil.copyfile(text, target / label / text.name)
        index.append(
            {
                "crate": package["name"],
                "version": package["version"],
                "license": package.get("license") or "see the crate's license file",
                "texts": [text.name for text in texts],
            }
        )
    target.mkdir(parents=True, exist_ok=True)
    _write_json(target / "INDEX.json", index)
    return len(index)


def python_distributions(python: pathlib.Path) -> list[dict[str, str]]:
    """Each installed distribution with the license its own metadata declares."""
    found = []
    for metadata in python.glob("lib/python*/site-packages/*.dist-info/METADATA"):
        message = email.parser.HeaderParser().parsestr(
            metadata.read_text(encoding="utf-8", errors="replace")
        )
        declared = message.get("License-Expression") or ""
        if not declared:
            classified = [
                value.split("::")[-1].strip()
                for value in message.get_all("Classifier") or []
                if value.startswith("License ::")
            ]
            words = (message.get("License") or "").strip()
            declared = ", ".join(classified) or (words.splitlines()[0][:120] if words else "")
        found.append(
            {
                "name": message.get("Name") or metadata.parent.name,
                "version": message.get("Version") or "",
                "license": declared or "not declared in its metadata",
            }
        )
    return sorted(found, key=lambda item: item["name"].lower())


def _pack(
    stage: pathlib.Path,
    output: pathlib.Path,
    *,
    version: str,
    prefix: str,
    keep_directory: bool,
) -> dict[str, object]:
    """Write the manifests of a staged tree and archive it."""
    files: dict[str, str] = {}
    links: dict[str, str] = {}
    for path in sorted(stage.rglob("*")):
        name = path.relative_to(stage).as_posix()
        if path.is_symlink():
            if not path.resolve().is_relative_to(stage.resolve()):
                raise ValueError(f"{name} links outside the package: {os.readlink(path)}")
            links[name] = os.readlink(path)
        elif path.is_file():
            files[name] = sha256(path)
    manifest: dict[str, object] = {"format": 1, "version": version, "files": files}
    if links:
        manifest["links"] = links
    _write_json(stage / f"{prefix}PACKAGE.json", manifest)
    (stage / f"{prefix}SHA256SUMS").write_text(
        "".join(f"{digest}  {name}\n" for name, digest in files.items()),
        encoding="utf-8",
        newline="\n",
    )
    archive = output / f"{stage.name}.tar.gz"
    with tarfile.open(archive, "w:gz", compresslevel=6, format=tarfile.PAX_FORMAT) as packed:
        packed.add(stage, arcname=stage.name)
    digest = sha256(archive)
    checksum = archive.with_suffix(archive.suffix + ".sha256")
    checksum.write_text(f"{digest}  {archive.name}\n", encoding="ascii", newline="\n")
    result: dict[str, object] = {
        "archive": str(archive),
        "archive_bytes": archive.stat().st_size,
        "archive_sha256": digest,
        "checksum": str(checksum),
        "version": version,
        "files": len(files),
        "unpacked_bytes": sum((stage / name).stat().st_size for name in files),
    }
    if keep_directory:
        shutil.copytree(stage, output / stage.name, symlinks=True)
        result["package"] = str(output / stage.name)
    return result


def _fresh(output: pathlib.Path, name: str) -> pathlib.Path:
    output = output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    if (output / name).exists() or (output / f"{name}.tar.gz").exists():
        raise ValueError(f"output already exists: {name}")
    return output


def build(
    *,
    output: pathlib.Path,
    version: str,
    mars: pathlib.Path,
    runtime: pathlib.Path,
    cargo_metadata: pathlib.Path,
    cargo_sources: pathlib.Path,
    mars_revision: str,
) -> dict[str, object]:
    _checked_version(version)
    for label, path in (("MARS", mars), ("mentis-test runtime", runtime), ("cargo metadata", cargo_metadata)):
        _require(label, path)
    _require("cargo sources", cargo_sources, directory=True)
    name = f"mentis-runtime-offline-{version}"
    output = _fresh(output, name)

    with tempfile.TemporaryDirectory(prefix="mentis-runtime-", dir=output) as temporary:
        stage = pathlib.Path(temporary) / name
        (stage / "bin").mkdir(parents=True)
        (stage / "etc").mkdir()
        shutil.copy2(mars, stage / "bin" / "mars")
        shutil.copy2(runtime, stage / "bin" / "mentis-test")
        crates = crate_licenses(cargo_metadata, cargo_sources, stage / "share" / "licenses" / "rust")
        _write_json(
            stage / "etc" / "backends.json",
            {
                "backends": [
                    {
                        "id": "mentis-test",
                        "command": [f"{INSTALL_ROOT}/bin/mentis-test"],
                        "permissions": "none",
                        # MARS refuses a session it cannot keep excluded MCP registrations out
                        # of; this executable keeps none, and the package vouches for that.
                        "mcp_assembly": "trust",
                        "version": "1.0",
                        "capabilities": [],
                        "lacks": {
                            "native_resume": "the deterministic acceptance runtime keeps no sessions",
                            "capacity_reporting": "the deterministic acceptance runtime has no quota",
                        },
                    }
                ]
            },
        )
        _write_env(
            stage / "etc" / "runtime.env",
            {
                "MENTIS_DISPATCH": "rust",
                "MENTIS_MARS_COMMAND": f'"{INSTALL_ROOT}/bin/mars stdio"',
                "MARS_BACKENDS_FILE": f"{INSTALL_ROOT}/etc/backends.json",
            },
        )
        _write_json(
            stage / "RUNTIME-CONTENTS.json",
            {
                "format": 1,
                "kind": "optional-offline-runtime",
                "version": version,
                "install_root": INSTALL_ROOT,
                "optional": True,
                "core_package_dependency": False,
                "contains": {
                    "bin/mars": f"Rust MARS at revision {mars_revision}",
                    "bin/mentis-test": "deterministic local ACP acceptance runtime (a stand-in, not a model)",
                    "etc/backends.json": "MARS declaration of the mentis-test runtime",
                    "etc/runtime.env": "the environment Mentis is started with to use this package",
                    "share/licenses/rust": f"license index and texts of {crates} crates linked into MARS",
                },
                "runtime_requirements": ["Linux x86_64", "glibc of Debian 12 Bookworm or later"],
                "network_fetches": [],
                "licensing": {
                    "Mentis_and_MARS_project_code": PROJECT_LICENSING,
                    "third_party": "each crate's declared license is listed in share/licenses/rust/INDEX.json",
                },
                "not_included": [
                    "Mentis core application",
                    "Brain or credentials",
                    "remote runtime credentials",
                    "Python, Node.js, Rust, Git or a compiler",
                    "a model or a model runtime (the separate local-model package)",
                ],
            },
        )
        return _pack(stage, output, version=version, prefix="RUNTIME-", keep_directory=True)


def build_local_model(
    *,
    output: pathlib.Path,
    version: str,
    python: pathlib.Path,
    ollama: pathlib.Path,
    models: pathlib.Path,
    model: str,
    ollama_version: str,
) -> dict[str, object]:
    _checked_version(version)
    for label, path in (("Python", python), ("Ollama", ollama), ("models", models)):
        _require(label, path, directory=True)
    interpreters = sorted(python.glob("bin/python3.[0-9]*"))
    interpreters = [path for path in interpreters if not path.name.endswith("-config")]
    if len(interpreters) != 1:
        raise ValueError(f"expected one versioned interpreter under {python / 'bin'}")
    _require("Ollama executable", ollama / "bin" / "ollama")
    repository, _, tag = model.partition(":")
    manifest = models / "manifests" / "registry.ollama.ai" / "library" / repository / (tag or "latest")
    _require(f"manifest of model {model}", manifest)
    layers = json.loads(manifest.read_text(encoding="utf-8"))["layers"]
    blobs = {
        layer["mediaType"].rsplit(".", 1)[-1]: models / "blobs" / layer["digest"].replace(":", "-")
        for layer in layers
        if "digest" in layer
    }
    for kind, blob in blobs.items():
        _require(f"model layer {kind}", blob)
    if "license" not in blobs:
        raise ValueError(f"model {model} carries no license layer; its licensing cannot be declared")
    name = f"mentis-localmodel-offline-{version}"
    output = _fresh(output, name)

    with tempfile.TemporaryDirectory(prefix="mentis-localmodel-", dir=output) as temporary:
        stage = pathlib.Path(temporary) / name
        (stage / "etc").mkdir(parents=True)
        skip = shutil.ignore_patterns("__pycache__")
        shutil.copytree(python, stage / "python", symlinks=True, ignore=skip)
        shutil.copytree(ollama, stage / "ollama", symlinks=True)
        shutil.copytree(models, stage / "models", symlinks=True)
        (stage / "share" / "licenses").mkdir(parents=True)
        shutil.copyfile(blobs["license"], stage / "share" / "licenses" / "MODEL-LICENSE.txt")
        distributions = python_distributions(python)
        _write_json(stage / "share" / "licenses" / "PYTHON-DISTRIBUTIONS.json", distributions)
        _write_env(
            stage / "etc" / "local-model.env",
            {
                "MARS_LOCAL_PYTHON": f"{INSTALL_ROOT}/python/bin/{interpreters[0].name}",
                "OLLAMA_HOST": "127.0.0.1:11434",
                "OLLAMA_MODELS": f"{INSTALL_ROOT}/models",
                "OLLAMA_CONTEXT_LENGTH": "32768",
                "OLLAMA_NO_CLOUD": "1",
                "OLLAMA_NOPRUNE": "1",
            },
        )
        _write_json(
            stage / "LOCAL-MODEL-CONTENTS.json",
            {
                "format": 1,
                "kind": "optional-offline-local-model",
                "version": version,
                "install_root": INSTALL_ROOT,
                "optional": True,
                "core_package_dependency": False,
                "needs_package": "mentis-runtime-offline (MARS)",
                "contains": {
                    "python": f"relocatable CPython ({interpreters[0].name}) with {len(distributions)} distributions for MARS's local worker",
                    "ollama": f"Ollama {ollama_version}, CPU libraries only",
                    "models": f"the model {model}",
                    "etc/local-model.env": "the environment Mentis, MARS and `ollama serve` are started with",
                },
                "start": f"{INSTALL_ROOT}/ollama/bin/ollama serve",
                "runtime_requirements": [
                    "Linux x86_64",
                    "glibc of Debian 12 Bookworm or later",
                    "memory for the model and a 32768-token context",
                ],
                "network_fetches": [],
                "licensing": {
                    "ollama": "MIT; the texts of its libraries are under ollama/lib/ollama",
                    "model": "share/licenses/MODEL-LICENSE.txt, as the model carries it",
                    "python": "PSF License; python/lib/python*/LICENSE.txt",
                    "python_distributions": "share/licenses/PYTHON-DISTRIBUTIONS.json; texts, where shipped, in each dist-info",
                },
                "not_included": ["GPU libraries", "Mentis core application", "Brain or credentials"],
            },
        )
        return _pack(stage, output, version=version, prefix="LOCAL-MODEL-", keep_directory=False)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="package", required=True)
    runtime = commands.add_parser("runtime")
    for flag in ("--mars", "--runtime", "--cargo-metadata", "--cargo-sources"):
        runtime.add_argument(flag, required=True, type=pathlib.Path)
    runtime.add_argument("--mars-revision", required=True)
    local = commands.add_parser("local-model")
    for flag in ("--python", "--ollama", "--models"):
        local.add_argument(flag, required=True, type=pathlib.Path)
    local.add_argument("--model", required=True)
    local.add_argument("--ollama-version", required=True)
    for command in (runtime, local):
        command.add_argument("--out", required=True, type=pathlib.Path)
        command.add_argument("--version", required=True)
    arguments = vars(parser.parse_args())
    chosen = arguments.pop("package")
    arguments["output"] = arguments.pop("out")
    try:
        result = (build if chosen == "runtime" else build_local_model)(**arguments)
    except (OSError, ValueError) as error:
        parser.error(str(error))
    print(json.dumps(result, indent=2))
    return 0


if __name__ == "__main__":
    os.umask(0o022)
    raise SystemExit(main())
