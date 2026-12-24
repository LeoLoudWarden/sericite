from .._errors import SericiteError
from ._sources import _SourceCatalog


def _format_error(error: SericiteError, sources: _SourceCatalog) -> str:
    filename, line = sources.location(error._source_id, error.filename, error.line)
    shown_line = "?" if line is None else line
    shown_column = (
        f":{error.column}" if line is not None and error.column is not None else ""
    )
    lines = [f"{filename}:{shown_line}{shown_column}: {error.kind}: {error.message}"]
    if error._diagnostic_frames:
        lines.append("Traceback (most recent call last):")
        for frame in error._diagnostic_frames:
            filename, line = sources.location(
                frame["source_id"], frame["filename"], frame["line"]
            )
            shown_line = "?" if line is None else line
            lines.append(
                f'  File "{filename}", line {shown_line}, in {frame["function"]}'
            )
    return "\n".join(lines)
