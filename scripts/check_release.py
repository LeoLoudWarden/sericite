from __future__ import annotations

import os
import re

from release_metadata import ROOT, project_version


def main() -> None:
    version = project_version()
    tag = os.environ.get("GITHUB_REF_NAME")
    if tag and tag != f"v{version}":
        raise RuntimeError(f"tag {tag} does not match project version {version}")
    changelog = (ROOT / "CHANGELOG.md").read_text(encoding="utf-8")
    if not re.search(rf"^## \[{re.escape(version)}\]", changelog, re.MULTILINE):
        raise RuntimeError(f"CHANGELOG.md has no [{version}] section")
    security = (ROOT / "SECURITY.md").read_text(encoding="utf-8")
    minor = f"{version.rsplit('.', 1)[0]}.x"
    if f"| {minor} |" not in security:
        raise RuntimeError(f"SECURITY.md has no {minor} support row")
    print(f"PASS: release metadata is consistent for v{version}")


if __name__ == "__main__":
    main()
