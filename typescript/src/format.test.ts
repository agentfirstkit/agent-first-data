/**
 * Tests for AFDATA output formatting — driven by shared spec/fixtures.
 */

import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import {
  jsonData,
  jsonError,
  jsonProgress,
  jsonLog,
  jsonResult,
  validateProtocolEvent,
  validateProtocolStream,
  Violation,
  ProtocolStreamInvalid,
  type Redactor,
  redactedValue,
  redactedValueAt,
  isSecretPath,
  redactArgv,
  redactUrlSecrets,
  redactUrlsInText,
  type JsonValue,
  normalizeUtcOffset,
  isValidRfc3339Date,
  isValidRfc3339Time,
  isValidRfc3339,
  isValidBcp47,
  decodeProtocolEvent,
  EventDecodeError,
} from "./format.ts";
import { render } from "./cli.ts";

const __dirname = dirname(fileURLToPath(import.meta.url));
const FIXTURES_DIR = join(__dirname, "..", "..", "spec", "fixtures");

function load(name: string): any[] {
  return JSON.parse(readFileSync(join(FIXTURES_DIR, name), "utf-8"));
}

function loadObject(name: string): any {
  return JSON.parse(readFileSync(join(FIXTURES_DIR, name), "utf-8"));
}

describe("arbitrary JSON extension names", () => {
  it("keeps prototype-named fields through every builder and decoding path", () => {
    const extension = JSON.parse('{"__proto__":{"token_secret":"hidden","keep":"visible"}}');
    for (const builder of [
      jsonError("failed", "failed").field("__proto__", extension.__proto__),
      jsonError("failed", "failed").fields(extension),
      jsonError("failed", "failed").fields(new Map(Object.entries(extension))),
    ]) {
      const event = builder.build();
      const rendered = render(event, "json");
      const payload = JSON.parse(rendered).error;
      assert.equal(Object.hasOwn(payload, "__proto__"), true);
      assert.deepEqual(payload.__proto__, { token_secret: "***", keep: "visible" });
      const decoded = decodeProtocolEvent(rendered);
      assert.equal(decoded.kind, "error");
      if (decoded.kind === "error") {
        assert.equal(Object.getPrototypeOf(decoded.fields), Object.prototype);
        assert.equal(Object.hasOwn(decoded.fields, "__proto__"), true);
        assert.deepEqual(decoded.fields.__proto__, payload.__proto__);
      }
    }
  });
});

describe("builder contract fixtures", () => {
  for (const tc of load("builder_contract.json")) {
    it(tc.name, () => {
      let builder = jsonError("code", "message");
      switch (tc.action) {
        case "empty_code": builder = jsonError("", "message"); break;
        case "empty_message": builder = jsonError("code", ""); break;
        case "empty_hint": builder.hint(""); break;
        case "bulk_non_object": builder.fields(1); break;
        case "reserved_field": builder.field("code", "other"); break;
        case "non_object_trace": builder.trace(1 as unknown as Record<string, JsonValue>); break;
        case "unsupported_value": {
          const circular: Record<string, unknown> = {};
          circular.self = circular;
          builder.field("bad", circular as unknown as JsonValue);
          break;
        }
        default: throw new Error(`unknown action ${tc.action}`);
      }
      let event;
      let built = false;
      try {
        event = builder.build();
        built = true;
      } catch (error) {
        assert.ok(error instanceof Violation);
        assert.deepEqual([error.ruleId, error.pointer], tc.violation);
      }
      assert.equal(built, tc.should_build);
      if (built && tc.hint_present !== undefined) {
        const payload = event!.toJSON() as Record<string, JsonValue>;
        assert.equal("hint" in (payload.error as Record<string, JsonValue>), tc.hint_present);
      }
      if (built && tc.rendered_contains !== undefined) {
        assert.ok(render(event!, "json").includes(tc.rendered_contains));
      }
    });
  }
});

function redactionOptions(tc: any): Redactor {
  const opts = tc.options ?? {};
  return {
    secretNames: opts.secret_names ?? [],
    urlNames: opts.url_names ?? [],
    revealAt: opts.reveal_at ?? [],
    ...(opts.foreign ? { foreignAt: opts.foreign } : {}),
  };
}

// --- URL redaction fixtures ---

describe("redact_url fixtures", () => {
  for (const tc of load("redact_url.json")) {
    it(tc.name, () => {
      const options = redactionOptions(tc);
      assert.equal(redactUrlSecrets(tc.input, options), tc.expected);
    });
  }
});

describe("redact_urls_in_text fixtures", () => {
  for (const tc of load("redact_urls_in_text.json")) {
    it(tc.name, () => {
      const options = redactionOptions(tc);
      assert.equal(redactUrlsInText(tc.input, options), tc.expected);
    });
  }
});

// --- argv redaction fixtures ---

