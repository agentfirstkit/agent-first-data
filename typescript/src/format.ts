/**
 * AFDATA output formatting and protocol templates.
 *
 * Protocol builders, validation and decoding; redaction of values, URLs, prose
 * and command lines; and the checks behind the string-format suffixes. The
 * single render entry point (`render`) lives in cli.ts and calls this module's
 * internal JSON/YAML/plain formatters.
 *
 * Number literal fidelity: decodeProtocolEvent parses with `lossless-json`
 * instead of JSON.parse, so a number's exact source literal (arbitrary
 * precision integers, high-precision floats, exponent forms, "-0") survives
 * decode. Parsed numbers become LosslessNumber internally; every rendering
 * path here treats it as an opaque scalar leaf (never destructured as a plain
 * object). JSON re-emits its exact literal text; YAML/plain render it in the
 * spec's canonical number form without losing a digit. Native bigint values
 * are also supported so callers can render integers beyond Number's safe
 * range without first corrupting them.
 */

import { parse as losslessParse, stringify as losslessStringify, isLosslessNumber } from "lossless-json";
import { classify } from "./suffix.js";

export type JsonValue =
  | string
  | number
  | bigint
  | boolean
  | null
  | JsonValue[]
  | { [key: string]: JsonValue };

export type LogLevel = "debug" | "info" | "warn" | "error";

// ═══════════════════════════════════════════
// Event type: opaque branded wrapper
// ═══════════════════════════════════════════

let wrapEnvelope: (envelope: Record<string, JsonValue>) => Event;

/**
 * Event is an opaque type wrapping a protocol event envelope. Only the builders
 * make one.
 */
export class Event {
  private readonly __brand = "Event";

  static {
    wrapEnvelope = (envelope) => new Event(envelope);
  }

  private constructor(private readonly value: Record<string, JsonValue>) {}

  /** The envelope as it is, secrets included. `render` masks them. */
  toJSON(): Record<string, JsonValue> {
    return this.value;
  }
}

// ═══════════════════════════════════════════
// Public API: Protocol v1 Builders and Validation
// ═══════════════════════════════════════════

/**
 * Assemble one envelope. An unset or empty trace is left out: it says nothing,
 * and its presence would suggest that execution context was recorded.
 */
function newEvent(
  kind: "result" | "error" | "data" | "progress" | "log",
  payload: JsonValue,
  trace: Record<string, JsonValue> | undefined,
): Event {
  const envelope: Record<string, JsonValue> = { kind, [kind]: payload };
  if (trace !== undefined && Object.keys(trace).length > 0) envelope.trace = trace;
  return wrapEnvelope(envelope);
}

function traceNotObject(): Violation {
  return new Violation("trace_not_object", "/trace", "trace must be a JSON object");
}

// Judged by what it serializes to: a Date or a boxed string is an object to
// `typeof` and a string on the wire. A Map is refused because the envelope
// holds the trace as given and reads its own properties.
function isTraceObject(value: unknown): boolean {
  return isObject(value) && !(value instanceof Map) && isObject(sanitizeForJson(value));
}

// ═══════════════════════════════════════════
// Fluent builders
// ═══════════════════════════════════════════

/** The trace every builder carries, and its timestamp. */
abstract class TracedBuilder {
  protected traceValue: Record<string, JsonValue> = {};
  private timestampValue: number | undefined;

  /** Record the current time as `trace.timestamp_epoch_ms`. */
  timestampNow(): this {
    return this.timestampEpochMs(Date.now());
  }

  /**
   * Record when the event happened as `trace.timestamp_epoch_ms`, in
   * milliseconds since the Unix epoch. It replaces a member of that name given
   * to `trace()`, whichever is called first.
   */
  timestampEpochMs(timestampEpochMs: number): this {
    this.timestampValue = timestampEpochMs;
    return this;
  }

  protected traceMembers(): Record<string, JsonValue> {
    if (this.timestampValue === undefined) return this.traceValue;
    return { ...this.traceValue, timestamp_epoch_ms: this.timestampValue };
  }
}

/**
 * Builds a result, data, progress or log event, whose payload is any JSON
 * value.
 */
export class EventBuilder extends TracedBuilder {
  constructor(
    private readonly kind: "result" | "data" | "progress" | "log",
    private readonly payload: JsonValue,
  ) {
    super();
  }

  /** Set the trace. Throws a Violation for anything but an object. */
  trace(value: Record<string, JsonValue> | undefined): this {
    if (value !== undefined) {
      if (!isTraceObject(value)) throw traceNotObject();
      this.traceValue = value;
    }
    return this;
  }

  /** Build the event. This builder cannot fail. */
  build(): Event {
    return newEvent(this.kind, this.payload, this.traceMembers());
  }
}

export class ErrorBuilder extends TracedBuilder {
  private retryableValue: boolean | undefined;
  private hintValue: string | undefined;
  private extensionFields: Record<string, JsonValue> = {};
  /** The first call that could not be honoured, for `build()`. */
  private violation: Violation | undefined;

  constructor(
    private readonly code: string,
    private readonly message: string,
  ) {
    super();
  }

  /**
   * Say whether repeating the same call can succeed. null and undefined leave it
   * as it was; left unsaid, the event does not carry the field.
   */
  retryable(flag: boolean | null | undefined): this {
    if (flag !== null && flag !== undefined) this.retryableValue = flag;
    return this;
  }

  /** Set the hint. null, undefined and "" leave it as it was. */
  hint(value: string | null | undefined): this {
    if (value !== null && value !== undefined && value !== "") {
      this.hintValue = value;
    }
    return this;
  }

  field(name: string, value: JsonValue): this {
    if (this.isReservedErrorField(name)) {
      this.violation ??= new Violation(
        "error_field_reserved",
        `/error/${name}`,
        `extension field ${JSON.stringify(name)} is reserved`,
      );
    } else {
      setJsonField(this.extensionFields, name, value);
    }
    return this;
  }

  /** Add every member of a value that serializes to a JSON object. */
  fields(obj: unknown): this {
    if (!isObject(obj) || !isObject(sanitizeForJson(obj))) {
      this.violation ??= new Violation("error_not_object", "/error", "error fields must be a JSON object");
      return this;
    }
    for (const [key, val] of obj instanceof Map ? obj : Object.entries(obj)) {
      this.field(String(key), val as JsonValue);
    }
    return this;
  }

  /** Set the trace. Anything but an object is a build() error. */
  trace(value: Record<string, JsonValue> | undefined): this {
    if (value !== undefined) {
      if (isTraceObject(value)) {
        this.traceValue = value;
      } else {
        this.violation ??= traceNotObject();
      }
    }
    return this;
  }

  private isReservedErrorField(name: string): boolean {
    return name === "code" || name === "message" || name === "hint" || name === "retryable";
  }

  /**
   * Build the event, or throw the Violation it breaks: the first call that
   * could not be honoured, else what `validateProtocolEvent` finds.
   */
  build(): Event {
    if (this.violation) throw this.violation;
    const error: Record<string, JsonValue> = { ...this.extensionFields };
    error.code = this.code;
    error.message = this.message;
    if (this.retryableValue !== undefined) error.retryable = this.retryableValue;
    if (this.hintValue !== undefined) error.hint = this.hintValue;
    const event = newEvent("error", error, this.traceMembers());
    validateProtocolEvent(event.toJSON());
    return event;
  }
}

/** Fluent builder for result events. */
export function jsonResult(payload: JsonValue): EventBuilder {
  return new EventBuilder("result", payload);
}

/** Fluent builder for error events. */
export function jsonError(code: string, message: string): ErrorBuilder {
  return new ErrorBuilder(code, message);
}

/**
 * Fluent builder for data events: one part of the output the caller asked for,
 * delivered before the terminal event.
 *
 * An event whose loss would cost the caller something it needs is `data`; one
 * that only says how the work is going is `jsonProgress`. Output that fits in
 * one event stays a single `jsonResult`.
 */
export function jsonData(payload: JsonValue): EventBuilder {
  return new EventBuilder("data", payload);
}

/** Fluent builder for progress events. */
export function jsonProgress(payload: JsonValue): EventBuilder {
  return new EventBuilder("progress", payload);
}

/** Fluent builder for log events. */
export function jsonLog(payload: JsonValue): EventBuilder {
  return new EventBuilder("log", payload);
}

/**
 * One protocol-validation violation: a stable machine-readable `ruleId`, a
 * JSON Pointer to the offending location (`""` = the whole event or stream),
 * and a human-readable `message`.
 *
 * The rule ids are a stable contract: `event_not_object`, `kind_invalid`,
 * `kind_unsupported`, `payload_missing`, `unexpected_field`,
 * `trace_not_object`, `error_not_object`, `error_code_invalid`,
 * `error_message_invalid`, `error_hint_invalid`, `error_retryable_invalid`,
 * `stream_non_terminal_after_terminal`, `stream_duplicate_terminal`,
 * `stream_missing_terminal`, and `error_field_reserved` from the error builder.
 * The builders, the decoder and the emitter refuse an event with these same
 * rules.
 */
