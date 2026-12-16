from .._errors import SericiteError
from ._sources import _CombinedSource


def _format_error(
    error: SericiteError,
    source: _CombinedSource,
    *,
    snapshot: dict[str, object] | None = None,
    line_offset: int = 0,
) -> str:
    details = snapshot.get("error") if snapshot else None
    if not isinstance(details, dict):
        details = {}
    kind = details.get("kind", error.kind)
    message = details.get("message", error.message)
    frames = details.get("frames", [])
    if not isinstance(frames, list):
        frames = []

    def location(
        frame: dict[str, object] | None, line: int | None
    ) -> tuple[str, int | None]:
        filename = frame.get("filename") if frame else None
        if isinstance(filename, str) and not filename.startswith("<sericite"):
            return filename, line
        mapped = None if line is None else max(1, line - line_offset)
        return source.location(mapped)

    last = frames[-1] if frames else None
    if isinstance(error.filename, str) and not error.filename.startswith("<sericite"):
        filename, line = error.filename, error.line
    elif error.line is not None:
        mapped = max(1, error.line - line_offset)
        filename, line = source.location(mapped)
    else:
        filename, line = location(last, details.get("line"))
    shown_line = "?" if line is None else line
    shown_column = (
        f":{error.column}" if line is not None and error.column is not None else ""
    )
    lines = [f"{filename}:{shown_line}{shown_column}: {kind}: {message}"]
    if frames:
        lines.append("Traceback (most recent call last):")
        for frame in frames:
            if not isinstance(frame, dict):
                continue
            filename, line = location(frame, frame.get("line"))
            shown_line = "?" if line is None else line
            lines.append(
                f'  File "{filename}", line {shown_line}, in {frame.get("function", "<module>")}'
            )
    return "\n".join(lines)
