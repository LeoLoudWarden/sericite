from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path
from typing import Any

from wasmtime import Engine, Instance, Module, Store

from .._errors import SericiteError
from .events import decode_events
from .snapshot import decode_error_frames

WASM = Path(__file__).resolve().with_name("artifacts") / "sericite_core.wasm"
ABI_VERSION = 2


def _encode_utf8(
    text: str,
    *,
    kind: str = "conversion_error",
    message: str = "text cannot be encoded as UTF-8",
) -> bytes:
    try:
        return text.encode("utf-8")
    except UnicodeEncodeError:
        raise SericiteError(message, kind=kind) from None


@dataclass(frozen=True)
class Result:
    status: int
    text: str
    raw_output: bytes
    work: int
    bits: int
    compile_work: int
    retired: int
    stdout: str
    output_octets: int
    done: bool
    waiting_input: bool
    paused: bool
    failed: bool
    failure_kind: int | None
    terminated: bool
    frame_depth: int
    events: list[dict[str, Any]]
    host_call: bytes | None
    error_filename: str | None
    error_line: int | None
    error_column: int | None
    error_frames: tuple[dict[str, Any], ...]


class WasmModule:
    def __init__(self) -> None:
        self.engine = Engine()
        self.module = Module.from_file(self.engine, str(WASM))

    def create_host(self) -> WasmHost:
        return WasmHost(self)


