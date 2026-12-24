from __future__ import annotations

from dataclasses import dataclass
from typing import Any

ERROR_KINDS = {
    1: "resource_exhausted",
    2: "conversion_error",
    3: "internal_error",
    4: "compile_resource_exhausted",
    5: "syntax_error",
    6: "name_error",
    7: "type_error",
    8: "runtime_error",
    9: "zero_division",
    10: "index_error",
    11: "value_error",
    12: "key_error",
    13: "arity_error",
    14: "contract_error",
    15: "attribute_error",
    16: "raise_error",
    17: "input_error",
    18: "import_error",
    19: "file_not_found",
    20: "file_exists",
    21: "is_directory",
    22: "not_directory",
    23: "file_limit_error",
    24: "addon_error",
    25: "host_error",
}


@dataclass(frozen=True)
class SericiteFrame:
    function: str
    line: int | None


class SericiteError(Exception):
    def __init__(
        self,
        message: str,
        *,
        kind: str = "runtime_error",
        filename: str | None = None,
        line: int | None = None,
        column: int | None = None,
    ) -> None:
        super().__init__(message)
        self.kind = kind
        self.message = message
        self.filename = filename
        self.line = line
        self.column = column
        self._frames: tuple[SericiteFrame, ...] = ()
        self._diagnostic_frames: tuple[dict[str, Any], ...] = ()
        self._source_id: int | None = None

    @property
    def frames(self) -> tuple[SericiteFrame, ...]:
        return self._frames

    def __str__(self) -> str:
        location = self.filename or "<sericite>"
        if self.line is not None:
            location += f":{self.line}"
            if self.column is not None:
                location += f":{self.column}"
        return f"{location}: {self.kind}: {self.message}"

    @classmethod
    def from_result(cls, result: Any) -> SericiteError:
        kind = ERROR_KINDS.get(result.status)
        if kind is None:
            return cls(f"unknown Sericite ABI error status {result.status}")
        error = cls(
            result.text,
            kind=kind,
            filename=result.error_filename,
            line=result.error_line,
            column=result.error_column,
        )
        error._source_id = result.error_source_id
        error._diagnostic_frames = result.error_frames
        error._frames = tuple(
            SericiteFrame(function=frame["function"], line=frame["line"])
            for frame in result.error_frames
        )
        return error
