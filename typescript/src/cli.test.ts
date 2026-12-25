import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";
import {
  parseOutputFormat,
  parseOutputTo,
  LogFilters,
  render,
  CliEmitter,
  jsonError,
  buildCliError,
  buildCliVersion,
  jsonLog,
  jsonProgress,
  jsonResult,
  Violation,
} from "./index.js";

// ── parseOutputFormat ─────────────────────────────────────────────────────────

describe("parseOutputFormat", () => {
  it("accepts all formats", () => {
    assert.equal(parseOutputFormat("json"), "json");
    assert.equal(parseOutputFormat("yaml"), "yaml");
    assert.equal(parseOutputFormat("plain"), "plain");
  });

  it("rejects unknown values", () => {
    assert.throws(() => parseOutputFormat("xml"));
    assert.throws(() => parseOutputFormat("JSON"));
    assert.throws(() => parseOutputFormat(""));
  });

  it("error message omits the invalid value", () => {
    const canary = "canary-output-secret";
    try {
      parseOutputFormat(canary);
      assert.fail("expected throw");
    } catch (e) {
      assert.ok(e instanceof Error);
      assert.ok(!e.message.includes(canary));
      assert.ok(e.message.includes("json"));
    }
  });
});

// ── parseOutputTo ─────────────────────────────────────────────────────────────

describe("parseOutputTo", () => {
  it("accepts all selectors", () => {
    assert.equal(parseOutputTo("split"), "split");
    assert.equal(parseOutputTo("stdout"), "stdout");
    assert.equal(parseOutputTo("stderr"), "stderr");
  });

  it("rejects unknown values", () => {
    assert.throws(() => parseOutputTo("both"));
    assert.throws(() => parseOutputTo("SPLIT"));
    assert.throws(() => parseOutputTo(""));
  });

  it("error message omits the invalid value and includes the valid choices", () => {
    const canary = "canary-output-to-secret";
    try {
      parseOutputTo(canary);
      assert.fail("expected throw");
    } catch (e) {
      assert.ok(e instanceof Error);
      assert.ok(!e.message.includes(canary));
      assert.ok(e.message.includes("split"));
      assert.ok(e.message.includes("stdout"));
      assert.ok(e.message.includes("stderr"));
    }
  });
});

// ── LogFilters ────────────────────────────────────────────────────────────────

describe("LogFilters", () => {
  it("trims and lowercases", () => {
    const lf = new LogFilters(["  Query  ", "ERROR"]);
    assert.deepEqual(Array.from(lf.values()), ["query", "error"]);
  });

  it("deduplicates", () => {
    const lf = new LogFilters(["query", "error", "Query", "query"]);
    assert.deepEqual(Array.from(lf.values()), ["query", "error"]);
  });

  it("removes empty entries", () => {
    const lf = new LogFilters(["", "query", "  "]);
    assert.deepEqual(Array.from(lf.values()), ["query"]);
  });

  it("handles empty array", () => {
    const lf = new LogFilters([]);
    assert.deepEqual(Array.from(lf.values()), []);
  });

  it("preserves order", () => {
    const lf = new LogFilters(["startup", "request", "retry"]);
    assert.deepEqual(Array.from(lf.values()), ["startup", "request", "retry"]);
  });

  it("enabled() returns false for empty filters", () => {
    const lf = new LogFilters([]);
    assert.equal(lf.enabled("query"), false);
  });

  it("enabled() returns true for the 'all' wildcard, but '*' is not special", () => {
    const lf1 = new LogFilters(["all"]);
    assert.equal(lf1.enabled("anything"), true);
    // "*" is a literal prefix now, not a wildcard.
    const lf2 = new LogFilters(["*"]);
    assert.equal(lf2.enabled("anything"), false);
    assert.equal(lf2.enabled("*special"), true);
  });

  it("enabled() checks prefix match case-insensitively", () => {
    const lf = new LogFilters(["query", "error"]);
    assert.equal(lf.enabled("QueryStarted"), true);
    assert.equal(lf.enabled("ERROR_BAD"), true);
    assert.equal(lf.enabled("debug"), false);
    assert.equal(lf.enabled("retry"), false);
  });
});

// ── buildCliError ─────────────────────────────────────────────────────────────

