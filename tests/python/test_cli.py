from __future__ import annotations

import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from sericite import SericiteEngine, SericiteError, __version__
from sericite.cli._sources import _CombinedSource, _SourceCatalog

PROJECT_ROOT = Path(__file__).resolve().parent.parent.parent


class CliTests(unittest.TestCase):
    def run_cli(
        self, *args: object, stdin: str = "", cwd: Path = PROJECT_ROOT
    ) -> subprocess.CompletedProcess:
        return subprocess.run(
            [
                sys.executable,
                "-X",
                "utf8",
                "-m",
                "sericite",
                *(str(arg) for arg in args),
            ],
            input=stdin,
            capture_output=True,
            text=True,
            encoding="utf-8",
            cwd=cwd,
            timeout=30,
            check=False,
        )

    def run_cli_bytes(
        self, *args: object, stdin: bytes = b"", env: dict[str, str] | None = None
    ) -> subprocess.CompletedProcess:
        return subprocess.run(
            [sys.executable, "-m", "sericite", *(str(arg) for arg in args)],
            input=stdin,
            capture_output=True,
            cwd=PROJECT_ROOT,
            env=env,
            timeout=30,
            check=False,
        )

    def write(self, directory: Path, name: str, text: str) -> Path:
        path = directory / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        return path

    def test_help_version_and_invalid_options(self):
        result = self.run_cli("--version")
        self.assertEqual(result.returncode, 0)
        self.assertEqual(result.stdout, f"sericite {__version__}\n")
        result = self.run_cli("--help")
        self.assertEqual(result.returncode, 0)
        self.assertIn("--include-files", result.stdout)
        result = self.run_cli("--include", "main.sericite")
        self.assertEqual(result.returncode, 2)
        self.assertIn("unrecognized arguments: --include", result.stderr)

    def test_command_stdin_and_script_argv(self):
        result = self.run_cli("-c", "print(argv)", "first", "second")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "['-c', 'first', 'second']\n")
        result = self.run_cli(
            "-c", "name = input()\nprint('hello', name)", stdin="world\n"
        )
        self.assertEqual(result.stdout, "hello world\n")
        result = self.run_cli("-", stdin="print('from stdin')\n")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "from stdin\n")

    def test_crlf_bom_sources_and_data_bytes_are_preserved(self):
        with tempfile.TemporaryDirectory(dir=PROJECT_ROOT) as tmp:
            directory = Path(tmp)
            (directory / "util.sericite").write_bytes(b"value = 1\r\n")
            main = directory / "main.sericite"
            main.write_bytes(
                b"\xef\xbb\xbfimport util\r\nprint(read_file('/data.txt'), end='')\r\n"
            )
            data = b"\xef\xbb\xbfa\r\nb\rc\n"
            (directory / "data.txt").write_bytes(data)
            result = self.run_cli_bytes("--include-files", "data.txt", main)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, data)
        self.assertEqual(result.stderr, b"")

    def test_stdin_source_uses_utf8_even_with_legacy_data_override(self):
        environment = dict(os.environ, PYTHONIOENCODING="cp936")
        result = self.run_cli_bytes(
            "-", stdin="print('绢')\n".encode(), env=environment
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "绢\n".encode("gbk"))

        invalid = self.run_cli_bytes(
            "-", stdin="print('绢')\n".encode("gbk"), env=environment
        )
        self.assertEqual(invalid.returncode, 1)
        self.assertIn(b"unable to read source", invalid.stderr)

    def test_legacy_stdout_override_has_a_controlled_encoding_error(self):
        result = self.run_cli_bytes(
            "-c",
            "print('🙂')",
            env=dict(os.environ, PYTHONIOENCODING="cp936"),
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn(b"conversion_error", result.stderr)
        self.assertNotIn(b"UnicodeEncodeError", result.stderr)

    def test_explicit_pipe_encoding_preserves_lf_with_translating_stream(self):
        program = (
            "import sys\n"
            "sys.stdout.reconfigure(newline='\\r\\n')\n"
            "from sericite.cli import main\n"
            "raise SystemExit(main(['-c', 'print(42)']))\n"
        )
        result = subprocess.run(
            [sys.executable, "-c", program],
            capture_output=True,
            cwd=PROJECT_ROOT,
            env=dict(os.environ, PYTHONIOENCODING="utf-8"),
            timeout=30,
            check=False,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, b"42\n")

    def test_stdin_eof_is_catchable(self):
        result = self.run_cli(
            "-c",
            "lines = []\nwhile True:\n    try:\n        lines.append(input())\n    except input_error:\n        break\nprint(lines)",
            stdin="a\nb\n",
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "['a', 'b']\n")

    def test_stdin_accepts_universal_newlines(self):
        result = self.run_cli_bytes(
            "-c",
            "lines = []\nwhile True:\n    try:\n        lines.append(input())\n    except input_error:\n        break\nprint(lines)",
            stdin=b"a\rb\r\nc\n",
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, b"['a', 'b', 'c']\n")
        self.assertEqual(result.stderr, b"")

    def test_undecodable_stdin_is_a_catchable_input_error(self):
        result = subprocess.run(
            [
                sys.executable,
                "-X",
                "utf8",
                "-m",
                "sericite",
                "-c",
                "try:\n    input()\nexcept input_error:\n    print('caught')\nprint('survive')",
            ],
            input=b"\xff\n",
            capture_output=True,
            cwd=PROJECT_ROOT,
            env=dict(os.environ, PYTHONIOENCODING="utf-8:strict"),
            timeout=30,
            check=False,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, b"caught\nsurvive\n")
        self.assertEqual(result.stderr, b"")

    def test_closed_stdout_pipe_exits_quietly(self):
        process = subprocess.Popen(
            [
                sys.executable,
                "-m",
                "sericite",
                "-c",
                "for i in range(10000):\n    print(i)",
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            cwd=PROJECT_ROOT,
        )
        assert process.stdout is not None
        assert process.stderr is not None
        self.assertEqual(process.stdout.readline(), b"0\n")
        process.stdout.close()
        stderr = process.stderr.read()
        process.stderr.close()
        self.assertEqual(process.wait(timeout=30), 0, stderr)
        self.assertEqual(stderr, b"")

    def test_file_imports_packages_and_only_copies_reachable_sources(self):
        with tempfile.TemporaryDirectory(dir=PROJECT_ROOT) as tmp:
            directory = Path(tmp)
            self.write(directory, "pkg/__init__.sericite", "from . import base\n")
            self.write(directory, "pkg/base.sericite", "value = 40\n")
            self.write(
                directory,
                "pkg/mod.sericite",
                "from .base import value\nresult = value + 2\n",
            )
            self.write(directory, "unrelated.sericite", "value = 'hidden'\n")
            main = self.write(
                directory,
                "main.sericite",
                "from pkg.mod import result\nprint(result)\nprint(path_exists('/unrelated.sericite'))\n",
            )
            result = self.run_cli(main)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "42\nFalse\n")

    def test_import_cache_and_static_discovery_in_inactive_blocks(self):
        with tempfile.TemporaryDirectory(dir=PROJECT_ROOT) as tmp:
            directory = Path(tmp)
            self.write(directory, "util.sericite", "order = []\n")
            self.write(
                directory, "first.sericite", "import util\nutil.order.append('first')\n"
            )
            main = self.write(
                directory,
                "main.sericite",
                "if False:\n    import first\nimport first\nimport first\nimport util\nprint(util.order)\n",
            )
            result = self.run_cli(main)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "['first']\n")

    def test_include_exclude_and_addons_file_override(self):
        with tempfile.TemporaryDirectory(dir=PROJECT_ROOT) as tmp:
            directory = Path(tmp)
            self.write(directory, "assets/root.txt", "project")
            self.write(directory, "assets/private/secret.txt", "secret")
            self.write(directory, "util.sericite", "value = 21\n")
            self.write(directory, "extra.sericite", "import util\nvalue = util.value\n")
            self.write(
                directory,
                "__addon__.py",
                "def configure():\n    return {'files': {'/assets/root.txt': 'configured'}}\n",
            )
            main = self.write(
                directory,
                "main.sericite",
                "print(read_file('/assets/root.txt'))\nprint(path_exists('/assets/private/secret.txt'))\nprint(path_exists('/extra.sericite'), path_exists('/util.sericite'))\n",
            )
            result = self.run_cli(
                "--include-files",
                "assets/**",
                "--include-files",
                "extra.sericite",
                "--exclude-files",
                "assets/private/**",
                main,
            )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "configured\nFalse\nTrue True\n")

    def test_include_filter_errors(self):
        with tempfile.TemporaryDirectory(dir=PROJECT_ROOT) as tmp:
            directory = Path(tmp)
            main = self.write(directory, "main.sericite", "pass\n")
            for pattern in ("missing/**", "../outside.txt", "/absolute.txt"):
                with self.subTest(pattern=pattern):
                    result = self.run_cli("--include-files", pattern, main)
                    self.assertEqual(result.returncode, 1)
                    self.assertIn("sericite:", result.stderr)
            result = self.run_cli("--include-files", "*.txt", "-c", "pass")
            self.assertEqual(result.returncode, 2)

    def test_static_module_with_invalid_utf8_is_an_encoding_error(self):
        with tempfile.TemporaryDirectory(dir=PROJECT_ROOT) as tmp:
            directory = Path(tmp)
            main = self.write(directory, "main.sericite", "import broken\n")
            (directory / "broken.sericite").write_bytes(b"\xff")
            result = self.run_cli_bytes(main)
        self.assertEqual(result.returncode, 1)
        self.assertIn(b"unable to decode project module", result.stderr)
        self.assertNotIn(b"module 'broken' not found", result.stderr)

    def test_addons_callbacks_limits_and_files(self):
        with tempfile.TemporaryDirectory(dir=PROJECT_ROOT) as tmp:
            directory = Path(tmp)
            addons = self.write(
                directory,
                "addons.py",
                "from sericite import SericiteLimits\n"
                "def configure():\n"
                "    return {'addons': {'double': lambda x: x * 2}, "
                "'files': {'/value.txt': '42'}, "
                "'limits': SericiteLimits(max_work=100000)}\n",
            )
            result = self.run_cli(
                "--addons",
                addons,
                "-c",
                "from __addon__ import double\nprint(double(21))\nprint(read_file('/value.txt'))",
            )
            disabled = self.run_cli("--no-addon", "--addons", addons, "-c", "pass")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "42\n42\n")
        self.assertEqual(disabled.returncode, 2)

    def test_default_addons_and_snapshot_precede_configuration(self):
        with tempfile.TemporaryDirectory(dir=PROJECT_ROOT) as tmp:
            directory = Path(tmp)
            self.write(directory, "util.sericite", "value = 1\n")
            self.write(
                directory,
                "__addon__.py",
                "from pathlib import Path\n"
                "Path(__file__).with_name('util.sericite').write_text('value = 2\\n')\n"
                "def configure():\n    return {}\n",
            )
            main = self.write(
                directory, "main.sericite", "import util\nprint(util.value)\n"
            )
            result = self.run_cli(main)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "1\n")

    def test_runtime_diagnostics_map_root_and_imported_frames(self):
        with tempfile.TemporaryDirectory(dir=PROJECT_ROOT) as tmp:
            directory = Path(tmp)
            self.write(
                directory,
                "runtime.sericite",
                "def inner():\n    return missing\n\ndef outer():\n    return inner()\n",
            )
            main = self.write(
                directory, "main.sericite", "from runtime import outer\nouter()\n"
            )
            result = self.run_cli(main)
            main_name = str(main)
        self.assertEqual(result.returncode, 1)
        self.assertEqual(
            result.stderr,
            "/runtime.sericite:2: name_error: undefined global name at runtime\n"
            "Traceback (most recent call last):\n"
            f'  File "{main_name}", line 2, in <module>\n'
            '  File "/runtime.sericite", line 5, in outer\n'
            '  File "/runtime.sericite", line 2, in inner\n',
        )

    def test_nested_compile_diagnostic_keeps_child_source_identity(self):
        with tempfile.TemporaryDirectory(dir=PROJECT_ROOT) as tmp:
            main = self.write(
                Path(tmp),
                "misloc.sericite",
                "alpha = 'first parent line'\n"
                "beta = 'second parent line'\n"
                'child = VM("def broken(\\n")\n',
            )
            result = self.run_cli(main)
            main_name = str(main)
        self.assertEqual(result.returncode, 1)
        self.assertEqual(
            result.stderr,
            "<sericite>:2:1: syntax_error: expected a parameter name\n"
            "Traceback (most recent call last):\n"
            f'  File "{main_name}", line 3, in <module>\n',
        )

    def test_nested_runtime_diagnostic_uses_original_child_trace(self):
        with tempfile.TemporaryDirectory(dir=PROJECT_ROOT) as tmp:
            main = self.write(
                Path(tmp),
                "child_runtime.sericite",
                "first = 'parent line'\n"
                "child = VM(\"def inner():\\n    raise 'child'\\ninner()\")\n"
                "child.run()\n",
            )
            result = self.run_cli(main)
        self.assertEqual(result.returncode, 1)
        self.assertEqual(
            result.stderr,
            "<sericite>:2: raise_error: child\n"
            "Traceback (most recent call last):\n"
            '  File "<sericite>", line 3, in <module>\n'
            '  File "<sericite>", line 2, in inner\n',
        )

    def test_source_catalog_distinguishes_exec_history_with_same_filename(self):
        root_source = _CombinedSource(
            [("root input", "def old():\n    return 1 / 0\n")]
        )
        root = SericiteEngine().create_root(root_source.text)
        sources = _SourceCatalog()
        sources.register(root._source_id, root_source)
        root.run()
        previous_source = root._source_id
        new_source = _CombinedSource([("new input", "old()\n")])
        try:
            root.exec(new_source.text)
        except SericiteError as error:
            self.assertNotEqual(root._source_id, previous_source)
            sources.register(root._source_id, new_source)
            self.assertEqual(
                sources.location(error._source_id, error.filename, error.line),
                ("root input", 2),
            )
            self.assertEqual(
                [
                    sources.location(
                        frame["source_id"], frame["filename"], frame["line"]
                    )
                    for frame in error._diagnostic_frames
                ],
                [("new input", 1), ("root input", 2)],
            )
        else:
            self.fail("old() did not raise")
        finally:
            root.dispose()

    def test_import_syntax_diagnostics_use_module_location(self):
        with tempfile.TemporaryDirectory(dir=PROJECT_ROOT) as tmp:
            directory = Path(tmp)
            self.write(directory, "util.sericite", "\n\nif True print(1)\n")
            main = self.write(directory, "main.sericite", "\nimport util\n")
            result = self.run_cli(main)
            main_name = str(main)
        self.assertEqual(result.returncode, 1)
        self.assertEqual(
            result.stderr,
            "/util.sericite:3:9: syntax_error: expected ':' after a block header\n"
            "Traceback (most recent call last):\n"
            f'  File "{main_name}", line 2, in <module>\n',
        )

    def test_entry_syntax_diagnostics_include_location_without_traceback(self):
        with tempfile.TemporaryDirectory(dir=PROJECT_ROOT) as tmp:
            main = self.write(Path(tmp), "main.sericite", "\n\nif True print(1)\n")
            result = self.run_cli(main)
            main_name = str(main)
        self.assertEqual(result.returncode, 1)
        self.assertEqual(
            result.stderr,
            f"{main_name}:3:9: syntax_error: expected ':' after a block header\n",
        )

    def test_repl_dedent_executes_block_and_following_statement(self):
        result = self.run_cli(stdin="if True:\n    print('inside')\nprint('after')\n")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, ">>> ... ... inside\nafter\n>>> ")
        self.assertEqual(result.stderr, "")

    def test_repl_eof_executes_complete_buffered_block(self):
        result = self.run_cli(stdin="if True:\n    print('inside')\n")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, ">>> ... ... inside\n>>> ")
        self.assertEqual(result.stderr, "")

    def test_repl_eof_reports_incomplete_buffer_and_exits_zero(self):
        for source in ("if True:\n", "values = (1,\n", "value = '''open\n"):
            with self.subTest(source=source):
                result = self.run_cli(stdin=source)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn("<stdin>:", result.stderr)
                self.assertIn("syntax_error:", result.stderr)
                self.assertNotIn("Traceback (most recent call last)", result.stderr)

    def test_repl_echoes_expressions_preserves_state_and_recovers(self):
        result = self.run_cli(
            stdin=(
                "x = 40\nx + 2\n'hello'\nNone\nargv\n"
                "def inc(value):\n    return value + 1\n\ninc(41)\n"
                "1 / 0\nx\n"
            )
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            result.stdout,
            ">>> >>> 42\n>>> 'hello'\n>>> >>> []\n>>> ... ... >>> 42\n>>> >>> 40\n>>> ",
        )
        self.assertIn("<stdin>:1: zero_division", result.stderr)

    def test_repl_accepts_universal_newline_input(self):
        for newline in (b"\n", b"\r", b"\r\n"):
            with self.subTest(newline=newline):
                result = self.run_cli_bytes(
                    stdin=(
                        b"x = 1"
                        + newline
                        + b"x + 2"
                        + newline
                        + b"1 + 2"
                        + newline
                        + b"3 + 4"
                        + newline
                        + b"def one():"
                        + newline
                        + b"    return 1"
                        + newline
                        + newline
                        + b"one()"
                        + newline
                    )
                )
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(
                    result.stdout,
                    b">>> >>> 3\n>>> 3\n>>> 7\n>>> ... ... >>> 1\n>>> ",
                )
                self.assertEqual(result.stderr, b"")

    def test_repl_executes_multiline_schema(self):
        result = self.run_cli(
            stdin="schema Point via make_point:\n    value: int\n\npoint = make_point(7)\npoint.value\n"
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, ">>> ... ... >>> >>> 7\n>>> ")
        self.assertEqual(result.stderr, "")

    def test_repl_block_headers_allow_trailing_comments(self):
        result = self.run_cli(
            stdin=(
                "def f():  # say hi\n    return 42\n\nprint(f())\n"
                "if True: # comment\n    print('yes')\n\n"
            )
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            result.stdout,
            ">>> ... ... >>> 42\n>>> ... ... yes\n>>> ",
        )
        self.assertEqual(result.stderr, "")

    def test_repl_waits_for_complete_try_clauses_and_preserves_state(self):
        result = self.run_cli(
            stdin=(
                "events = []\n"
                "try:\n"
                "    1 / 0\n"
                "except zero_division:\n"
                "    events.append('except')\n"
                "\n"
                "try:\n"
                "    events.append('try')\n"
                "finally:\n"
                "    events.append('finally')\n"
                "\n"
                "try:\n"
                "    1 / 0\n"
                "except conversion_error:\n"
                "    events.append('wrong')\n"
                "except zero_division:\n"
                "    events.append('multi-except')\n"
                "\n"
                "events\n"
            )
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            result.stdout,
            (
                ">>> >>> "
                "... ... ... ... >>> "
                "... ... ... ... >>> "
                "... ... ... ... ... ... >>> "
                "['except', 'try', 'finally', 'multi-except']\n>>> "
            ),
        )
        self.assertEqual(result.stderr, "")

    def test_repl_executes_try_nested_in_function(self):
        result = self.run_cli(
            stdin=(
                "events = []\n"
                "def run():\n"
                "    try:\n"
                "        1 / 0\n"
                "    except zero_division:\n"
                "        events.append('caught')\n"
                "        return 'done'\n"
                "    finally:\n"
                "        events.append('finally')\n"
                "\n"
                "run()\n"
                "events\n"
            )
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            result.stdout,
            (
                ">>> >>> "
                "... ... ... ... ... ... ... ... >>> "
                "'done'\n>>> ['caught', 'finally']\n>>> "
            ),
        )
        self.assertEqual(result.stderr, "")

    def test_repl_analysis_failure_is_controlled(self):
        result = self.run_cli(stdin="x" * (64 * 1024 + 1))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("compile_resource_exhausted", result.stderr)
        self.assertNotIn("Traceback (most recent call last)", result.stderr)

    def test_repl_input_shares_stdin(self):
        result = self.run_cli(stdin="name = input()\nworld\nname\n")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, ">>> >>> 'world'\n>>> ")

    def test_repl_addons_files_and_import(self):
        with tempfile.TemporaryDirectory(dir=PROJECT_ROOT) as tmp:
            directory = Path(tmp)
            addons = self.write(
                directory,
                "addons.py",
                "def configure():\n    return {'files': {'/util.sericite': 'value = 42\\n'}}\n",
            )
            result = self.run_cli("--addons", addons, stdin="import util\nutil.value\n")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, ">>> >>> 42\n>>> ")

    def test_invalid_addon_name_reports_configuration_before_entry_compilation(self):
        with tempfile.TemporaryDirectory(dir=PROJECT_ROOT) as tmp:
            directory = Path(tmp)
            self.write(
                directory,
                "__addon__.py",
                "def configure():\n    return {'addons': {'bad-name': lambda: None}}\n",
            )
            main = self.write(directory, "main.sericite", "if True print(1)\n")
            result = self.run_cli(main)
        self.assertEqual(result.returncode, 1)
        self.assertEqual(
            result.stderr,
            f"sericite: addons '{directory / '__addon__.py'}': invalid addon name 'bad-name'\n",
        )
        self.assertNotIn("expected ':'", result.stderr)

    def test_unicode_addon_name_is_accepted(self):
        with tempfile.TemporaryDirectory(dir=PROJECT_ROOT) as tmp:
            directory = Path(tmp)
            self.write(
                directory,
                "__addon__.py",
                "def configure():\n    return {'addons': {'加倍': lambda value: value * 2}}\n",
            )
            main = self.write(
                directory,
                "main.sericite",
                "from __addon__ import 加倍\nprint(加倍(21))\n",
            )
            result = self.run_cli(main)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "42\n")

    def test_addon_files_override_vfs_entry_but_not_current_execution(self):
        with tempfile.TemporaryDirectory(dir=PROJECT_ROOT) as tmp:
            directory = Path(tmp)
            self.write(
                directory,
                "__addon__.py",
                "def configure():\n    return {'files': {'/main.sericite': \"print('addon entry')\\n\"}}\n",
            )
            main = self.write(
                directory,
                "main.sericite",
                "print('disk entry')\nprint(read_file('/main.sericite'), end='')\n",
            )
            result = self.run_cli(main)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "disk entry\nprint('addon entry')\n")


if __name__ == "__main__":
    unittest.main()
