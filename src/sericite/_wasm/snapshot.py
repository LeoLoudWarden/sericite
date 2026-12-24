from __future__ import annotations

import struct
from typing import Any

from .codec import _validate_key

MAGIC = b"SCS1"
HOST_INCOMPATIBLE_DICT = "<host-incompatible dict>"
MAX_DEPTH = 64


class Reader:
    def __init__(self, data: bytes) -> None:
        self.data = memoryview(data)
        self.position = 0

    def read(self, length: int) -> bytes:
        end = self.position + length
        if end > len(self.data):
            raise ValueError("truncated snapshot data")
        result = self.data[self.position : end].tobytes()
        self.position = end
        return result

    def u8(self) -> int:
        return self.read(1)[0]

    def u32(self) -> int:
        return struct.unpack("<I", self.read(4))[0]

    def u64(self) -> int:
        return struct.unpack("<Q", self.read(8))[0]

    def text(self) -> str:
        return self.read(self.u32()).decode("utf-8")

    def flag(self) -> bool:
        value = self.u8()
        if value not in (0, 1):
            raise ValueError("snapshot boolean flag is invalid")
        return value == 1

    def optional_text(self) -> str | None:
        return self.text() if self.flag() else None

    def optional_line(self) -> int | None:
        return self.u32() if self.flag() else None

    def finish(self) -> None:
        if self.position != len(self.data):
            raise ValueError("trailing snapshot data")

    def value(self, depth: int = 0) -> Any:
        tag = self.u8()
        if depth > MAX_DEPTH or (depth == MAX_DEPTH and tag in (6, 7, 8, 9)):
            raise ValueError("snapshot value nesting is too deep")
        if tag == 0:
            return None
        if tag == 1:
            return False
        if tag == 2:
            return True
        if tag == 3:
            negative = self.flag()
            count = self.u32()
            value = 0
            for index in range(count):
                value |= self.u32() << (index * 32)
            return -value if negative else value
        if tag == 4:
            return struct.unpack("<d", self.read(8))[0]
        if tag == 5:
            return self.text()
        if tag == 6:
            return [self.value(depth + 1) for _ in range(self.u32())]
        if tag == 7:
            return tuple(self.value(depth + 1) for _ in range(self.u32()))
        if tag == 8:
            entries = []
            for _ in range(self.u32()):
                key = self.value(depth + 1)
                _validate_key(key)
                entries.append((key, self.value(depth + 1)))
            result = {}
            for key, value in entries:
                if key in result:
                    return HOST_INCOMPATIBLE_DICT
                result[key] = value
            return result
        if tag == 9:
            return {
                "<record>": {
                    self.text(): self.value(depth + 1) for _ in range(self.u32())
                }
            }
        if tag == 10:
            return self.text()
        raise ValueError(f"unknown snapshot value tag {tag}")

    def error(self) -> dict[str, Any]:
        return {
            "kind": self.text(),
            "message": self.text(),
            "line": self.optional_line(),
            "column": self.optional_line(),
            "frames": [
                {
                    "function": self.text(),
                    "line": self.optional_line(),
                    "filename": self.optional_text(),
                }
                for _ in range(self.u32())
            ],
        }

    def position_value(self) -> dict[str, Any]:
        return {"line": self.u32(), "path": self.optional_text()}


def _source_id(value: int) -> int | None:
    return None if value == 0xFFFFFFFFFFFFFFFF else value


def decode_error_frames(data: bytes) -> tuple[dict[str, Any], ...]:
    reader = Reader(data)
    frames = tuple(
        {
            "function": reader.text(),
            "line": reader.optional_line(),
            "source_id": _source_id(reader.u64()),
            "filename": reader.optional_text(),
        }
        for _ in range(reader.u32())
    )
    reader.finish()
    return frames


def decode_snapshot(data: bytes) -> dict[str, Any]:
    if not data.startswith(MAGIC):
        raise ValueError("invalid snapshot header")
    reader = Reader(data)
    reader.position = len(MAGIC)
    result = {
        "state": reader.text(),
        "last_line": reader.optional_line(),
        "next_line": reader.optional_line(),
        "locals": {reader.text(): reader.value() for _ in range(reader.u32())},
        "stdout": reader.text(),
        "error": reader.error() if reader.flag() else None,
        "breakpoint": reader.position_value() if reader.flag() else None,
        "work": reader.u64(),
    }
    reader.finish()
    return result


def decode_breakpoints(data: bytes) -> list[dict[str, Any]]:
    if not data.startswith(MAGIC):
        raise ValueError("invalid breakpoint header")
    reader = Reader(data)
    reader.position = len(MAGIC)
    result = [reader.position_value() for _ in range(reader.u32())]
    reader.finish()
    return result
