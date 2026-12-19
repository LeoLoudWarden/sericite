from __future__ import annotations

import struct
from typing import Any

from .._limits import SericiteLimits

MAGIC = b"SCE2"
KINDS = {1: "vm.created", 2: "vm.state_changed", 3: "vm.output", 4: "vm.disposed"}
LIMIT_NAMES = (
    "max_live_heap_bytes",
    "max_heap_objects",
    "max_text_codepoints",
    "max_sequence_length",
    "max_mapping_entries",
    "max_live_descendants",
    "max_workspace_files",
    "max_workspace_file_octets",
    "max_workspace_octets",
)


class Reader:
    def __init__(self, data: bytes) -> None:
        self.data = memoryview(data)
        self.position = 0

    def read(self, length: int) -> bytes:
        end = self.position + length
        if end > len(self.data):
            raise ValueError("truncated event data")
        result = self.data[self.position : end].tobytes()
        self.position = end
        return result

    def u8(self) -> int:
        return self.read(1)[0]

    def u32(self) -> int:
        return struct.unpack("<I", self.read(4))[0]

    def u64(self) -> int:
        return struct.unpack("<Q", self.read(8))[0]

    def i64(self) -> int:
        return struct.unpack("<q", self.read(8))[0]

    def text(self) -> str:
        return self.read(self.u32()).decode("utf-8")

    def optional_u64(self) -> int | None:
        value = self.u64()
        return None if value == 0xFFFFFFFFFFFFFFFF else value

    def optional_text(self) -> str | None:
        return self.text() if self.u8() else None

    def optional_line(self) -> int | None:
        return self.u32() if self.u8() else None

    def finish(self) -> None:
        if self.position != len(self.data):
            raise ValueError("trailing event data")

    def limits(self) -> SericiteLimits:
        values: dict[str, Any] = {}
        for name in ("max_work", "max_allocation_bytes", "max_output_octets"):
            value = self.i64()
            values[name] = None if value == -1 else value
        for name in LIMIT_NAMES:
            values[name] = self.u64()
        for name in ("max_integer_bits", "max_nesting_depth", "max_frames"):
            values[name] = self.u32()
        return SericiteLimits(**values)

    def position_value(self) -> dict[str, Any]:
        return {"line": self.u32(), "path": self.optional_text()}


def read_event(reader: Reader) -> dict[str, Any]:
    if reader.read(len(MAGIC)) != MAGIC:
        raise ValueError("invalid event header")
    kind = reader.u8()
    event = {
        "kind": KINDS[kind],
        "sequence": reader.u64(),
        "account_id": reader.u64(),
        "parent_id": reader.optional_u64(),
        "depth": reader.u32(),
        "handle": {"index": reader.u64(), "generation": reader.u32()},
    }
    if kind == 1:
        event["data"] = {
            "filename": reader.text(),
            "limits": reader.limits(),
            "addons": tuple(reader.text() for _ in range(reader.u32())),
            "state": reader.text(),
        }
    elif kind == 2:
        event["data"] = {
            "old_state": reader.text(),
            "new_state": reader.text(),
            "reason": reader.text(),
        }
        if reader.u8():
            event["data"]["error_kind"] = reader.text()
        if reader.u8():
            event["data"]["breakpoint"] = reader.position_value()
    elif kind == 3:
        event["data"] = {"text": reader.text()}
    elif kind == 4:
        event["data"] = {"reason": reader.text(), "state": reader.text()}
    return event


def decode_event(data: bytes) -> dict[str, Any]:
    if not data.startswith(MAGIC):
        raise ValueError("invalid event header")
    reader = Reader(data)
    event = read_event(reader)
    reader.finish()
    return event


def decode_events(data: bytes) -> list[dict[str, Any]]:
    if not data:
        return []
    if not data.startswith(MAGIC):
        raise ValueError("invalid event header")
    events = []
    reader = Reader(data)
    while reader.position < len(data):
        events.append(read_event(reader))
    reader.finish()
    return events
