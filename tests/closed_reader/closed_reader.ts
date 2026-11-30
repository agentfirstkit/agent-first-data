// TypeScript closed-reader probe: write a large raw payload to the process
// stdout, then finish with an error event and the intended exit code 3.
//
// tests/closed_reader_e2e.sh pipes it into `head -c 10` and expects exit 0: a
// reader that stopped reading is not a failure of the command.
import { CliEmitter, jsonError } from "../../typescript/src/index.js";

const emitter = CliEmitter.fromOutputTo("split", "json");
try {
  emitter.writeRaw(new Uint8Array(2 * 1024 * 1024).fill(0x78));
} catch {
  // Recorded by the emitter; exitCode settles it.
}
process.exitCode = emitter.finish(jsonError("probe", "intended failure").build(), 3);
