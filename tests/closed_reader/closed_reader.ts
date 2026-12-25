// TypeScript closed-reader probe, run by tests/closed_reader_e2e.sh.
//
// Without an argument it writes a large raw payload to the process stdout, then
// finishes with an error event and the intended exit code 3. With `diagnostics`
// it sends progress to stderr first, then one data event to stdout, then the
// same ending.
import { CliEmitter, jsonError } from "../../typescript/src/index.js";

const emitter = CliEmitter.fromOutputTo("split", "json");
if (process.argv[2] === "diagnostics") {
  emitter.emitProgress("one");
  emitter.emitProgress("two");
  emitter.emitData("kept");
} else {
  try {
    emitter.writeRaw(new Uint8Array(2 * 1024 * 1024).fill(0x78));
  } catch {
    // Recorded by the emitter; exitCode settles it.
  }
}
process.exitCode = emitter.finish(jsonError("probe", "intended failure").build(), 3);
