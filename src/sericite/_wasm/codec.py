from __future__ import annotations

import struct
from dataclasses import dataclass
from typing import Any

MAGIC = b"SCV1"
MAX_DEPTH = 64
MAX_NODES = 100_000


@dataclass(frozen=True)
class HostCall:
    call_id: int
    callback_id: int
    name: str
    args: list[Any]
    kwargs: dict[str, Any]
    representation_error: str | None = None


@dataclass(frozen=True)
class ContractFailure:
    kind: str
    message: str


@dataclass(frozen=True)
class HostFailure:
    exception_type: str


def _u32(value: int) -> bytes:
    return value.to_bytes(4, "little")


def _u64(value: int) -> bytes:
    return value.to_bytes(8, "little")


def _text(value: str) -> bytes:
    encoded = value.encode("utf-8")
    return _u32(len(encoded)) + encoded


def _consume_node(nodes: list[int]) -> None:
    nodes[0] += 1
    if nodes[0] > MAX_NODES:
        raise ValueError("host value exceeds its structural budget")


def _validate_key(key: Any) -> None:
    pending = [key]
    while pending:
        item = pending.pop()
        if item is None or type(item) in (bool, int, str):
            continue
        if type(item) is tuple:
            pending.extend(item)
            continue
        raise ValueError("host dict key type is invalid")