describe("buildCliError", () => {
  it("has required fields", () => {
    const event = buildCliError("missing --sql");
    const v = event.toJSON() as Record<string, unknown>;
    assert.equal(v["kind"], "error");
    assert.equal((v["error"] as Record<string, unknown>)["code"], "cli_error");
    assert.equal((v["error"] as Record<string, unknown>)["message"], "missing --sql");
    assert.equal((v["error"] as Record<string, unknown>)["retryable"], false);
    assert.equal(v["error_code"], undefined);
    assert.equal(v["retryable"], undefined);
    assert.equal("trace" in v, false);
  });

  it("produces valid JSONL", () => {
    const event = buildCliError("oops");
    const line = render(event.toJSON() as Record<string, unknown>, "json");
    const parsed = JSON.parse(line);
    assert.equal(parsed.kind, "error");
    assert.equal(parsed.error.code, "cli_error");
    assert.ok(!line.includes("\n"));
  });

  it("includes hint when provided", () => {
    const event = buildCliError("bad flag", "try --help");
    const v = event.toJSON() as Record<string, unknown>;
    assert.equal((v["error"] as Record<string, unknown>)["hint"], "try --help");
  });

  it("omits hint key when not provided", () => {
    const event = buildCliError("oops");
    const v = event.toJSON() as Record<string, unknown>;
    const err = v["error"] as Record<string, unknown>;
    assert.equal(err["hint"], undefined);
    assert.ok(!("hint" in err));
  });

  it("never throws on an empty message", () => {
    // L1: buildCliError must never throw. An empty message is substituted
    // with a placeholder so the internal jsonError(...).build() cannot fail.
    const event = buildCliError("");
    const v = event.toJSON() as Record<string, unknown>;
    const err = v["error"] as Record<string, unknown>;
    assert.equal(v["kind"], "error");
    assert.equal(err["code"], "cli_error");
    assert.equal(err["message"], "unspecified error");
  });
});

// ── render ────────────────────────────────────────────────────────────────────

describe("render", () => {
  it("dispatches json (raw keys, single line)", () => {
    const v = jsonResult({ size_bytes: 1024 }).build();
    const out = render(v, "json");
    assert.ok(out.includes("size_bytes"));  // json: no suffix processing
    assert.ok(!out.includes("\n"));
  });

  it("dispatches yaml (structure-preserving, raw keys)", () => {
    const v = jsonResult({ size_bytes: 1024 }).build();
    const out = render(v, "yaml");
    assert.ok(out.startsWith("---"));
    assert.ok(out.includes("size_bytes: 1024"));  // yaml: no suffix processing
    assert.ok(!out.includes("size:"));
  });

  it("dispatches plain (one line of path=JSON pairs)", () => {
    const v = jsonResult({ ok: true }).build();
    assert.equal(render(v, "plain"), 'kind="result" result.ok=true');
  });
});

// ── CliEmitter ───────────────────────────────────────────────────────────────

