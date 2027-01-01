from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass, replace
from pathlib import Path
from threading import Lock
from typing import Any, ClassVar, TypeVar

from wasmtime import Config, Engine, Instance, Module, Store, Trap, WasmtimeError

from .._errors import SericiteError
from .analysis import Analysis, InputAnalysis, decode_analysis, decode_input_analysis
from .codec import HostCall, decode_host_call
from .events import decode_events
from .snapshot import decode_error_frames

T = TypeVar("T")

WASM = Path(__file__).resolve().with_name("artifacts") / "sericite_core.wasm"
ABI_VERSION = 4
ANALYSIS_ABI_VERSION = 1
_RESPONSE_CONTROLS = {"sericite_response_begin", "sericite_response_finish"}
_RESPONSE_READ_PREFIXES = (
    "sericite_output_",
    "sericite_stdout_",
    "sericite_host_call_",
    "sericite_events_",
    "sericite_last_",
    "sericite_error_",
)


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
    source_id: int | None
    events: list[dict[str, Any]]
    host_call: HostCall | None
    error_filename: str | None
    error_source_id: int | None
    error_line: int | None
    error_column: int | None
    error_frames: tuple[dict[str, Any], ...]

    def with_events(self, events: list[dict[str, Any]]) -> Result:
        return replace(self, events=events)


class WasmModule:
    _shared: ClassVar[WasmModule | None] = None
    _shared_lock = Lock()

    def __init__(self, *, cache: bool = True) -> None:
        if cache:
            try:
                config = Config()
                config.cache = True
                self.engine = Engine(config)
            except WasmtimeError:
                self.engine = Engine()
        else:
            self.engine = Engine()
        self.module = Module.from_file(self.engine, str(WASM))

    @classmethod
    def shared(cls) -> WasmModule:
        if cls._shared is None:
            with cls._shared_lock:
                if cls._shared is None:
                    cls._shared = cls()
        return cls._shared

    def create_host(self) -> WasmHost:
        return WasmHost(self)


class _ExportGuard:
    def __init__(self, host: WasmHost, exports: Any) -> None:
        self._host = host
        self._exports = exports

    def __getitem__(self, name: str) -> Any:
        value = self._exports[name]
        if name == "memory":
            return value

        def call(store: Store, *args: Any) -> Any:
            if store is not self._host.store:
                raise SericiteError("WASM store mismatch", kind="internal_error")
            return self._host._call(name, *args)

        return call


