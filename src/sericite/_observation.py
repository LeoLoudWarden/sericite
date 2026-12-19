from __future__ import annotations

import copy
import weakref
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any, Self

from ._errors import SericiteError
from ._wasm.host import Result, WasmHost

if TYPE_CHECKING:
    from ._api import SericiteEngine


@dataclass(frozen=True)
class SericiteEvent:
    sequence: int
    kind: str
    vm_id: int
    parent_id: int | None
    depth: int
    data: dict[str, Any]


class SericiteObservation:
    def __init__(self, engine: SericiteEngine, sink: Any) -> None:
        self._engine = weakref.ref(engine)
        self._sink = sink
        self._after_sequence = engine._registry.next_sequence
        self._closed = False
        self._failed = False
        self._failure: str | None = None

    @property
    def closed(self) -> bool:
        return self._closed

    @property
    def failed(self) -> bool:
        return self._failed

    @property
    def failure(self) -> str | None:
        return self._failure

    def close(self) -> None:
        if self._closed:
            return
        self._closed = True
        engine = self._engine()
        if engine is not None:
            engine._remove_observation(self)

    def poll(self) -> None:
        engine = self._engine()
        if engine is None:
            return
        engine._reject_observation_reentry()
        if self._closed:
            return
        engine._flush_observations(deliver_gc=True)

    def snapshot(self, vm_id: int) -> dict[str, object]:
        if self._closed:
            raise SericiteError("observation is closed", kind="runtime_error")
        engine = self._engine()
        if engine is None:
            raise SericiteError("engine is unavailable", kind="runtime_error")
        return engine._snapshot(vm_id)

    def _fail(self, failure: str) -> None:
        self._failed = True
        self._failure = failure
        self.close()

    def _deliver(self, event: SericiteEvent) -> None:
        if self._closed or event.sequence <= self._after_sequence:
            return
        self._after_sequence = event.sequence
        try:
            self._sink(copy.deepcopy(event))
        except Exception as error:  # noqa: BLE001
            try:
                detail = str(error)
            except Exception:  # noqa: BLE001
                detail = ""
            self._fail(
                f"{type(error).__name__}: {detail}" if detail else type(error).__name__
            )

    def __enter__(self) -> Self:
        return self

    def __exit__(self, *exc_info: object) -> None:
        self.close()


@dataclass
class VmRecord:
    vm_id: int
    handle: dict[str, int]
    parent_id: int | None
    depth: int
    host: weakref.ref[WasmHost]
    state: str
    child_count: int = 0


class VmRegistry:
    def __init__(self) -> None:
        self.records: dict[int, VmRecord] = {}
        self.next_sequence = 0

    def register_root(self, host: WasmHost, result: Result) -> None:
        if result.failed:
            state = "resource_exhausted" if result.failure_kind == 1 else "error"
        else:
            state = "done" if result.done else "ready"
        self.records[0] = VmRecord(
            vm_id=0,
            handle={"index": 0, "generation": 0},
            parent_id=None,
            depth=0,
            host=weakref.ref(host),
            state=state,
        )

    def apply(self, raw: dict[str, Any]) -> SericiteEvent | None:
        sequence = raw["sequence"]
        if type(sequence) is not int or sequence <= 0:
            raise SericiteError("invalid observation sequence", kind="internal_error")
        if sequence <= self.next_sequence:
            return None
        kind = raw["kind"]
        vm_id = raw["account_id"]
        data = raw["data"]
        if kind == "vm.created":
            if vm_id == 0:
                self.records[0].state = data["state"]
            else:
                if vm_id in self.records:
                    raise SericiteError("duplicate VM identity", kind="internal_error")
                parent_id = raw["parent_id"]
                parent = self.records.get(parent_id) if parent_id is not None else None
                if parent is None:
                    raise SericiteError(
                        "VM parent identity is missing", kind="internal_error"
                    )
                parent.child_count += 1
                host = parent.host
                self.records[vm_id] = VmRecord(
                    vm_id=vm_id,
                    handle=raw["handle"],
                    parent_id=parent_id,
                    depth=raw["depth"],
                    host=host,
                    state=data["state"],
                )
        elif kind == "vm.state_changed":
            record = self.records.get(vm_id)
            if record is None:
                raise SericiteError(
                    "state event identity is missing", kind="internal_error"
                )
            record.state = data["new_state"]
        elif kind == "vm.disposed":
            self.records.pop(vm_id, None)
        self.next_sequence = sequence
        return SericiteEvent(
            sequence=sequence,
            kind=kind,
            vm_id=vm_id,
            parent_id=raw["parent_id"],
            depth=raw["depth"],
            data=data,
        )
