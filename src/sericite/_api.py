from __future__ import annotations

from dataclasses import dataclass
from typing import Self

from ._errors import SericiteError
from ._limits import CompileLimits, SericiteLimits
from ._wasm.host import Result, WasmHost, WasmModule


@dataclass(frozen=True)
class SessionView:
    state: str
    work: int
    compile_work: int
    retired: int
    output_octets: int
    frame_depth: int


class VMHandle:
    def __init__(self, host: WasmHost, result: Result) -> None:
        self._host = host
        self._result = result
        self._disposed = False

    @property
    def disposed(self) -> bool:
        return self._disposed

    @property
    def state(self) -> str:
        self._require_live()
        return self._state()

    def _state(self) -> str:
        if self._result.failed:
            if self._result.status == 1:
                return "resource_exhausted"
            return "error"
        if self._result.done:
            return "done"
        if self._result.waiting_input:
            return "waiting_input"
        return "ready"

    def _require_live(self) -> None:
        if self._disposed:
            raise SericiteError("VM has been disposed")

    def _update(self, result: Result) -> Result:
        self._result = result
        if result.status != 0:
            raise SericiteError.from_result(result)
        return result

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
        return self._update(self._host.resume_session()).stdout

    def feed_input(self, value: str) -> None:
        self._require_live()
        if not isinstance(value, str):
            raise SericiteError("VM input must be a string", kind="type_error")
        self._update(self._host.feed_input(value))

    def stdout(self) -> str:
        self._require_live()
        return self._result.stdout

    def view(self) -> SessionView:
        self._require_live()
        return SessionView(
            state=self._state(),
            work=self._result.work,
            compile_work=self._result.compile_work,
            retired=self._result.retired,
            output_octets=self._result.output_octets,
            frame_depth=self._result.frame_depth,
        )

    def dispose(self) -> None:
        if self._disposed:
            return
        self._disposed = True
        result = self._host.close_session()
        if result.status != 0:
            raise SericiteError.from_result(result)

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

    def create_root(
        self,
        source: str | None = None,
        *,
        entry_file: str | None = None,
        files: dict[str, str] | None = None,
        inputs: list[str] | tuple[str, ...] | None = None,
        limits: SericiteLimits | None = None,
        compile_limits: CompileLimits | None = None,
        buffer_output: bool = True,
    ) -> VMHandle:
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
        )
        if result.status != 0:
            host.close_session()
            raise SericiteError.from_result(result)
        return VMHandle(host, result)
