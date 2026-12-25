import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { describe, it } from "node:test";
import { redactedValue } from "./index.js";
import { classify } from "./suffix.js";

const load = (path: string) =>
  JSON.parse(readFileSync(new URL(`../../spec/${path}`, import.meta.url), "utf8"));

describe("suffix grammar", () => {
  it("matches the shared fixtures", () => {
    for (const { name, suffix } of load("fixtures/suffix_match.json")) {
      const expected = suffix === "_secret" || suffix === "_url" ? suffix : null;
      assert.equal(classify(name), expected, name);
      const redacted = redactedValue({ [name]: "x" }) as Record<string, unknown>;
      assert.equal(redacted[name] === "***", suffix === "_secret", name);
    }
  });
});