export class Violation extends Error {
  constructor(
    public readonly ruleId: string,
    public readonly pointer: string,
    message: string,
  ) {
    super(message);
    this.name = "Violation";
  }
}

/** Every violation of an event stream, in the order found. */
export class ProtocolStreamInvalid extends Error {
  constructor(public readonly violations: readonly Violation[]) {
    super(violations.map((v) => (v.pointer ? `${v.pointer}: ${v.message}` : v.message)).join("; "));
    this.name = "ProtocolStreamInvalid";
  }
}

/** Validate one protocol event envelope, throwing the first Violation. */
export function validateProtocolEvent(event: unknown): void {
  if (!isObject(event)) {
    throw new Violation("event_not_object", "", "event must be a JSON object");
  }
  const kind = event.kind;
  if (typeof kind !== "string") {
    throw new Violation("kind_invalid", "/kind", "event.kind must be one of result, error, data, progress, log");
  }
  if (kind !== "result" && kind !== "error" && kind !== "data" && kind !== "progress" && kind !== "log") {
    throw new Violation("kind_unsupported", "/kind", `unsupported event kind ${JSON.stringify(kind)}`);
  }
  if (!(kind in event)) {
    throw new Violation("payload_missing", `/${kind}`, `event payload field ${JSON.stringify(kind)} is required`);
  }
  const unexpected = Object.keys(event)
    .filter((key) => key !== "kind" && key !== kind && key !== "trace")
    .sort(codePointCompare);
  if (unexpected.length > 0) {
    throw new Violation(
      "unexpected_field",
      `/${unexpected[0].replace(/~/g, "~0").replace(/\//g, "~1")}`,
      `unexpected top-level field ${JSON.stringify(unexpected[0])}`,
    );
  }
  if ("trace" in event && !isObject(event.trace)) {
    throw new Violation("trace_not_object", "/trace", "event.trace must be a JSON object when present");
  }
  if (kind !== "error") return;
  const error = event.error;
  if (!isObject(error)) {
    throw new Violation("error_not_object", "/error", "event.error must be a JSON object");
  }
  if (typeof error.code !== "string" || error.code === "") {
    throw new Violation("error_code_invalid", "/error/code", "event.error.code must be a non-empty string");
  }
  if (typeof error.message !== "string" || error.message === "") {
    throw new Violation("error_message_invalid", "/error/message", "event.error.message must be a non-empty string");
  }
  if ("hint" in error && typeof error.hint !== "string") {
    throw new Violation("error_hint_invalid", "/error/hint", "event.error.hint must be a string when present");
  }
  if ("retryable" in error && typeof error.retryable !== "boolean") {
    throw new Violation("error_retryable_invalid", "/error/retryable", "event.error.retryable must be a boolean when present");
  }
}

/**
 * Validate one structured CLI execution's event stream:
 * `(log | progress | data)* -> exactly one (result | error) -> end`.
 * Throws ProtocolStreamInvalid holding every violation of the whole stream;
 * pointers of per-event violations are prefixed with the event's index.
 */
export function validateProtocolStream(events: readonly unknown[]): void {
  const violations: Violation[] = [];
  let terminalSeen = false;
  for (let idx = 0; idx < events.length; idx++) {
    const event = events[idx];
    try {
      validateProtocolEvent(event);
    } catch (e) {
      if (!(e instanceof Violation)) throw e;
      violations.push(new Violation(e.ruleId, `/${idx}${e.pointer}`, e.message));
    }
    const kind = isObject(event) ? event.kind : undefined;
    if (kind === "log" || kind === "progress" || kind === "data") {
      if (terminalSeen) {
        violations.push(new Violation("stream_non_terminal_after_terminal", `/${idx}`, "non-terminal event after terminal"));
      }
    } else if (kind === "result" || kind === "error") {
      if (terminalSeen) {
        violations.push(new Violation("stream_duplicate_terminal", `/${idx}`, "duplicate terminal event"));
      }
      terminalSeen = true;
    }
  }
  if (!terminalSeen) {
    violations.push(new Violation("stream_missing_terminal", "", "event stream must contain exactly one terminal result or error"));
  }
  if (violations.length > 0) throw new ProtocolStreamInvalid(violations);
}

/**
 * Trim ASCII whitespace, what an identifier is trimmed of. `trim()` alone
 * follows JavaScript's own set, which no other language shares.
 */
export function trimAscii(text: string): string {
  return text.replace(/^[ \t\n\f\r]+|[ \t\n\f\r]+$/gu, "");
}

function codePointCompare(a: string, b: string): number {
  const left = Array.from(a);
  const right = Array.from(b);
  for (let i = 0; i < left.length && i < right.length; i++) {
    const difference = left[i].codePointAt(0)! - right[i].codePointAt(0)!;
    if (difference !== 0) return difference;
  }
  return left.length - right.length;
}

// ═══════════════════════════════════════════
// Public API: decodeProtocolEvent
// ═══════════════════════════════════════════

export type DecodedResult = {
  kind: "result";
  result: JsonValue;
  trace?: Record<string, JsonValue>;
};

export type DecodedError = {
  kind: "error";
  code: string;
  message: string;
  retryable: boolean | null;
  hint?: string;
  fields: Record<string, JsonValue>;
  trace?: Record<string, JsonValue>;
};

export type DecodedData = {
  kind: "data";
  data: JsonValue;
  trace?: Record<string, JsonValue>;
};

export type DecodedProgress = {
  kind: "progress";
  progress: JsonValue;
  trace?: Record<string, JsonValue>;
};

export type DecodedLog = {
  kind: "log";
  log: JsonValue;
  trace?: Record<string, JsonValue>;
};

/** Discriminated union of decoded protocol events, narrow on `kind`. */
export type DecodedEvent = DecodedResult | DecodedError | DecodedData | DecodedProgress | DecodedLog;

/**
 * Thrown by decodeProtocolEvent for a line that is not a protocol event.
 * `violation` is the rule it breaks, absent when the line is not JSON at all.
 */
export class EventDecodeError extends Error {
  constructor(
    message: string,
    public readonly violation?: Violation,
  ) {
    super(message);
    this.name = "EventDecodeError";
  }
}

const ERROR_RESERVED_FIELDS = new Set(["code", "message", "hint", "retryable"]);

/** How many arrays and objects a protocol line may nest, counting the envelope object. Every SDK enforces the same bound. */
const MAX_PROTOCOL_NESTING = 127;

function hexEscape(text: string, at: number): number | null {
  if (text.charCodeAt(at) !== 0x5c || text.charCodeAt(at + 1) !== 0x75) return null;
  const digits = text.slice(at + 2, at + 6);
  return /^[0-9a-fA-F]{4}$/.test(digits) ? parseInt(digits, 16) : null;
}

/**
 * The decode rules lossless-json does not enforce: a nesting bound, and no
 * lone UTF-16 surrogate, escaped or raw (lossless-json keeps one in the
 * string). Only strings and escapes are tracked; the rest of the grammar is
 * left to the parser.
 */
function checkProtocolLine(text: string): void {
  let depth = 0;
  let inString = false;
  for (let i = 0; i < text.length; i++) {
    const c = text.charCodeAt(i);
    if (inString) {
      if (c === 0x22) {
        inString = false;
      } else if (c === 0x5c) {
        const unit = hexEscape(text, i);
        if (unit !== null && unit >= 0xd800 && unit <= 0xdbff) {
          const low = hexEscape(text, i + 6);
          if (low === null || low < 0xdc00 || low > 0xdfff) {
            throw new SyntaxError(`lone surrogate escape at position ${i}`);
          }
          i += 11;
        } else if (unit !== null && unit >= 0xdc00 && unit <= 0xdfff) {
          throw new SyntaxError(`lone surrogate escape at position ${i}`);
        } else {
          i++;
        }
      } else if (c >= 0xd800 && c <= 0xdbff) {
        const next = text.charCodeAt(i + 1);
        if (!(next >= 0xdc00 && next <= 0xdfff)) throw new SyntaxError(`lone surrogate at position ${i}`);
        i++;
      } else if (c >= 0xdc00 && c <= 0xdfff) {
        throw new SyntaxError(`lone surrogate at position ${i}`);
      }
    } else if (c === 0x22) {
      inString = true;
    } else if (c === 0x5b || c === 0x7b) {
      depth++;
      if (depth > MAX_PROTOCOL_NESTING) throw new SyntaxError(`nesting deeper than ${MAX_PROTOCOL_NESTING}`);
    } else if (c === 0x5d || c === 0x7d) {
      depth--;
    }
  }
}

/**
 * Parse one protocol line (a single JSON text value), base-validate it, and
 * return a typed decoded event.
 *
 * A top-level field this version does not know is ignored, so an envelope can
 * gain one without breaking its readers. `validateProtocolEvent`, the
 * producer's contract, still refuses it. An unknown `kind` is an error here
 * too.
 */
