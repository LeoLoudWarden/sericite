from .._api import VMHandle
from .._errors import SericiteError
from ._diagnostics import _format_error
from ._hostio import _readline, _write_stderr, _write_stdout
from ._sources import _CombinedSource
from ._syntax import expression_delivery, is_complete


def _repl(root: VMHandle, startup_source: _CombinedSource) -> int:
    buffer: list[str] = []
    while True:
        _write_stdout("... " if buffer else ">>> ")
        try:
            line = _readline()
        except SericiteError as exc:
            buffer.clear()
            source = _CombinedSource([("<stdin>", "")])
            _write_stderr(_format_error(exc, source) + "\n")
            continue
        if not line:
            return 0
        if not buffer and not line.strip():
            continue
        buffer.append(line.rstrip("\r\n"))
        source_text = "\n".join(buffer)
        source = _CombinedSource([("<stdin>", source_text)])
        try:
            complete = is_complete(source_text)
            if complete:
                delivery, line_offset = expression_delivery(source_text)
        except SericiteError as exc:
            buffer.clear()
            _write_stderr(_format_error(exc, source) + "\n")
            continue
        if not complete:
            continue
        buffer.clear()
        if not source_text.strip():
            continue
        try:
            root.exec(delivery)
        except SericiteError as exc:
            _write_stderr(
                _format_error(
                    exc, source, snapshot=root.snapshot(), line_offset=line_offset
                )
                + "\n"
            )