describe("redact_argv fixtures", () => {
  for (const tc of load("redact_argv.json")) {
    it(tc.name, () => {
      assert.deepEqual(redactArgv(tc.input, redactionOptions(tc)), tc.expected);
    });
  }
});

describe("redact_argv default helper", () => {
  it("matches an explicitly defaulted call", () => {
    const args = ["tool", "--api-key-secret=sk-live"];
    assert.deepEqual(redactArgv(args), redactArgv(args, { secretNames: [] }));
  });
});

// --- Redact fixtures (default full redaction via redactedValue) ---

describe("redact fixtures", () => {
  for (const tc of load("redact.json")) {
    it(tc.name, () => {
      const input = JSON.parse(JSON.stringify(tc.input));
      assert.deepEqual(redactedValue(input, redactionOptions(tc)), tc.expected);
      // redactedValue returns a copy: the input must be untouched.
      assert.deepEqual(input, tc.input);
    });
  }
});

// --- Redaction options fixtures ---

describe("redaction options fixtures", () => {
  for (const tc of load("redaction_options.json")) {
    it(tc.name, () => {
      const options = redactionOptions(tc);
      const got = redactedValue(tc.input, options);
      assert.deepEqual(got, tc.expected, "value mismatch");

      const gotJson = JSON.parse(render(tc.input as JsonValue, "json", options));
      assert.deepEqual(gotJson, tc.expected, "json mismatch");

      if (tc.expected_yaml !== undefined) {
        assert.equal(render(tc.input as JsonValue, "yaml", options), tc.expected_yaml, "yaml mismatch");
      }
      if (tc.expected_plain !== undefined) {
        assert.equal(render(tc.input as JsonValue, "plain", options), tc.expected_plain, "plain mismatch");
      }
    });
  }
});

describe("security fixtures", () => {
  const fixture = loadObject("security.json");
  for (const tc of fixture.redaction_cases) {
    it(`redaction/${tc.name}`, () => {
      const options = redactionOptions(tc);
      assert.deepEqual(redactedValue(tc.input, options), tc.expected);
      for (const output of [
        render(tc.input as JsonValue, "json", options),
        render(tc.input as JsonValue, "yaml", options),
        render(tc.input as JsonValue, "plain", options),
      ]) {
        for (const needle of tc.must_contain) {
          assert.ok(output.includes(needle), `output missing ${JSON.stringify(needle)}: ${output}`);
        }
        for (const needle of tc.must_not_contain) {
          assert.ok(!output.includes(needle), `output leaked ${JSON.stringify(needle)}: ${output}`);
        }
      }
    });
  }
});

// --- URL fragments carry secrets too ---

describe("url fragment redaction", () => {
  it("redacts fragment params like query params", () => {
    assert.equal(
      redactUrlSecrets("https://h/p?token_secret=QUERYLEAK#token_secret=FRAGLEAK"),
      "https://h/p?token_secret=***#token_secret=***",
    );
  });

  it("redacts fragment params without a query", () => {
    // The OAuth implicit-flow shape: the credential exists only after '#'.
    assert.equal(
      redactUrlSecrets("https://h/cb#access_token_secret=abc&state=xyz"),
      "https://h/cb#access_token_secret=***&state=xyz",
    );
  });

  it("preserves a fragment that is not in k=v shape", () => {
    for (const url of ["https://h/p?a=1#section", "https://h/p#", "https://h/p#a/b?c"]) {
      assert.equal(redactUrlSecrets(url), url);
    }
  });

  it("honors secretNames inside the fragment", () => {
    assert.equal(
      redactUrlSecrets("https://h/cb#token=abc&page=2", { secretNames: ["token"] }),
      "https://h/cb#token=***&page=2",
    );
  });

  it("redacts a fragment param inside a _url field", () => {
    // The `_url` suffix routes the field value through the same URL logic.
    assert.deepEqual(redactedValue({ callback_url: "https://h/cb#id_token_secret=abc&state=1" }), {
      callback_url: "https://h/cb#id_token_secret=***&state=1",
    });
  });
});

// --- Redaction across value, argv, url ---

describe("redaction across value, argv and url", () => {
  const scopedValue = () => ({
    result: { api_key_secret: "sk-result" },
    trace: { api_key_secret: "sk-trace" },
  });
  const argv = () => ["tool", "--api-key-secret=sk-live"];
  const url = "https://u:pw@h/cb?token_secret=abc";

  it("redacts every path", () => {
    assert.deepEqual(redactedValue(scopedValue()), {
      result: { api_key_secret: "***" },
      trace: { api_key_secret: "***" },
    });
    assert.deepEqual(redactArgv(argv()), ["tool", "--api-key-secret=***"]);
    assert.equal(redactUrlSecrets(url), "https://u:***@h/cb?token_secret=***");
  });

  it("foreign regions apply to values and never to argv or a bare url", () => {
    const options = { foreignAt: [["result"]] };
    assert.deepEqual(redactedValue(scopedValue(), options), {
      result: { api_key_secret: "sk-result" },
      trace: { api_key_secret: "***" },
    });
    // An untyped caller can hand these helpers the bag it gives redactedValue.
    assert.deepEqual(redactArgv(argv(), options as Parameters<typeof redactArgv>[1]), ["tool", "--api-key-secret=***"]);
    assert.equal(
      redactUrlSecrets(url, { foreignAt: [[]] } as Parameters<typeof redactUrlSecrets>[1]),
      "https://u:***@h/cb?token_secret=***",
    );
  });
});

