/**
 * AFDATA CLI helpers — output format parsing, log filter normalization, error building.
 */

import { processStdoutWriter, processStderrWriter } from "#process-output";
import {
  JsonValue,
  type Redactor,
  Event,
  jsonData,
  jsonError,
  jsonLog,
  jsonProgress,
  jsonResult,
  type LogLevel,
  formatJsonValue,
  formatYamlValue,
  formatPlainValue,
  trimAscii,
  validateProtocolEvent,
  Violation,
} from "./format.js";

/** Output format for CLI and pipe/MCP modes. */
export type OutputFormat = "json" | "yaml" | "plain";

/**
 * Parse an --output value: json, yaml, or plain.
 * Throws a value-safe message on unknown values; catch and pass it to
 * buildCliError.
 *
 * @example
 * parseOutputFormat("json") // → "json"
 * parseOutputFormat("xml")  // throws Error
 */
export function parseOutputFormat(value: string): OutputFormat {
  if (value === "json" || value === "yaml" || value === "plain") {
    return value;
  }
  throw new Error("invalid --output: expected json, yaml, or plain");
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
      const s = asciiLower(trimAscii(entry));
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
 * Single public render entry point: dispatch a value or Event to
 * JSON/YAML/plain text by OutputFormat, redacted by `redactor`.
 *
 * @example
 * render(jsonResult({ ok: true }).build(), "plain") // → 'kind="result" result.ok=true'
 */
export function render(value: unknown, format: OutputFormat, redactor: Redactor = {}): string {
  const jsonValue = value instanceof Event ? value.toJSON() : value;
  if (format === "yaml") return formatYamlValue(jsonValue, redactor);
  if (format === "plain") return formatPlainValue(jsonValue, redactor);
  return formatJsonValue(jsonValue, redactor);
}

export type CliEventWriter = (line: string | Uint8Array) => void;

/**
 * Where a CliEmitter sends its events, selected by `--output-to`.
 *
 * See the spec's CLI Event Framing:
 *
 * - "split" (the default) sends `data` and `result` to stdout, and
 *   `error`/`progress`/`log` to stderr. A shell capture or pipe then never
 *   mistakes a failure for output. Order holds within each stream, not between
 *   them.
 * - "stdout" / "stderr" merge every event, including `error`, onto that one
 *   stream, for a reader that needs the order of everything and branches on
 *   `kind`.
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
  throw new Error("invalid --output-to: expected split, stdout, or stderr");
}

/**
 * Stateful emitter for structured CLI executions.
 *
 * Build one with `CliEmitter.split`, `CliEmitter.merged` or
 * `CliEmitter.fromOutputTo`; the constructor is private. Every command emits
 * the same stream — any number of `log`, `progress` and `data`, then one
 * `result` or `error` — and an emitter says where it goes (OutputTo):
 *
 * - Split (`split`, `fromOutputTo("split")`): `data`, `result` and raw text →
 *   the output writer; `error`/`progress`/`log` → the diagnostic writer. Shell
 *   capture and pipelines never treat a failure as output.
 * - Merged (`merged`, `fromOutputTo("stdout"|"stderr")`): every event,
 *   including `error`, goes to the single writer, in the order emitted.
 *
 * `withRedactor` sets how it redacts.
 *
 * An `error`, `progress` or `log` event whose reader has gone is dropped:
 * nobody is there to be told, and that changes neither the output nor the
 * outcome. Every other failed write is thrown and remembered, so whoever owns
 * the process exit settles it once with `exitCode`. A failed output write ends
 * all writing; a failed diagnostic write ends only the diagnostics.
 */
export class CliEmitter {
  private errorEmitted = false;
  private terminalEmitted = false;
  private redactor: Redactor = {};
  private outputFailure?: { error: unknown };
  private diagnosticFailure?: { error: unknown };
  private failureReported = false;
  private writeThrew = false;
  /** Where a merged emitter reports a failed write, when it has somewhere. */
  private writeFailureDiagnostic?: CliEventWriter;

  private constructor(
    private readonly writer: CliEventWriter,
    private readonly diagnostic: CliEventWriter | undefined,
    private readonly format: OutputFormat,
  ) {}

  /** Every event, including `error`, goes to `writer`, in the order emitted. */
  static merged(writer: CliEventWriter, format: OutputFormat): CliEmitter {
    return new CliEmitter(writer, undefined, format);
  }

  /**
   * `data`, `result` and raw text go to `outputWriter`; `error`, `progress` and
   * `log` go to `diagnosticWriter`.
   */
  static split(outputWriter: CliEventWriter, diagnosticWriter: CliEventWriter, format: OutputFormat): CliEmitter {
    return new CliEmitter(outputWriter, diagnosticWriter, format);
  }

  /**
   * The emitter a parsed OutputTo selector asks for, wired to the process
   * streams: "split" sends `data` and `result` to stdout and the rest to
   * stderr; "stdout" and "stderr" merge every event onto that stream.
   */
  static fromOutputTo(selector: OutputTo, format: OutputFormat): CliEmitter {
    if (selector === "split") return CliEmitter.split(processStdoutWriter, processStderrWriter, format);
    if (selector === "stderr") return CliEmitter.merged(processStderrWriter, format);
    const emitter = CliEmitter.merged(processStdoutWriter, format);
    emitter.writeFailureDiagnostic = processStderrWriter;
    return emitter;
  }

  /**
   * Redact every event with `redactor`. It sees the whole event, so its routes
   * start at the payload's name, such as `result`.
   */
  withRedactor(redactor: Redactor): this {
    this.redactor = redactor;
    return this;
  }

  /**
   * Write `text` to the output writer, or to the diagnostic writer of a split
   * emitter when it is about the run. A merged emitter keeps every event on its
   * single writer.
   */
  private write(text: string | Uint8Array, aboutRun: boolean): void {
    this.writeThrew = false;
    const diagnostic = aboutRun ? this.diagnostic : undefined;
    const failed = this.outputFailure ?? (diagnostic && this.diagnosticFailure);
    if (failed) {
      this.writeThrew = true;
      throw failed.error;
    }
    try {
      (diagnostic ?? this.writer)(text);
    } catch (error) {
      // Nobody is there to be told. The output may still have its reader, and
      // an error is no less one for going unread.
      if (aboutRun && CliEmitter.isBrokenPipe(error)) return;
      this.writeThrew = true;
      if (diagnostic) {
        this.diagnosticFailure = { error };
      } else {
        this.outputFailure = { error };
      }
      throw error;
    }
  }

  /**
   * Write text that is not an event to the output writer, unchanged.
   *
   * A Markdown reference, a sourceable script or a raw-output command's own
   * text is consumed by `>` or `source`, so a protocol envelope would be wrong.
   * It still goes through the emitter, so routing and the exit policy for a
   * failed write are the ones every event gets.
   */
  writeRaw(text: string | Uint8Array): void {
    this.ensureOpen(false);
    this.write(text, false);
  }

  /** Refuse what the stream has no place for once its terminal event is out. */
  private ensureOpen(terminal: boolean): void {
    if (!this.terminalEmitted) return;
    if (terminal) throw new Violation("stream_duplicate_terminal", "", "duplicate terminal event");
    throw new Violation("stream_non_terminal_after_terminal", "", "non-terminal output after terminal event");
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
    this.writeEvent(event.toJSON());
  }

  /**
   * Emit untyped JSON after validating it. Use only when dynamic JSON must be
   * accepted; prefer the typed `emit` and the helpers below. Throws a Violation
   * for a value that is no event, or that has no place in the stream any more.
   */
  emitValidatedValue(value: JsonValue): void {
    this.writeEvent(value as Record<string, JsonValue>);
  }

  /** Emit a `result` event from a payload. */
  emitResult(payload: JsonValue): void {
    this.emit(jsonResult(payload).build());
  }

  /** Emit an `error` event carrying `code` and `message` alone. */
  emitError(code: string, message: string): void {
    this.emit(jsonError(code, message).build());
  }

  /** Emit a `data` event from a payload. */
  emitData(payload: JsonValue): void {
    this.emit(jsonData(payload).build());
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
    validateProtocolEvent(jsonValue);
    const kind = jsonValue.kind;
    const terminal = kind === "result" || kind === "error";
    this.ensureOpen(terminal);
    // A terminal event that failed to write still ends the command: the
    // caller's outcome is now an output failure, not a second attempt.
    if (terminal) {
      this.errorEmitted = kind === "error";
      this.terminalEmitted = true;
    }
    const aboutRun = kind !== "data" && kind !== "result";
    this.write(`${render(jsonValue, this.format, this.redactor)}\n`, aboutRun);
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
   * silently. A closed reader of the diagnostics counts as no failed write: it
   * says nothing about the output or the outcome. Any other failed write: `1`,
   * after reporting `output_write_failed`
   * once as an `error` event, on the diagnostic writer of a split emitter, or on
   * the process's stderr when `fromOutputTo` merged onto stdout. A merged
   * emitter over a writer of the caller's own has nowhere to report and leaves
   * only the code. That report is best effort. A library never calls
   * process.exit itself — return this code and let the caller exit.
   */
  exitCode(intended: number): number {
    const failure = this.outputFailure ?? this.diagnosticFailure;
    if (!failure) return intended === 0 && !this.errorEmitted ? 0 : 1;
    if (CliEmitter.isBrokenPipe(failure.error)) return 0;
    if (!this.failureReported) {
      this.failureReported = true;
      this.reportOutputWriteFailed();
    }
    return 1;
  }

  private static isBrokenPipe(err: unknown): boolean {
    return typeof err === "object" && err !== null && (err as NodeJS.ErrnoException).code === "EPIPE";
  }

  private reportOutputWriteFailed(): void {
    if (this.diagnosticFailure) return;
    try {
      const event = jsonError("output_write_failed", "could not write command output").build();
      const sink = this.diagnostic ?? this.writeFailureDiagnostic;
      sink?.(`${render(event.toJSON(), this.format)}\n`);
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
 * Build a standard CLI parse error value. This function cannot fail.
 * Use when flag parsing fails or a flag value is invalid.
 * Print with render and exit with code 1.
 *
 * Always returns a valid `kind:"error"` event with code `"cli_error"` and
 * `retryable: false`. An empty `message` is replaced with a generic placeholder
 * so the returned event stays valid without throwing.
 *
 * @example
 * const err = buildCliError("--output: invalid value 'xml'");
 * console.log(render(err, "json"));
 * process.exit(1);
 */
export function buildCliError(message: string, hint?: string): Event {
  const msg = message && message !== "" ? message : "unspecified error";
  return jsonError("cli_error", msg).hint(hint).retryable(false).build();
}