export function decodeProtocolEvent(text: string): DecodedEvent {
  let parsed: unknown;
  try {
    // lossless-json instead of JSON.parse: preserves each number's exact
    // source literal (see module-level fidelity note) instead of collapsing
    // it through float64. isSyntaxError-compatible: throws the same
    // SyntaxError shape JSON.parse would.
    checkProtocolLine(text);
    // A repeated key keeps its last value, as JSON.parse and every other
    // SDK's decoder do; lossless-json would otherwise throw.
    parsed = losslessParse(text, null, { onDuplicateKey: ({ newValue }) => newValue });
  } catch (e) {
    throw new EventDecodeError(`invalid JSON: ${(e as Error).message}`);
  }
  if (isObject(parsed) && typeof parsed.kind === "string") {
    const known = ["kind", parsed.kind, "trace"];
    for (const key of Object.keys(parsed)) {
      if (!known.includes(key)) delete parsed[key];
    }
  }
  try {
    validateProtocolEvent(parsed);
  } catch (e) {
    if (!(e instanceof Violation)) throw e;
    throw new EventDecodeError(`invalid protocol event: ${e.message}`, e);
  }
  const event = parsed as Record<string, JsonValue>;
  const trace = isObject(event.trace) ? (event.trace as Record<string, JsonValue>) : undefined;
  switch (event.kind) {
    case "result":
      return { kind: "result", result: event.result, trace };
    case "error": {
      const error = event.error as Record<string, JsonValue>;
      const fields: Record<string, JsonValue> = {};
      for (const [k, v] of Object.entries(error)) {
        if (!ERROR_RESERVED_FIELDS.has(k)) setJsonField(fields, k, v);
      }
      const decoded: DecodedError = {
        kind: "error",
        code: error.code as string,
        message: error.message as string,
        retryable: typeof error.retryable === "boolean" ? error.retryable : null,
        fields,
        trace,
      };
      if (typeof error.hint === "string") decoded.hint = error.hint;
      return decoded;
    }
    case "data":
      return { kind: "data", data: event.data, trace };
    case "progress":
      return { kind: "progress", progress: event.progress, trace };
    case "log":
      return { kind: "log", log: event.log, trace };
    default:
      // Unreachable: validateProtocolEvent already constrains event.kind.
      throw new EventDecodeError(`unsupported event kind ${JSON.stringify(event.kind)}`);
  }
}

// ═══════════════════════════════════════════
// Internal: Output Formatters (called by render() in cli.ts)
// ═══════════════════════════════════════════

/**
 * The structural route to a node of a value: a string is an object key, `null`
 * is an array element. The empty route is the whole value.
 */
export type ValuePath = readonly (string | null)[];

/**
 * How a structured value is redacted. Redaction has no off switch; data whose
 * names are not this program's own is a foreign region (`foreignAt`).
 */
export type Redactor = {
  /**
   * Field names to treat as secrets in addition to _secret suffixes.
   * Matching is exact field-name equality at any nesting level.
   */
  secretNames?: readonly string[];
  /**
   * Exact legacy field names whose string leaves receive URL-aware
   * redaction in addition to _url/_URL fields.
   */
  urlNames?: readonly string[];
  /**
   * Routes to the secret fields to reveal: the ones a caller asked to be handed.
   * A route starts at the root of the value being redacted, which for an event
   * is the event itself.
   *
   * The exception belongs to that place, not to the name: the same name anywhere
   * else stays masked. What the field holds is redacted by its own names, and a
   * secret field above it still masks it unless that one is revealed too. A
   * route that leads nowhere reveals nothing. Argv and bare-URL helpers never
   * use this.
   */
  revealAt?: readonly ValuePath[];
  /**
   * Routes to foreign regions: data carried here, whose names were chosen
   * elsewhere and declare nothing under this convention — the rows of a query,
   * a schema's own definitions, another program's document.
   *
   * Names inside a region are not read, so nothing below it is redacted. Names
   * on the route to it, its own key included, are this value's and keep their
   * meaning: a secret one masks the whole region, and a URL one scrubs its
   * strings.
   *
   * A route that leads nowhere marks nothing. Argv and bare-URL helpers have
   * no structure for a route to select, so this does not apply to them.
   */
  foreignAt?: readonly ValuePath[];
};

/**
 * Format as single-line JSON. Secrets redacted, original keys, raw values.
 * Internal: called by `render` in cli.ts, which is the single public render
 * entry point. Not re-exported from index.ts.
 */
export function formatJsonValue(value: unknown, redactor: Redactor = {}): string {
  const unwrapped = value instanceof Event ? (value.toJSON() as JsonValue) : value;
  return canonicalJsonString(redactedValue(unwrapped, redactor));
}

/**
 * Compact JSON serialization, byte-identical to `JSON.stringify(value)` for
 * every value that contains no LosslessNumber, and additionally correct for
 * values that do: `JSON.stringify` cannot serialize a LosslessNumber (it has
 * no `toJSON` and isn't a boxed Number, so it would fall back to serializing
 * its internal `{value, isLosslessNumber}` fields as if they were user data).
 * lossless-json's `stringify` recognizes LosslessNumber and re-emits its
 * exact literal text unquoted, and matches native JSON.stringify's escaping
 * and formatting for everything else.
 */
function canonicalJsonString(value: JsonValue): string {
  return losslessStringify(value, null, undefined, NUMBER_STRINGIFIERS) ?? "null";
}

// JSON.stringify spells negative zero "0"; the other SDKs keep its sign.
const NUMBER_STRINGIFIERS = [
  { test: (value: unknown) => Object.is(value, -0), stringify: () => "-0" },
];

/**
 * Format as multi-line YAML. Structure-preserving: like JSON, original keys,
 * scalar types, and numeric semantics are kept after redaction.
 * Internal: called by `render` in cli.ts, which is the single public render
 * entry point. Not re-exported from index.ts.
 */
export function formatYamlValue(value: unknown, redactor: Redactor = {}): string {
  const unwrapped = value instanceof Event ? (value.toJSON() as JsonValue) : value;
  const redacted = redactedValue(unwrapped, redactor);
  const lines = ["---"];
  renderYamlRaw(redacted, 0, lines);
  return lines.join("\n");
}

/**
 * Format as one line: the redacted JSON flattened into `path=value` pairs, or
 * the compact JSON alone when the root is not a nonempty object.
 * Internal: called by `render` in cli.ts, which is the single public render
 * entry point. Not re-exported from index.ts.
 */
export function formatPlainValue(value: unknown, redactor: Redactor = {}): string {
  const unwrapped = value instanceof Event ? (value.toJSON() as JsonValue) : value;
  const pairs: [string, string][] = [];
  collectPlainPairs(redactedValue(unwrapped, redactor), "", pairs);
  pairs.sort(([a], [b]) => jcsCompare(a, b));
  return pairs.map(([path, leaf]) => (path ? `${path}=${leaf}` : leaf)).join(" ");
}

// ═══════════════════════════════════════════
// Public API: Redaction & Utility
// ═══════════════════════════════════════════

/** Return a JSON-safe copy redacted by `redactor` (default: by suffixes alone). */
export function redactedValue(value: unknown, redactor: Redactor = {}): JsonValue {
  return redactedValueAt([], value, redactor);
}

/**
 * Redact `value` as the node found at `path` inside a larger value: the result
 * is what that node looks like in `redactedValue` of the whole.
 *
 * Taking a node out of its document drops the names above it, and those names
 * are what redaction reads, so `path` carries them back: a secret key on it
 * masks the node whole (a secret field which is itself `null` stays `null`), a
 * URL key scrubs every string the node holds, and `foreignAt` routes are read
 * from the document's root.
 */
export function redactedValueAt(path: ValuePath, value: unknown, redactor: Redactor = {}): JsonValue {
  let walk = Walk.root(redactor);
  for (let index = 0; index < path.length; index++) {
    if (walk.isTooDeep()) break;
    const step = path[index];
    if (walk.masks(step)) {
      // The null exemption belongs to the secret field itself. A node below
      // one was inside a value the whole render hides.
      return index + 1 === path.length && value === null ? null : REDACTED_MARKER;
    }
    walk = walk.child(step);
  }
  return walk.redact(sanitizeForJson(value, new WeakSet(), path.length));
}

/**
 * Whether the node at `path` is secret by name: some object key on the route,
 * outside any foreign region, is secret and not revealed. This is the gate for
 * a caller about to print the raw node. A URL field on the route does not
 * count; `redactedValueAt` answers that from the value.
 */
export function isSecretPath(path: ValuePath, redactor: Redactor = {}): boolean {
  let walk = Walk.root(redactor);
  return path.some((step) => {
    const masked = walk.masks(step);
    walk = walk.child(step);
    return masked;
  });
}

/**
 * Redact secret components of a single URL string.
 *
 * A query parameter is redacted iff its (form-decoded) name ends in
 * _secret in any name style, or matches an exact entry in secretNames. A
 * fragment written
 * in the same `k=v&k=v` shape — how an OAuth implicit-flow response carries its
 * token — is redacted by that same rule; any other fragment passes through
 * byte-for-byte. The userinfo password (scheme://user:pass@host) is always
 * redacted as a structural rule. Only the secret spans are replaced with "***";
 * every other byte is preserved. A string that is not a single,
 * whitespace-free, scheme-prefixed URL (including a URL embedded in surrounding
 * prose) is returned unchanged.
 */
