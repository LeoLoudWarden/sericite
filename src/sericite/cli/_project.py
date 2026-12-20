from __future__ import annotations

import errno
import fnmatch
import glob
import os
from pathlib import Path, PurePosixPath

from .._errors import SericiteError
from ._syntax import static_imports


class _ProjectError(Exception):
    pass


def _module_package(path: str) -> str:
    parts = path.strip("/").split("/")
    if parts[-1] == "__init__.sericite":
        return ".".join(parts[:-1])
    module = ".".join([*parts[:-1], Path(parts[-1]).stem])
    return module.rpartition(".")[0]


def _pattern_parts(pattern: str) -> tuple[str, ...]:
    path = PurePosixPath(pattern)
    if (
        not pattern
        or "\0" in pattern
        or path.is_absolute()
        or ".." in path.parts
        or not path.parts
    ):
        raise _ProjectError(
            f"invalid project file pattern {pattern!r}: expected a relative path"
        )
    return path.parts


def _globstar_closure(indices: set[int], parts: tuple[str, ...]) -> set[int]:
    expanded = set(indices)
    pending = list(indices)
    while pending:
        index = pending.pop()
        if index < len(parts) and parts[index] == "**" and index + 1 not in expanded:
            expanded.add(index + 1)
            pending.append(index + 1)
    return expanded


def _matches_pattern(parts: tuple[str, ...], virtual_path: str) -> bool:
    states = _globstar_closure({0}, parts)
    for component in PurePosixPath(virtual_path.strip("/")).parts:
        following = set()
        for index in states:
            if index >= len(parts):
                continue
            pattern = parts[index]
            if pattern == "**":
                following.add(index)
            elif fnmatch.fnmatchcase(component, pattern):
                following.add(index + 1)
        states = _globstar_closure(following, parts)
        if not states:
            return False
    return len(parts) in states


def _walk_error(exc: OSError) -> None:
    detail = exc.strerror or str(exc)
    raise _ProjectError(
        f"unable to scan project directory '{exc.filename}': {detail}"
    ) from exc


def _candidate_files(root: Path, parts: tuple[str, ...]) -> list[Path]:
    prefix = []
    for part in parts:
        if glob.has_magic(part):
            break
        prefix.append(part)
    if len(prefix) == len(parts):
        path = root.joinpath(*parts)
        return [path] if path.is_file() else []
    base = root
    for part in prefix:
        base = base / part
        if base.is_symlink():
            return []
    if not base.is_dir():
        return []
    candidates = []
    for directory, dirnames, filenames in os.walk(
        base, followlinks=False, onerror=_walk_error
    ):
        dirnames.sort()
        for filename in sorted(filenames):
            path = Path(directory) / filename
            if path.is_file():
                candidates.append(path)
    return candidates