// --- Redaction routes ---

describe("redaction routes", () => {
  it("plain keeps every key and leaves a foreign region unredacted", () => {
    assert.equal(
      render(
        { row: { api_key_secret: "sk-live-xxx", age_ms: 7 }, trace: { request_secret: "top-secret" } },
        "plain",
        { foreignAt: [["row"]] },
      ),
      'row.age_ms=7 row.api_key_secret="sk-live-xxx" trace.request_secret="***"',
    );
  });

  it("reads the route to a region, its own key included", () => {
    const redaction = { foreignAt: [["a_secret", "rows"], ["link_url"], ["list", null, "raw"]] };
    const value = {
      a_secret: { rows: 1 },
      link_url: { key_secret: "https://u:p@h/", size_ms: 1 },
      list: [{ raw: { k_secret: "kept" }, k_secret: "hidden" }],
    };
    assert.deepEqual(redactedValue(value, redaction), {
      a_secret: "***",
      link_url: { key_secret: "https://u:***@h/", size_ms: 1 },
      list: [{ raw: { k_secret: "kept" }, k_secret: "***" }],
    });
  });

  it("a routed node equals the same node in the redacted whole", () => {
    const document: JsonValue = {
      name: "console",
      endpoint_url: "https://reviewer:pw@h/?token_secret=t&page=2",
      mirror_url: ["https://u:pw@a/", { nested: "https://u:pw@b/", key_secret: "k", plain: "mailto:x@y.z" }],
      vault_secret: { inner: { leaf: "x" }, list: [1, 2], gone: null },
      absent_secret: null,
      api_token: "configured-name",
      servers: [{ name: "api_secret", port: 1, password_secret: "p", hook_url: "https://u:pw@d/" }],
      trace: { session_secret: "s", callback_url: "https://u:pw@c/", step: 3 },
      shown_secret: "visible",
    };
    const regions = [
      ["nowhere", null],
      ["trace"],
      ["servers", null],
      ["vault_secret", "inner"],
      ["mirror_url"],
      ["mirror_url", null],
      [],
    ];
    const compare = (options: Redactor, raw: any, shown: any, route: (string | null)[]) => {
      assert.deepEqual(redactedValueAt(route, raw, options), shown, JSON.stringify(route));
      if (raw === null || typeof raw !== "object") return;
      for (const [key, child] of Object.entries(raw)) {
        const step = Array.isArray(raw) ? null : key;
        compare(options, child, shown === "***" ? shown : shown[key], [...route, step]);
      }
    };
    for (const region of regions) {
      const options = { secretNames: ["api_token"], revealAt: [["shown_secret"], ["servers", null, "password_secret"]], foreignAt: [region] };
      compare(options, document, redactedValue(document, options), []);
    }
  });

  it("cuts deep data inside a foreign region too, and never throws", () => {
    let deep: JsonValue = "leaf";
    for (let i = 0; i < 100_000; i++) deep = { next: deep };
    const redaction = { foreignAt: [["rows"]] };
    assert.ok(JSON.stringify(redactedValue({ rows: deep }, redaction)).includes("<afdata:max-depth>"));
    for (const format of ["json", "yaml", "plain"] as const) {
      assert.ok(render({ rows: deep }, format, redaction).includes("<afdata:max-depth>"));
    }
    const route = ["rows", ...Array<string>(300).fill("next")];
    assert.equal(redactedValueAt(route, "leaf", { foreignAt: [["rows"]] }), "<afdata:max-depth>");
  });
});

// --- Protocol fixtures ---
// Result, progress, and log builders receive their complete payload; only the
// error builder owns protocol fields.
// Test cases use "args" vocabulary: "result" (payload), "code"+"message" (error),
// "hint" (→ .hint()), "retryable" (bool → .retryable()), "fields" (→ .fields()),
// "trace" (→ .trace()), and complete progress/log payloads.
// All builder results are deep-compared against fixture "expected".