export function redactUrlSecrets(
  url: string,
  redactor: Redactor = {},
): string {
  const redacted = redactUrlInStr(url, secretNameSet(redactor));
  return redacted ?? url;
}

/**
 * Redact complete scheme-prefixed URL spans embedded in prose.
 *
 * This helper is explicit and URL-only: surrounding text is never scanned for
 * secret-looking names or values.
 */
export function redactUrlsInText(
  text: string,
  redactor: Redactor = {},
): string {
  return redactUrlsInTextWithContext(text, contextFromRedactor(redactor));
}

/**
 * Redact a command line by the names of its long flags, as the fields of the
 * same names are redacted.
 *
 * The value of a secret flag (`--api-key-secret`, or an exact `secretNames`
 * entry) is replaced by `***`. The value of a URL flag (`--proxy-url`, or an
 * exact `urlNames` entry) is scrubbed as a URL field is. Both hold for
 * `--flag=value` and `--flag value`. Everything else is preserved byte-for-byte.
 *
 * Free text is deliberately never scanned: a bare `api_key_secret=sk-live`
 * positional, or a secret-looking token after a non-secret flag, is left alone.
 * AFDATA decides sensitivity from the *field name*, and argv is no exception —
 * rename the flag rather than pattern-matching values.
 *
 * The token after a secret flag is masked whatever it looks like: a command
 * line does not say whether the flag took a value, and a secret may begin with
 * a dash. After a URL flag, a token that starts with `--` is read as the next
 * flag, because no URL starts that way.
 *
 * Only long (`--`) flags are recognized, matching the convention's
 * long-flags-only rule.
 *
 * Intended for CLIs that record their own invocation — startup diagnostics,
 * audit trails, crash reports — where writing argv verbatim would put a
 * credential in the log.
 */
export function redactArgv(
  args: readonly string[],
  redactor: Redactor = {},
): string[] {
  const context = contextFromRedactor(redactor);
  const out: string[] = [];
  // What the flag before this token says of its value.
  let valueOf: Protection | null = null;
  for (const arg of args) {
    const previous = valueOf;
    valueOf = null;
    const flag = arg.startsWith("--") ? arg.slice(2) : null;
    if (previous === "secret") {
      // The token may itself be a protected flag, when the one before it took no
      // value; the token after it is then a value too.
      if (flag !== null) valueOf = protectedFlag(flag, context);
      out.push(REDACTED_MARKER);
    } else if (flag !== null) {
      const equals = flag.indexOf("=");
      if (equals < 0) {
        valueOf = protectedFlag(flag, context);
        out.push(arg);
        continue;
      }
      const name = flag.slice(0, equals);
      const protection = protectedFlag(name, context);
      if (protection === "secret") {
        out.push(`--${name}=${REDACTED_MARKER}`);
      } else if (protection === "url") {
        out.push(`--${name}=${redactUrlFieldValue(flag.slice(equals + 1), context.secretNames)}`);
      } else {
        out.push(arg);
      }
    } else {
      out.push(previous === "url" ? redactUrlFieldValue(arg, context.secretNames) : arg);
    }
  }
  return out;
}

/** How the value under a name is protected: hidden whole, or scrubbed as a URL. */
type Protection = "secret" | "url";

/**
 * What a long flag's name says of its value, in its kebab-case spelling or the
 * snake_case field spelling the convention is defined in.
 */
function protectedFlag(name: string, context: RedactionContext): Protection | null {
  const field = name.replace(/-/gu, "_");
  if (isSecretKey(field, context.secretNames) || isSecretKey(name, context.secretNames)) {
    return "secret";
  }
  return isUrlKey(field, context) || isUrlKey(name, context) ? "url" : null;
}

/**
 * Normalize a fixed UTC offset string to "UTC" or ±HH:MM.
 * This helper handles fixed offsets only; IANA timezone names and DST rules
 * are intentionally out of scope.
 */
export function normalizeUtcOffset(value: string): string | null {
  const s = trimAscii(value);
  if (s.toLowerCase() === "utc" || s.toLowerCase() === "z") return "UTC";
  if (!s || (s[0] !== "+" && s[0] !== "-")) return null;
  const parsed = parseUtcOffsetBody(s.slice(1));
  if (parsed === null) return null;
  const [hours, minutes] = parsed;
  if (hours > 23 || minutes > 59) return null;
  if (hours === 0 && minutes === 0) return "UTC";
  return `${s[0]}${hours.toString().padStart(2, "0")}:${minutes.toString().padStart(2, "0")}`;
}

/** Return true when value is an RFC 3339 full-date (YYYY-MM-DD). */
export function isValidRfc3339Date(value: string): boolean {
  if (value.length !== 10 || value[4] !== "-" || value[7] !== "-") return false;
  const year = parseFixedDigits(value.slice(0, 4));
  const month = parseFixedDigits(value.slice(5, 7));
  const day = parseFixedDigits(value.slice(8, 10));
  if (year === null || month === null || day === null) return false;
  return month >= 1 && month <= 12 && day >= 1 && day <= daysInMonth(year, month);
}

/** Return true when value is an RFC 3339 partial-time (HH:MM:SS[.fraction]). */
export function isValidRfc3339Time(value: string): boolean {
  if (value.length < 8 || value[2] !== ":" || value[5] !== ":") return false;
  const hour = parseFixedDigits(value.slice(0, 2));
  const minute = parseFixedDigits(value.slice(3, 5));
  const second = parseFixedDigits(value.slice(6, 8));
  if (hour === null || minute === null || second === null) return false;
  if (hour > 23 || minute > 59 || second > 59) return false;
  if (value.length === 8) return true;
  return value[8] === "." && value.length > 9 && /^[0-9]+$/.test(value.slice(9));
}

/**
 * Return true when value is a complete RFC 3339 date-time, such as
 * 2026-02-14T10:30:00Z or 2026-02-14T10:30:00.5+08:00. Composed from
 * isValidRfc3339Date and isValidRfc3339Time: a full-date, a T/t separator, a
 * partial-time (with optional fractional seconds), and a mandatory time-offset
 * (Z/z or ±HH:MM with HH in 00..23 and MM in 00..59). The offset is required, so
 * a bare 2026-02-14T10:30:00 is rejected; a space separator is rejected; and a
 * leap second (:60) is rejected, matching isValidRfc3339Time. Non-ASCII is rejected.
 */
export function isValidRfc3339(value: string): boolean {
  if (value.length < 20 || !/^[\x00-\x7F]*$/.test(value)) return false;
  if (!isValidRfc3339Date(value.slice(0, 10))) return false;
  if (value[10] !== "T" && value[10] !== "t") return false;
  const rest = value.slice(11);
  const last = rest[rest.length - 1];
  let partial: string;
  if (last === "Z" || last === "z") {
    partial = rest.slice(0, -1);
  } else {
    if (rest.length < 6 || !isRfc3339NumOffset(rest.slice(-6))) return false;
    partial = rest.slice(0, -6);
  }
  return isValidRfc3339Time(partial);
}

function isRfc3339NumOffset(offset: string): boolean {
  if (offset.length !== 6 || (offset[0] !== "+" && offset[0] !== "-") || offset[3] !== ":") {
    return false;
  }
  const hours = parseFixedDigits(offset.slice(1, 3));
  const minutes = parseFixedDigits(offset.slice(4, 6));
  if (hours === null || minutes === null) return false;
  return hours <= 23 && minutes <= 59;
}

/**
 * Return true when value is a structurally well-formed BCP 47 (RFC 5646) language tag.
 * A grammar-level check, not a registry lookup: hyphen-separated ASCII-alphanumeric
 * subtags (each 1-8 chars) whose primary subtag is a 2-3 letter language code or the
 * x/i privateuse/grandfathered lead. Rejects the POSIX underscore form (zh_CN), empty
 * or misplaced hyphens, non-ASCII, and out-of-range primaries such as chinese. Does not
 * verify that subtags are registered with IANA.
 */
export function isValidBcp47(value: string): boolean {
  if (!value) return false;
  const subtags = value.split("-");
  if (subtags.findIndex((subtag) => subtag.toLowerCase() === "x") === subtags.length - 1 || value.toLowerCase() === "i") return false;
  for (let index = 0; index < subtags.length; index++) {
    const subtag = subtags[index];
    if (subtag.length < 1 || subtag.length > 8 || /[^A-Za-z0-9]/.test(subtag)) {
      return false;
    }
    if (index === 0) {
      const isLanguage = subtag.length >= 2 && subtag.length <= 3 && !/[^A-Za-z]/.test(subtag);
      const isSpecial = /^[xi]$/i.test(subtag);
      if (!isLanguage && !isSpecial) return false;
    }
  }
  return true;
}

function parseUtcOffsetBody(body: string): [number, number] | null {
  if (!body) return null;
  if (body.includes(":")) {
    const parts = body.split(":");
    if (parts.length !== 2) return null;
    const [hours, minutes] = parts;
    if (!hours || hours.length > 2 || minutes.length !== 2) return null;
    if (!/^[0-9]+$/.test(hours) || !/^[0-9]+$/.test(minutes)) return null;
    return [Number(hours), Number(minutes)];
  }
  if (!/^[0-9]+$/.test(body)) return null;
  if (body.length === 1 || body.length === 2) return [Number(body), 0];
  if (body.length === 4) return [Number(body.slice(0, 2)), Number(body.slice(2))];
  return null;
}

