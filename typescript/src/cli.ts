/**
 * AFDATA CLI helpers — output format parsing, log filter normalization, error building.
 */

import { processStdoutWriter, processStderrWriter } from "#process-output";
import {
  JsonValue,
  type OutputOptions,
  Event,
  jsonError,
  jsonLog,
  jsonProgress,
  jsonResult,
  type LogLevel,
  formatJsonValue,
  formatYamlValue,
  formatPlainValue,
  validateProtocolEvent,
} from "./format.js";

/** Output format for CLI and pipe/MCP modes. */
export type OutputFormat = "json" | "yaml" | "plain";

/**
 * Parse the --output flag value into an OutputFormat.
 * Throws a value-safe message on unknown values; catch and pass it to
 * buildCliError.
 *
 * @example
 * cliParseOutput("json") // → "json"
 * cliParseOutput("xml")  // throws Error
 */
export function cliParseOutput(s: string): OutputFormat {
  if (s === "json" || s === "yaml" || s === "plain") {
    return s;
  }
  throw new Error("invalid --output format: expected json, yaml, or plain");
}

function asciiLower(text: string): string {
  return text.replace(/[A-Z]+/gu, (run) => run.toLowerCase());
}

/**
 * Normalized, immutable log filter set with enabled() prefix matching.
 */
export class LogFilters {
  private readonly entries: readonly string[];

  /**
   * Normalize `entries`: trim ASCII whitespace, lowercase ASCII letters,
   * de-duplicate in first-seen order, drop empty entries. Event names are
   * identifiers, so the rule is the ASCII one in every SDK: Unicode case
   * mapping and whitespace sets differ between runtimes, and a filter must
   * select the same events whichever SDK parsed it.
   */
  constructor(entries: readonly string[]) {
    const out: string[] = [];
    for (const entry of entries) {
      const s = asciiLower(entry.replace(/^[ \t\n\f\r]+|[ \t\n\f\r]+$/gu, ""));
      if (s && !out.includes(s)) {
        out.push(s);
      }
    }
    this.entries = Object.freeze([...out]);
  }

  /** The normalized filters, in first-seen order. */
  values(): readonly string[] {
    return this.entries;
  }

  /** True when no filter is set. */
  isEmpty(): boolean {
    return this.entries.length === 0;
  }

  /**
   * Check if an event matches the filter set.
   *
   * An empty filter set returns false (filtering is opt-in). The single
   * wildcard word "all" returns true ("*" is not special — one wildcard
   * spelling, not two). Otherwise returns true iff the ASCII-lowercased event starts
   * with any filter (prefix match, ASCII lowercase); a mistyped filter simply matches nothing
   * and silently emits no output.
   *
   * @example
   * const lf = new LogFilters(["query", "error"]);
   * lf.enabled("QueryStarted") // → true (starts with "query")
   * lf.enabled("debug") // → false
   *
   * const none = new LogFilters([]);
   * none.enabled("anything") // → false (empty)
   *
   * const wild = new LogFilters(["all"]);
   * wild.enabled("anything") // → true
   */
  enabled(event: string): boolean {
    if (this.entries.length === 0) return false;
    if (this.entries.includes("all")) return true;
    const eventLower = asciiLower(event);
    for (const filter of this.entries) {
      if (eventLower.startsWith(filter)) {
        return true;
      }
    }
    return false;
  }
}

/**
 * Normalize --log flag entries: trim, lowercase (ASCII), deduplicate, remove empty.
 * Accepts pre-split entries (e.g. after splitting on comma).
 *
 * @example
 * const lf = cliParseLogFilters(["Query", " error ", "query"]);
 * lf.enabled("QueryStarted") // → true
 * lf.values() // → ["query", "error"]
 */
export function cliParseLogFilters(entries: string[]): LogFilters {
  return new LogFilters(entries);
}

/**
 * Single public render entry point: dispatch a value or Event to
 * JSON/YAML/plain text by OutputFormat, with optional explicit redaction and
 * style. `options.style` (PlainStyle) affects plain (logfmt) output only;
 * JSON and YAML are structure-preserving and ignore it.
 *
 * @example
 * render(jsonResult({ ok: true }).build(), "plain") // → "kind=result result.ok=true"
 */