describe("protocol fixtures", () => {
  for (const tc of load("protocol.json")) {
    it(tc.name, () => {
      if (tc.invalid !== undefined) {
        assert.throws(() => validateProtocolEvent(tc.invalid));
        return;
      }
      let result: any;
      const args = tc.args;
      switch (tc.type) {
        case "result": result = jsonResult(args.result).build().toJSON(); break;
        case "result_trace": result = jsonResult(args.result).trace(args.trace).build().toJSON(); break;
        case "error": result = jsonError(args.code, args.message).build().toJSON(); break;
        case "error_trace": result = jsonError(args.code, args.message).trace(args.trace).build().toJSON(); break;
        case "error_hint": result = jsonError(args.code, args.message).hint(args.hint).build().toJSON(); break;
        case "error_retryable": result = jsonError(args.code, args.message).retryable(args.retryable).build().toJSON(); break;
        case "error_extension_fields": {
          const builder = jsonError(args.code, args.message);
          if (args.fields) {
            builder.fields(args.fields);
          }
          result = builder.build().toJSON();
          break;
        }
        case "data":
        case "data_trace": {
          const builder = jsonData(args.data);
          if (args.trace) {
            builder.trace(args.trace);
          }
          result = builder.build().toJSON();
          break;
        }
        case "progress": {
          const builder = jsonProgress({ message: args.message, ...(args.fields ?? {}) });
          if (args.trace) {
            builder.trace(args.trace);
          }
          result = builder.build().toJSON();
          break;
        }
        case "log": {
          const builder = jsonLog({ level: args.level, message: args.message, ...(args.fields ?? {}) });
          if (args.trace) {
            builder.trace(args.trace);
          }
          result = builder.build().toJSON();
          break;
        }
        default: throw new Error(`unknown type: ${tc.type}`);
      }
      validateProtocolEvent(result);
      // Deep equality check against fixture expected value
      assert.deepEqual(result, tc.expected, `fixture ${tc.name} event mismatch`);
    });
  }
});

describe("protocol stream fixtures", () => {
  for (const tc of load("protocol_streams.json")) {
    it(tc.name, () => {
      if (tc.valid) {
        assert.doesNotThrow(() => validateProtocolStream(tc.events));
      } else {
        assert.throws(() => validateProtocolStream(tc.events));
      }
    });
  }
});

describe("protocol violation fixtures", () => {
  for (const tc of load("protocol_violations.json")) {
    it(tc.name, () => {
      let found: [string, string, string][] = [];
      try {
        validateProtocolStream(tc.events);
      } catch (e) {
        assert.ok(e instanceof ProtocolStreamInvalid);
        assert.equal(e.name, "ProtocolStreamInvalid");
        found = e.violations.map((v) => [v.ruleId, v.pointer, v.message]);
      }
      assert.deepEqual(found, tc.violations);
      tc.events.forEach((event: unknown, index: number) => {
        const prefix = `/${index}`;
        const expected = tc.violations.find(
          ([rule, pointer]: [string, string]) => !rule.startsWith("stream_") && pointer.startsWith(prefix),
        );
        let alone: [string, string, string] | undefined;
        try {
          validateProtocolEvent(event);
        } catch (e) {
          assert.ok(e instanceof Violation);
          assert.equal(e.name, "Violation");
          alone = [e.ruleId, `${prefix}${e.pointer}`, e.message];
        }
        assert.deepEqual(alone, expected);
      });
    });
  }

  it("names the first unexpected field in code point order", () => {
    assert.throws(
      () => validateProtocolEvent({ kind: "result", result: 1, "\u{10000}": 1, "\uffff": 1 }),
      { ruleId: "unexpected_field", pointer: "/\uffff" },
    );
  });
});

// --- decodeProtocolEvent ---