describe("CliEmitter", () => {
  it("writes events and tracks terminal state", () => {
    const lines: string[] = [];
    const emitter = CliEmitter.merged((line) => lines.push(String(line)), "json");
    emitter.emit(jsonLog({ level: "info", message: "startup", event: "startup" }).build());
    emitter.emit(jsonResult({ rows: 2 }).build());
    assert.equal(lines.length, 2);
    assert.ok(lines[0]!.includes('"kind":"log"'));
    assert.ok(lines[1]!.includes('"kind":"result"'));
  });

  it("frames every supported output format explicitly", () => {
    const events = [
      jsonLog({ level: "info", message: "startup", event: "startup" }).build(),
      jsonResult({ rows: 2 }).build(),
    ];
    for (const format of ["json", "plain", "yaml"] as const) {
      const lines: string[] = [];
      const emitter = CliEmitter.merged((line) => lines.push(String(line)), format);
      for (const event of events) emitter.emit(event);
      assert.equal(lines.length, 2);
      if (format === "json") {
        assert.deepEqual(lines.map((line) => JSON.parse(line).kind), ["log", "result"]);
      } else if (format === "plain") {
        assert.ok(lines[0]!.startsWith('kind="log"'));
        assert.ok(lines[1]!.startsWith('kind="result"'));
      } else {
        assert.ok(lines.every((line) => line.startsWith("---\n")));
      }
    }
  });

  it("rejects duplicate terminal events", () => {
    const emitter = CliEmitter.merged(() => undefined, "json");
    emitter.emit(jsonResult({ rows: 2 }).build());
    assert.throws(
      () => emitter.emit(jsonError("late_error", "too late").build()),
      /duplicate terminal/
    );
  });

  it("rejects non-terminal events after terminal", () => {
    const emitter = CliEmitter.merged(() => undefined, "json");
    emitter.emit(jsonResult({ rows: 2 }).build());
    assert.throws(
      () => emitter.emit(jsonProgress({ message: "working", percent: 100 }).build()),
      /after terminal/
    );
  });

  it("names the rule a refused event breaks", () => {
    const emitter = CliEmitter.merged(() => undefined, "json");
    const refused = (emit: () => void): string => {
      try {
        emit();
      } catch (error) {
        assert.ok(error instanceof Violation);
        return error.ruleId;
      }
      return "not refused";
    };
    assert.equal(refused(() => emitter.emitValidatedValue({ kind: "result" })), "payload_missing");
    emitter.emitResult(1);
    assert.equal(refused(() => emitter.emitResult(1)), "stream_duplicate_terminal");
    assert.equal(refused(() => emitter.emitData(1)), "stream_non_terminal_after_terminal");
    assert.equal(refused(() => emitter.writeRaw("x")), "stream_non_terminal_after_terminal");
  });

  it("returns writer errors", () => {
    const emitter = CliEmitter.merged(() => {
      throw new Error("closed");
    }, "json");
    assert.throws(() => emitter.emit(jsonResult({ rows: 2 }).build()), /closed/);
  });

  it("a terminal event that failed to write still ends the command", () => {
    const emitter = CliEmitter.merged(() => {
      throw new Error("retry");
    }, "json");
    const event = jsonResult({ rows: 2 }).build();
    assert.throws(() => emitter.emit(event), /retry/);
    assert.throws(() => emitter.emit(event), /duplicate terminal/);
  });

  it("split routes data and result to the output writer and the rest to diagnostics", () => {
    const out: string[] = [];
    const err: string[] = [];
    const emitter = CliEmitter.split((l) => out.push(String(l)), (l) => err.push(String(l)), "json");
    emitter.emitProgress("working");
    emitter.emitData({ id: 1 });
    emitter.emitLog("info", "note");
    emitter.emitData({ id: 2 });
    emitter.emitResult({ rows: 2 });
    const onOutput = out.map((line) => JSON.parse(line));
    assert.deepEqual(onOutput.map((event) => event.kind), ["data", "data", "result"]);
    assert.deepEqual(onOutput.slice(0, 2).map((event) => event.data), [{ id: 1 }, { id: 2 }]);
    assert.deepEqual(err.map((line) => JSON.parse(line).kind), ["progress", "log"]);
  });

  it("merged keeps data in order", () => {
    const lines: string[] = [];
    const emitter = CliEmitter.merged((line) => lines.push(String(line)), "json");
    emitter.emitProgress("working");
    emitter.emitData([1]);
    emitter.emitError("boom", "it broke");
    assert.deepEqual(lines.map((line) => JSON.parse(line).kind), ["progress", "data", "error"]);
  });

  it("refuses data after the terminal event", () => {
    const lines: string[] = [];
    const emitter = CliEmitter.merged((line) => lines.push(String(line)), "json");
    emitter.emitResult({});
    assert.throws(() => emitter.emitData(1), /after terminal/);
    assert.equal(lines.length, 1);
  });

  it("split sends result to the output writer and diagnostics to the diagnostic writer", () => {
    const out: string[] = [];
    const err: string[] = [];
    const emitter = CliEmitter.split(
      (line) => out.push(String(line)),
      (line) => err.push(String(line)),
      "json",
    );
    emitter.emit(jsonProgress({ message: "working", percent: 50 }).build());
    emitter.emit(jsonLog({ level: "info", message: "startup", event: "startup" }).build());
    emitter.emit(jsonResult({ rows: 2 }).build());
    // result → primary (stdout) sink only
    assert.equal(out.length, 1);
    assert.ok(out[0]!.includes('"kind":"result"'));
    // progress + log → diagnostic (stderr) sink
    assert.equal(err.length, 2);
    assert.deepEqual(err.map((line) => JSON.parse(line).kind), ["progress", "log"]);
  });

  it("split routes error (not result) to the diagnostic writer", () => {
    const out: string[] = [];
    const err: string[] = [];
    const emitter = CliEmitter.split(
      (line) => out.push(String(line)),
      (line) => err.push(String(line)),
      "json",
    );
    emitter.emit(jsonError("boom", "it broke").build());
    assert.equal(out.length, 0);
    assert.equal(err.length, 1);
    assert.ok(err[0]!.includes('"kind":"error"'));
  });

  it("merged puts every event onto the single writer", () => {
    const lines: string[] = [];
    const emitter = CliEmitter.merged((line) => lines.push(String(line)), "json");
    emitter.emit(jsonProgress({ message: "working", percent: 50 }).build());
    emitter.emit(jsonLog({ level: "info", message: "startup", event: "startup" }).build());
    emitter.emit(jsonError("boom", "it broke").build());
    assert.equal(lines.length, 3);
    assert.deepEqual(lines.map((line) => JSON.parse(line).kind), ["progress", "log", "error"]);
  });

  it("finish returns the success code on a successful write", () => {
    const lines: string[] = [];
    const emitter = CliEmitter.merged((line) => lines.push(String(line)), "json");
    assert.equal(emitter.finish(jsonResult({ ok: true }).build(), 0), 0);
    assert.equal(lines.length, 1);
    assert.ok(lines[0]!.includes('"kind":"result"'));
  });

  it("finish returns the caller's success code even for an error event (exit code is the caller's)", () => {
    const lines: string[] = [];
    const emitter = CliEmitter.merged((line) => lines.push(String(line)), "json");
    assert.equal(emitter.finish(jsonError("boom", "it broke").build(), 1), 1);
    assert.ok(lines[0]!.includes('"kind":"error"'));
  });

  it("finishResult writes a result to the primary sink and returns 0", () => {
    const out: string[] = [];
    const err: string[] = [];
    const emitter = CliEmitter.split((l) => out.push(String(l)), (l) => err.push(String(l)), "json");
    assert.equal(emitter.finishResult({ rows: 3 }), 0);
    assert.equal(out.length, 1);
    assert.equal(err.length, 0);
    assert.equal(JSON.parse(out[0]!).result.rows, 3);
  });

  it("finish routes a builder-built error (with hint) to the diagnostic sink and returns the exit code", () => {
    // Errors go through the builder — the builder is the error "type" — then
    // finish(event, exitCode). No finishError shortcut.
    const out: string[] = [];
    const err: string[] = [];
    const emitter = CliEmitter.split((l) => out.push(String(l)), (l) => err.push(String(l)), "json");
    const event = jsonError("ping_failed", "no route").hint("check --host").build();
    assert.equal(emitter.finish(event, 1), 1);
    assert.equal(out.length, 0);
    assert.equal(err.length, 1);
    const parsed = JSON.parse(err[0]!);
    assert.equal(parsed.kind, "error");
    assert.equal(parsed.error.code, "ping_failed");
    assert.equal(parsed.error.message, "no route");
    assert.equal(parsed.error.hint, "check --host");
  });

  it("finish maps a broken pipe (EPIPE) to exit code 0", () => {
    const emitter = CliEmitter.merged(() => {
      const e = new Error("write EPIPE") as NodeJS.ErrnoException;
      e.code = "EPIPE";
      throw e;
    }, "json");
    assert.equal(emitter.finish(jsonResult({ ok: true }).build(), 0), 0);
  });

  it("a closed diagnostic reader costs neither the output nor the outcome", () => {
    const closed = () => {
      const e = new Error("write EPIPE") as NodeJS.ErrnoException;
      e.code = "EPIPE";
      throw e;
    };
    let out: string[] = [];
    let emitter = CliEmitter.split((line) => out.push(String(line)), closed, "json");
    emitter.emitProgress("one");
    emitter.emitLog("info", "two");
    assert.equal(emitter.finishResult({ rows: 2 }), 0);
    assert.deepEqual(JSON.parse(out[0]!).result, { rows: 2 });

    const error = jsonError("failed", "Failed").build();
    assert.equal(CliEmitter.split(() => {}, closed, "json").finish(error, 3), 3);
    assert.equal(CliEmitter.merged(closed, "json").finish(error, 3), 3);

    // Any other failure is reported by the exit code, after the output.
    out = [];
    emitter = CliEmitter.split((line) => out.push(String(line)), () => {
      throw new Error("disk full");
    }, "json");
    assert.throws(() => emitter.emitProgress("one"), /disk full/);
    assert.equal(emitter.finishResult({ rows: 2 }), 4);
    assert.equal(out.length, 1);
  });

  const assertOutputWriteFailed = (lines: string[]) => {
    assert.equal(lines.length, 1);
    const reported = JSON.parse(lines[0]);
    assert.equal(reported.kind, "error");
    assert.equal(reported.error.code, "output_write_failed");
  };

  it("finish maps any other write failure to exit code 4 and reports it on stderr when merged onto stdout", () => {
    const stderr: string[] = [];
    const emitter = CliEmitter.fromOutputTo("stdout", "json");
    const internals = emitter as unknown as { writer: () => void; writeFailureDiagnostic?: (line: string) => void };
    assert.ok(internals.writeFailureDiagnostic);
    internals.writer = () => {
      throw new Error("disk full");
    };
    internals.writeFailureDiagnostic = (line) => stderr.push(String(line));
    assert.equal(emitter.finish(jsonResult({ ok: true }).build(), 0), 4);
    assertOutputWriteFailed(stderr);
  });

  it("a merged emitter over a given writer has no process stream to report on", () => {
    const emitter = CliEmitter.merged(() => {
      throw new Error("disk full");
    }, "json");
    assert.equal((emitter as unknown as { writeFailureDiagnostic?: unknown }).writeFailureDiagnostic, undefined);
    assert.equal(emitter.finish(jsonResult({ ok: true }).build(), 0), 4);
  });

  it("finish reports an unwritable result on the diagnostic sink, and a closed reader stays silent", () => {
    let diagnostic: string[] = [];
    const failing = CliEmitter.split(
      () => {
        throw new Error("disk full");
      },
      (line) => diagnostic.push(String(line)),
      "json",
    );
    assert.equal(failing.finishResult({ rows: 2 }), 4);
    assertOutputWriteFailed(diagnostic);

    diagnostic = [];
    const closed = CliEmitter.split(
      () => {
        const e = new Error("write EPIPE") as NodeJS.ErrnoException;
        e.code = "EPIPE";
        throw e;
      },
      (line) => diagnostic.push(String(line)),
      "json",
    );
    assert.equal(closed.finishResult({}), 0);
    assert.deepEqual(diagnostic, []);
  });

  it("writeRaw is unchanged and records failure for exitCode", () => {
    const out: string[] = [];
    const diagnostic: string[] = [];
    const ok = CliEmitter.split((t) => out.push(String(t)), (t) => diagnostic.push(String(t)), "json");
    ok.writeRaw("# docs\n");
    assert.deepEqual(out, ["# docs\n"]);
    assert.equal(ok.exitCode(0), 0);

    const closed = CliEmitter.split(() => {
      const e = new Error("write EPIPE") as NodeJS.ErrnoException;
      e.code = "EPIPE";
      throw e;
    }, (t) => diagnostic.push(String(t)), "json");
    assert.throws(() => closed.writeRaw("x"), /EPIPE/);
    assert.equal(closed.exitCode(3), 0);
    assert.deepEqual(diagnostic, []);

    const failed = CliEmitter.split(() => {
      throw new Error("disk full");
    }, (t) => diagnostic.push(String(t)), "json");
    assert.throws(() => failed.writeRaw("x"), /disk full/);
    assert.equal(failed.exitCode(0), 4);
    assert.equal(failed.exitCode(0), 4);
    assertOutputWriteFailed(diagnostic);
  });

  it("finish returns 1 for an event the emitter refuses", () => {
    const out: string[] = [];
    const emitter = CliEmitter.merged((line) => out.push(String(line)), "json");
    assert.equal(emitter.finishResult({}), 0);
    assert.equal(emitter.finishResult({}), 1);
    assert.equal(out.length, 1);
  });
});

