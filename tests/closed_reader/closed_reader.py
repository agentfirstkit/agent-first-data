"""Python closed-reader probe: write a large raw payload to the process stdout,
then finish with an error event and the intended exit code 3.

tests/closed_reader_e2e.sh pipes it into `head -c 10` and expects exit 0: a
reader that stopped reading is not a failure of the command.
"""

import contextlib
import sys

from agent_first_data import CliEmitter, OutputFormat, OutputTo, json_error

emitter = CliEmitter.from_output_to(OutputTo.SPLIT, OutputFormat.JSON)
with contextlib.suppress(Exception):
    emitter.write_raw(b"x" * (2 * 1024 * 1024))
sys.exit(emitter.finish(json_error("probe", "intended failure").build(), 3))
