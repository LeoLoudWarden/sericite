from __future__ import annotations

import sys
from dataclasses import dataclass
from pathlib import Path

from wasmtime import Instance, Module, Store

ROOT = Path(__file__).resolve().parent.parent.parent
WASM = ROOT / "target" / "wasm32-unknown-unknown" / "release" / "sericite_core.wasm"


@dataclass(frozen=True)
class Result:
    status: int
    text: str
    work: int
    bits: int


class WasmHost:
    def __init__(self) -> None:
        self.store = Store()
        module = Module.from_file(self.store.engine, str(WASM))
        self.instance = Instance(self.store, module, [])
        self.exports = self.instance.exports(self.store)
        self.memory = self.exports["memory"]

    def parse(self, text: str, work: int, bits: int) -> Result:
        encoded = text.encode("utf-8")
        input_pointer = self.exports["sericite_input_ptr"](self.store)
        self.memory.write(self.store, encoded, input_pointer)
        status = self.exports["sericite_parse_decimal"](
            self.store, len(encoded), work, bits
        )
        output_pointer = self.exports["sericite_output_ptr"](self.store)
        output_length = self.exports["sericite_output_len"](self.store)
        output = self.memory.read(
            self.store, output_pointer, output_pointer + output_length
        ).decode("utf-8")
        return Result(
            status=status,
            text=output,
            work=self.exports["sericite_last_work"](self.store),
            bits=self.exports["sericite_last_bit_length"](self.store),
        )


def main() -> None:
    host = WasmHost()

    small = host.parse("42", work=1000, bits=4096)
    assert small.status == 0, small
    assert small.text == "2a", small
    assert small.bits == 6, small
    assert small.work > 0, small

    invalid = host.parse("12x", work=1000, bits=4096)
    assert invalid.status == 2, invalid
    assert "sys" not in invalid.text, invalid

    denied = host.parse("42", work=1, bits=4096)
    assert denied.status == 1, denied
    assert denied.text == "work limit exceeded", denied
    assert denied.work == 1, denied

    oversized = host.parse("4294967296", work=1000, bits=32)
    assert oversized.status == 1, oversized
    assert oversized.text == "integer size limit exceeded", oversized
    assert "sys" not in oversized.text, oversized

    digits = "9" * 6000
    large = host.parse(digits, work=10_000_000, bits=20000)
    assert large.status == 0, large
    assert large.bits == 19932, large
    if hasattr(sys, "set_int_max_str_digits"):
        sys.set_int_max_str_digits(100000)
    assert large.text == f"{int(digits):x}"
    assert large.work > 6000, large

    print("PASS: Python Wasmtime executed native-core WASM decimal cases")


if __name__ == "__main__":
    main()
