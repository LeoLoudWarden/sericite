import errno
import os
import sys
from typing import TextIO

from .._errors import SericiteError


class _StdoutClosed(BaseException):
    pass


def _configure_stdio() -> None:
    for stream in (sys.stdin, sys.stdout, sys.stderr):
        if hasattr(stream, "buffer") and not stream.isatty():
            stream.reconfigure(newline="")
    if _uses_default_utf8_pipe(sys.stdin):
        sys.stdin.reconfigure(encoding="utf-8", errors="strict")


def _uses_default_utf8_pipe(stream: TextIO) -> bool:
    return (
        os.environ.get("PYTHONIOENCODING") is None
        and hasattr(stream, "buffer")
        and not stream.isatty()
    )


def _readline() -> str:
    try:
        return sys.stdin.readline()
    except UnicodeError:
        raise SericiteError("invalid stdin encoding", kind="input_error") from None


def _read_stdin() -> str:
    value = _readline()
    if value:
        return value.rstrip("\r\n")
    raise SericiteError("input required", kind="input_error")


def _read_source_stdin() -> str:
    if hasattr(sys.stdin, "buffer") and not sys.stdin.isatty():
        return sys.stdin.buffer.read().decode("utf-8-sig")
    return sys.stdin.read().removeprefix("\ufeff")


def _write_stream(stream: TextIO, value: str, *, diagnostic: bool = False) -> None:
    try:
        if _uses_default_utf8_pipe(stream):
            stream.buffer.write(value.encode("utf-8"))
            stream.buffer.flush()
        else:
            stream.write(value)
            stream.flush()
    except UnicodeEncodeError:
        if not diagnostic:
            raise SericiteError(
                "text cannot be represented by the output encoding",
                kind="conversion_error",
            ) from None
        encoding = stream.encoding or "utf-8"
        escaped = value.encode(encoding, errors="backslashreplace").decode(encoding)
        stream.write(escaped)
        stream.flush()


def _write_stdout(value: str) -> None:
    try:
        _write_stream(sys.stdout, value)
    except OSError as exc:
        if not isinstance(exc, BrokenPipeError) and (
            sys.platform != "win32" or exc.errno != errno.EINVAL
        ):
            raise
        devnull_fd = os.open(os.devnull, os.O_WRONLY)
        try:
            os.dup2(devnull_fd, sys.stdout.fileno())
        finally:
            os.close(devnull_fd)
        raise _StdoutClosed() from None


def _write_stderr(value: str) -> None:
    _write_stream(sys.stderr, value, diagnostic=True)
