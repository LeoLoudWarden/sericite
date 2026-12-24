from __future__ import annotations

import weakref
from dataclasses import dataclass
from typing import Self

from ._errors import ERROR_KINDS, SericiteError
from ._limits import CompileLimits, SericiteLimits
from ._observation import SericiteEvent, SericiteObservation, VmRegistry
from ._wasm.codec import (
    ContractFailure,
    HostCall,
    HostFailure,
    decode_text_list,
    encode_contract_failure,
    encode_host_failure,
    encode_response,
)
from ._wasm.host import Result, WasmHost, WasmModule
from ._wasm.snapshot import decode_breakpoints, decode_snapshot

MAX_PENDING_GC_EVENTS = 1024

CONTRACT_ERROR_KINDS = set(ERROR_KINDS.values()) - {
    "compile_resource_exhausted",
    "host_error",
    "internal_error",
}


def _read_snapshot(host: WasmHost, data: bytes) -> dict[str, object]:
    return host.decode_response(data, decode_snapshot, "invalid VM snapshot response")


@dataclass(frozen=True)
class SessionView:
    state: str
    work: int
    compile_work: int
    retired: int
    output_octets: int
    frame_depth: int
    paused: bool


ATTACHED_VFS = (0xFFFFFFFFFFFFFFFF, 0)


class VFSHandle:
    def __init__(
        self, engine: SericiteEngine, host: WasmHost, handle: tuple[int, int]
    ) -> None:
        self._engine = engine
        self._host = host
        self._index, self._generation = handle
        self._disposed = False

    @property
    def disposed(self) -> bool:
        return self._disposed

    def _require_live(self) -> None:
        self._engine._begin_operation()
        if self._disposed:
            raise SericiteError("VFS handle has been consumed")
        if self._host._driving:
            raise SericiteError("host session is already running")
        self._host._raise_if_poisoned()

    def _update(self, result: Result) -> Result:
        if result.status != 0:
            raise SericiteError.from_result(result)
        return result

    def read_file(self, path: str) -> str:
        self._require_live()
        return self._update(self._host.read_file(self._raw, path)).text

    def write_file(self, path: str, text: str) -> None:
        self._require_live()
        self._update(self._host.write_file(self._raw, path, text))

    def delete_file(self, path: str) -> None:
        self._require_live()
        self._update(self._host.delete_file(self._raw, path))

    def rename_file(self, old_path: str, new_path: str) -> None:
        self._require_live()
        self._update(self._host.rename_file(self._raw, old_path, new_path))

    def copy_file(self, source_path: str, destination_path: str) -> None:
        self._require_live()
        self._update(self._host.copy_file(self._raw, source_path, destination_path))

    def make_dir(self, path: str) -> None:
        self._require_live()
        self._update(self._host.make_dir(self._raw, path))

    def delete_dir(self, path: str) -> None:
        self._require_live()
        self._update(self._host.delete_dir(self._raw, path))

    def rename_dir(self, old_path: str, new_path: str) -> None:
        self._require_live()
        self._update(self._host.rename_dir(self._raw, old_path, new_path))

    def copy_dir(self, source_path: str, destination_path: str) -> None:
        self._require_live()
        self._update(self._host.copy_dir(self._raw, source_path, destination_path))

    def list_dir(self, path: str) -> list[str]:
        self._require_live()
        result = self._update(self._host.list_dir(self._raw, path))
        return self._host.decode_response(
            result.raw_output, decode_text_list, "invalid text list response"
        )

    def path_exists(self, path: str) -> bool:
        self._require_live()
        return self._update(self._host.path_exists(self._raw, path)).text == "true"

    @property
    def _raw(self) -> tuple[int, int]:
        return self._index, self._generation

    def dispose(self) -> None:
        self._engine._begin_operation()
        if self._disposed:
            return
        if self._host._driving:
            raise SericiteError("host session is already running")
        self._disposed = True
        if self._host._poisoned:
            return
        self._update(self._host.dispose_vfs(self._raw))

    def __enter__(self) -> Self:
        self._require_live()
        return self

    def __exit__(self, *exc_info: object) -> None:
        self.dispose()


