"""Python closed-reader probe, run by tests/closed_reader_e2e.sh.

Without an argument it writes a large raw payload to the process stdout, then
finishes with an error event and the intended exit code 3. With ``diagnostics``
it sends progress to stderr first, then one data event to stdout, then the same
ending.
"""

import contextlib
import sys

from agent_first_data import CliEmitter, OutputFormat, OutputTo, json_error

emitter = CliEmitter.from_output_to(OutputTo.SPLIT, OutputFormat.JSON)
if sys.argv[1:] == ["diagnostics"]:
    emitter.emit_progress("one")
    emitter.emit_progress("two")
    emitter.emit_data("kept")
else:
    with contextlib.suppress(Exception):
        emitter.write_raw(b"x" * (2 * 1024 * 1024))
sys.exit(emitter.finish(json_error("probe", "intended failure").build(), 3))
