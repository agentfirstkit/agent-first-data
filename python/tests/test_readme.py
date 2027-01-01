"""The examples in the guide are run as they are printed."""

import json
import os
import pathlib
import re
import subprocess
import sys

PACKAGE = pathlib.Path(__file__).resolve().parents[1]
GUIDE = PACKAGE / "README.md"
EXAMPLES = re.findall(
    r"^```python\n(.*?)^```",
    GUIDE.read_text(encoding="utf-8"),
    re.DOTALL | re.MULTILINE,
)


def run(example, *args):
    return subprocess.run(
        [sys.executable, "-c", example, *args],
        cwd=PACKAGE,
        env={**os.environ, "PYTHONPATH": str(PACKAGE)},
        capture_output=True,
        check=False,
        encoding="utf-8",
    )


def test_the_first_example_redacts():
    ran = run(EXAMPLES[0])
    assert (ran.returncode, ran.stderr) == (0, "")
    assert json.loads(ran.stdout.splitlines()[0])["result"]["api_key_secret"] == "***"


def test_the_command_example_reports_every_outcome():
    done = run(EXAMPLES[1], str(GUIDE))
    assert (done.returncode, done.stderr) == (0, "")
    assert json.loads(done.stdout)["result"]["line_count"] == GUIDE.read_bytes().count(
        b"\n"
    )
    for args, code, exit_code in [
        ([], "cli_error", 1),
        (["absent"], "file_unreadable", 1),
    ]:
        failed = run(EXAMPLES[1], *args)
        assert (failed.returncode, failed.stdout) == (exit_code, "")
        assert json.loads(failed.stderr)["error"]["code"] == code
