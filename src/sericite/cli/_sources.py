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
        part = self._parts[-1]
        for candidate in self._parts:
            if (
                candidate.start_line
                <= line
                < candidate.start_line + candidate.line_count
            ):
                part = candidate
                break
        return part.name, line - part.start_line + 1