export function render(value: unknown, format: OutputFormat, options: OutputOptions = {}): string {
  const jsonValue = value instanceof Event ? value.toJSON() : value;
  if (format === "yaml") return formatYamlValue(jsonValue, options);
  if (format === "plain") return formatPlainValue(jsonValue, options);
  return formatJsonValue(jsonValue, options);
}

export type CliEventWriter = (line: string | Uint8Array) => void;

/**
 * Where a CliEmitter sends its events, selected by `--output-to`.
 *
 * The stream an event lands on follows the program's consumption mode, not the
 * event's shape (see the spec's CLI Event Framing):
 *
 * - "split" (the default) is finite one-shot mode: `result` → stdout, while
 *   `error`/`progress`/`log` → stderr. stdout therefore carries only successful
 *   payloads, so a shell capture or pipe never mistakes a failure for data.
 * - "stdout" / "stderr" are event-stream mode: every event, including `error`,
 *   is collapsed onto that one stream so a consumer reading it in order
 *   (branching on `kind`) sees preserved ordering.
 */
export type OutputTo = "split" | "stdout" | "stderr";

/**
 * Parse an `--output-to` value into an OutputTo: "split" (default), "stdout", or
 * "stderr". Throws a value-safe message on unknown values; catch and pass it
 * to buildCliError.
 *
 * @example
 * parseOutputTo("split") // → "split"
 * parseOutputTo("both")  // throws Error
 */
export function parseOutputTo(value: string): OutputTo {
  if (value === "split" || value === "stdout" || value === "stderr") {
    return value;
  }
  throw new Error("unsupported --output-to: expected split, stdout, or stderr");
}

/**
 * Stateful emitter for structured CLI executions.
 *
 * Build one with `CliEmitter.stream`, `CliEmitter.finite` or
 * `CliEmitter.fromOutputTo`; the constructor is private. Routing follows the
 * consumption mode (OutputTo):
 *
 * - Finite one-shot (`finite`, `fromOutputTo("split")`): `result` and raw text
 *   → the result writer (stdout); `error`/`progress`/`log` → the diagnostic
 *   writer (stderr). Shell capture and pipelines never treat a failure as data.
 * - Event stream (`stream`, `fromOutputTo("stdout"|"stderr")`): every event,
 *   including `error`, goes to the single writer, preserving interleaved
 *   ordering.
 *
 * Options are chained: `withOptions`, `withStrictProtocol`. A failed
 * write is thrown and remembered (the first one only), so whoever owns the
 * process exit settles it once with `exitCode`.
 */
export class CliEmitter {
  private terminalEmitted = false;
  private outputOptions: OutputOptions = {};
  private strictProtocol = false;
  private writeFailure: unknown = undefined;
  private hasWriteFailure = false;
  private failedSink?: CliEventWriter;
  private failureReported = false;
  private writeThrew = false;
  /** Where an event-stream emitter reports a failed write; tests replace it. */
  private processStderr: CliEventWriter = processStderrWriter;

  private constructor(
    private readonly writer: CliEventWriter,
    private readonly diagnostic: CliEventWriter | undefined,
    private readonly format: OutputFormat,
  ) {}

  /** Event-stream mode: every event, including `error`, goes to `writer`. */
  static stream(writer: CliEventWriter, format: OutputFormat, options: OutputOptions = {}): CliEmitter {
    return new CliEmitter(writer, undefined, format).withOptions(options);
  }

  /**
   * Finite one-shot mode: `result` and raw text go to `resultWriter`, while
   * `error`/`progress`/`log` go to `diagnosticWriter`.
   */
  static finite(resultWriter: CliEventWriter, diagnosticWriter: CliEventWriter, format: OutputFormat, options: OutputOptions = {}): CliEmitter {
    return new CliEmitter(resultWriter, diagnosticWriter, format).withOptions(options);
  }

  /**
   * Build either mode from a parsed OutputTo selector, wired to the process
   * streams: "split" is finite mode (`result` → stdout, everything else →
   * stderr); "stdout"/"stderr" are event-stream mode onto that one stream.
   */
  static fromOutputTo(selector: OutputTo, format: OutputFormat, options: OutputOptions = {}): CliEmitter {
    if (selector === "split") return CliEmitter.finite(processStdoutWriter, processStderrWriter, format, options);
    return CliEmitter.stream(selector === "stdout" ? processStdoutWriter : processStderrWriter, format, options);
  }

