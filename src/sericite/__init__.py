__version__ = "0.29.1"

__all__ = [
    "CompileLimits",
    "SericiteEngine",
    "SericiteError",
    "SericiteEvent",
    "SericiteFrame",
    "SericiteLimits",
    "SericiteObservation",
    "SessionView",
    "VFSHandle",
    "VMHandle",
    "__version__",
]


def __getattr__(name: str) -> object:
    if name in {"SericiteEngine", "SessionView", "VMHandle", "VFSHandle"}:
        from ._api import SericiteEngine, SessionView, VFSHandle, VMHandle

        return {
            "SericiteEngine": SericiteEngine,
            "SessionView": SessionView,
            "VFSHandle": VFSHandle,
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
    if name in {"SericiteError", "SericiteFrame"}:
        from ._errors import SericiteError, SericiteFrame

        return {"SericiteError": SericiteError, "SericiteFrame": SericiteFrame}[name]
    raise AttributeError(f"module {__name__!r} has no attribute {name!r}")