describe("decodeProtocolEvent", () => {
  // Payloads here are deliberately string-only, not numeric: a decoded number
  // is a LosslessNumber (see the module-level fidelity note in format.ts),
  // not a plain JS `number`, so it does not deepEqual a plain-number fixture
  // literal. Numeric decode fidelity has its own dedicated coverage below
  // ("number fidelity fixtures").
  it("decodes a result event", () => {
    const event = jsonResult({ hash: "abc" }).build();
    const decoded = decodeProtocolEvent(render(event, "json"));
    assert.equal(decoded.kind, "result");
    assert.deepEqual((decoded as { result: unknown }).result, { hash: "abc" });
    assert.equal(decoded.trace, undefined);
  });

  it("decodes an error event with extension fields", () => {
    const event = jsonError("not_found", "missing").hint("check the id").field("id", "abc").retryable(true).build();
    const decoded = decodeProtocolEvent(render(event, "json"));
    assert.equal(decoded.kind, "error");
    if (decoded.kind !== "error") throw new Error("expected error");
    assert.equal(decoded.code, "not_found");
    assert.equal(decoded.message, "missing");
    assert.equal(decoded.retryable, true);
    assert.equal(decoded.hint, "check the id");
    assert.deepEqual(decoded.fields, { id: "abc" });
  });

  it("decodes a data event", () => {
    const event = jsonData(["a", null]).trace({ page: 2 }).build();
    const decoded = decodeProtocolEvent(render(event, "json"));
    assert.ok(decoded.kind === "data");
    assert.deepEqual(decoded.data, ["a", null]);
    assert.equal(String(decoded.trace?.page), "2");
  });

  it("decodes a progress event", () => {
    const event = jsonProgress({ message: "halfway", status: "uploading" }).build();
    const decoded = decodeProtocolEvent(render(event, "json"));
    assert.equal(decoded.kind, "progress");
    assert.deepEqual((decoded as { progress: unknown }).progress, { message: "halfway", status: "uploading" });
  });

  it("decodes a log event", () => {
    const event = jsonLog({ level: "warn", message: "slow query" }).build();
    const decoded = decodeProtocolEvent(render(event, "json"));
    assert.equal(decoded.kind, "log");
    assert.deepEqual((decoded as { log: unknown }).log, { level: "warn", message: "slow query" });
  });

  it("every builder stamps the trace and leaves the payload", () => {
    const builders = [
      ["result", jsonResult(["custom", 1])],
      ["data", jsonData(["custom", 1])],
      ["progress", jsonProgress(["custom", 1])],
      ["log", jsonLog(["custom", 1])],
      ["error", jsonError("failed", "m")],
    ] as const;
    for (const [kind, builder] of builders) {
      const before = Date.now();
      const event: Record<string, JsonValue> = builder.timestampNow().build().toJSON();
      const after = Date.now();
      const stamped = (event.trace as { timestamp_epoch_ms: number }).timestamp_epoch_ms;
      assert.ok(stamped >= before && stamped <= after, kind);
      assert.deepEqual(event[kind], kind === "error" ? { code: "failed", message: "m" } : ["custom", 1]);
    }
  });

  it("takes a timestamp and a trace in either order, without touching the caller's object", () => {
    const trace = { duration_ms: 3, timestamp_epoch_ms: 1 };
    const expected = { duration_ms: 3, timestamp_epoch_ms: 5 };
    assert.deepEqual(jsonLog("m").timestampEpochMs(5).trace(trace).build().toJSON().trace, expected);
    assert.deepEqual(jsonLog("m").trace(trace).timestampEpochMs(5).build().toJSON().trace, expected);
    assert.equal(trace.timestamp_epoch_ms, 1);
  });

  it("throws EventDecodeError on invalid JSON", () => {
    assert.throws(() => decodeProtocolEvent("not json"), EventDecodeError);
  });

  it("throws EventDecodeError on an invalid envelope", () => {
    assert.throws(() => decodeProtocolEvent(JSON.stringify({ kind: "result" })), EventDecodeError);
  });

  it("accepts base errors without manufacturing retryable", () => {
    const decoded = decodeProtocolEvent('{"kind":"error","error":{"code":"failed","message":"Failed"}}');
    assert.equal(decoded.kind, "error");
    if (decoded.kind === "error") assert.equal(decoded.retryable, null);
  });
});

// --- Number literal fidelity (shared spec/fixtures/number_fidelity.json) ---
//
// Regression guard for decodeProtocolEvent's lossless-json parse path and
// canonicalJsonString/yamlScalar/compactJson's LosslessNumber handling in
// format.ts (the main cross-language gap this phase closes: plain
// JSON.parse forces every number through float64, corrupting digits).

describe("number fidelity fixtures", () => {
  for (const tc of load("number_fidelity.json")) {
    it(tc.name, () => {
      const decoded = decodeProtocolEvent(tc.input_line);
      assert.equal(decoded.kind, "result", `[number_fidelity/${tc.name}] expected a result event`);
      const result = (decoded as { result: JsonValue }).result;

      const gotJson = render(result, "json");
      assert.equal(gotJson, tc.expected_json, `[number_fidelity/${tc.name}] json mismatch`);

      if (tc.expected_yaml !== undefined) {
        const gotYaml = render(result, "yaml");
        assert.equal(gotYaml, tc.expected_yaml, `[number_fidelity/${tc.name}] yaml mismatch`);
      }
      if (tc.expected_plain !== undefined) {
        const gotPlain = render(result, "plain");
        assert.equal(gotPlain, tc.expected_plain, `[number_fidelity/${tc.name}] plain mismatch`);
      }
    });
  }

  it("renders ordinary decoded numbers as numbers in plain output", () => {
    // decodeProtocolEvent wraps every number, including small ordinary ones.
    const decoded = decodeProtocolEvent(
      JSON.stringify({ kind: "result", result: { duration_ms: 42, size_bytes: 5242880, cpu_percent: 85.5 }, trace: {} }),
    );
    const plain = render((decoded as { result: JsonValue }).result, "plain");
    assert.equal(plain, "cpu_percent=85.5 duration_ms=42 size_bytes=5242880");
  });

  it("renders native bigint exactly and large native numbers as the floats they are", () => {
    assert.equal(render({ amount: 9_007_199_254_740_993n }, "json"), '{"amount":9007199254740993}');
    assert.equal(
      render({ adjustment_usd_cents: -9_223_372_036_854_775_808n }, "plain"),
      "adjustment_usd_cents=-9223372036854775808",
    );
    assert.equal(
      render({ fee_jpy: 1_000_000_000_000_000_000_000n }, "plain"),
      "fee_jpy=1000000000000000000000",
    );
    // A number literal past 2^53 was already rounded when JavaScript parsed
    // it; the float it became renders like any other SDK's native float.
    assert.equal(render({ amount: 9_007_199_254_740_993 }, "json"), '{"amount":9007199254740992}');
    assert.equal(render({ amount: 1e21 }, "yaml"), "---\namount: 1e+21");
  });
});