  /** Render with these redaction and formatting options. */
  withOptions(outputOptions: OutputOptions): this {
    this.outputOptions = outputOptions;
    return this;
  }

  /** Opt this emitter into the AFDATA recommended strict profile. */
  withStrictProtocol(): this {
    this.strictProtocol = true;
    return this;
  }

  /**
   * Select the sink for an event by `kind`. Finite mode (a diagnostic sink is
   * present) keeps `result` on the primary writer (stdout) and routes
   * `error`/`progress`/`log` to the diagnostic writer (stderr). Event-stream
   * mode (no diagnostic sink) keeps every event on the single writer.
   */
  private sinkFor(kind: string): CliEventWriter {
    return kind !== "result" && this.diagnostic ? this.diagnostic : this.writer;
  }

  private write(sink: CliEventWriter, text: string | Uint8Array): void {
    this.writeThrew = false;
    if (this.hasWriteFailure) {
      this.writeThrew = true;
      throw this.writeFailure;
    }
    try {
      sink(text);
    } catch (err) {
      this.writeThrew = true;
      if (!this.hasWriteFailure) {
        this.hasWriteFailure = true;
        this.writeFailure = err;
        this.failedSink = sink;
      }
      throw err;
    }
  }

  /**
   * Write text that is not an event to the result writer, unchanged.
   *
   * A Markdown reference, a sourceable script or a raw-output command's own
   * text is consumed by `>` or `source`, so a protocol envelope would be wrong.
   * It still goes through the emitter, so routing and the exit policy for a
   * failed write are the ones every event gets.
   */
  writeRaw(text: string | Uint8Array): void {
    if (this.terminalEmitted) throw new Error("cannot write raw output after terminal output");
    this.write(this.writer, text);
  }

  /** Write final raw output and settle its exit code. */
  finishRaw(data: string | Uint8Array): number {
    if (this.terminalEmitted) return this.exitCode(1);
    try {
      this.writeRaw(data);
    } catch {
      return this.exitCode(1);
    } finally {
      this.terminalEmitted = true;
    }
    return this.exitCode(0);
  }

  emit(event: Event): void {
    this.writeEvent(event.toJSON() as Record<string, JsonValue>);
  }

  /**
   * Emit untyped JSON after strict validation. Use only when dynamic JSON must
   * be accepted; prefer the typed `emit` and the helpers below.
   */
  emitValidatedValue(value: JsonValue): void {
    validateProtocolEvent(value, true);
    this.writeEvent(value as Record<string, JsonValue>);
  }

  /** Emit a `result` event from a payload. */
  emitResult(payload: JsonValue): void {
    this.emit(jsonResult(payload).build());
  }

  /** Emit an `error` event with `retryable` defaulting to false. */
  emitError(code: string, message: string): void {
    this.emit(jsonError(code, message).build());
  }

  /** Emit a `progress` event carrying `message`. */
  emitProgress(message: string): void {
    this.emit(jsonProgress({ message }).build());
  }

  /** Emit a `log` event at `level` carrying `message`. */
  emitLog(level: LogLevel, message: string): void {
    this.emit(jsonLog({ level, message }).build());
  }

  private writeEvent(jsonValue: Record<string, JsonValue>): void {
    this.writeThrew = false;
    validateProtocolEvent(jsonValue, this.strictProtocol);
    const kind = jsonValue.kind as string;
    if (kind === "log" || kind === "progress") {
      if (this.terminalEmitted) {
        throw new Error("cannot emit non-terminal event after terminal event");
      }
    } else if (kind === "result" || kind === "error") {
      if (this.terminalEmitted) {
        throw new Error("cannot emit duplicate terminal event");
      }
    } else {
      throw new Error(`unsupported event kind ${JSON.stringify(kind)}`);
    }
    // A terminal event that failed to write still ends the command: the
    // caller's outcome is now an output failure, not a second attempt.
    if (kind === "result" || kind === "error") this.terminalEmitted = true;
    this.write(this.sinkFor(kind), `${render(jsonValue, this.format, this.outputOptions)}\n`);
  }