class _ProjectLoader:
    def __init__(
        self, root: Path, exclude_patterns: list[tuple[str, ...]] | None = None
    ) -> None:
        self.root = root
        self.exclude_patterns = exclude_patterns or []
        self.files: dict[str, str] = {}
        self.scanned: set[str] = set()
        self.queued: set[str] = set()
        self.pending: list[str] = []

    def excluded(self, virtual_path: str) -> bool:
        return any(
            _matches_pattern(pattern, virtual_path) for pattern in self.exclude_patterns
        )

    def host_path(self, virtual_path: str) -> Path | None:
        path = self.root.joinpath(*virtual_path.strip("/").split("/")).resolve()
        try:
            path.relative_to(self.root)
        except ValueError:
            return None
        return path

    def load_file(self, virtual_path: str) -> None:
        if virtual_path not in self.scanned and virtual_path not in self.queued:
            self.queued.add(virtual_path)
            self.pending.append(virtual_path)

    def process(self) -> None:
        while self.pending:
            virtual_path = self.pending.pop()
            self.queued.remove(virtual_path)
            if virtual_path in self.scanned:
                continue
            self.scanned.add(virtual_path)
            if self.excluded(virtual_path):
                continue
            host = self.host_path(virtual_path)
            if host is None:
                continue
            try:
                text = host.read_bytes().decode("utf-8-sig")
            except UnicodeError as exc:
                raise _ProjectError(
                    f"unable to decode project module '{host}': {exc}"
                ) from exc
            except OSError as exc:
                if exc.errno == errno.ENOENT:
                    continue
                detail = exc.strerror or str(exc)
                raise _ProjectError(
                    f"unable to read project module '{host}': {detail}"
                ) from exc
            self.files[virtual_path] = text
            self.scan(text, virtual_path)

    def load_module(self, name: str) -> None:
        if name:
            stem = name.replace(".", "/")
            self.load_file(f"/{stem}.sericite")
            self.load_file(f"/{stem}/__init__.sericite")

    def load_module_chain(self, name: str) -> None:
        parts = name.split(".") if name else []
        for index in range(len(parts)):
            self.load_module(".".join(parts[: index + 1]))

    @staticmethod
    def resolve_from(module: str, level: int, package: str) -> str | None:
        if level == 0:
            return module
        base = package
        if not base:
            return None
        for _ in range(level - 1):
            base = base.rpartition(".")[0]
            if not base:
                return None
        return f"{base}.{module}" if module else base

    def scan(self, source: str, path: str) -> None:
        package = _module_package(path)
        try:
            imports = list(static_imports(source))
        except SericiteError as exc:
            raise _ProjectError(
                f"unable to analyze project module '{path}': {exc.message}"
            ) from None
        for module, level, from_import, aliases in imports:
            name = self.resolve_from(module, level, package) if from_import else module
            if not name or name == "__addon__" or name.startswith("__addon__."):
                continue
            self.load_module_chain(name)
            if from_import:
                for alias in aliases:
                    if alias != "*":
                        self.load_module_chain(f"{name}.{alias}")


def _load_project(
    source_name: str,
    source_text: str,
    include_patterns: list[str] | None = None,
    exclude_patterns: list[str] | None = None,
) -> dict[str, str]:
    entry = Path(source_name).resolve()
    includes = [_pattern_parts(pattern) for pattern in include_patterns or []]
    excludes = [_pattern_parts(pattern) for pattern in exclude_patterns or []]
    loader = _ProjectLoader(entry.parent, excludes)
    entry_path = f"/{entry.name}"
    loader.files[entry_path] = source_text
    loader.scanned.add(entry_path)
    loader.scan(source_text, entry_path)
    loader.process()

    for pattern_text, parts in zip(include_patterns or [], includes, strict=True):
        matched = False
        for host in _candidate_files(loader.root, parts):
            relative = host.relative_to(loader.root).as_posix()
            if not _matches_pattern(parts, relative):
                continue
            matched = True
            virtual_path = f"/{relative}"
            if loader.excluded(virtual_path) or virtual_path in loader.files:
                continue
            resolved = host.resolve()
            try:
                resolved.relative_to(loader.root)
            except ValueError as exc:
                raise _ProjectError(
                    f"project file '{host}' resolves outside the project root"
                ) from exc
            try:
                encoding = (
                    "utf-8-sig" if virtual_path.endswith(".sericite") else "utf-8"
                )
                text = resolved.read_bytes().decode(encoding)
            except (OSError, UnicodeError) as exc:
                detail = exc.strerror if isinstance(exc, OSError) else str(exc)
                raise _ProjectError(
                    f"unable to read project file '{host}': {detail or 'I/O error'}"
                ) from exc
            loader.files[virtual_path] = text
            if virtual_path.endswith(".sericite"):
                loader.scanned.add(virtual_path)
                loader.scan(text, virtual_path)
        if not matched:
            raise _ProjectError(
                f"project file include pattern {pattern_text!r} matched no files"
            )

    loader.process()
    return dict(sorted(loader.files.items()))