describe("protocol decode fixtures", () => {
  for (const tc of load("protocol_decode.json")) {
    it(tc.name, () => {
      if (tc.valid) {
        assert.doesNotThrow(() => decodeProtocolEvent(tc.input_line));
      } else {
        assert.throws(() => decodeProtocolEvent(tc.input_line), (error: unknown) => {
          assert.ok(error instanceof EventDecodeError);
          const broken = error.violation && [error.violation.ruleId, error.violation.pointer];
          assert.deepEqual(broken, tc.violation);
          return true;
        });
      }
      if (tc.expected_result_json !== undefined) {
        const decoded = decodeProtocolEvent(tc.input_line);
        assert.equal(decoded.kind, "result");
        assert.equal(render((decoded as { result: JsonValue }).result, "json"), tc.expected_result_json);
      }
    });
  }
});

it("error builder ignores reserved extension fields", () => {
  const event = jsonError("explicit", "message")
    .field("code", "wrong")
    .field("message", "wrong")
    .field("hint", "wrong")
    .field("detail", 1);

  // Attempting to write reserved fields should accumulate errors
  // but not throw until build() is called
  assert.throws(() => event.build(), /extension field "code" is reserved/);
});

// --- ErrorBuilder is the only builder whose build() can throw ---

it("jsonError with empty code throws a Violation only at build()", () => {
  const builder = jsonError("", "message");
  assert.throws(() => builder.build(), (err: unknown) => {
    assert.ok(err instanceof Violation);
    assert.match(err.message, /code must be a non-empty string/);
    return true;
  });
});

it("jsonError with empty message throws a Violation only at build()", () => {
  const builder = jsonError("code", "");
  assert.throws(() => builder.build(), (err: unknown) => {
    assert.ok(err instanceof Violation);
    assert.match(err.message, /message must be a non-empty string/);
    return true;
  });
});

describe("trace accepts only an object", () => {
  const bad: unknown[] = ["text", 1, true, null, [], new Date(0), new Set(), new Map([["a", 1]])];
  const builders = () => [jsonResult({ ok: true }), jsonData([1]), jsonProgress({ current: 1 }), jsonLog({ level: "info" })];

  it("is refused by result, data, progress and log builders where it is passed", () => {
    for (const value of bad) {
      for (const builder of builders()) {
        assert.throws(() => builder.trace(value as Record<string, JsonValue>), Violation);
      }
    }
  });

  it("is refused by the error builder at build()", () => {
    for (const value of bad) {
      const builder = jsonError("code", "message").trace(value as Record<string, JsonValue>);
      assert.throws(() => builder.build(), /trace must be a JSON object/);
    }
  });

  it("leaves an unset or empty trace out of the envelope", () => {
    for (const builder of builders()) {
      const event = builder.trace(undefined).trace({}).build().toJSON() as Record<string, JsonValue>;
      assert.equal("trace" in event, false);
    }
  });
});

it("a builder value of the wrong type is refused, not converted or dropped", () => {
  const text = "false" as unknown as boolean;
  assert.throws(() => jsonError("code", "message").retryable(text).build(), { ruleId: "error_retryable_invalid" });
  const zero = 0 as unknown as string;
  assert.throws(() => jsonError("code", "message").hint(zero).build(), { ruleId: "error_hint_invalid" });
});

it("retryable(false) overrides an earlier retryable(true)", () => {
  const event = jsonError("code", "message").retryable(true).retryable(false).build();
  assert.equal(render(event, "json"), '{"kind":"error","error":{"code":"code","message":"message","retryable":false}}');
  // What a decoded error does not say can be handed on as it is.
  const kept = jsonError("code", "message").retryable(true).retryable(null).build();
  assert.equal(render(kept, "json"), '{"kind":"error","error":{"code":"code","message":"message","retryable":true}}');
  const unsaid = jsonError("code", "message").retryable(undefined).build();
  assert.equal(render(unsaid, "json"), '{"kind":"error","error":{"code":"code","message":"message"}}');
});

it("error fields reject values that do not serialize to an object", () => {
  for (const value of [null, 1, "x", [], new Date(0), new Set(), new Map([[true, 1]])]) {
    assert.throws(() => jsonError("code", "message").fields(value).build(), /fields must be a JSON object/);
  }
});

