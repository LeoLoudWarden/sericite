__version__ = "0.24.0a0"

__all__ = [
    "CompileLimits",
    "SericiteEngine",
    "SericiteError",
    "SericiteEvent",
    "SericiteLimits",
    "SericiteObservation",
    "SessionView",
    "VMHandle",
    "__version__",
]


def __getattr__(name: str) -> object:
    if name in {"SericiteEngine", "SessionView", "VMHandle"}:
        from ._api import SericiteEngine, SessionView, VMHandle

        return {
            "SericiteEngine": SericiteEngine,
            "SessionView": SessionView,
            "VMHandle": VMHandle,
        }[name]
    if name in {"CompileLimits", "SericiteLimits"}:
        from ._limits import CompileLimits, SericiteLimits

        return {"CompileLimits": CompileLimits, "SericiteLimits": SericiteLimits}[name]
    if name in {"SericiteEvent", "SericiteObservation"}:
        from ._observation import SericiteEvent, SericiteObservation

        return {
            "SericiteEvent": SericiteEvent,
            "SericiteObservation": SericiteObservation,
        }[name]
    if name == "SericiteError":
        from ._errors import SericiteError

        return SericiteError
    raise AttributeError(f"module {__name__!r} has no attribute {name!r}")