function parseFixedDigits(value: string): number | null {
  if (!/^[0-9]+$/.test(value)) return null;
  return Number(value);
}

function daysInMonth(year: number, month: number): number {
  if ([1, 3, 5, 7, 8, 10, 12].includes(month)) return 31;
  if ([4, 6, 9, 11].includes(month)) return 30;
  if (month === 2) return isLeapYear(year) ? 29 : 28;
  return 0;
}

function isLeapYear(year: number): boolean {
  return year % 4 === 0 && (year % 100 !== 0 || year % 400 === 0);
}

// ═══════════════════════════════════════════
// Secret Redaction
// ═══════════════════════════════════════════

/** The scalar every redacted span, value, and subtree is replaced with. */
const REDACTED_MARKER = "***";

type RedactionContext = {
  secretNames: ReadonlySet<string>;
  urlNames: ReadonlySet<string>;
};

function secretNameSet(redactor: Redactor): ReadonlySet<string> {
  return new Set(redactor.secretNames ?? []);
}

function contextFromRedactor(redactor: Redactor): RedactionContext {
  return {
    secretNames: secretNameSet(redactor),
    urlNames: new Set(redactor.urlNames ?? []),
  };
}

function isSecretKey(key: string, secretNames: ReadonlySet<string>): boolean {
  return classify(key) === "_secret" || secretNames.has(key);
}

function isUrlKey(key: string, context: RedactionContext): boolean {
  return classify(key) === "_url" || context.urlNames.has(key);
}

const MAX_DEPTH = 256;
const MAX_DEPTH_MARKER = "<afdata:max-depth>";

/**
 * What is left, at one node, of each marked route that agrees with the steps
 * taken to get there.
 */
class Routes {
  constructor(private readonly ahead: readonly ValuePath[]) {}

  /** Whether a route ends at the node itself. */
  startHere(): boolean {
    return this.ahead.some((route) => route.length === 0);
  }

  /** Whether a route ends at the member `key`. */
  endAt(key: string): boolean {
    return this.ahead.some((route) => route.length === 1 && route[0] === key);
  }

  /** The routes ahead of an object member, or (`null`) of an array element. */
  enter(step: string | null): Routes {
    return new Routes(
      this.ahead.filter((route) => route.length > 0 && route[0] === step).map((route) => route.slice(1)),
    );
  }
}

/**
 * The structured walk standing at one node, with everything the names above it
 * decided. Redacting a whole value and judging a node by its route are the
 * same walk, so the two cannot disagree.
 */
class Walk {
  private constructor(
    private readonly context: RedactionContext,
    private readonly regions: Routes,
    private readonly reveal: Routes,
    private readonly depth: number,
    /** Below a URL field: strings are scrubbed. */
    private readonly inUrl: boolean,
    /** In a foreign region: names are not read. */
    private readonly foreign: boolean,
  ) {}

  static root(redactor: Redactor): Walk {
    const regions = new Routes(redactor.foreignAt ?? []);
    return new Walk(contextFromRedactor(redactor), regions, new Routes(redactor.revealAt ?? []), 0, false, regions.startHere());
  }

  private masksKey(key: string): boolean {
    return !this.foreign && isSecretKey(key, this.context.secretNames) && !this.reveal.endAt(key);
  }

  masks(step: string | null): boolean {
    return step !== null && this.masksKey(step);
  }

  child(step: string | null): Walk {
    const regions = this.regions.enter(step);
    return new Walk(
      this.context,
      regions,
      this.reveal.enter(step),
      this.depth + 1,
      this.inUrl || (!this.foreign && step !== null && isUrlKey(step, this.context)),
      this.foreign || regions.startHere(),
    );
  }

  /** Whether nothing at or below this node can change. */
  private isSettled(): boolean {
    return this.foreign && !this.inUrl;
  }

  isTooDeep(): boolean {
    return this.depth >= MAX_DEPTH && !this.isSettled();
  }

  /** Redact a sanitized copy, in place where it is a container. */
  redact(value: JsonValue): JsonValue {
    if (this.isSettled()) return value;
    if (this.isTooDeep()) return MAX_DEPTH_MARKER;
    if (isObject(value)) {
      for (const key of Object.keys(value)) {
        const item = value[key];
        if (!this.masksKey(key)) {
          value[key] = this.child(key).redact(item);
        } else if (item !== null) {
          // A null secret is an absent secret. Masking it would manufacture the
          // appearance of a configured credential — readers cannot tell
          // "***"-because-set from "***"-because-null. Redaction hides a value
          // that exists; it does not invent one.
          value[key] = REDACTED_MARKER;
        }
      }
    } else if (Array.isArray(value)) {
      const element = this.child(null);
      for (let i = 0; i < value.length; i++) value[i] = element.redact(value[i]);
    } else if (typeof value === "string" && this.inUrl) {
      return redactUrlFieldValue(value, this.context.secretNames);
    }
    return value;
  }
}

// ═══════════════════════════════════════════
// URL Secret Redaction
// ═══════════════════════════════════════════

/**
 * Redact secret components of a single URL string, returning the redacted URL
 * when s is a processable URL, or null when it is not (so callers can keep the
 * original). Only secret spans change; all other bytes are preserved.
 */
function redactUrlInStr(s: string, secretNames: ReadonlySet<string>, depth = 0): string | null {
  // Precondition (spec): a single, whitespace-free, scheme-prefixed URL.
  // The gate is scheme + no-whitespace only — NOT "parses via `new URL`". Span
  // location below is purely byte-wise (we never re-serialize the URL), so a
  // `new URL` gate would only diverge across languages — it rejects inputs
  // (ports > 65535, empty host) that other languages' URL libraries accept, and
  // rejecting here would silently leak secrets in the values it rejects.
  if (!s.includes("://") || !isSingleUrl(s)) {
    return null;
  }
  // Bound recursive redirect inspection, failing closed before stack growth.
  if (depth >= 16) return REDACTED_MARKER;
  const schemeSep = s.indexOf("://");
  const scheme = s.slice(0, schemeSep);
  const rest = s.slice(schemeSep + 3);

  // Authority runs from after "://" to the first '/', '?', or '#'.
  let authEnd = rest.length;
  for (let i = 0; i < rest.length; i++) {
    const c = rest[i];
    if (c === "/" || c === "?" || c === "#") {
      authEnd = i;
      break;
    }
  }
  // An unencoded '?' or '#' inside a password ends that authority early and
  // leaves the rest of the password in the query or fragment. When a ':'
  // precedes that early end and an '@' follows it before the first '/', the
  // userinfo runs to that '@' — how libpq reads such a connection string.
  const slash = rest.indexOf("/");
  const firstSlash = slash < 0 ? rest.length : slash;
  const at = rest.slice(0, firstSlash).lastIndexOf("@");
  if (rest.slice(0, authEnd).includes(":") && at > authEnd) {
    authEnd = rest.length;
    for (let i = at; i < rest.length; i++) {
      const c = rest[i];
      if (c === "/" || c === "?" || c === "#") {
        authEnd = i;
        break;
      }
    }
  }
  const authority = rest.slice(0, authEnd);
  const remainder = rest.slice(authEnd);

  // An unencoded '/' inside a password ends the authority at a "port" that is
  // not a number, with the '@' somewhere after it. Where the password ends
  // cannot be known, so the whole value is replaced.
  if (!authority.includes("@") && hasNonNumericPort(authority) && remainder.includes("@")) {
    return REDACTED_MARKER;
  }

  const newAuthority = redactUserinfoPassword(authority);

  return `${scheme}://${newAuthority}${redactReferenceTail(remainder, secretNames, depth)}`;
}

/**
 * Redact secret-named parameters of a `path[?query][#fragment]` tail. The tail
 * of an absolute URL and a whole relative reference (`/cb?code_secret=x`,
 * `?code_secret=x`) share this one rule: a relative `_url` value must not carry
 * a secret that the same value spelled with a scheme and host would have lost.
 */
function redactReferenceTail(remainder: string, secretNames: ReadonlySet<string>, depth: number): string {
  // `remainder` is `path[?query][#fragment]`; '#' ends the query, so split the
  // fragment off first and the query out of what is left.
  const hash = remainder.indexOf("#");
  const beforeFragment = hash >= 0 ? remainder.slice(0, hash) : remainder;
  const fragment = hash >= 0 ? remainder.slice(hash + 1) : null;

  const q = beforeFragment.indexOf("?");
  const newBeforeFragment =
    q >= 0
      ? `${beforeFragment.slice(0, q)}?${redactQuery(beforeFragment.slice(q + 1), secretNames, depth)}`
      : beforeFragment;
  // A fragment gets the same treatment as the query: `k=v&k=v` after the '#' is
  // exactly how an OAuth implicit-flow response hands back a token, so a
  // secret-named fragment parameter must not survive where the identically
  // named query parameter would not. A fragment that is not in that shape has
  // no '=' in its segments and passes through byte-for-byte.
  // A hash route (`#/cb?k=v`) carries its parameters after its first '?',
  // while a form reader keeps that '?' inside a value; redact both readings:
  // the fragment as parameters first, so a secret value absorbs its '?',
  // then whatever follows the first '?' that survives.
  let newFragment = "";
  if (fragment !== null) {
    const params = redactQuery(fragment, secretNames, depth);
    const routeQuery = params.indexOf("?");
    newFragment =
      routeQuery >= 0
        ? `#${params.slice(0, routeQuery)}?${redactQuery(params.slice(routeQuery + 1), secretNames, depth)}`
        : `#${params}`;
  }

  return `${newBeforeFragment}${newFragment}`;
}

