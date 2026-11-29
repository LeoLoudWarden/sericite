import argparse
import sys
from collections.abc import Sequence

from .. import __version__
from ._hostio import _write_stdout


class _ArgumentParser(argparse.ArgumentParser):
    def _print_message(self, message, file=None):
        if message and file is sys.stdout:
            _write_stdout(message)
        else:
            super()._print_message(message, file)


def _parser() -> argparse.ArgumentParser:
    parser = _ArgumentParser(
        prog="sericite",
        allow_abbrev=False,
        description="Sericite language runtime (Sericite-PY reference implementation)",
        epilog=(
            "examples:\n"
            "  sericite\n"
            "  sericite app.sericite first second\n"
            "  sericite -c 'print(argv)' first second\n"
            "  sericite --addons addons.py app.sericite"
        ),
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    parser.add_argument(
        "--version", action="version", version=f"%(prog)s {__version__}"
    )
    parser.add_argument(
        "-c", "--command", help="execute SOURCE as a Sericite command", metavar="SOURCE"
    )
    addon_group = parser.add_mutually_exclusive_group()
    addon_group.add_argument(
        "--addons",
        metavar="FILE",
        help="trusted Python file defining configure() for the root VM",
    )
    addon_group.add_argument(
        "--no-addon",
        action="store_true",
        help="disable automatic and explicit Python addon configuration",
    )
    parser.add_argument(
        "--include-files",
        action="append",
        default=[],
        metavar="PATTERN",
        help="include project files matching PATTERN in the root VFS; repeatable",
    )
    parser.add_argument(
        "--exclude-files",
        action="append",
        default=[],
        metavar="PATTERN",
        help="exclude project files matching PATTERN from the root VFS; repeatable",
    )
    parser.add_argument(
        "items",
        nargs=argparse.REMAINDER,
        metavar="SOURCE_FILE [ARG ...]",
        help="source file and script arguments; omit SOURCE_FILE for the REPL",
    )
    return parser


def _parse_args(argv: Sequence[str] | None) -> argparse.Namespace:
    values = list(sys.argv[1:] if argv is None else argv)
    cli_args: list[str] = []
    index = 0
    while index < len(values):
        value = values[index]
        if value == "--":
            items = values[index + 1 :]
            break
        if value in {"-c", "--command"}:
            cli_args.extend(values[index : index + 2])
            items = values[index + 2 :]
            break
        if value.startswith("--command=") or (
            value.startswith("-c") and not value.startswith("--") and len(value) > 2
        ):
            cli_args.append(value)
            items = values[index + 1 :]
            break
        if value in {"--addons", "--include-files", "--exclude-files"}:
            cli_args.extend(values[index : index + 2])
            index += 2
            continue
        if value == "-" or not value.startswith("-"):
            items = values[index:]
            break
        cli_args.append(value)
        index += 1
    else:
        items = []
    args = _parser().parse_args(cli_args)
    args.items = items
    if (args.include_files or args.exclude_files) and (
        args.command is not None or not items or items[0] == "-"
    ):
        _parser().error(
            "--include-files and --exclude-files require a source file entry"
        )
    return args
