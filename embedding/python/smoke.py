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
    compile_work: int
    retired: int
    stdout: str
    output_octets: int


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
            compile_work=self.exports["sericite_last_compile_work"](self.store),
            retired=self.exports["sericite_last_retired"](self.store),
            stdout="",
            output_octets=0,
        )

    def run(
        self,
        source: str,
        compile_work: int,
        work: int,
        bits: int,
        output: int = 1024 * 1024,
    ) -> Result:
        encoded = source.encode("utf-8")
        input_pointer = self.exports["sericite_input_ptr"](self.store)
        self.memory.write(self.store, encoded, input_pointer)
        status = self.exports["sericite_compile_run"](
            self.store, len(encoded), compile_work, work, bits, output
        )
        output_pointer = self.exports["sericite_output_ptr"](self.store)
        output_length = self.exports["sericite_output_len"](self.store)
        output = self.memory.read(
            self.store, output_pointer, output_pointer + output_length
        ).decode("utf-8")
        stdout_pointer = self.exports["sericite_stdout_ptr"](self.store)
        stdout_length = self.exports["sericite_stdout_len"](self.store)
        stdout = self.memory.read(
            self.store, stdout_pointer, stdout_pointer + stdout_length
        ).decode("utf-8")
        return Result(
            status=status,
            text=output,
            work=self.exports["sericite_last_work"](self.store),
            bits=self.exports["sericite_last_bit_length"](self.store),
            compile_work=self.exports["sericite_last_compile_work"](self.store),
            retired=self.exports["sericite_last_retired"](self.store),
            stdout=stdout,
            output_octets=self.exports["sericite_last_output_octets"](self.store),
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

    compiled = host.run(
        "a = 40\nresult = a + 2\n", compile_work=10000, work=10000, bits=4096
    )
    assert compiled.status == 0, compiled
    assert compiled.text == "2a", compiled
    assert compiled.compile_work > 0, compiled
    assert compiled.work > 0, compiled
    assert compiled.retired == 5, compiled

    syntax = host.run("result = (1 + 2\n", compile_work=10000, work=10000, bits=4096)
    assert syntax.status == 5, syntax

    compile_denied = host.run("result = 42\n", compile_work=1, work=10000, bits=4096)
    assert compile_denied.status == 4, compile_denied
    assert compile_denied.work == 0, compile_denied

    runtime_denied = host.run("result = 42\n", compile_work=10000, work=1, bits=4096)
    assert runtime_denied.status == 1, runtime_denied
    assert runtime_denied.compile_work > 0, runtime_denied
    assert runtime_denied.work == 1, runtime_denied

    missing_result = host.run("value = 42\n", compile_work=10000, work=10000, bits=4096)
    assert missing_result.status == 6, missing_result

    compiled_large = host.run(
        f"result = {digits}\n", compile_work=10_000_000, work=100000, bits=20000
    )
    assert compiled_large.status == 0, compiled_large
    assert compiled_large.text == large.text, compiled_large
    assert compiled_large.compile_work > 6000, compiled_large
    assert compiled_large.work > 0, compiled_large

    printed = host.run(
        "result = 1000000000 + 1\nprint(result)\nprint(0)\n",
        compile_work=10000,
        work=10000,
        bits=4096,
    )
    assert printed.status == 0, printed
    assert printed.text == "3b9aca01", printed
    assert printed.stdout == "1000000001\n0\n", printed
    assert printed.output_octets == len(printed.stdout.encode("utf-8")), printed

    output_denied = host.run(
        "result = 1234\nprint(result)\n",
        compile_work=10000,
        work=10000,
        bits=4096,
        output=4,
    )
    assert output_denied.status == 1, output_denied
    assert output_denied.text == "output limit exceeded", output_denied
    assert output_denied.stdout == "1234", output_denied
    assert output_denied.output_octets == 4, output_denied

    output_accepted = host.run(
        "result = 1234\nprint(result)\n",
        compile_work=10000,
        work=10000,
        bits=4096,
        output=5,
    )
    assert output_accepted.status == 0, output_accepted
    assert output_accepted.stdout == "1234\n", output_accepted
    assert output_accepted.output_octets == 5, output_accepted

    printed_large = host.run(
        f"result = {digits}\nprint(result)\n",
        compile_work=10_000_000,
        work=10_000_000,
        bits=20000,
    )
    assert printed_large.status == 0, printed_large
    assert printed_large.stdout == f"{digits}\n", printed_large
    assert printed_large.output_octets == 6001, printed_large

    print("PASS: Python Wasmtime executed decimal, compiler, register VM, and stdout cases")


if __name__ == "__main__":
    main()