class WasmHost:
    def __init__(self, module: WasmModule | None = None) -> None:
        if module is None:
            module = WasmModule()
        self.store = Store(module.engine)
        self.instance = Instance(self.store, module.module, [])
        self.exports = self.instance.exports(self.store)
        version = self.exports["sericite_abi_version"](self.store)
        if version != ABI_VERSION:
            raise RuntimeError(
                f"unsupported Sericite ABI version {version}; expected {ABI_VERSION}"
            )
        self.memory = self.exports["memory"]

    def _write_input(
        self,
        text: str,
        *,
        kind: str = "conversion_error",
        message: str = "text cannot be encoded as UTF-8",
    ) -> int:
        encoded = _encode_utf8(text, kind=kind, message=message)
        input_pointer = self.exports["sericite_input_resize"](self.store, len(encoded))
        self.memory.write(self.store, encoded, input_pointer)
        return len(encoded)

    def _write_workspace_request(
        self,
        source: str | None,
        entry_file: str | None,
        files: dict[str, str] | None,
        configuration: bytes = b"",
    ) -> tuple[int, int, int]:
        if (source is None) == (entry_file is None):
            raise ValueError("exactly one of source and entry_file is required")
        program = source if source is not None else entry_file
        assert program is not None
        items = (files or {}).items()
        request = bytearray()

        def append_text(
            text: str,
            *,
            kind: str = "conversion_error",
            message: str = "text cannot be encoded as UTF-8",
        ) -> None:
            encoded = _encode_utf8(text, kind=kind, message=message)
            request.extend(len(encoded).to_bytes(4, "little"))
            request.extend(encoded)

        if source is not None:
            append_text(
                program,
                kind="syntax_error",
                message="source cannot be encoded as UTF-8",
            )
        else:
            append_text(program, message="path cannot be encoded as UTF-8")
        for path, text in items:
            append_text(path, message="path cannot be encoded as UTF-8")
            append_text(text)
        request.extend(configuration)
        input_pointer = self.exports["sericite_input_resize"](self.store, len(request))
        self.memory.write(self.store, request, input_pointer)
        return len(request), int(entry_file is not None), len(files or {})

    def _result(self, status: int) -> Result:
        output_pointer = self.exports["sericite_output_ptr"](self.store)
        output_length = self.exports["sericite_output_len"](self.store)
        output_bytes = self.memory.read(
            self.store, output_pointer, output_pointer + output_length
        )
        output = output_bytes.decode("utf-8", errors="replace")
        stdout_pointer = self.exports["sericite_stdout_ptr"](self.store)
        stdout_length = self.exports["sericite_stdout_len"](self.store)
        stdout = self.memory.read(
            self.store, stdout_pointer, stdout_pointer + stdout_length
        ).decode("utf-8")
        host_call = None
        if status == 26:
            pointer = self.exports["sericite_host_call_ptr"](self.store)
            length = self.exports["sericite_host_call_len"](self.store)
            host_call = bytes(self.memory.read(self.store, pointer, pointer + length))
        events_pointer = self.exports["sericite_events_ptr"](self.store)
        events_length = self.exports["sericite_events_len"](self.store)
        events = decode_events(
            bytes(
                self.memory.read(
                    self.store, events_pointer, events_pointer + events_length
                )
            )
        )
        error_filename = None
        error_line = None
        error_column = None
        error_frames = ()
        if status not in (0, 26):
            filename_length = self.exports["sericite_error_filename_len"](self.store)
            if filename_length:
                filename_pointer = self.exports["sericite_error_filename_ptr"](
                    self.store
                )
                error_filename = self.memory.read(
                    self.store, filename_pointer, filename_pointer + filename_length
                ).decode("utf-8")
            line = self.exports["sericite_last_error_line"](self.store)
            column = self.exports["sericite_last_error_column"](self.store)
            error_line = line or None
            error_column = column or None
            frames_length = self.exports["sericite_error_frames_len"](self.store)
            frames_pointer = self.exports["sericite_error_frames_ptr"](self.store)
            error_frames = decode_error_frames(
                bytes(
                    self.memory.read(
                        self.store, frames_pointer, frames_pointer + frames_length
                    )
                )
            )
        return Result(
            status=status,
            text=output,
            raw_output=bytes(output_bytes),
            work=self.exports["sericite_last_work"](self.store),
            bits=self.exports["sericite_last_bit_length"](self.store),
            compile_work=self.exports["sericite_last_compile_work"](self.store),
            retired=self.exports["sericite_last_retired"](self.store),
            stdout=stdout,
            output_octets=self.exports["sericite_last_output_octets"](self.store),
            done=bool(self.exports["sericite_last_done"](self.store)),
            waiting_input=bool(self.exports["sericite_last_waiting_input"](self.store)),
            paused=bool(self.exports["sericite_last_paused"](self.store)),
            failed=bool(self.exports["sericite_last_failed"](self.store)),
            failure_kind=self.exports["sericite_last_failure_kind"](self.store) or None,
            terminated=bool(self.exports["sericite_last_terminated"](self.store)),
            frame_depth=self.exports["sericite_last_frame_depth"](self.store),
            events=events,
            host_call=host_call,
            error_filename=error_filename,
            error_line=error_line,
            error_column=error_column,
            error_frames=error_frames,
        )

    def parse(self, text: str, work: int, bits: int) -> Result:
        input_length = self._write_input(text)
        status = self.exports["sericite_parse_decimal"](
            self.store, input_length, work, bits
        )
        return self._result(status)

    def _run(
        self,
        export: str,
        source: str,
        compile_work: int,
        work: int,
        bits: int,
        output: int,
    ) -> Result:
        input_length = self._write_input(
            source,
            kind="syntax_error",
            message="source cannot be encoded as UTF-8",
        )
        status = self.exports[export](
            self.store, input_length, compile_work, work, bits, output
        )
        return self._result(status)

    def open_session(
        self,
        source: str | None,
        compile_work: int,
        work: int,
        bits: int,
        output: int = 1024 * 1024,
        debug_result: bool = False,
        inputs: list[str] | None = None,
        entry_file: str | None = None,
        files: dict[str, str] | None = None,
    ) -> Result:
        if entry_file is not None or files:
            input_length, program_kind, file_count = self._write_workspace_request(
                source, entry_file, files
            )
            status = self.exports["sericite_session_open_workspace"](
                self.store,
                input_length,
                program_kind,
                file_count,
                compile_work,
                work,
                bits,
                output,
                int(debug_result),
            )
        else:
            if source is None:
                raise ValueError("source is required without entry_file")
            input_length = self._write_input(
                source,
                kind="syntax_error",
                message="source cannot be encoded as UTF-8",
            )
            status = self.exports["sericite_session_open"](
                self.store,
                input_length,
                compile_work,
                work,
                bits,
                output,
                int(debug_result),
            )
        result = self._result(status)
        if status == 0:
            for value in inputs or []:
                result = self.feed_input(value)
        return result

    def open_root(
        self,
        source: str | None,
        limits: dict[str, int | None],
        compile_limits: dict[str, int],
        entry_file: str | None = None,
        files: dict[str, str] | None = None,
        debug_result: bool = False,
        buffer_output: bool = True,
        inputs: list[str] | None = None,
        host_addons: dict[str, int] | None = None,
        workspace: tuple[int, int] | None = None,
        argv: list[str] | None = None,
    ) -> Result:
        for values in (argv, inputs):
            if values is not None:
                for value in values:
                    _encode_utf8(value)
        configuration = bytearray()

        def append_u64(value: int) -> None:
            configuration.extend(value.to_bytes(8, "little"))

        def append_u32(value: int) -> None:
            configuration.extend(value.to_bytes(4, "little"))

        def append_cumulative(value: int | None) -> None:
            configuration.extend(
                (-1 if value is None else value).to_bytes(8, "little", signed=True)
            )

        for name in (
            "max_compile_work",
            "max_compile_heap_bytes",
            "max_source_octets",
        ):
            append_u64(compile_limits[name])
        append_u32(compile_limits["max_syntax_nesting"])
        append_u64(compile_limits["max_emitted_instructions"])
        for name in ("max_work",):
            append_cumulative(limits[name])
        for name in ("max_live_heap_bytes",):
            append_u64(limits[name])
        append_cumulative(limits["max_allocation_bytes"])
        append_u64(limits["max_heap_objects"])
        append_u32(limits["max_integer_bits"])
        for name in (
            "max_text_codepoints",
            "max_sequence_length",
            "max_mapping_entries",
        ):
            append_u64(limits[name])
        append_cumulative(limits["max_output_octets"])
        append_u32(limits["max_nesting_depth"])
        append_u64(limits["max_live_descendants"])
        append_u32(limits["max_frames"])
        for name in (
            "max_workspace_files",
            "max_workspace_file_octets",
            "max_workspace_octets",
        ):
            append_u64(limits[name])
        for name, callback_id in (host_addons or {}).items():
            append_u64(callback_id)
            encoded = _encode_utf8(
                name, message="addon name cannot be encoded as UTF-8"
            )
            append_u32(len(encoded))
            configuration.extend(encoded)
        input_length, program_kind, file_count = self._write_workspace_request(
            source, entry_file, files, bytes(configuration)
        )
        if workspace is None:
            status = self.exports["sericite_session_open_workspace_v2"](
                self.store,
                input_length,
                program_kind,
                file_count,
                int(debug_result),
                int(buffer_output),
                len(host_addons or {}),
            )
        else:
            index, generation = workspace
            status = self.exports["sericite_session_open_workspace_handle_v2"](
                self.store,
                input_length,
                program_kind,
                file_count,
                index,
                generation,
                int(debug_result),
                int(buffer_output),
                len(host_addons or {}),
            )
        result = self._result(status)
        if result.status == 0 and argv is not None:
            result = self.install_argv(argv)
        if result.status == 0:
            for value in inputs or []:
                result = self.feed_input(value)
        return result

    def _write_text_list(self, values: list[str]) -> int:
        request = bytearray()
        for value in values:
            encoded = _encode_utf8(value)
            request.extend(len(encoded).to_bytes(4, "little"))
            request.extend(encoded)
        input_pointer = self.exports["sericite_input_resize"](self.store, len(request))
        self.memory.write(self.store, request, input_pointer)
        return len(request)

    def _write_pair(
        self,
        first: str,
        second: str,
        *,
        second_message: str = "path cannot be encoded as UTF-8",
    ) -> tuple[int, int]:
        first_bytes = _encode_utf8(first, message="path cannot be encoded as UTF-8")
        second_bytes = _encode_utf8(second, message=second_message)
        request = first_bytes + second_bytes
        input_pointer = self.exports["sericite_input_resize"](self.store, len(request))
        self.memory.write(self.store, request, input_pointer)
        return len(first_bytes), len(second_bytes)

    def _last_handle(self) -> tuple[int, int]:
        index = self.exports["sericite_last_handle_index"](self.store)
        generation = self.exports["sericite_last_handle_generation"](self.store)
        return index, generation

    def exec(self, source: str) -> Result:
        input_length = self._write_input(
            source,
            kind="syntax_error",
            message="source cannot be encoded as UTF-8",
        )
        status = self.exports["sericite_session_exec"](self.store, input_length)
        return self._result(status)

    def terminate(self) -> Result:
        status = self.exports["sericite_session_terminate"](self.store)
        return self._result(status)

    def close_input(self) -> Result:
        status = self.exports["sericite_session_close_input"](self.store)
        return self._result(status)

    def install_host_output_writer(self, callback_id: int) -> Result:
        status = self.exports["sericite_session_install_host_output_writer"](
            self.store, callback_id
        )
        return self._result(status)

    def fail_input(self, kind: str, message: str) -> Result:
        kind_length, message_length = self._write_pair(kind, message)
        status = self.exports["sericite_session_fail_input"](
            self.store, kind_length, message_length
        )
        return self._result(status)

    def install_argv(self, values: list[str]) -> Result:
        input_length = self._write_text_list(values)
        status = self.exports["sericite_session_install_argv"](self.store, input_length)
        return self._result(status)

    def create_vfs(self) -> Result:
        status = self.exports["sericite_session_create_vfs"](self.store)
        return self._result(status)

    def take_fs(self) -> Result:
        status = self.exports["sericite_session_take_fs"](self.store)
        return self._result(status)

    def dispose_vfs(self, handle: tuple[int, int]) -> Result:
        index, generation = handle
        status = self.exports["sericite_session_vfs_dispose"](
            self.store, index, generation
        )
        return self._result(status)

    def read_file(self, handle: tuple[int, int], path: str) -> Result:
        index, generation = handle
        input_length = self._write_input(path)
        status = self.exports["sericite_session_vfs_read_file"](
            self.store, index, generation, input_length
        )
        return self._result(status)

    def path_exists(self, handle: tuple[int, int], path: str) -> Result:
        index, generation = handle
        input_length = self._write_input(path)
        status = self.exports["sericite_session_vfs_path_exists"](
            self.store, index, generation, input_length
        )
        return self._result(status)

    def list_dir(self, handle: tuple[int, int], path: str) -> Result:
        index, generation = handle
        input_length = self._write_input(path)
        status = self.exports["sericite_session_vfs_list_dir"](
            self.store, index, generation, input_length
        )
        return self._result(status)

    def write_file(self, handle: tuple[int, int], path: str, text: str) -> Result:
        index, generation = handle
        path_length, text_length = self._write_pair(
            path, text, second_message="text cannot be encoded as UTF-8"
        )
        status = self.exports["sericite_session_vfs_write_file"](
            self.store, index, generation, path_length, text_length
        )
        return self._result(status)

    def delete_file(self, handle: tuple[int, int], path: str) -> Result:
        index, generation = handle
        input_length = self._write_input(path)
        status = self.exports["sericite_session_vfs_delete_file"](
            self.store, index, generation, input_length
        )
        return self._result(status)

    def rename_file(self, handle: tuple[int, int], old: str, new: str) -> Result:
        index, generation = handle
        old_length, new_length = self._write_pair(old, new)
        status = self.exports["sericite_session_vfs_rename_file"](
            self.store, index, generation, old_length, new_length
        )
        return self._result(status)

    def copy_file(self, handle: tuple[int, int], old: str, new: str) -> Result:
        index, generation = handle
        old_length, new_length = self._write_pair(old, new)
        status = self.exports["sericite_session_vfs_copy_file"](
            self.store, index, generation, old_length, new_length
        )
        return self._result(status)

    def make_dir(self, handle: tuple[int, int], path: str) -> Result:
        index, generation = handle
        input_length = self._write_input(path)
        status = self.exports["sericite_session_vfs_make_dir"](
            self.store, index, generation, input_length
        )
        return self._result(status)

    def delete_dir(self, handle: tuple[int, int], path: str) -> Result:
        index, generation = handle
        input_length = self._write_input(path)
        status = self.exports["sericite_session_vfs_delete_dir"](
            self.store, index, generation, input_length
        )
        return self._result(status)

    def rename_dir(self, handle: tuple[int, int], old: str, new: str) -> Result:
        index, generation = handle
        old_length, new_length = self._write_pair(old, new)
        status = self.exports["sericite_session_vfs_rename_dir"](
            self.store, index, generation, old_length, new_length
        )
        return self._result(status)

    def copy_dir(self, handle: tuple[int, int], old: str, new: str) -> Result:
        index, generation = handle
        old_length, new_length = self._write_pair(old, new)
        status = self.exports["sericite_session_vfs_copy_dir"](
            self.store, index, generation, old_length, new_length
        )
        return self._result(status)

    def feed_input(self, value: str) -> Result:
        input_length = self._write_input(value)
        status = self.exports["sericite_session_feed_input"](self.store, input_length)
        return self._result(status)

    def step_session(self) -> Result:
        status = self.exports["sericite_session_step"](self.store)
        return self._result(status)

    def resume_session(self) -> Result:
        status = self.exports["sericite_session_resume"](self.store)
        return self._result(status)

    def view_session(self) -> Result:
        status = self.exports["sericite_session_view"](self.store)
        return self._result(status)

    def snapshot(self) -> Result:
        status = self.exports["sericite_session_snapshot"](self.store)
        return self._result(status)

    def snapshot_vm(self, handle: dict[str, int]) -> Result:
        status = self.exports["sericite_session_snapshot_vm"](
            self.store, handle["index"], handle["generation"]
        )
        return self._result(status)

    def step_statement(self) -> Result:
        status = self.exports["sericite_session_step_statement"](self.store)
        return self._result(status)

    def step_instruction(self) -> Result:
        status = self.exports["sericite_session_step_instruction"](self.store)
        return self._result(status)

    def add_breakpoint(self, line: int, path: str | None) -> Result:
        input_length = self._write_input(path or "")
        path_length = 0xFFFFFFFF if path is None else input_length
        status = self.exports["sericite_session_add_breakpoint"](
            self.store, line, path_length
        )
        return self._result(status)

    def remove_breakpoint(self, line: int, path: str | None) -> Result:
        input_length = self._write_input(path or "")
        path_length = 0xFFFFFFFF if path is None else input_length
        status = self.exports["sericite_session_remove_breakpoint"](
            self.store, line, path_length
        )
        return self._result(status)

    def breakpoints(self) -> Result:
        status = self.exports["sericite_session_breakpoints"](self.store)
        return self._result(status)

    def complete_host_call(self, call_id: int, response: bytes) -> Result:
        input_pointer = self.exports["sericite_input_resize"](self.store, len(response))
        self.memory.write(self.store, response, input_pointer)
        status = self.exports["sericite_session_complete_host_call"](
            self.store, call_id, len(response)
        )
        return self._result(status)

    def close_session(self) -> Result:
        status = self.exports["sericite_session_close"](self.store)
        return self._result(status)

    def collect_session(self) -> Result:
        status = self.exports["sericite_session_collect"](self.store)
        return self._result(status)

    def run(
        self,
        source: str | None,
        compile_work: int,
        work: int,
        bits: int,
        output: int = 1024 * 1024,
        entry_file: str | None = None,
        files: dict[str, str] | None = None,
    ) -> Result:
        if entry_file is None and not files:
            if source is None:
                raise ValueError("source is required without entry_file")
            return self._run(
                "sericite_compile_run", source, compile_work, work, bits, output
            )
        opened = self.open_session(
            source,
            compile_work,
            work,
            bits,
            output,
            debug_result=True,
            entry_file=entry_file,
            files=files,
        )
        if opened.status != 0:
            return opened
        resumed = self.resume_session()
        closed = self.close_session()
        if resumed.status != 0:
            return resumed
        return resumed if closed.status == 0 else closed

    def execute(
        self,
        source: str | None,
        compile_work: int,
        work: int,
        bits: int,
        output: int = 1024 * 1024,
        inputs: list[str] | None = None,
        entry_file: str | None = None,
        files: dict[str, str] | None = None,
    ) -> Result:
        opened = self.open_session(
            source,
            compile_work,
            work,
            bits,
            output,
            inputs=inputs,
            entry_file=entry_file,
            files=files,
        )
        if opened.status != 0:
            return opened
        resumed = self.resume_session()
        closed = self.close_session()
        return resumed if resumed.status != 0 else closed
