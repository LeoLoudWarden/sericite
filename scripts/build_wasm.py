from __future__ import annotations

import os
import shutil
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TARGET = "wasm32-unknown-unknown"
ARTIFACT = ROOT / "src" / "sericite" / "_wasm" / "artifacts" / "sericite_core.wasm"


def cargo_executable() -> str:
    configured = os.environ.get("CARGO")
    if configured:
        return configured
    installed = shutil.which("cargo")
    if installed:
        return installed
    rustup = Path.home() / ".cargo" / "bin" / "cargo"
    if rustup.is_file():
        return str(rustup)
    raise RuntimeError("Cargo is required to build the bundled Sericite WASM artifact")


def main() -> None:
    subprocess.run(
        [
            cargo_executable(),
            "build",
            "--release",
            "--target",
            TARGET,
            "-p",
            "sericite-core",
            "--locked",
        ],
        cwd=ROOT,
        check=True,
    )
    source = ROOT / "target" / TARGET / "release" / "sericite_core.wasm"
    ARTIFACT.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(source, ARTIFACT)


if __name__ == "__main__":
    main()