def encode_value(value: Any, depth: int = 0, nodes: list[int] | None = None) -> bytes:
    if nodes is None:
        nodes = [0]
    _consume_node(nodes)
    if depth > MAX_DEPTH:
        raise ValueError("host value exceeds its structural budget")
    if value is None:
        return b"\x00"
    if value is False:
        return b"\x01"
    if value is True:
        return b"\x02"
    if type(value) is int:
        negative = value < 0
        magnitude = -value if negative else value
        payload = magnitude.to_bytes((magnitude.bit_length() + 31) // 32 * 4, "little")
        return b"\x03" + bytes([negative]) + _u32(len(payload)) + payload
    if type(value) is float:
        return b"\x04" + struct.pack("<d", value)
    if type(value) is str:
        return b"\x05" + _text(value)
    if type(value) in (list, tuple):
        if depth == MAX_DEPTH:
            raise ValueError("host value exceeds its structural budget")
        tag = b"\x06" if type(value) is list else b"\x07"
        return (
            tag
            + _u32(len(value))
            + b"".join(encode_value(item, depth + 1, nodes) for item in value)
        )
    if type(value) is dict:
        if depth == MAX_DEPTH:
            raise ValueError("host value exceeds its structural budget")
        result = bytearray(b"\x08" + _u32(len(value)))
        for key, item in value.items():
            _validate_key(key)
            result.extend(encode_value(key, depth + 1, nodes))
            result.extend(encode_value(item, depth + 1, nodes))
        return bytes(result)
    raise ValueError(f"unsupported host value type: {type(value).__name__}")


class _Reader:
    def __init__(self, data: bytes) -> None:
        self.data = data
        self.position = 0
        self.nodes = 0
        self.representation_error = False

    def read(self, length: int) -> bytes:
        end = self.position + length
        if end > len(self.data):
            raise ValueError("host value is truncated")
        result = self.data[self.position : end]
        self.position = end
        return result

    def u32(self) -> int:
        return int.from_bytes(self.read(4), "little")

    def u64(self) -> int:
        return int.from_bytes(self.read(8), "little")

    def text(self) -> str:
        try:
            return self.read(self.u32()).decode("utf-8")
        except UnicodeDecodeError as exc:
            raise ValueError("host text is not valid UTF-8") from exc

    def value(self, depth: int = 0) -> Any:
        self.nodes += 1
        if self.nodes > MAX_NODES:
            raise ValueError("host value exceeds its structural budget")
        tag = self.read(1)[0]
        if depth > MAX_DEPTH or (depth == MAX_DEPTH and tag in (6, 7, 8)):
            raise ValueError("host value exceeds its structural budget")
        if tag == 0:
            return None
        if tag == 1:
            return False
        if tag == 2:
            return True
        if tag == 3:
            negative = self.read(1)[0]
            if negative not in (0, 1):
                raise ValueError("host integer sign is invalid")
            length = self.u32()
            if length % 4:
                raise ValueError("host integer limb data is invalid")
            magnitude = int.from_bytes(self.read(length), "little")
            return -magnitude if negative else magnitude
        if tag == 4:
            return struct.unpack("<d", self.read(8))[0]
        if tag == 5:
            return self.text()
        if tag in (6, 7):
            values = [self.value(depth + 1) for _ in range(self.u32())]
            return values if tag == 6 else tuple(values)
        if tag == 8:
            entries = []
            for _ in range(self.u32()):
                key = self.value(depth + 1)
                _validate_key(key)
                entries.append((key, self.value(depth + 1)))
            result = {}
            for key, value in entries:
                if key in result:
                    self.representation_error = True
                else:
                    result[key] = value
            return result
        raise ValueError(f"unknown host value tag: {tag}")

    def envelope(self, expected_tag: int) -> Any:
        self.nodes += 1
        if self.nodes > MAX_NODES:
            raise ValueError("host value exceeds its structural budget")
        if self.read(1)[0] != expected_tag:
            raise ValueError("host call arguments have invalid shapes")
        count = self.u32()
        if expected_tag == 6:
            return [self.value() for _ in range(count)]
        result = {}
        for _ in range(count):
            key = self.value()
            _validate_key(key)
            result[key] = self.value()
        return result


def _single_value(data: bytes) -> Any:
    reader = _Reader(data)
    result = reader.value()
    if reader.position != len(reader.data):
        raise ValueError("host value has trailing data")
    if reader.representation_error:
        raise ValueError("host dict cannot preserve distinct Sericite keys")
    return result


def decode_value(data: bytes) -> Any:
    return _single_value(data)


def decode_text_list(data: bytes) -> list[str]:
    values = []
    position = 0
    while position < len(data):
        if position + 4 > len(data):
            raise ValueError("truncated text list header")
        length = int.from_bytes(data[position : position + 4], "little")
        position += 4
        end = position + length
        if end > len(data):
            raise ValueError("truncated text list item")
        values.append(data[position:end].decode("utf-8"))
        position = end
    return values


def encode_host_call(call: HostCall) -> bytes:
    request = bytearray(MAGIC)
    request.append(1)
    request.extend(_u64(call.call_id))
    request.extend(_u64(call.callback_id))
    request.extend(_text(call.name))
    nodes = [0]
    _consume_node(nodes)
    request.extend(b"\x06" + _u32(len(call.args)))
    for value in call.args:
        request.extend(encode_value(value, nodes=nodes))
    _consume_node(nodes)
    request.extend(b"\x08" + _u32(len(call.kwargs)))
    for key, value in call.kwargs.items():
        if type(key) is not str:
            raise ValueError("host call keyword names must be strings")
        request.extend(encode_value(key, nodes=nodes))
        request.extend(encode_value(value, nodes=nodes))
    return bytes(request)


def decode_host_call(data: bytes) -> HostCall:
    if not data.startswith(MAGIC + b"\x01"):
        raise ValueError("host call has an invalid header")
    reader = _Reader(data[len(MAGIC) + 1 :])
    call_id = reader.u64()
    callback_id = reader.u64()
    name = reader.text()
    args = reader.envelope(6)
    kwargs = reader.envelope(8)
    if reader.position != len(reader.data):
        raise ValueError("host call has trailing data")
    if type(args) is not list or type(kwargs) is not dict:
        raise ValueError("host call arguments have invalid shapes")
    if any(type(key) is not str for key in kwargs):
        raise ValueError("host call keyword names must be strings")
    representation_error = (
        "host dict cannot preserve distinct Sericite keys"
        if reader.representation_error
        else None
    )
    return HostCall(call_id, callback_id, name, args, kwargs, representation_error)


def encode_response(value: Any) -> bytes:
    return MAGIC + b"\x00" + encode_value(value)


def encode_contract_failure(failure: ContractFailure) -> bytes:
    return MAGIC + b"\x01" + _text(failure.kind) + _text(failure.message)


def encode_host_failure(failure: HostFailure) -> bytes:
    return MAGIC + b"\x02" + _text(failure.exception_type)


def decode_response(data: bytes) -> Any:
    if not data.startswith(MAGIC):
        raise ValueError("host response has an invalid header")
    if len(data) <= len(MAGIC):
        raise ValueError("host response is incomplete")
    kind = data[len(MAGIC)]
    if kind == 0:
        return _single_value(data[len(MAGIC) + 1 :])
    reader = _Reader(data[len(MAGIC) + 1 :])
    if kind == 1:
        kind_name = reader.text()
        message = reader.text()
        if reader.position != len(reader.data):
            raise ValueError("host response has trailing data")
        return ContractFailure(kind_name, message)
    if kind == 2:
        exception_type = reader.text()
        if reader.position != len(reader.data):
            raise ValueError("host response has trailing data")
        return HostFailure(exception_type)
    raise ValueError(f"unknown host response kind: {kind}")
