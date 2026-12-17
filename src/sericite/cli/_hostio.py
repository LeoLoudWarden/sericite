import errno
import os
import sys

from .._errors import SericiteError


class _StdoutClosed(BaseException):
    pass


def _read_stdin() -> str:
    try:
        value = sys.stdin.readline()
    except UnicodeDecodeError:
        raise SericiteError("invalid stdin encoding", kind="input_error") from None
    if value:
        return value
    raise SericiteError("input required", kind="input_error")


def _write_stdout(value: str) -> None:
    try:
        sys.stdout.write(value)
        sys.stdout.flush()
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