class WasmHost:
    def __init__(self, module: WasmModule | None = None) -> None:
        if module is None:
            module = WasmModule.shared()
        self._poisoned = False
        self._poison_error: SericiteError | None = None
        self._driving = False
        self._close_pending = False
        self.store = Store(module.engine)
        self.instance = Instance(self.store, module.module, [])
        self._exports = self.instance.exports(self.store)
        self.exports = _ExportGuard(self, self._exports)
        version = self.exports["sericite_abi_version"](self.store)
        if version != ABI_VERSION:
            raise RuntimeError(
                f"unsupported Sericite ABI version {version}; expected {ABI_VERSION}"
            )
        self.memory = self.exports["memory"]

    def _poison(self, message: str) -> None:
        if not self._poisoned:
            self._poisoned = True
            self._poison_error = SericiteError(message, kind="internal_error")

    def _raise_if_poisoned(self) -> None:
        if not self._poisoned:
            return
        error = self._poison_error or SericiteError(
            "WASM host is poisoned", kind="internal_error"
        )
        raise SericiteError(error.message, kind=error.kind) from None

    def _call(self, name: str, *args: Any) -> Any:
        self._raise_if_poisoned()
        try:
            transactional = (
                name.startswith("sericite_")
                and name not in _RESPONSE_CONTROLS
                and name
                not in {
                    "sericite_abi_version",
                    "sericite_analysis_abi_version",
                    "sericite_analyze",
                    "sericite_analyze_input",
                    "sericite_addon_name_valid",
                    "sericite_input_resize",
                }
                and not name.startswith(_RESPONSE_READ_PREFIXES)
            )
            if not transactional:
                return self._exports[name](self.store, *args)
            self._exports["sericite_response_begin"](self.store)
            status = self._exports[name](self.store, *args)
            return self._exports["sericite_response_finish"](self.store, status)
        except (Trap, WasmtimeError):
            self._poison("WASM engine trapped")
            self._raise_if_poisoned()

    def decode_response(
        self, data: bytes, decoder: Callable[[bytes], T], message: str
    ) -> T:
        try:
            return decoder(data)
        except (ValueError, TypeError, KeyError, IndexError, OverflowError):
            self._poison(message)
            self._raise_if_poisoned()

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

    def is_valid_addon_name(self, name: str) -> bool:
        if not isinstance(name, str):
            raise TypeError("addon name must be a string")
        try:
            input_length = self._write_input(
                name, message="addon name cannot be encoded as UTF-8"
            )
        except SericiteError as error:
            if error.kind != "conversion_error":
                raise
            return False
        return bool(self.exports["sericite_addon_name_valid"](self.store, input_length))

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

    def _result(self, status: int, *, binary_output: bool = False) -> Result:
        try:
            return self._read_result(status, binary_output=binary_output)
        except (ValueError, TypeError, KeyError, IndexError, OverflowError):
            self._poisoned = True
            raise SericiteError(
                "invalid WASM response", kind="internal_error"
            ) from None

    def _read_result(self, status: int, *, binary_output: bool = False) -> Result:
        output_pointer = self.exports["sericite_output_ptr"](self.store)
        output_length = self.exports["sericite_output_len"](self.store)
        output_bytes = self.memory.read(
            self.store, output_pointer, output_pointer + output_length
        )
        output = "" if binary_output and status == 0 else output_bytes.decode("utf-8")
        stdout_pointer = self.exports["sericite_stdout_ptr"](self.store)
        stdout_length = self.exports["sericite_stdout_len"](self.store)
        stdout = self.memory.read(
            self.store, stdout_pointer, stdout_pointer + stdout_length
        ).decode("utf-8")
        host_call = None
        if status == 26:
            pointer = self.exports["sericite_host_call_ptr"](self.store)
            length = self.exports["sericite_host_call_len"](self.store)
            host_call = decode_host_call(
                bytes(self.memory.read(self.store, pointer, pointer + length))
            )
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
        error_source_id = None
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
            source_id = self.exports["sericite_last_error_source"](self.store)
            error_source_id = None if source_id == 0xFFFFFFFFFFFFFFFF else source_id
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
        source_id = self.exports["sericite_last_source"](self.store)
        if source_id == 0xFFFFFFFFFFFFFFFF:
            source_id = None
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
            source_id=source_id,
            events=events,
            host_call=host_call,
            error_filename=error_filename,
            error_source_id=error_source_id,
            error_line=error_line,
            error_column=error_column,
            error_frames=error_frames,
        )

    def analyze(self, source: str) -> Analysis:
        if not isinstance(source, str):
            raise TypeError("analysis source must be a string")
        version = self.exports["sericite_analysis_abi_version"](self.store)
        if version != ANALYSIS_ABI_VERSION:
            raise RuntimeError(
                f"unsupported Sericite analysis ABI version {version}; "
                f"expected {ANALYSIS_ABI_VERSION}"
            )
        input_length = self._write_input(source)
        status = self.exports["sericite_analyze"](self.store, input_length)
        result = self._result(status, binary_output=True)
        if result.status != 0:
            raise SericiteError.from_result(result)
        return self.decode_response(
            result.raw_output,
            lambda data: decode_analysis(data, source),
            "invalid syntax analysis response",
        )

    def analyze_input(self, source: str) -> InputAnalysis:
        if not isinstance(source, str):
            raise TypeError("input analysis source must be a string")
        version = self.exports["sericite_analysis_abi_version"](self.store)
        if version != ANALYSIS_ABI_VERSION:
            raise RuntimeError(
                f"unsupported Sericite analysis ABI version {version}; "
                f"expected {ANALYSIS_ABI_VERSION}"
            )
        input_length = self._write_input(source)
        status = self.exports["sericite_analyze_input"](self.store, input_length)
        result = self._result(status, binary_output=True)
        if result.status != 0:
            raise SericiteError.from_result(result)
        return self.decode_response(
            result.raw_output,
            decode_input_analysis,
            "invalid input analysis response",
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
        events = list(result.events)
        if status == 0:
            for value in inputs or []:
                result = self.feed_input(value)
                events.extend(result.events)
        return result.with_events(events)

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
        events = list(result.events)
        if result.status == 0 and argv is not None:
            result = self.install_argv(argv)
            events.extend(result.events)
        if result.status == 0:
            for value in inputs or []:
                result = self.feed_input(value)
                events.extend(result.events)
        return result.with_events(events)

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

    def commit_workspace(self, handle: tuple[int, int]) -> Result:
        index, generation = handle
        status = self.exports["sericite_session_commit_workspace"](
            self.store, index, generation
        )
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
        return self._result(status, binary_output=True)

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
        return self._result(status, binary_output=True)

    def snapshot_vm(self, handle: dict[str, int]) -> Result:
        status = self.exports["sericite_session_snapshot_vm"](
            self.store, handle["index"], handle["generation"]
        )
        return self._result(status, binary_output=True)

    def observe_snapshot(self) -> Result:
        status = self.exports["sericite_session_observe_snapshot"](self.store)
        return self._result(status, binary_output=True)

    def observe_snapshot_vm(self, handle: dict[str, int]) -> Result:
        status = self.exports["sericite_session_observe_snapshot_vm"](
            self.store, handle["index"], handle["generation"]
        )
        return self._result(status, binary_output=True)

    def step_statement(self) -> Result:
        status = self.exports["sericite_session_step_statement"](self.store)
        return self._result(status, binary_output=True)

    def step_instruction(self) -> Result:
        status = self.exports["sericite_session_step_instruction"](self.store)
        return self._result(status, binary_output=True)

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
        return self._result(status, binary_output=True)

    def complete_host_call(self, call_id: int, response: bytes) -> Result:
        input_pointer = self.exports["sericite_input_resize"](self.store, len(response))
        self.memory.write(self.store, response, input_pointer)
        status = self.exports["sericite_session_complete_host_call"](
            self.store, call_id, len(response)
        )
        return self._result(status)

    def request_dispose(self) -> Result:
        status = self.exports["sericite_session_request_dispose"](self.store)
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
        result = resumed if resumed.status != 0 or closed.status == 0 else closed
        return result.with_events([*opened.events, *resumed.events, *closed.events])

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
        result = resumed if resumed.status != 0 else closed
        return result.with_events([*opened.events, *resumed.events, *closed.events])
