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
    decode_host_call,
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


@dataclass(frozen=True)
class SessionView:
    state: str
    work: int
    compile_work: int
    retired: int
    output_octets: int
    frame_depth: int
    paused: bool


class VMHandle:
    def __init__(
        self,
        host: WasmHost,
        result: Result,
        addons: dict[int, object],
        engine: SericiteEngine,
    ) -> None:
        self._host = host
        self._result = result
        self._engine = engine
        self._disposed = False
        self._driving = False
        self._addons = addons

    @property
    def disposed(self) -> bool:
        return self._disposed

    @property
    def state(self) -> str:
        self._require_live()
        return self._state()

    def _state(self) -> str:
        if self._result.status == 26:
            return "waiting_host_call"
        if self._result.failed:
            if self._result.status == 1:
                return "resource_exhausted"
            return "error"
        if self._result.paused:
            return "paused"
        if self._result.done:
            return "done"
        if self._result.waiting_input:
            return "waiting_input"
        return "ready"

    def _require_live(self) -> None:
        self._engine._begin_operation()
        if self._disposed:
            raise SericiteError("VM has been disposed")
        if self._driving:
            raise SericiteError("VM is already running")

    def _update(self, result: Result) -> Result:
        self._result = result
        self._engine._dispatch_result(result)
        if result.status != 0:
            raise SericiteError.from_result(result)
        return result

    def _invoke(self, call: HostCall) -> bytes:
        callback = self._addons.get(call.callback_id)
        if callback is None:
            raise SericiteError("host addon callback is missing", kind="internal_error")
        try:
            value = callback(*call.args, **call.kwargs)
        except SericiteError as error:
            if error.kind not in CONTRACT_ERROR_KINDS:
                return encode_host_failure(HostFailure("SericiteError"))
            return encode_contract_failure(ContractFailure(error.kind, error.message))
        except Exception as error:  # noqa: BLE001
            return encode_host_failure(HostFailure(type(error).__name__))
        return encode_response(value)

    def _drive(self) -> Result:
        while True:
            observed = self._engine._has_observations()
            if self._result.paused or not observed:
                result = self._host.resume_session()
            else:
                result = self._host.step_session()
            if result.status == 26:
                self._result = result
                self._engine._dispatch_result(result)
                call = decode_host_call(result.host_call)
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
                and not (result.done or result.waiting_input or result.paused)
            ):
                self._update(result)
                continue
            return self._update(result)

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
        self._driving = True
        try:
            return self._drive().stdout
        finally:
            self._driving = False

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
        result = self._update(self._host.snapshot())
        return decode_snapshot(result.raw_output)

    def step(self) -> dict[str, object]:
        self._require_live()
        result = self._update(self._host.step_statement())
        return decode_snapshot(result.raw_output)

    def step_instruction(self) -> dict[str, object]:
        self._require_live()
        result = self._update(self._host.step_instruction())
        return decode_snapshot(result.raw_output)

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
        return decode_breakpoints(result.raw_output)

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
        return SessionView(
            state=self._state(),
            work=self._result.work,
            compile_work=self._result.compile_work,
            retired=self._result.retired,
            output_octets=self._result.output_octets,
            frame_depth=self._result.frame_depth,
            paused=self._result.paused,
        )

    def dispose(self) -> None:
        self._engine._begin_operation()
        if self._disposed:
            return
        self._disposed = True
        self._addons.clear()
        result = self._host.close_session()
        self._engine._dispatch_result(result)
        if result.status != 0:
            raise SericiteError.from_result(result)

    def __del__(self) -> None:
        if getattr(self, "_disposed", True):
            return
        self._disposed = True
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
        self._module = WasmModule()
        self._root: weakref.ref[VMHandle] | None = None
        self._registry = VmRegistry()
        self._observations: list[SericiteObservation] = []
        self._delivery_queue: list[SericiteEvent] = []
        self._in_observation = False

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

    def _reject_observation_reentry(self) -> None:
        if self._in_observation:
            raise SericiteError(
                "engine operations cannot reenter an observation sink",
                kind="runtime_error",
            )

    def _begin_operation(self) -> None:
        self._reject_observation_reentry()
        self._flush_observations()

    def _flush_observations(self) -> None:
        while self._delivery_queue:
            events = self._delivery_queue
            self._delivery_queue = []
            for event in events:
                self._publish(event)

    def _publish(self, event: SericiteEvent) -> None:
        for observation in list(self._observations):
            if observation.closed:
                continue
            self._in_observation = True
            try:
                observation._deliver(event)
            finally:
                self._in_observation = False

    def _has_observations(self) -> bool:
        return any(not observation.closed for observation in self._observations)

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
        effective_limits = limits or self._limits
        effective_compile_limits = compile_limits or self._compile_limits
        host = self._module.create_host()
        result = host.open_root(
            source,
            limits=effective_limits.to_abi(),
            compile_limits=effective_compile_limits.to_abi(),
            entry_file=entry_file,
            files=dict(files) if files is not None else None,
            buffer_output=buffer_output,
            inputs=list(inputs) if inputs is not None else None,
            host_addons=host_addons,
        )
        if result.status != 0:
            host.close_session()
            raise SericiteError.from_result(result)
        handle = VMHandle(host, result, callbacks, self)
        self._root = weakref.ref(handle)
        self._registry.register_root(host, result)
        self._dispatch_result(result)
        return handle

    def _dispatch_result(self, result: Result) -> None:
        for raw in result.events:
            event = self._registry.apply(raw)
            if event.kind == "vm.disposed" and event.data["reason"] == "gc":
                if not self._has_observations():
                    continue
                if len(self._delivery_queue) >= MAX_PENDING_GC_EVENTS:
                    self._delivery_queue.clear()
                    for observation in list(self._observations):
                        observation._fail("observation event queue overflow")
                    continue
                self._delivery_queue.append(event)
            else:
                self._publish(event)

    def _snapshot(self, vm_id: int) -> dict[str, object]:
        if not self._in_observation:
            self._flush_observations()
        if type(vm_id) is not int or vm_id < 0:
            raise SericiteError("VM id must be a non-negative int", kind="type_error")
        record = self._registry.records.get(vm_id)
        if record is None:
            raise SericiteError("VM id is unknown or disposed", kind="runtime_error")
        host = record.host()
        if host is None:
            raise SericiteError("VM host is unavailable", kind="runtime_error")
        result = host.snapshot() if vm_id == 0 else host.snapshot_vm(record.handle)
        self._dispatch_result(result)
        if result.status != 0:
            raise SericiteError.from_result(result)
        snapshot = decode_snapshot(result.raw_output)
        snapshot.update(
            vm_id=record.vm_id,
            parent_id=record.parent_id,
            depth=record.depth,
            child_count=record.child_count,
        )
        return snapshot
