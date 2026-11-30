import { writeSync } from "node:fs";
import { isMainThread } from "node:worker_threads";
import type { CliEventWriter } from "./cli.js";

let sleepCell: Int32Array | undefined;

/**
 * Write all of `line` to file descriptor `fd` synchronously. A failure — a
 * closed reader (`EPIPE`) included — throws from the call itself, so the
 * emitter records it before the command picks its exit code; a stream write
 * would report it later, on an event, after `exitCode` had already answered.
 * A non-blocking descriptor that is momentarily full (`EAGAIN`) is retried.
 */
function writeFdSync(fd: number, line: string | Uint8Array): void {
  const bytes = typeof line === "string" ? Buffer.from(line, "utf8") : line;
  let offset = 0;
  while (offset < bytes.length) {
    try {
      const written = writeSync(fd, bytes, offset, bytes.length - offset);
      if (written === 0) throw new Error("descriptor write made no progress");
      offset += written;
    } catch (error) {
      const code = (error as NodeJS.ErrnoException).code;
      if (code === "EINTR") continue;
      if (code !== "EAGAIN" && code !== "EWOULDBLOCK") throw error;
      if (typeof SharedArrayBuffer === "undefined") throw error;
      sleepCell ??= new Int32Array(new SharedArrayBuffer(4));
      Atomics.wait(sleepCell, 0, 0, 1);
    }
  }
}

// Worker stdio is forwarded through its own streams. Its raw fd numbers
// belong to the parent process, bypassing that forwarding.
export const processStdoutWriter: CliEventWriter = isMainThread
  ? (line) => writeFdSync(1, line)
  : (line) => { process.stdout.write(line); };

export const processStderrWriter: CliEventWriter = isMainThread
  ? (line) => writeFdSync(2, line) // stderr-sink: CliEmitter diagnostic channel
  : (line) => { process.stderr.write(line); }; // stderr-sink: CliEmitter diagnostic channel
