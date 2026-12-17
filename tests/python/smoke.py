from __future__ import annotations

import sys

from sericite._wasm.host import WasmHost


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
    assert compiled.retired == 6, compiled

    arithmetic = host.run(
        "result = 2 ** 3 ** 2\nprint(-7 // 3)\nprint(-7 % 3)\n",
        compile_work=10000,
        work=100000,
        bits=4096,
    )
    assert arithmetic.status == 0, arithmetic
    assert arithmetic.text == "200", arithmetic
    assert arithmetic.stdout == "-3\n2\n", arithmetic

    zero_division = host.execute(
        "print(1 // 0)\n", compile_work=10000, work=10000, bits=4096
    )
    assert zero_division.status == 9, zero_division
    assert zero_division.text == "division by zero", zero_division

    negative_power = host.execute(
        "print(2 ** -1)\n", compile_work=10000, work=10000, bits=4096
    )
    assert negative_power.status == 0, negative_power
    assert negative_power.stdout == "0.5\n", negative_power

    floats = host.execute(
        "print(1 + 0.5)\nprint(4 ** 0.5)\nprint(int('42'))\nprint(float(2))\nprint(bool(float('nan')))\n",
        compile_work=100000,
        work=1000000,
        bits=4096,
    )
    assert floats.status == 0, floats
    assert floats.stdout == "1.5\n2.0\n42\n2.0\nTrue\n", floats

    sequences = host.execute(
        "items = [1, 2] + [3]\nitems[0] = 9\nprint(items)\nprint((1, 2) * 2)\nprint('A绢🙂'[1])\nprint(list('ab'))\n",
        compile_work=100000,
        work=1000000,
        bits=4096,
    )
    assert sequences.status == 0, sequences
    assert sequences.stdout == "[9, 2, 3]\n(1, 2, 1, 2)\n绢\n['a', 'b']\n", sequences

    index_error = host.execute(
        "print([][0])\n", compile_work=10000, work=10000, bits=4096
    )
    assert index_error.status == 10, index_error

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

    executed = host.execute("print(42)\n", compile_work=10000, work=10000, bits=4096)
    assert executed.status == 0, executed
    assert executed.text == "", executed
    assert executed.stdout == "42\n", executed

    scalars = host.execute(
        "print(None)\nprint(not 0)\nprint(True == 1)\nprint(2 <= 2)\n",
        compile_work=10000,
        work=10000,
        bits=4096,
    )
    assert scalars.status == 0, scalars
    assert scalars.stdout == "None\nTrue\nFalse\nTrue\n", scalars

    bool_error = host.execute(
        "print(True + 1)\n", compile_work=10000, work=10000, bits=4096
    )
    assert bool_error.status == 7, bool_error
    assert bool_error.stdout == "", bool_error

    control_flow = host.execute(
        "i = 0\nwhile i < 3:\n    i = i + 1\n    if i == 2:\n        continue\n    print(i)\nprint(0 and (1 + True))\n",
        compile_work=10000,
        work=10000,
        bits=4096,
    )
    assert control_flow.status == 0, control_flow
    assert control_flow.stdout == "1\n3\n0\n", control_flow

    strings = host.execute(
        "text = 'A绢🙂'\nprint(text)\nprint(len(text))\nprint(text + '!')\nprint('a' < 'aa')\n",
        compile_work=10000,
        work=10000,
        bits=4096,
    )
    assert strings.status == 0, strings
    assert strings.stdout == "A绢🙂\n3\nA绢🙂!\nTrue\n", strings

    handles = host.execute(
        "vm = VM('x = 1')\nalias = vm\nprint(vm == alias)\nvm.dispose()\nvm.dispose()\nprint('ok')\n",
        compile_work=10000,
        work=10000,
        bits=4096,
    )
    assert handles.status == 0, handles
    assert handles.stdout == "True\nok\n", handles

    nested = host.execute(
        "vm = VM(\"print('child')\")\nprint(vm.run())\nvm.dispose()\n",
        compile_work=10000,
        work=10000,
        bits=4096,
    )
    assert nested.status == 0, nested
    assert nested.stdout == "child\n\n", nested

    terminated = host.execute(
        "vm = VM('x = 1')\nvm.terminate()\nvm.dispose()\nprint('ok')\n",
        compile_work=10000,
        work=10000,
        bits=4096,
    )
    assert terminated.status == 0, terminated
    assert terminated.stdout == "ok\n", terminated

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

    opened = host.open_session(
        "def descend(n):\n    if n == 0:\n        return 0\n    return descend(n - 1) + 1\nresult = descend(5)\nprint(result)\n",
        compile_work=10000,
        work=10000,
        bits=4096,
        debug_result=True,
    )
    assert opened.status == 0, opened
    assert opened.compile_work > 0, opened
    assert not opened.done, opened
    current = host.step_session()
    assert current.status == 0, current
    assert current.compile_work == opened.compile_work, current
    while current.frame_depth < 2 and not current.done:
        current = host.step_session()
        assert current.status == 0, current
    assert current.frame_depth >= 2, current
    resumed = host.resume_session()
    assert resumed.status == 0, resumed
    assert resumed.done, resumed
    assert resumed.stdout == "5\n", resumed
    assert resumed.text == "5", resumed
    repeated = host.resume_session()
    assert repeated.status == 0, repeated
    assert repeated.work == resumed.work, repeated
    assert repeated.compile_work == resumed.compile_work, repeated
    assert repeated.stdout == resumed.stdout, repeated
    closed = host.close_session()
    assert closed.status == 0, closed
    assert host.close_session().status == 0

    host.open_session(
        "value = input()\nprint(value)\n",
        compile_work=10000,
        work=10000,
        bits=4096,
    )
    waiting = host.resume_session()
    assert waiting.status == 0, waiting
    assert waiting.waiting_input and not waiting.done, waiting
    repeated_wait = host.resume_session()
    assert repeated_wait.work == waiting.work, repeated_wait
    fed = host.feed_input("hello\n")
    assert fed.status == 0 and not fed.done, fed
    assert fed.work == waiting.work, fed
    resumed_input = host.resume_session()
    assert resumed_input.status == 0, resumed_input
    assert resumed_input.done and not resumed_input.waiting_input, resumed_input
    assert resumed_input.stdout == "hello\n", resumed_input
    assert host.close_session().status == 0

    prepared = host.execute(
        None,
        compile_work=10000,
        work=100000,
        bits=4096,
        entry_file="app/../main.sericite",
        files={
            "/main.sericite": "print(read_file('/input.txt'))\n",
            "/input.txt": "绢🙂",
        },
    )
    assert prepared.status == 0, prepared
    assert prepared.stdout == "绢🙂\n", prepared
    assert prepared.work > 0, prepared

    isolated = host.execute(
        "print(read_file('/config.txt'))\nvm = VM(\"print(path_exists('/config.txt'))\")\nprint(vm.run(), end='')\n",
        compile_work=10000,
        work=100000,
        bits=4096,
        files={"temporary/../config.txt": "root"},
    )
    assert isolated.status == 0, isolated
    assert isolated.stdout == "root\nFalse\n", isolated

    entry_result = host.run(
        None,
        compile_work=10000,
        work=100000,
        bits=4096,
        entry_file="/main.sericite",
        files={"/main.sericite": "result = 40 + 2\n"},
    )
    assert entry_result.status == 0, entry_result
    assert entry_result.text == "2a", entry_result

    missing_entry = host.execute(
        None,
        compile_work=10000,
        work=10000,
        bits=4096,
        entry_file="/missing.sericite",
        files={},
    )
    assert missing_entry.status == 19, missing_entry

    print(
        "PASS: Python Wasmtime executed decimal, compiler, register VM, stdout, persistent session, input, and workspace cases"
    )


if __name__ == "__main__":
    main()