class VMHandle:
    def __init__(
        self,
        host: WasmHost,
        result: Result,
        addons: dict[int, object],
        engine: SericiteEngine,
        output_writer_id: int | None = None,
    ) -> None:
        self._host = host
        self._result = result
        self._engine = engine
        self._disposed = False
        self._driving = False
        self._addons = addons
        self._output_writer_id = output_writer_id

    @property
    def disposed(self) -> bool:
        return self._disposed

    @property
    def _source_id(self) -> int | None:
        return self._result.source_id

    @property
    def state(self) -> str:
        self._require_live()
        return self._state()

    def _state(self, result: Result | None = None) -> str:
        result = self._result if result is None else result
        if result.status == 26:
            return "waiting_host_call"
        if result.failed:
            if result.failure_kind == 1:
                return "resource_exhausted"
            return "error"
        if result.terminated:
            return "terminated"
        if result.paused:
            return "paused"
        if result.done:
            return "done"
        if result.waiting_input:
            return "waiting_input"
        return "ready"

    def _require_live(self) -> None:
        self._engine._begin_operation()
        if self._disposed:
            raise SericiteError("VM has been disposed")
        if self._host._driving:
            raise SericiteError("VM is already running")
        self._host._raise_if_poisoned()

    def _update(self, result: Result) -> Result:
        self._result = result
        return self._read_result(result)

    def _read_result(self, result: Result) -> Result:
        self._engine._dispatch_result(result)
        if result.status != 0:
            raise SericiteError.from_result(result)
        return result

    def _invoke(self, call: HostCall) -> bytes:
        if call.representation_error is not None:
            return encode_contract_failure(
                ContractFailure("addon_error", call.representation_error)
            )
        callback = self._addons.get(call.callback_id)
        if callback is None:
            raise SericiteError("host addon callback is missing", kind="internal_error")
        is_output_writer = call.callback_id == self._output_writer_id
        if is_output_writer:
            self._engine._in_output_writer = True
        try:
            try:
                value = callback(*call.args, **call.kwargs)
            except SericiteError as error:
                if is_output_writer:
                    return encode_contract_failure(
                        ContractFailure(error.kind, error.message)
                    )
                if error.kind not in CONTRACT_ERROR_KINDS:
                    return encode_host_failure(HostFailure("SericiteError"))
                return encode_contract_failure(
                    ContractFailure(error.kind, error.message)
                )
            except Exception as error:  # noqa: BLE001
                return encode_host_failure(HostFailure(type(error).__name__))
            return encode_response(None if is_output_writer else value)
        finally:
            if is_output_writer:
                self._engine._in_output_writer = False

    def _drive(self) -> Result:
        while True:
            observed = self._engine._has_observations()
            if self._result.waiting_input and self._engine._input_provider is not None:
                try:
                    value = self._engine._input_provider()
                except (EOFError, StopIteration):
                    value = None
                except SericiteError as error:
                    kind = error.kind
                    message = error.message
                    if kind not in ERROR_KINDS.values():
                        kind = "internal_error"
                        message = "internal runtime error"
                    self._update(self._host.fail_input(kind, message))
                    continue
                except Exception:  # noqa: BLE001
                    self._update(
                        self._host.fail_input(
                            "internal_error", "internal runtime error"
                        )
                    )
                    continue
                if value is None:
                    return self._result
                if not isinstance(value, str):
                    self._update(
                        self._host.fail_input(
                            "internal_error", "internal runtime error"
                        )
                    )
                    continue
                self._update(self._host.feed_input(value))
                continue
            if self._result.paused or not observed:
                result = self._host.resume_session()
            else:
                result = self._host.step_session()
            if result.status == 26:
                self._result = result
                self._engine._dispatch_result(result)
                call = result.host_call
                try:
                    response = self._invoke(call)
                except (TypeError, ValueError) as error:
                    response = encode_contract_failure(
                        ContractFailure("addon_error", str(error))
                    )
                completed = self._host.complete_host_call(call.call_id, response)
                if completed.status != 0:
                    self._update(completed)
                continue
            if (
                observed
                and result.status == 0
                and not (
                    result.done
                    or result.waiting_input
                    or result.paused
                    or result.terminated
                )
            ):
                self._update(result)
                continue
            if result.waiting_input and self._engine._input_provider is not None:
                self._result = result
                self._engine._dispatch_result(result)
                continue
            return self._update(result)

    def _begin_drive(self) -> None:
        self._driving = True
        self._host._driving = True

    def _close_now(self) -> None:
        self._host._close_pending = False
        self._addons.clear()
        if self._host._poisoned:
            return
        result = self._host.close_session()
        self._engine._dispatch_result(result)
        if result.status != 0:
            raise SericiteError.from_result(result)

    def _end_drive(self) -> None:
        self._driving = False
        self._host._driving = False
        if self._host._close_pending:
            self._close_now()

    def run(self, inputs: list[str] | tuple[str, ...] | None = None) -> str:
        self._require_live()
        if inputs is not None:
            if not isinstance(inputs, (list, tuple)) or any(
                not isinstance(value, str) for value in inputs
            ):
                raise SericiteError(
                    "VM.run inputs must be a list of strings", kind="type_error"
                )
            for value in inputs:
                self._update(self._host.feed_input(value))
        self._begin_drive()
        try:
            return self._drive().stdout
        finally:
            self._end_drive()

    def exec(self, source: str) -> str:
        self._require_live()
        if not isinstance(source, str):
            raise SericiteError("VM.exec source must be a string", kind="type_error")
        self._begin_drive()
        try:
            output_offset = len(self._result.stdout)
            result = self._host.exec(source)
            if result.status == 26:
                self._result = result
                self._engine._dispatch_result(result)
                return self._drive().stdout[output_offset:]
            result = self._update(result)
            if result.waiting_input:
                return self._drive().stdout[output_offset:]
            return result.stdout[output_offset:]
        finally:
            self._end_drive()

    def terminate(self) -> None:
        self._require_live()
        self._update(self._host.terminate())

    def take_fs(self) -> VFSHandle:
        self._require_live()
        self._update(self._host.take_fs())
        handle = self._host._last_handle()
        return VFSHandle(self._engine, self._host, handle)

    def read_file(self, path: str) -> str:
        self._require_live()
        return self._update(self._host.read_file(ATTACHED_VFS, path)).text

    def write_file(self, path: str, text: str) -> None:
        self._require_live()
        self._update(self._host.write_file(ATTACHED_VFS, path, text))

    def delete_file(self, path: str) -> None:
        self._require_live()
        self._update(self._host.delete_file(ATTACHED_VFS, path))

    def rename_file(self, old_path: str, new_path: str) -> None:
        self._require_live()
        self._update(self._host.rename_file(ATTACHED_VFS, old_path, new_path))

    def copy_file(self, source_path: str, destination_path: str) -> None:
        self._require_live()
        self._update(self._host.copy_file(ATTACHED_VFS, source_path, destination_path))

    def make_dir(self, path: str) -> None:
        self._require_live()
        self._update(self._host.make_dir(ATTACHED_VFS, path))

    def delete_dir(self, path: str) -> None:
        self._require_live()
        self._update(self._host.delete_dir(ATTACHED_VFS, path))

    def rename_dir(self, old_path: str, new_path: str) -> None:
        self._require_live()
        self._update(self._host.rename_dir(ATTACHED_VFS, old_path, new_path))

    def copy_dir(self, source_path: str, destination_path: str) -> None:
        self._require_live()
        self._update(self._host.copy_dir(ATTACHED_VFS, source_path, destination_path))

    def list_dir(self, path: str) -> list[str]:
        self._require_live()
        result = self._update(self._host.list_dir(ATTACHED_VFS, path))
        return self._host.decode_response(
            result.raw_output, decode_text_list, "invalid text list response"
        )

    def path_exists(self, path: str) -> bool:
        self._require_live()
        return self._update(self._host.path_exists(ATTACHED_VFS, path)).text == "true"

    def feed_input(self, value: str) -> None:
        self._require_live()
        if not isinstance(value, str):
            raise SericiteError("VM input must be a string", kind="type_error")
        self._update(self._host.feed_input(value))

    def stdout(self) -> str:
        self._require_live()
        return self._result.stdout

    def snapshot(self) -> dict[str, object]:
        self._require_live()
        result = self._read_result(self._host.snapshot())
        return _read_snapshot(self._host, result.raw_output)

    def step(self) -> dict[str, object]:
        self._require_live()
        self._begin_drive()
        try:
            result = self._update(self._host.step_statement())
            return _read_snapshot(self._host, result.raw_output)
        finally:
            self._end_drive()

    def step_instruction(self) -> dict[str, object]:
        self._require_live()
        self._begin_drive()
        try:
            result = self._update(self._host.step_instruction())
            return _read_snapshot(self._host, result.raw_output)
        finally:
            self._end_drive()

    def add_breakpoint(self, line: int, path: str | None = None) -> None:
        self._require_live()
        self._validate_breakpoint(line, path)
        self._update(self._host.add_breakpoint(line, path))

    def remove_breakpoint(self, line: int, path: str | None = None) -> None:
        self._require_live()
        self._validate_breakpoint(line, path)
        self._update(self._host.remove_breakpoint(line, path))

    def breakpoints(self) -> list[dict[str, object]]:
        self._require_live()
        result = self._update(self._host.breakpoints())
        return self._host.decode_response(
            result.raw_output, decode_breakpoints, "invalid breakpoint response"
        )

    @staticmethod
    def _validate_breakpoint(line: int, path: str | None) -> None:
        if type(line) is not int or line <= 0:
            raise SericiteError(
                "breakpoint line must be a positive int", kind="type_error"
            )
        if path is not None and not isinstance(path, str):
            raise SericiteError(
                "breakpoint path must be str or None", kind="type_error"
            )

    def view(self) -> SessionView:
        self._require_live()
        waiting_host_call = self._result.status == 26
        result = self._read_result(self._host.view_session())
        state = "waiting_host_call" if waiting_host_call else self._state(result)
        return SessionView(
            state=state,
            work=result.work,
            compile_work=result.compile_work,
            retired=result.retired,
            output_octets=result.output_octets,
            frame_depth=result.frame_depth,
            paused=result.paused,
        )

    def dispose(self) -> None:
        self._engine._begin_operation()
        if self._disposed:
            return
        if self._host._poisoned:
            self._disposed = True
            self._host._close_pending = False
            self._addons.clear()
            return
        if self._host._driving:
            self._disposed = True
            self._host._close_pending = True
            result = self._host.request_dispose()
            self._engine._dispatch_result(result)
            if result.status != 0:
                self._disposed = False
                self._host._close_pending = False
                raise SericiteError.from_result(result)
            return
        self._disposed = True
        self._close_now()

    def __del__(self) -> None:
        if getattr(self, "_disposed", True):
            return
        self._disposed = True
        if self._host._driving:
            self._host._close_pending = True
            try:
                self._host.request_dispose()
            except Exception:  # noqa: BLE001, S110
                pass
            return
        try:
            self._addons.clear()
            result = self._host.collect_session()
            self._engine._dispatch_result(result)
        except Exception:  # noqa: BLE001, S110
            pass

    def __enter__(self) -> Self:
        self._require_live()
        return self

    def __exit__(self, *exc_info: object) -> None:
        self.dispose()