// ── version helpers ──────────────────────────────────────────────────────────

describe("version helpers", () => {
  it("builds the standard version shape", () => {
    const event = buildCliVersion("agent-cli", "Agent CLI Example", "1.2.3", "abc1234");
    const v = event.toJSON() as Record<string, unknown>;
    const result = v["result"] as Record<string, unknown>;
    assert.equal(v["kind"], "result");
    assert.equal(result["code"], "version");
    assert.equal(result["name"], "agent-cli");
    assert.equal(result["display_name"], "Agent CLI Example");
    assert.equal(result["version"], "1.2.3");
    assert.equal(result["build"], "abc1234");
    assert.equal("trace" in v, false);
  });

  it("omits absent display_name and build", () => {
    const event = buildCliVersion("agent-cli", undefined, "1.2.3", undefined);
    const result = (event.toJSON() as Record<string, unknown>)["result"] as Record<string, unknown>;
    assert.equal(result["name"], "agent-cli");
    assert.equal(result["version"], "1.2.3");
    assert.ok(!("display_name" in result));
    assert.ok(!("build" in result));
  });

});


const closedPipeSkip = process.platform === "win32"
  ? "closed-pipe writes do not reliably surface as EPIPE on Windows; the reader-closed contract is asserted on POSIX only"
  : false;