function redactUrlsInTextWithContext(text: string, context: RedactionContext): string {
  const output: string[] = [];
  let copiedThrough = 0;
  let searchFrom = 0;
  while (true) {
    const span = nextSchemeUrlSpan(text, searchFrom);
    if (span === null) break;
    const [start, end] = span;
    output.push(text.slice(copiedThrough, start));
    const url = text.slice(start, end);
    output.push(redactUrlInStr(url, context.secretNames) ?? url);
    copiedThrough = end;
    searchFrom = end;
  }
  if (output.length === 0) return text;
  output.push(text.slice(copiedThrough));
  return output.join("");
}

function nextSchemeUrlSpan(text: string, startAt: number): [number, number] | null {
  let start = startAt;
  while (start < text.length) {
    // Only consider the head of a maximal scheme-byte run: a scheme cannot begin
    // mid-run, so a position whose predecessor is a scheme byte was already
    // covered by the run that contains it.
    const atRunHead = start === 0 || !isSchemeCodeUnit(text.charCodeAt(start - 1));
    if (atRunHead) {
      let schemeEnd = start;
      while (schemeEnd < text.length && isSchemeCodeUnit(text.charCodeAt(schemeEnd))) {
        schemeEnd += 1;
      }
      // A scheme must start with a letter, but the run need not: prose like
      // "2https://h/?token_secret=x" glues a digit onto the URL. Retry from the
      // first letter *inside* the run instead of abandoning the span — giving up
      // there fails open and leaks the whole query.
      let schemeStart = -1;
      for (let i = start; i < schemeEnd; i++) {
        if (isAsciiAlpha(text.charCodeAt(i))) {
          schemeStart = i;
          break;
        }
      }
      if (schemeStart >= 0 && text.startsWith("://", schemeEnd)) {
        let end = schemeEnd + 3;
        while (
          end < text.length
          && !isSpanTerminatorWhitespace(text.charCodeAt(end))
          && !isTextUrlDelimiter(text[end])
        ) {
          end += 1;
        }
        while (
          end > schemeEnd + 3
          && isTrailingTextUrlPunctuation(text[end - 1])
        ) {
          end -= 1;
        }
        if (end > schemeEnd + 3) return [schemeStart, end];
      }
    }
    start += 1;
  }
  return null;
}

function isSchemeCodeUnit(code: number): boolean {
  return isAsciiAlphanumeric(code) || code === 0x2b || code === 0x2d || code === 0x2e;
}

/**
 * True for a code unit that ends a URL span in prose: the Unicode `White_Space`
 * property, written out here instead of delegated to `/\s/u`.
 *
 * The four AFDATA implementations must cut the span at the same byte, and each
 * language's native predicate covers a different set — `\s` counts U+FEFF but
 * not U+0085, Python's `str.isspace()` counts U+001C–U+001F, Rust and Go count
 * neither. Divergence is a defect in both directions: ending a span early leaves
 * the rest of the query readable, and ending it late pulls the following prose
 * into the URL, where redacting the parameter it lands in deletes it. So the set
 * is enumerated, and it is generous — a redaction helper exists to keep a log
 * line readable, so anything a human reads as a space must end the URL.
 *
 * Two exclusions are deliberate, not oversights:
 * - **U+FEFF** (zero-width no-break space) is not `White_Space`. `\s` counts it,
 *   which is what used to cut a URL carrying it short and leave the secret after
 *   it in the clear. It must not creep back in.
 * - **U+001C–U+001F** (the file/group/record/unit separators) are not
 *   `White_Space` either; only Python's `str.isspace()` counted them.
 *
 * This is a different question from `isSingleUrl`, which asks whether a whole
 * string is one URL and stays ASCII-only. A span this scanner produces contains
 * no whitespace at all, so it satisfies that stricter gate either way.
 */
function isSpanTerminatorWhitespace(code: number): boolean {
  return (
    // TAB, LF, VT, FF, CR, SPACE
    (code >= 0x09 && code <= 0x0d)
    || code === 0x20
    // NEL, NBSP, OGHAM SPACE MARK
    || code === 0x85
    || code === 0xa0
    || code === 0x1680
    // EN QUAD .. HAIR SPACE
    || (code >= 0x2000 && code <= 0x200a)
    // LINE SEPARATOR, PARAGRAPH SEPARATOR, NARROW NO-BREAK SPACE,
    // MEDIUM MATHEMATICAL SPACE, IDEOGRAPHIC SPACE
    || code === 0x2028
    || code === 0x2029
    || code === 0x202f
    || code === 0x205f
    || code === 0x3000
  );
}

function isTextUrlDelimiter(character: string): boolean {
  return "\"'<>`，。；！？）》】」』".includes(character);
}

function isTrailingTextUrlPunctuation(character: string): boolean {
  return ".,;!)]}，。；！）》】".includes(character);
}

/**
 * Redact the value of a URL field. Whitespace around it is no part of the URL:
 * it is set aside and written back as it was, unless the URL inside cannot be
 * read, when the whole value is replaced.
 */
function redactUrlFieldValue(s: string, secretNames: ReadonlySet<string>): string {
  let start = 0;
  let end = s.length;
  while (start < end && isSpanTerminatorWhitespace(s.charCodeAt(start))) start += 1;
  while (end > start && isSpanTerminatorWhitespace(s.charCodeAt(end - 1))) end -= 1;
  const url = s.slice(start, end);
  const redacted = redactBareUrlField(url, secretNames);
  if (redacted === url) return s;
  if (redacted === REDACTED_MARKER) return REDACTED_MARKER;
  return `${s.slice(0, start)}${redacted}${s.slice(end)}`;
}