class SericiteEngine:
    def __init__(
        self,
        limits: SericiteLimits | None = None,
        *,
        compile_limits: CompileLimits | None = None,
    ) -> None:
        if limits is not None and not isinstance(limits, SericiteLimits):
            raise TypeError("limits must be SericiteLimits or None")
        if compile_limits is not None and not isinstance(compile_limits, CompileLimits):
            raise TypeError("compile_limits must be CompileLimits or None")
        self._limits = limits or SericiteLimits()
        self._compile_limits = compile_limits or CompileLimits()
        self._module = WasmModule.shared()
        self._root: weakref.ref[VMHandle] | None = None
        self._registry = VmRegistry()
        self._observations: list[SericiteObservation] = []
        self._raw_inbox: list[dict[str, object]] = []
        self._delivery_queue: list[SericiteEvent] = []
        self._input_provider = None
        self._in_observation = False
        self._in_output_writer = False

    def observe(self, sink: object) -> SericiteObservation:
        self._begin_operation()
        if not callable(sink):
            raise SericiteError("observation sink must be callable", kind="type_error")
        observation = SericiteObservation(self, sink)
        self._observations.append(observation)
        return observation

    def _remove_observation(self, observation: SericiteObservation) -> None:
        if observation in self._observations:
            self._observations.remove(observation)
        if not self._has_observations():
            self._delivery_queue.clear()

    def _reject_observation_reentry(self) -> None:
        if self._in_observation or self._in_output_writer:
            raise SericiteError(
                "engine operations cannot reenter an observation sink",
                kind="runtime_error",
            )

    def _begin_operation(self) -> None:
        self._reject_observation_reentry()
        self._flush_observations(deliver_gc=True)

    def _flush_observations(self, *, deliver_gc: bool = False) -> None:
        if self._in_observation:
            return
        while self._raw_inbox or self._delivery_queue:
            if self._delivery_queue:
                event = self._delivery_queue[0]
                deferred_gc = (
                    event.kind == "vm.disposed" and event.data["reason"] == "gc"
                )
                if deferred_gc and not deliver_gc and not self._raw_inbox:
                    return
                if not deferred_gc or deliver_gc:
                    self._delivery_queue.pop(0)
                    self._publish(event)
                    continue
            raw = self._raw_inbox.pop(0)
            event = self._registry.apply(raw)
            if event is None:
                continue
            if event.kind == "vm.disposed" and event.data["reason"] == "gc":
                if not self._has_observations():
                    continue
                if len(self._delivery_queue) >= MAX_PENDING_GC_EVENTS:
                    self._delivery_queue.clear()
                    for observation in list(self._observations):
                        observation._fail("observation event queue overflow")
                    continue
            self._delivery_queue.append(event)

    def _publish(self, event: SericiteEvent) -> None:
        interrupted: BaseException | None = None
        for observation in list(self._observations):
            if observation.closed:
                continue
            self._in_observation = True
            try:
                observation._deliver(event)
            except BaseException as error:  # noqa: BLE001
                if interrupted is None:
                    interrupted = error
            finally:
                self._in_observation = False
        if interrupted is not None:
            raise interrupted

    def _has_observations(self) -> bool:
        return any(not observation.closed for observation in self._observations)

    def create_vfs(self) -> VFSHandle:
        self._begin_operation()
        host = self._module.create_host()
        opened = host.open_root(
            "",
            limits=self._limits.to_abi(),
            compile_limits=self._compile_limits.to_abi(),
        )
        if opened.status != 0:
            raise SericiteError.from_result(opened)
        result = host.create_vfs()
        if result.status != 0:
            raise SericiteError.from_result(result)
        return VFSHandle(self, host, host._last_handle())

    def create_root(
        self,
        source: str | None = None,
        *,
        entry_file: str | None = None,
        files: dict[str, str] | None = None,
        inputs: list[str] | tuple[str, ...] | None = None,
        addons: dict[str, object] | None = None,
        limits: SericiteLimits | None = None,
        compile_limits: CompileLimits | None = None,
        buffer_output: bool = True,
        fs: VFSHandle | None = None,
        argv: object = None,
        input_provider: object = None,
        output_writer: object = None,
    ) -> VMHandle:
        self._begin_operation()
        if self._root is not None:
            raise SericiteError("this engine already has a root", kind="runtime_error")
        if (source is None) == (entry_file is None):
            raise SericiteError(
                "exactly one of source or entry_file is required", kind="type_error"
            )
        if source is not None and not isinstance(source, str):
            raise SericiteError("root source must be a string", kind="type_error")
        if entry_file is not None and not isinstance(entry_file, str):
            raise SericiteError("entry_file must be a string", kind="type_error")
        if files is not None and (
            not isinstance(files, dict)
            or any(
                not isinstance(key, str) or not isinstance(value, str)
                for key, value in files.items()
            )
        ):
            raise SericiteError(
                "files must contain string paths and text", kind="type_error"
            )
        if inputs is not None and (
            not isinstance(inputs, (list, tuple))
            or any(not isinstance(value, str) for value in inputs)
        ):
            raise SericiteError(
                "root inputs must be a list of strings", kind="type_error"
            )
        if limits is not None and not isinstance(limits, SericiteLimits):
            raise TypeError("limits must be SericiteLimits or None")
        if compile_limits is not None and not isinstance(compile_limits, CompileLimits):
            raise TypeError("compile_limits must be CompileLimits or None")
        if type(buffer_output) is not bool:
            raise SericiteError("buffer_output must be a bool", kind="type_error")
        if fs is not None and (
            not isinstance(fs, VFSHandle) or fs._engine is not self or fs.disposed
        ):
            raise SericiteError("fs must be a valid detached VFS", kind="type_error")
        if argv is not None:
            if isinstance(argv, str):
                raise SericiteError("argv must contain strings", kind="type_error")
            try:
                argv = list(argv)
            except TypeError:
                raise SericiteError(
                    "argv must be an iterable of strings", kind="type_error"
                ) from None
            if any(not isinstance(value, str) for value in argv):
                raise SericiteError("argv must contain strings", kind="type_error")
        if input_provider is not None and not callable(input_provider):
            raise SericiteError("input_provider must be callable", kind="type_error")
        if output_writer is not None and not callable(output_writer):
            raise SericiteError("output_writer must be callable", kind="type_error")
        self._input_provider = input_provider
        if addons is not None and not isinstance(addons, dict):
            raise SericiteError("addons must be a dict of callables", kind="type_error")
        callbacks: dict[int, object] = {}
        host_addons: dict[str, int] = {}
        if addons is not None:
            for name, callback in addons.items():
                if not isinstance(name, str) or not callable(callback):
                    raise SericiteError(
                        "invalid host addon registration", kind="type_error"
                    )
                callback_id = len(callbacks)
                callbacks[callback_id] = callback
                host_addons[name] = callback_id
        output_writer_id = None
        if output_writer is not None:
            output_writer_id = len(callbacks)
            callbacks[output_writer_id] = output_writer
        effective_limits = limits or self._limits
        effective_compile_limits = compile_limits or self._compile_limits
        host = fs._host if fs is not None else self._module.create_host()
        result = host.open_root(
            source,
            limits=effective_limits.to_abi(),
            compile_limits=effective_compile_limits.to_abi(),
            entry_file=entry_file,
            files=dict(files) if files is not None else None,
            buffer_output=buffer_output,
            inputs=list(inputs) if inputs is not None else None,
            host_addons=host_addons,
            workspace=(fs._index, fs._generation) if fs is not None else None,
            argv=argv,
        )
        if result.status == 0 and output_writer_id is not None:
            installed = host.install_host_output_writer(output_writer_id)
            result = installed.with_events([*result.events, *installed.events])
        if result.status == 0 and fs is not None:
            committed = host.commit_workspace((fs._index, fs._generation))
            result = committed.with_events([*result.events, *committed.events])
        if result.status != 0:
            if fs is None:
                host.close_session()
            raise SericiteError.from_result(result)
        if fs is not None:
            fs._disposed = True
        handle = VMHandle(host, result, callbacks, self, output_writer_id)
        self._root = weakref.ref(handle)
        self._registry.register_root(host, result)
        self._dispatch_result(result)
        return handle

    def _dispatch_result(self, result: Result) -> None:
        self._raw_inbox.extend(result.events)
        result.events.clear()
        self._flush_observations()

    def _snapshot(self, vm_id: int) -> dict[str, object]:
        if not self._in_observation:
            self._flush_observations(deliver_gc=True)
        if type(vm_id) is not int or vm_id < 0:
            raise SericiteError("VM id must be a non-negative int", kind="type_error")
        record = self._registry.records.get(vm_id)
        if record is None:
            raise SericiteError("VM id is unknown or disposed", kind="runtime_error")
        host = record.host()
        if host is None:
            raise SericiteError("VM host is unavailable", kind="runtime_error")
        result = (
            host.observe_snapshot()
            if vm_id == 0
            else host.observe_snapshot_vm(record.handle)
        )
        self._dispatch_result(result)
        if result.status != 0:
            raise SericiteError.from_result(result)
        snapshot = _read_snapshot(host, result.raw_output)
        snapshot.update(
            vm_id=record.vm_id,
            parent_id=record.parent_id,
            depth=record.depth,
            child_count=record.child_count,
        )
        return snapshot
