// CLI primitives pinned by the shared spec/fixtures/cli_primitives.json.
import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import {
  CliEmitter,
  LogFilters,
  buildCliError,
  buildCliVersion,
  cliParseLogFilters,
  cliParseOutput,
  parseOutputTo,
  render,
  jsonResult,
} from "./index.js";

const FIXTURE = join(dirname(fileURLToPath(import.meta.url)), "..", "..", "spec", "fixtures", "cli_primitives.json");
const fixture = JSON.parse(readFileSync(FIXTURE, "utf-8"));

describe("cli_primitives fixture", () => {
  it("log filters", () => {
    for (const c of fixture.log_filters) {
      const filters = cliParseLogFilters(c.entries);
      assert.deepEqual([...filters.values()], c.normalized, `[${c.name}]`);
      assert.deepEqual([...new LogFilters(c.entries).values()], c.normalized, `[${c.name}] constructor`);
      for (const [event, expected] of Object.entries(c.enabled)) {
        assert.equal(filters.enabled(event), expected, `[${c.name}] enabled(${JSON.stringify(event)})`);
      }
    }
  });

  it("parse output", () => {
    for (const c of fixture.parse_output) {
      if (c.error !== undefined) {
        assert.throws(() => cliParseOutput(c.input), { message: c.error }, `[${c.name}]`);
      } else {
        assert.equal(cliParseOutput(c.input), c.format, `[${c.name}]`);
      }
    }
  });

  it("parse output-to", () => {
    for (const c of fixture.parse_output_to) {
      if (c.error !== undefined) {
        assert.throws(() => parseOutputTo(c.input), { message: c.error }, `[${c.name}]`);
      } else {
        assert.equal(parseOutputTo(c.input), c.output_to, `[${c.name}]`);
      }
    }
  });

  it("builders", () => {
    for (const c of fixture.build_cli_error) {
      const event = buildCliError(c.message, c.hint ?? undefined);
      assert.deepEqual(event.toJSON(), c.expected, `[${c.name}]`);
    }
    for (const c of fixture.build_cli_version) {
      const event = buildCliVersion(c.cli_name, c.display_name ?? undefined, c.version, c.build ?? undefined);
      assert.deepEqual(event.toJSON(), c.expected, `[${c.name}]`);
    }
  });
});

describe("CliEmitter convenience emitters", () => {
  it("emitResult/emitError/emitProgress/emitLog frame typed events", () => {
    const lines: string[] = [];
    const emitter = CliEmitter.stream((line) => lines.push(String(line)), "json");
    emitter.emitProgress("working");
    emitter.emitLog("info", "hello");
    emitter.emitResult({ ok: true });
    assert.equal(lines.length, 3);
    assert.equal(lines[0], `${render(JSON.parse(lines[0]), "json")}\n`);
    assert.equal(JSON.parse(lines[0]).kind, "progress");
    assert.equal(JSON.parse(lines[0]).progress.message, "working");
    assert.equal(JSON.parse(lines[1]).log.level, "info");
    assert.deepEqual(JSON.parse(lines[2]).result, { ok: true });
  });

  it("emitError is terminal", () => {
    const lines: string[] = [];
    const emitter = CliEmitter.stream((line) => lines.push(String(line)), "json");
    emitter.emitError("boom", "it broke");
    const event = JSON.parse(lines[0]);
    assert.equal(event.kind, "error");
    assert.equal(event.error.code, "boom");
    assert.equal(event.error.retryable, false);
    assert.throws(() => emitter.emit(jsonResult({}).build()));
  });
});
