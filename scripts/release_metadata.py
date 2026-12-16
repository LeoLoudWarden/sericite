from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def project_version() -> str:
    init = (ROOT / "src" / "sericite" / "__init__.py").read_text(encoding="utf-8")
    for line in init.splitlines():
        if line.startswith('__version__ = "'):
            return line.split('"', 2)[1]
    raise RuntimeError("could not read the project version")
