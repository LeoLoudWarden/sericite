from __future__ import annotations

import hashlib
import tarfile
import zipfile

from release_metadata import ROOT, project_version

DIST = ROOT / "dist"
ARTIFACT = ROOT / "src" / "sericite" / "_wasm" / "artifacts" / "sericite_core.wasm"
ARTIFACT_PATH = "sericite/_wasm/artifacts/sericite_core.wasm"
VERSION = project_version()
FORBIDDEN_PARTS = (
    ".awb/",
    ".idea/",
    ".venv/",
    "sericite-0.23.1/",
    "target/",
    "next_support.json",
    "run_reference.py",
    "status.zh-CN.md",
    "public_coverage.zh-CN.md",
    "coverage.zh-CN.md",
    "governance_evidence.json",
)
NATIVE_SUFFIXES = (".so", ".dll", ".dylib")


def digest(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def check_names(names: list[str]) -> None:
    for name in names:
        normalized = name.replace("\\", "/")
        if any(part in normalized for part in FORBIDDEN_PARTS):
            raise RuntimeError(f"distribution contains a forbidden path: {name}")
        if normalized.endswith(NATIVE_SUFFIXES):
            raise RuntimeError(f"distribution contains a native binary: {name}")


def main() -> None:
    if not ARTIFACT.is_file():
        raise RuntimeError("the source WASM artifact is missing")
    expected = digest(ARTIFACT.read_bytes())
    wheels = list(DIST.glob("sericite-*-py3-none-any.whl"))
    if len(wheels) != 1:
        raise RuntimeError("expected one universal Sericite wheel")
    with zipfile.ZipFile(wheels[0]) as archive:
        names = archive.namelist()
        check_names(names)
        if digest(archive.read(ARTIFACT_PATH)) != expected:
            raise RuntimeError("wheel contains a stale WASM artifact")
        metadata = archive.read(f"sericite-{VERSION}.dist-info/METADATA").decode(
            "utf-8"
        )
    if "Name: sericite\n" not in metadata or f"Version: {VERSION}\n" not in metadata:
        raise RuntimeError("wheel metadata has the wrong name or version")
    requirements = {
        "Requires-Dist: wasmtime>=51,<52\n",
        "Requires-Dist: wasmtime<52,>=51\n",
    }
    if not any(requirement in metadata for requirement in requirements):
        raise RuntimeError("wheel metadata has the wrong Wasmtime requirement")

    sdists = list(DIST.glob("sericite-*.tar.gz"))
    if len(sdists) != 1:
        raise RuntimeError("expected one Sericite source distribution")
    with tarfile.open(sdists[0]) as archive:
        names = set(archive.getnames())
        check_names(sorted(names))
        artifact_name = next(
            (name for name in names if name.endswith("/" + ARTIFACT_PATH)), None
        )
        if artifact_name is None:
            raise RuntimeError("sdist does not contain the WASM artifact")
        artifact = archive.extractfile(artifact_name)
        if artifact is None or digest(artifact.read()) != expected:
            raise RuntimeError("sdist contains a stale WASM artifact")
        for suffix in (
            "/Cargo.toml",
            "/Cargo.lock",
            "/uv.lock",
            "/crates/sericite-core/src/lib.rs",
            "/scripts/hatch_build.py",
            "/docs/manual/README.md",
            "/docs/architecture.md",
            "/docs/security.md",
            "/CHANGELOG.md",
            "/SECURITY.md",
            "/CONTRIBUTING.md",
        ):
            if not any(name.endswith(suffix) for name in names):
                raise RuntimeError(f"sdist is missing {suffix}")
    print(
        "PASS: distribution metadata, paths, and embedded WASM match the current core"
    )


if __name__ == "__main__":
    main()