it("a hint left null, undefined or empty stays unset", () => {
  const event = jsonError("code", "message").hint("kept").hint(null).hint(undefined).hint("").build();
  assert.equal((event.toJSON() as { error: { hint: string } }).error.hint, "kept");
});

// --- Helper fixtures ---

describe("helper fixtures", () => {
  for (const tc of load("helpers.json")) {
    if (tc.name === "normalize_utc_offset") {
      for (const [input, expected] of tc.cases) {
        it(`normalizeUtcOffset ${JSON.stringify(input)} → ${expected}`, () => {
          assert.equal(normalizeUtcOffset(input), expected);
        });
      }
    }
    if (tc.name === "is_valid_rfc3339_date") {
      for (const [input, expected] of tc.cases) {
        it(`isValidRfc3339Date ${JSON.stringify(input)} → ${expected}`, () => {
          assert.equal(isValidRfc3339Date(input), expected);
        });
      }
    }
    if (tc.name === "is_valid_rfc3339_time") {
      for (const [input, expected] of tc.cases) {
        it(`isValidRfc3339Time ${JSON.stringify(input)} → ${expected}`, () => {
          assert.equal(isValidRfc3339Time(input), expected);
        });
      }
    }
    if (tc.name === "is_valid_bcp47") {
      for (const [input, expected] of tc.cases) {
        it(`isValidBcp47 ${JSON.stringify(input)} → ${expected}`, () => {
          assert.equal(isValidBcp47(input), expected);
        });
      }
    }
    if (tc.name === "is_valid_rfc3339") {
      for (const [input, expected] of tc.cases) {
        it(`isValidRfc3339 ${JSON.stringify(input)} → ${expected}`, () => {
          assert.equal(isValidRfc3339(input), expected);
        });
      }
    }
  }
});

describe("output format fixtures", () => {
  for (const tc of load("output_formats.json")) {
    it(tc.name, () => {
      const input = tc.input as JsonValue;

      const jsonText = render(input, "json");
      const gotJson = JSON.parse(jsonText);
      assert.deepEqual(gotJson, tc.expected_json, "json mismatch");
      if (tc.expected_json_text !== undefined) {
        assert.equal(jsonText, tc.expected_json_text, "json text mismatch");
      }

      const gotYaml = render(input, "yaml");
      assert.equal(gotYaml, tc.expected_yaml, "yaml mismatch");

      if (tc.expected_plain !== undefined) {
        const gotPlain = render(input, "plain");
        assert.equal(gotPlain, tc.expected_plain, "plain mismatch");
      }
    });
  }
});

describe("output options", () => {
  it("yaml keeps suffix keys and structure", () => {
    const options: Redactor = { foreignAt: [["rows"]] };
    const out = render({
      code: "result",
      rows: [{ api_key_secret: "sk-live-1", duration_ms: 42 }],
      trace: { request_secret: "top-secret" },
    } as JsonValue, "yaml", options);

    assert.ok(out.includes("rows:\n  -"));
    assert.ok(out.includes('api_key_secret: "sk-live-1"'));
    assert.ok(out.includes("duration_ms: 42"));
    assert.ok(out.includes('request_secret: "***"'));
  });

  it("yaml stream of records has stable separator framing", () => {
    // Simulates how a CLI streams multiple AFDATA records: each record is
    // rendered independently and concatenated. `---` framing must stay
    // stable and each record's raw keys must stay intact and in order.
    const first = render({ kind: "log", duration_ms: 1 } as JsonValue, "yaml");
    const second = render({ kind: "result", duration_ms: 2 } as JsonValue, "yaml");
    const stream = `${first}\n${second}\n`;

    assert.equal((stream.match(/---/g) ?? []).length, 2);
    const firstIdx = stream.indexOf("duration_ms: 1");
    const secondIdx = stream.indexOf("duration_ms: 2");
    assert.ok(firstIdx >= 0, "first record present");
    assert.ok(secondIdx >= 0, "second record present");
    assert.ok(firstIdx < secondIdx, `records out of order: ${stream}`);
  });
});