/** `redactUrlFieldValue` of a value with no surrounding whitespace. */
function redactBareUrlField(url: string, secretNames: ReadonlySet<string>): string {
  if ([...url].some(c => isSpanTerminatorWhitespace(c.charCodeAt(0)))) return REDACTED_MARKER;
  const absolute = redactUrlInStr(url, secretNames);
  if (absolute !== null) return absolute;
  // A `mailto` URL names an address, so its '@' is no credential sigil. A ':'
  // or "//" before the parameters makes it something else than an address.
  const address = /^mailto:([^?#]*)/i.exec(url)?.[1];
  const isAddress = address !== undefined && !address.includes(":") && !address.includes("//");
  if (!isAddress && (url.includes("@") || url.includes("://"))) return REDACTED_MARKER;
  return redactReferenceTail(url, secretNames, 0);
}

/**
 * Replace the userinfo password (user:pass@) with "***", preserving the
 * username. Authority without '@', or userinfo without ':', is unchanged.
 */
function redactUserinfoPassword(authority: string): string {
  const at = authority.lastIndexOf("@");
  if (at < 0) return authority;
  const userinfo = authority.slice(0, at);
  const colon = userinfo.indexOf(":");
  if (colon < 0) return authority;
  return `${authority.slice(0, colon)}:${REDACTED_MARKER}${authority.slice(at)}`;
}

/**
 * Redact the values of secret-named query parameters, preserving raw bytes of
 * every other segment (keys, benign values, encoding, ordering, separators).
 */
function redactQuery(query: string, secretNames: ReadonlySet<string>, depth: number): string {
  return query
    .split("&")
    .map((segment) => {
      const eq = segment.indexOf("=");
      if (eq < 0) return segment;
      const rawKey = segment.slice(0, eq);
      const name = formDecode(rawKey);
      if (isSecretKey(name, secretNames)) {
        return `${rawKey}=${REDACTED_MARKER}`;
      }
      // A redirect target carries its own parameters: redact a nested URL in
      // place, or the whole value when it arrived encoded.
      const rawValue = segment.slice(eq + 1);
      const value = formDecode(rawValue);
      let redacted = redactUrlInStr(value, secretNames, depth + 1);
      if (redacted === null && /[?#]/.test(value)
        && !value.includes("@") && !value.includes("://")
        && ![...value].some(c => isSpanTerminatorWhitespace(c.charCodeAt(0)))) {
        redacted = depth + 1 >= 16 ? REDACTED_MARKER : redactReferenceTail(value, secretNames, depth + 1);
      }
      if (redacted !== null && redacted !== value) {
        return value === rawValue ? `${rawKey}=${redacted}` : `${rawKey}=${REDACTED_MARKER}`;
      }
      return segment;
    })
    .join("&");
}

/**
 * True when the authority's text after its last ':' is not a port number. A
 * bracketed IPv6 literal without a port ends in ']' and has none.
 */
function hasNonNumericPort(authority: string): boolean {
  const colon = authority.lastIndexOf(":");
  if (colon < 0 || authority.endsWith("]")) return false;
  return !/^[0-9]*$/.test(authority.slice(colon + 1));
}

/** Form-decode a query-parameter name or value: '+' → space, then percent-decode. */
function formDecode(rawKey: string): string {
  // URLSearchParams keeps malformed escapes literal and replaces invalid
  // UTF-8, while still decoding valid escapes elsewhere in the value. Where a
  // value holds both kinds, Node cuts its non-ASCII characters down to one byte
  // each, so they go in escaped.
  const ascii = unicodeScalarText(rawKey).replace(/[&\u0080-\u{10ffff}]+/gu, encodeURIComponent);
  return new URLSearchParams(`value=${ascii}`).get("value") ?? "";
}

/**
 * True when s begins with a URL scheme (ALPHA *(ALPHA / DIGIT / "+" / "-" /
 * ".") "://") and contains no ASCII whitespace — i.e. a single bare URL, not a
 * URL embedded in prose.
 */
function isSingleUrl(s: string): boolean {
  for (let i = 0; i < s.length; i++) {
    const c = s.charCodeAt(i);
    // ASCII whitespace: tab, LF, VT, FF, CR, space.
    if (c === 0x09 || c === 0x0a || c === 0x0b || c === 0x0c || c === 0x0d || c === 0x20) {
      return false;
    }
  }
  if (s.length === 0) return false;
  const first = s.charCodeAt(0);
  if (!isAsciiAlpha(first)) return false;
  let i = 1;
  while (i < s.length) {
    const c = s.charCodeAt(i);
    if (isAsciiAlphanumeric(c) || c === 0x2b /* + */ || c === 0x2d /* - */ || c === 0x2e /* . */) {
      i += 1;
    } else {
      break;
    }
  }
  return s.slice(i).startsWith("://");
}

function isAsciiAlpha(c: number): boolean {
  return (c >= 0x41 && c <= 0x5a) || (c >= 0x61 && c <= 0x7a);
}

function isAsciiAlphanumeric(c: number): boolean {
  return isAsciiAlpha(c) || (c >= 0x30 && c <= 0x39);
}

// ═══════════════════════════════════════════
// YAML Rendering
// ═══════════════════════════════════════════

function renderYamlRaw(value: JsonValue, indent: number, lines: string[]): void {
  const prefix = "  ".repeat(indent);
  if (isObject(value)) {
    if (Object.keys(value).length === 0) {
      lines.push(`${prefix}{}`);
    }
    for (const key of sortedObjectKeys(value)) {
      renderYamlFieldRaw(prefix, key, value[key], indent, lines);
    }
  } else if (Array.isArray(value)) {
    if (value.length === 0) {
      lines.push(`${prefix}[]`);
    }
    renderYamlArrayRaw(value, indent, lines);
  } else {
    lines.push(`${prefix}${yamlScalar(value)}`);
  }
}

function renderYamlFieldRaw(prefix: string, key: string, value: JsonValue, indent: number, lines: string[]): void {
  if (isObject(value)) {
    if (Object.keys(value).length > 0) {
      lines.push(`${prefix}${yamlKey(key)}:`);
      renderYamlRaw(value, indent + 1, lines);
    } else {
      lines.push(`${prefix}${yamlKey(key)}: {}`);
    }
  } else if (Array.isArray(value)) {
    if (value.length > 0) {
      lines.push(`${prefix}${yamlKey(key)}:`);
      renderYamlArrayRaw(value, indent + 1, lines);
    } else {
      lines.push(`${prefix}${yamlKey(key)}: []`);
    }
  } else {
    lines.push(`${prefix}${yamlKey(key)}: ${yamlScalar(value)}`);
  }
}

function renderYamlArrayRaw(arr: JsonValue[], indent: number, lines: string[]): void {
  const prefix = "  ".repeat(indent);
  for (const item of arr) {
    if (isObject(item)) {
      if (Object.keys(item).length > 0) {
        lines.push(`${prefix}-`);
        renderYamlRaw(item, indent + 1, lines);
      } else {
        lines.push(`${prefix}- {}`);
      }
    } else if (Array.isArray(item)) {
      if (item.length > 0) {
        lines.push(`${prefix}-`);
        renderYamlArrayRaw(item, indent + 1, lines);
      } else {
        lines.push(`${prefix}- []`);
      }
    } else {
      lines.push(`${prefix}- ${yamlScalar(item)}`);
    }
  }
}

function escapeYamlStr(s: string): string {
  return s
    .replace(/\\/g, "\\\\")
    .replace(/"/g, '\\"')
    .replace(/[\x00-\x1f\x7f-\x9f\u2028\u2029\ufffe\uffff]/g, (character) => {
      switch (character) {
        case "\0": return "\\0";
        case "\b": return "\\b";
        case "\t": return "\\t";
        case "\n": return "\\n";
        case "\v": return "\\v";
        case "\f": return "\\f";
        case "\r": return "\\r";
        default: return `\\u${character.charCodeAt(0).toString(16).padStart(4, "0")}`;
      }
    });
}

function yamlKey(key: string): string {
  return /^[A-Za-z0-9_.-]+$/.test(key) && !isAmbiguousYamlKey(key)
    ? key
    : `"${escapeYamlStr(key)}"`;
}

function isAmbiguousYamlKey(key: string): boolean {
  if (["true", "false", "null", "~", ".nan", ".inf", "+.inf", "-.inf"].includes(key.toLowerCase())) {
    return true;
  }
  return ["inf", "infinity", "nan"].includes(key.replace(/^[+-]/, "").toLowerCase())
    || /^[-+]?(?:[0-9]+\.?[0-9]*|\.[0-9]+)(?:[eE][-+]?[0-9]+)?$/.test(key)
    || /^(?:0x[0-9a-fA-F]+|0o[0-7]+)$/.test(key);
}

// ═══════════════════════════════════════════
// Numbers
// ═══════════════════════════════════════════

/**
 * Render a number's literal canonically for YAML/plain: a float literal whose
 * value is an integer below 1e21 in magnitude renders as that integer ("3.0"
 * -> "3", "-0.0" -> "-0"); anything else keeps its digits, placed by
 * placeDecimalPoint. Native numbers and decoded literals share it, and it
 * works on the text so a digit is never lost to a float64 round trip.
 */
function formatNumberLiteral(literal: string): string {
  return integralFloatText(literal) ?? placeDecimalPoint(literal) ?? normalizeExponent(literal);
}

const I64_MIN = -(2n ** 63n);
const I64_MAX = 2n ** 63n - 1n;

/**
 * Spell a non-integral float literal with the notation `Number#toString`
 * picks: positional when the value lies in [1e-6, 1e21), exponent form
 * otherwise. A decoded literal carries its own spelling and the other SDKs'
 * native formatters switch elsewhere, so the choice is made here, on the
 * digits as written. Null for integer literals and exponents beyond i64,
 * which keep their spelling.
 */
function placeDecimalPoint(literal: string): string | null {
  if (!/[.eE]/.test(literal)) return null;
  const sign = literal.startsWith("-") ? "-" : "";
  const unsigned = sign ? literal.slice(1) : literal;
  const e = unsigned.search(/[eE]/);
  const mantissa = e >= 0 ? unsigned.slice(0, e) : unsigned;
  const [whole, fraction = ""] = mantissa.split(".");
  const digits = whole + fraction;
  const significant = digits.replace(/^0+/, "");
  if (!significant) return null;
  const shape = /^([-+]?)0*(\d{0,19})$/.exec(e >= 0 ? unsigned.slice(e + 1) : "0");
  if (!shape || (e >= 0 && unsigned.length === e + 1 + shape[1].length)) return null;
  const exponent = BigInt(shape[1] + (shape[2] || "0"));
  // point: how many significant digits precede the decimal point.
  const point = BigInt(whole.length - (digits.length - significant.length)) + exponent;
  if (exponent < I64_MIN || exponent > I64_MAX || point - 1n < I64_MIN || point > I64_MAX) {
    return null;
  }
  let text: string;
  if (point >= 1n && point <= 21n) {
    const integer = significant.slice(0, Number(point));
    const rest = significant.slice(Number(point));
    if (!rest) return null;
    text = `${integer}.${rest}`;
  } else if (point >= -5n && point <= 0n) {
    text = `0.${"0".repeat(Number(-point))}${significant}`;
  } else {
    const scale = point - 1n;
    const rest = significant.length > 1 ? `.${significant.slice(1)}` : "";
    text = `${significant[0]}${rest}e${scale < 0n ? "-" : "+"}${scale < 0n ? -scale : scale}`;
  }
  return sign + text;
}

function integralFloatText(literal: string): string | null {
  if (!/[.eE]/.test(literal)) return null;
  const negative = literal.startsWith("-");
  const unsigned = negative ? literal.slice(1) : literal;
  const e = unsigned.search(/[eE]/);
  const mantissa = e >= 0 ? unsigned.slice(0, e) : unsigned;
  const [whole, fraction = ""] = mantissa.split(".");
  const digits = whole + fraction;
  if (!/[^0]/.test(digits)) return negative ? "-0" : "0";
  const exponent = e >= 0 ? Number(unsigned.slice(e + 1)) : 0;
  if (!Number.isSafeInteger(exponent)) return null;
  const point = whole.length + exponent;
  const split = Math.min(Math.max(point, 0), digits.length);
  if (/[^0]/.test(digits.slice(split))) return null;
  const padding = Math.min(Math.max(point - digits.length, 0), 22);
  const integer = (digits.slice(0, split) + "0".repeat(padding)).replace(/^0+/, "");
  if (integer.length > 21) return null;
  return (negative ? "-" : "") + (integer || "0");
}

function normalizeExponent(literal: string): string {
  const match = /^(.*?)[eE]([-+]?)0*(\d*)$/.exec(literal);
  if (!match) return literal;
  // An unsigned exponent is positive; spell it like toString() does (e+23).
  return `${match[1]}e${match[2] || "+"}${match[3] || "0"}`;
}

function numberText(value: number): string {
  // `toString` spells negative zero "0"; the canonical form keeps the sign.
  return Object.is(value, -0) ? "-0" : formatNumberLiteral(value.toString());
}

function yamlScalar(value: JsonValue): string {
  if (typeof value === "string") return `"${escapeYamlStr(value)}"`;
  if (value === null) return "null";
  if (typeof value === "boolean") return value.toString();
  if (typeof value === "number") return numberText(value);
  if (typeof value === "bigint") return value.toString();
  // Decoded number: its exact digits, in the same canonical form a native
  // number gets.
  if (isLosslessNumber(value)) return formatNumberLiteral(value.toString());
  return `"${escapeYamlStr(compactJson(value))}"`;
}

// ═══════════════════════════════════════════
// Plain Rendering
// ═══════════════════════════════════════════

/** Flatten nonempty objects into `[path, compact JSON]`; all else is a leaf. */
function collectPlainPairs(value: JsonValue, path: string, pairs: [string, string][]): void {
  if (isObject(value) && Object.keys(value).length > 0) {
    for (const [key, child] of Object.entries(value)) {
      const segment = plainSegment(key);
      collectPlainPairs(child, path ? `${path}.${segment}` : segment, pairs);
    }
  } else {
    pairs.push([path, compactJson(value)]);
  }
}

// Quoting any other key keeps `{"a.b":1}` and `{"a":{"b":1}}` distinct.
function plainSegment(key: string): string {
  return /^[A-Za-z0-9_-]+$/.test(key) ? key : JSON.stringify(key);
}

// ═══════════════════════════════════════════
// Utilities
// ═══════════════════════════════════════════

// Arbitrary JSON names, including __proto__, are own data properties. A normal
// bracket assignment would invoke Object.prototype's legacy prototype setter.
function setJsonField(target: Record<string, JsonValue>, key: string, value: JsonValue): void {
  Object.defineProperty(target, key, { value, enumerable: true, writable: true, configurable: true });
}

function unicodeScalarText(value: string): string {
  const text = value as string & { toWellFormed?: () => string };
  return text.toWellFormed?.()
    ?? value.replace(/[\ud800-\udbff](?![\udc00-\udfff])|(?<![\ud800-\udbff])[\udc00-\udfff]/g, "\ufffd");
}

// The depth bound is for stack safety: it is about native values, not names, so
// no foreign region lifts it.
function sanitizeForJson(value: unknown, stack = new WeakSet<object>(), depth = 0): JsonValue {
  if (depth >= MAX_DEPTH) return MAX_DEPTH_MARKER;
  if (value === null) return null;
  const t = typeof value;
  if (t === "string") return unicodeScalarText(value as string);
  if (t === "boolean") return value as boolean;
  if (t === "number") {
    const n = value as number;
    if (!Number.isFinite(n)) return "<unsupported:number>";
    // An integral number past 2^53 is still a float64, like every SDK's native
    // float, and renders by the same canonical rule. A caller that needs such
    // an integer exactly passes a bigint.
    return n;
  }
  if (t === "bigint") return value as bigint;
  if (t === "undefined") return "<unsupported:undefined>";
  if (t === "function") return "<unsupported:function>";
  if (t === "symbol") return "<unsupported:symbol>";

  // A LosslessNumber (from decodeProtocolEvent) is typeof "object" but must
  // stay opaque: the generic object branch below would otherwise flatten it
  // into its internal {value, isLosslessNumber} fields via Object.entries.
  if (isLosslessNumber(value)) return value as unknown as JsonValue;

  if (value instanceof String) return unicodeScalarText(value.valueOf());
  if (value instanceof Boolean || value instanceof Number) return sanitizeForJson(value.valueOf(), stack, depth);
  if (value instanceof Error) return unicodeScalarText(value.message);
  if (value instanceof Date) {
    if (!Number.isFinite(value.getTime()) || value.getUTCFullYear() < 1 || value.getUTCFullYear() > 9999) {
      return "<unsupported:Date>";
    }
    return value.toISOString().replace(/0+Z$/, "Z").replace(/\.Z$/, "Z");
  }
  if (value instanceof ArrayBuffer || value instanceof Uint8Array || value instanceof Uint8ClampedArray || value instanceof DataView) {
    const bytes = value instanceof ArrayBuffer
      ? new Uint8Array(value)
      : new Uint8Array(value.buffer, value.byteOffset, value.byteLength);
    return btoa(Array.from(bytes, (byte) => String.fromCharCode(byte)).join(""));
  }

  if (ArrayBuffer.isView(value)) return "<unsupported:" + value.constructor.name + ">";

  if (Array.isArray(value) || value instanceof Set) {
    if (stack.has(value)) return "<unsupported:circular>";
    stack.add(value);
    const out = Array.from(value, (item) => sanitizeForJson(item, stack, depth + 1));
    stack.delete(value);
    return out;
  }

  if (typeof value === "object") {
    const obj = value as Record<string, unknown>;
    if (stack.has(obj)) return "<unsupported:circular>";
    stack.add(obj);
    const out: { [key: string]: JsonValue } = {};
    const entries = value instanceof Map ? value.entries() : Object.entries(obj);
    if (Array.isArray(entries) && entries.length === 0) {
      const prototype = Object.getPrototypeOf(obj);
      const type = prototype?.constructor?.name;
      if (type && prototype !== Object.prototype) {
        stack.delete(obj);
        return "<unsupported:" + type + ">";
      }
    }
    for (const [k, v] of entries) {
      let key: string;
      if (typeof k === "string") key = k;
      else if (typeof k === "bigint" || (typeof k === "number" && Number.isInteger(k))) key = String(k);
      else {
        stack.delete(obj);
        return "<unsupported:Map>";
      }
      setJsonField(out, unicodeScalarText(key), sanitizeForJson(v, stack, depth + 1));
    }
    stack.delete(obj);
    return out;
  }

  return "<unsupported:unknown>";
}

function isObject(value: unknown): value is { [key: string]: JsonValue } {
  // isLosslessNumber excludes decoded numbers: a LosslessNumber is
  // typeof "object" but is an opaque scalar leaf, never a plain JSON object —
  // every object-walking function below (redaction, YAML/plain rendering,
  // sortJsonValue, validation) funnels through this check, so excluding it
  // here is the single choke point that keeps LosslessNumber from being
  // destructured into its internal {value, isLosslessNumber} fields.
  return typeof value === "object" && value !== null && !Array.isArray(value) && !isLosslessNumber(value);
}

function sortedObjectKeys(obj: { [key: string]: JsonValue }): string[] {
  return Object.keys(obj).sort(jcsCompare);
}

/**
 * Compact JSON with sorted keys and every number in the canonical form, so a
 * `1.0` reads `1` and a decoded `1e5` reads `100000` in every SDK rather than
 * in each runtime's own JSON spelling.
 */
function compactJson(value: JsonValue): string {
  if (Array.isArray(value)) return `[${value.map(compactJson).join(",")}]`;
  if (isObject(value)) {
    const members = sortedObjectKeys(value).map((key) => `${JSON.stringify(key)}:${compactJson(value[key])}`);
    return `{${members.join(",")}}`;
  }
  if (typeof value === "string") return JSON.stringify(value);
  if (typeof value === "number") return numberText(value);
  if (isLosslessNumber(value)) return formatNumberLiteral(value.toString());
  // null, booleans and bigints.
  return String(value);
}

function jcsCompare(a: string, b: string): number {
  const ua = Array.from(a).flatMap((c) => {
    const cp = c.codePointAt(0)!;
    if (cp > 0xffff) {
      const offset = cp - 0x10000;
      return [0xd800 + (offset >> 10), 0xdc00 + (offset & 0x3ff)];
    }
    return [cp];
  });
  const ub = Array.from(b).flatMap((c) => {
    const cp = c.codePointAt(0)!;
    if (cp > 0xffff) {
      const offset = cp - 0x10000;
      return [0xd800 + (offset >> 10), 0xdc00 + (offset & 0x3ff)];
    }
    return [cp];
  });
  for (let i = 0; i < ua.length && i < ub.length; i++) {
    if (ua[i] !== ub[i]) return ua[i] - ub[i];
  }
  return ua.length - ub.length;
}
