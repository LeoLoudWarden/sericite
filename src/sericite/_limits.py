from __future__ import annotations

from dataclasses import asdict, dataclass, fields

UINT32_MAX = (1 << 32) - 1
UINT64_MAX = (1 << 64) - 1


def _validate(value: object, name: str, *, bits: int, cumulative: bool) -> None:
    if cumulative and value is None:
        return
    maximum = UINT32_MAX if bits == 32 else UINT64_MAX
    if type(value) is not int or not 0 <= value <= maximum:
        suffix = " or None" if cumulative else ""
        raise TypeError(f"{name} must be a non-negative {bits}-bit integer{suffix}")


@dataclass(frozen=True)
class CompileLimits:
    max_compile_work: int = 10_000_000
    max_compile_heap_bytes: int = 64 * 1024 * 1024
    max_source_octets: int = 4 * 1024 * 1024
    max_syntax_nesting: int = 64
    max_emitted_instructions: int = 100_000

    def __post_init__(self) -> None:
        for field in fields(self):
            bits = 32 if field.name == "max_syntax_nesting" else 64
            _validate(
                getattr(self, field.name), field.name, bits=bits, cumulative=False
            )

    def to_abi(self) -> dict[str, int]:
        return asdict(self)


@dataclass(frozen=True)
class SericiteLimits:
    max_work: int | None = 1_000_000
    max_live_heap_bytes: int = 64 * 1024 * 1024
    max_allocation_bytes: int | None = None
    max_heap_objects: int = 1_000_000
    max_integer_bits: int = 4096
    max_text_codepoints: int = 1024 * 1024
    max_sequence_length: int = 1_000_000
    max_mapping_entries: int = 1_000_000
    max_output_octets: int | None = 1024 * 1024
    max_nesting_depth: int = 64
    max_live_descendants: int = 1024
    max_frames: int = 100
    max_workspace_files: int = 1000
    max_workspace_file_octets: int = 1024 * 1024
    max_workspace_octets: int = 64 * 1024 * 1024

    def __post_init__(self) -> None:
        cumulative = {"max_work", "max_allocation_bytes", "max_output_octets"}
        uint32 = {"max_integer_bits", "max_nesting_depth", "max_frames"}
        for field in fields(self):
            _validate(
                getattr(self, field.name),
                field.name,
                bits=32 if field.name in uint32 else 64,
                cumulative=field.name in cumulative,
            )

    def to_abi(self) -> dict[str, int | None]:
        return asdict(self)