it("real process stdout tolerates an asynchronously closed pipe", { skip: closedPipeSkip }, async () => {
  const moduleUrl = new URL("./index.ts", import.meta.url).href;
  const script = `import { CliEmitter } from ${JSON.stringify(moduleUrl)};
    process.stdin.resume();
    process.stdin.on("end", () => {
      process.exitCode = CliEmitter.fromOutputTo("split", "json").finishResult({ ok: true });
    });`;
  const child = spawn(process.execPath, ["--import", "tsx", "--input-type=module", "-e", script], {
    stdio: ["pipe", "pipe", "pipe"],
  });
  let stderr = "";
  child.stderr.on("data", chunk => { stderr += String(chunk); });
  const completion = new Promise<number | null>((resolve, reject) => {
    child.on("error", reject);
    child.on("close", resolve);
  });
  child.stdout.destroy();
  child.stdin.end();
  assert.equal(await completion, 0, stderr);
  assert.equal(stderr, "");
});


it("imports and writes to process stdout without SharedArrayBuffer", () => {
  // The published build, not the source: compiling TypeScript on the fly
  // needs SharedArrayBuffer itself, which is what this test takes away.
  const moduleUrl = new URL("../dist/index.js", import.meta.url).href;
  const script = `delete globalThis.SharedArrayBuffer;
    const { CliEmitter } = await import(${JSON.stringify(moduleUrl)});
    process.exitCode = CliEmitter.fromOutputTo("split", "json").finishResult({ ok: true });`;
  const child = spawnSync(process.execPath, ["--input-type=module", "-e", script], {
    encoding: "utf8",
  });
  assert.equal(child.status, 0, child.stderr);
  assert.equal(JSON.parse(child.stdout).result.ok, true);
});

