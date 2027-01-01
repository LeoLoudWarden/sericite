from collections.abc import Sequence

from .._api import SericiteEngine, VMHandle
from .._errors import SericiteError
from ._diagnostics import _format_error
from ._hostio import (
    _configure_stdio,
    _read_stdin,
    _StdoutClosed,
    _write_stderr,
    _write_stdout,
)
from ._options import _parse_args
from ._project import _load_project, _ProjectError
from ._repl import _repl
from ._sources import _SourceCatalog
from ._startup import _CliError, _load_addons, _load_source, _resolve_addons_path


def _run_root(root: VMHandle, sources: _SourceCatalog) -> bool:
    try:
        root.run()
    except SericiteError as exc:
        _write_stderr(_format_error(exc, sources) + "\n")
        return False
    return True


def main(argv: Sequence[str] | None = None) -> int:
    try:
        return _main(argv)
    except _StdoutClosed:
        return 0


def _main(argv: Sequence[str] | None) -> int:
    _configure_stdio()
    args = _parse_args(argv)
    items = args.items
    interactive = args.command is None and not items
    if args.command is not None:
        source_name = None
        script_argv = ["-c", *items]
    elif interactive:
        source_name = None
        script_argv = []
    else:
        source_name = items[0]
        script_argv = items

    engine = SericiteEngine()
    try:
        source = _load_source(args, source_name, interactive=interactive)
        project_files = (
            _load_project(
                source_name,
                source.text,
                include_patterns=args.include_files,
                exclude_patterns=args.exclude_files,
            )
            if source_name is not None and source_name != "-"
            else {}
        )
        addons_path = _resolve_addons_path(args, source_name)
        config = (
            _load_addons(addons_path, engine._module.create_host().is_valid_addon_name)
            if addons_path
            else {}
        )
    except (_CliError, _ProjectError) as exc:
        _write_stderr(f"sericite: {exc}\n")
        return 1

    files = dict(project_files)
    files.update(config.get("files") or {})
    sources = _SourceCatalog()
    try:
        root = engine.create_root(
            source.text,
            input_provider=_read_stdin,
            limits=config.get("limits"),
            addons=config.get("addons"),
            output_writer=_write_stdout,
            buffer_output=False,
            argv=script_argv,
            files=files,
        )
    except SericiteError as exc:
        sources.register(exc._source_id, source)
        _write_stderr(_format_error(exc, sources) + "\n")
        return 1

    sources.register(root._source_id, source)
    if not _run_root(root, sources):
        return 1
    if interactive:
        return _repl(root, sources)
    return 0
