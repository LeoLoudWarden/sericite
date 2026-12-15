from __future__ import annotations

import weakref
from dataclasses import dataclass
from typing import Any

from ._wasm.host import Result, WasmHost


@dataclass(frozen=True)
class SericiteEvent:
    sequence: int
    kind: str
    vm_id: int
    parent_id: int | None
    depth: int
    data: dict[str, Any]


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
        self.records[0] = VmRecord(
            vm_id=0,
            handle={"index": 0, "generation": 0},
            parent_id=None,
            depth=0,
            host=weakref.ref(host),
            state="done" if result.done else "ready",
        )

    def apply(self, raw: dict[str, Any]) -> SericiteEvent:
        kind = raw["kind"]
        vm_id = raw["account_id"]
        data = raw["data"]
        if kind == "vm.created":
            if vm_id == 0:
                self.records[0].state = data["state"]
            else:
                if vm_id in self.records:
                    raise RuntimeError("duplicate VM identity")
                parent_id = raw["parent_id"]
                parent = self.records[parent_id] if parent_id is not None else None
                if parent is not None:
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
            self.records[vm_id].state = data["new_state"]
        elif kind == "vm.disposed":
            self.records.pop(vm_id, None)
        self.next_sequence += 1
        return SericiteEvent(
            sequence=self.next_sequence,
            kind=kind,
            vm_id=vm_id,
            parent_id=raw["parent_id"],
            depth=raw["depth"],
            data=data,
        )