it("writes process output to the worker's captured streams", () => {
  const moduleUrl = new URL("./index.ts", import.meta.url).href;
  const workerScript = `
    import { CliEmitter } from ${JSON.stringify(moduleUrl)};
    const emitter = CliEmitter.fromOutputTo("split", "json");
    emitter.emitProgress("working");
    process.exitCode = emitter.finishResult({ ok: true });
  `;
  const parentScript = `
    import { Worker } from "node:worker_threads";
    const url = new URL("data:text/javascript," + encodeURIComponent(${JSON.stringify(workerScript)}));
    const worker = new Worker(url, { stdout: true, stderr: true });
    let capturedOut = "";
    let capturedErr = "";
    worker.stdout.on("data", (chunk) => { capturedOut += chunk; });
    worker.stderr.on("data", (chunk) => { capturedErr += chunk; });
    worker.on("exit", (code) => {
      process.exitCode = code;
      process.stdout.write(JSON.stringify({ capturedOut, capturedErr }) + "\\n");
    });
  `;
  const child = spawnSync(process.execPath, ["--import", "tsx", "--input-type=module", "-e", parentScript], {
    encoding: "utf8",
    timeout: 10_000,
  });
  assert.equal(child.status, 0, child.stderr);
  assert.equal(child.stderr, "");
  const capture = JSON.parse(child.stdout);
  assert.equal(JSON.parse(capture.capturedOut).result.ok, true);
  assert.equal(JSON.parse(capture.capturedErr).progress.message, "working");
});


it("bundles the package root's data API for browsers", async () => {
  const { outputFiles } = await build({
    stdin: {
      contents: `import { redactedValue } from "agent-first-data";
        export const value = redactedValue({ sample_secret: "hidden" });`,
      resolveDir: fileURLToPath(new URL("..", import.meta.url)),
    },
    bundle: true,
    platform: "browser",
    format: "esm",
    write: false,
  });
  const url = `data:text/javascript;base64,${Buffer.from(outputFiles[0].contents).toString("base64")}`;
  assert.deepEqual((await import(url)).value, { sample_secret: "***" });
});
