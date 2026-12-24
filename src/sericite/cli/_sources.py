from dataclasses import dataclass


@dataclass(frozen=True)
class _SourcePart:
    name: str
    start_line: int
    line_count: int


class _CombinedSource:
    def __init__(self, parts: list[tuple[str, str]]) -> None:
        self._parts: list[_SourcePart] = []
        next_line = 1
        for name, text in parts:
            line_count = text.count("\n") + 1
            self._parts.append(_SourcePart(name, next_line, line_count))
            next_line += line_count
        self.text = "\n".join(text for _, text in parts)

    @property
    def name(self) -> str:
        return self._parts[0].name if self._parts else "<sericite>"

    def location(self, line: int | None) -> tuple[str, int | None]:
        if line is None or not self._parts:
            return self.name, None
        for candidate in self._parts:
            if (
                candidate.start_line
                <= line
                < candidate.start_line + candidate.line_count
            ):
                return candidate.name, line - candidate.start_line + 1
        return self.name, None


@dataclass(frozen=True)
class _SourceMapping:
    source: _CombinedSource
    line_offset: int


class _SourceCatalog:
    def __init__(self) -> None:
        self._mappings: dict[int, _SourceMapping] = {}

    def register(
        self,
        source_id: int | None,
        source: _CombinedSource,
        *,
        line_offset: int = 0,
    ) -> None:
        if source_id is not None:
            self._mappings[source_id] = _SourceMapping(source, line_offset)

    def location(
        self, source_id: int | None, filename: str | None, line: int | None
    ) -> tuple[str, int | None]:
        mapping = self._mappings.get(source_id) if source_id is not None else None
        if mapping is not None:
            mapped = None if line is None else max(1, line - mapping.line_offset)
            return mapping.source.location(mapped)
        return filename or "<sericite>", line