describe("json safety", () => {
  it("serializes Error fields as readable strings", () => {
    const out = render({ error: new Error("timeout") } as unknown as JsonValue, "json");
    const parsed = JSON.parse(out) as Record<string, unknown>;
    assert.equal(parsed["error"], "timeout");
  });

  it("handles bigint and circular references without leaking secrets", () => {
    const meta: Record<string, unknown> = { api_key_secret: "sk-live-123", amount: 1n };
    meta["self"] = meta;

    const out = render({ meta } as unknown as JsonValue, "json");
    assert.ok(!out.includes("sk-live-123"), `secret leaked in output: ${out}`);

    const parsed = JSON.parse(out) as Record<string, unknown>;
    const parsedMeta = parsed["meta"] as Record<string, unknown>;
    assert.equal(parsedMeta["api_key_secret"], "***");
    assert.equal(parsedMeta["amount"], 1);
    assert.equal(parsedMeta["self"], "<unsupported:circular>");
  });

  it("render json keeps secrets named inside a foreign region", () => {
    const out = render({
      kind: "result",
      result: { api_key_secret: "sk-live-123" },
      trace: { request_secret: "top-secret" },
    } as unknown as JsonValue, "json", { foreignAt: [["result"]] });
    const parsed = JSON.parse(out) as Record<string, unknown>;
    const parsedResult = parsed["result"] as Record<string, unknown>;
    const parsedTrace = parsed["trace"] as Record<string, unknown>;
    assert.equal(parsedTrace["request_secret"], "***");
    assert.equal(parsedResult["api_key_secret"], "sk-live-123");
  });

  it("render json keeps every secret name when the whole value is foreign", () => {
    const out = render({ api_key_secret: "sk-live-123" } as unknown as JsonValue, "json", { foreignAt: [[]] });
    const parsed = JSON.parse(out) as Record<string, unknown>;
    assert.equal(parsed["api_key_secret"], "sk-live-123");
  });

  it("redactedValue returns a safe copy", () => {
    const input = { api_key_secret: "sk-live-123", nested: { token_secret: "tok" } };
    const got = redactedValue(input) as Record<string, unknown>;
    const nested = got["nested"] as Record<string, unknown>;
    assert.equal(got["api_key_secret"], "***");
    assert.equal(nested["token_secret"], "***");
    assert.equal(input.api_key_secret, "sk-live-123");
  });

  it("redactedValue redacts secret subtrees by default", () => {
    const input = { db_secret: { password_secret: "real", host: "localhost" } };
    const defaultValue = redactedValue(input) as Record<string, unknown>;
    assert.equal(defaultValue["db_secret"], "***");
  });

  it("max-depth marker is not the secret redaction marker", () => {
    let input: unknown = "leaf";
    for (let i = 0; i < 300; i++) input = { next: input };
    const out = render(input as JsonValue, "json");
    assert.ok(out.includes("<afdata:max-depth>"));
    assert.ok(!out.includes("***"));
  });
});

describe("native number rendering", () => {
  it("keeps the sign of negative zero in YAML and plain", () => {
    // `(-0).toString()` is "0"; the shared fixtures only reach decoded
    // literals, which never went through it.
    const value = { neg_zero: -0, wait_s: -0 };
    assert.equal(render(value, "yaml"), "---\nneg_zero: -0\nwait_s: -0");
    assert.equal(render(value, "plain"), "neg_zero=-0 wait_s=-0");
  });
});

it("redacts a selected node by structural route", () => {
  for (const tc of load("redacted_value_at.json")) {
    const options = redactionOptions(tc);
    assert.deepEqual(redactedValueAt(tc.path, tc.input, options), tc.expected);
    assert.equal(isSecretPath(tc.path, options), tc.secret);
  }
});


it("normalizes native values before rendering and redacts Map entries", () => {
  const value = new Map<string, unknown>([
    ["key\ud800", "a\udfffb"],
    ["error", new Error("failed")],
    ["time", new Date("2026-01-01T08:00:00.120+08:00")],
    ["bytes", new Uint8Array([1, 2, 255])],
    ["number", Infinity],
    ["set", new Set([2, 1])],
    ["boxed", new String("x")],
    ["token_secret", "hidden"],
    ["unsupported", new Map([[true, "value"]])],
  ]);
  assert.deepEqual(JSON.parse(render(value, "json")), {
    "key\ufffd": "a\ufffdb",
    error: "failed",
    time: "2026-01-01T00:00:00.12Z",
    bytes: "AQL/",
    number: "<unsupported:number>",
    set: [2, 1],
    boxed: "x",
    token_secret: "***",
    unsupported: "<unsupported:Map>",
  });
  for (const format of ["yaml", "plain"] as const) {
    const emitted = render(value, format);
    assert.ok(emitted.includes("key\ufffd") && emitted.includes("a\ufffdb"));
    assert.ok(!emitted.includes("hidden"));
  }
});

it("admits string, integer number and bigint Map keys only", () => {
  const out = JSON.parse(render({ m: new Map<unknown, unknown>([[1, "a"], [2n, "b"], ["c", "d"]]) }, "json"));
  assert.deepEqual(out, { m: { "1": "a", "2": "b", c: "d" } });
  for (const key of [1.5, null, Symbol.iterator, {}]) {
    assert.deepEqual(JSON.parse(render({ m: new Map<unknown, unknown>([[key, 1]]) }, "json")), {
      m: "<unsupported:Map>",
    });
  }
});


it("validates the shared portable slug fixtures", async () => {
  const { isValidSlug } = await import("./index.js");
  for (const [value, valid] of load("slug.json")) {
    assert.equal(isValidSlug(value), valid, JSON.stringify(value));
  }
});
