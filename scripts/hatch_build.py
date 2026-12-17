from __future__ import annotations

import subprocess
import sys
from pathlib import Path
from typing import Any

from hatchling.builders.hooks.plugin.interface import BuildHookInterface

ROOT = Path(__file__).resolve().parent.parent
ARTIFACT = ROOT / "src" / "sericite" / "_wasm" / "artifacts" / "sericite_core.wasm"


class CustomBuildHook(BuildHookInterface):
    def initialize(self, version: str, build_data: dict[str, Any]) -> None:
        if (ROOT / ".git").exists() or not ARTIFACT.is_file():
            subprocess.run(
                [sys.executable, str(ROOT / "scripts" / "build_wasm.py")],
                cwd=ROOT,
                check=True,
            )
        if not ARTIFACT.is_file():
            raise RuntimeError("the Sericite WASM artifact was not produced")