  /**
   * Emit `event` as the terminal event and resolve the process exit code:
   * `exitCode(successCode)` when the event was written or only its write
   * failed, `exitCode(1)` when the emitter refused the event (a protocol
   * violation or a second terminal event).
   */
  finish(event: Event, successCode: number): number {
    try {
      this.emit(event);
    } catch {
      return this.exitCode(this.writeThrew ? successCode : 1);
    }
    return this.exitCode(successCode);
  }

  /**
   * The exit code a command that meant to exit `intended` must use, given
   * everything this emitter has written.
   *
   * No failed write: `intended`. A closed reader (`EPIPE`, `tool | head`): `0`,
   * silently. Any other failed write: `4`, after reporting `output_write_failed`
   * once as an `error` event, on the diagnostic writer in finite mode and on the
   * process's stderr in event-stream mode, whose only writer may be the one
   * that failed. That report is best effort. A library never calls
   * process.exit itself — return this code and let the caller exit.
   */
  exitCode(intended: number): number {
    if (!this.hasWriteFailure) return intended;
    if (CliEmitter.isBrokenPipe(this.writeFailure)) return 0;
    if (!this.failureReported) {
      this.failureReported = true;
      this.reportOutputWriteFailed();
    }
    return 4;
  }

  private static isBrokenPipe(err: unknown): boolean {
    return typeof err === "object" && err !== null && (err as NodeJS.ErrnoException).code === "EPIPE";
  }

  private reportOutputWriteFailed(): void {
    try {
      const event = jsonError("output_write_failed", "could not write command output").build();
      const sink = this.diagnostic ?? this.processStderr;
      if (sink === this.failedSink) return;
      sink(`${render(event.toJSON() as JsonValue, this.format)}\n`);
    } catch {
      // Best effort: an unwritable stderr leaves only the exit code.
    }
  }

  /**
   * Convenience over finish: emit a `result` payload and return `0` on success.
   *
   * Errors — simple or rich — go through the builder instead: construct the event
   * with jsonError(code, message).hint(...)…build() (the builder is the error
   * "type", so it scales to `retryable`/extra fields) and call finish(event, code).
   */
  finishResult(payload: JsonValue): number {
    return this.finish(jsonResult(payload).build(), 0);
  }
}

/**
 * Build a standard CLI version event: a `kind:"result"` event whose payload is
 * `{ code: "version", name, version }`, plus `display_name`/`build` when given.
 * `name` is the short/bin identity (e.g. `"afdata"`); `displayName` is an
 * optional human-facing product name (e.g. `"Agent-First Data"`); `build` is an
 * opaque caller-supplied identifier (a git commit SHA, for example) — its
 * meaning is entirely up to the caller. Both are `undefined` or empty when unavailable,
 * and simply absent from the payload. Note the JSON field is `display_name`
 * (snake_case) even though the parameter is `displayName`.
 */
export function buildCliVersion(
  name: string,
  displayName: string | undefined,
  version: string,
  build: string | undefined,
): Event {
  return jsonResult({
    code: "version",
    name,
    version,
    ...(displayName ? { display_name: displayName } : {}),
    ...(build ? { build } : {}),
  }).build();
}

/**
 * Render a CLI version response as a protocol-v1 event in `format`. There is no
 * conventional-text path — `format` is required.
 */
export function cliRenderVersion(
  name: string,
  displayName: string | undefined,
  version: string,
  build: string | undefined,
  format: OutputFormat,
): string {
  const rendered = render(buildCliVersion(name, displayName, version, build), format);
  return `${rendered.replace(/\n+$/u, "")}\n`;
}


/**
 * Build a standard CLI parse error value. This function cannot fail.
 * Use when flag parsing fails or a flag value is invalid.
 * Print with render and exit with code 2.
 *
 * Always returns a strict-valid `kind:"error"` event with code `"cli_error"`.
 * An empty `message` is replaced with a generic placeholder so the returned
 * event stays strict-valid without throwing.
 *
 * @example
 * const err = buildCliError("--output: invalid value 'xml'");
 * console.log(render(err, "json"));
 * process.exit(2);
 */
export function buildCliError(message: string, hint?: string): Event {
  const msg = message && message !== "" ? message : "unspecified error";
  return jsonError("cli_error", msg).hintIfSome(hint).build();
}
