from .._api import VMHandle
from .._errors import SericiteError
from ._diagnostics import _format_error
from ._hostio import _readline, _write_stderr, _write_stdout
from ._sources import _CombinedSource, _SourceCatalog
from ._syntax import expression_delivery, is_complete


def _repl(root: VMHandle, sources: _SourceCatalog) -> int:
    buffer: list[str] = []
    while True:
        _write_stdout("... " if buffer else ">>> ")
        try:
            line = _readline()
        except SericiteError as exc:
            buffer.clear()
            _write_stderr(_format_error(exc, sources) + "\n")
            continue
        at_eof = not line
        if at_eof and not buffer:
            return 0
        if not buffer and not line.strip():
            continue
        buffer.append(line.rstrip("\r\n"))
        source_text = "\n".join(buffer)
        source = _CombinedSource([("<stdin>", source_text)])
        try:
            complete = at_eof or is_complete(source_text)
            if complete:
                delivery, line_offset = expression_delivery(source_text)
        except SericiteError as exc:
            buffer.clear()
            _write_stderr(_format_error(exc, sources) + "\n")
            continue
        if not complete:
            continue
        buffer.clear()
        if not source_text.strip():
            continue
        previous_source = root._source_id
        try:
            root.exec(delivery)
        except SericiteError as exc:
            current_source = root._source_id
            sources.register(
                current_source if current_source != previous_source else exc._source_id,
                source,
                line_offset=line_offset,
            )
            _write_stderr(_format_error(exc, sources) + "\n")
        else:
            sources.register(root._source_id, source, line_offset=line_offset)
