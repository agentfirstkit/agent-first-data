// The examples in the guide are run as they are printed.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, test } from "node:test";
import { fileURLToPath } from "node:url";

const guide = fileURLToPath(new URL("../README.md", import.meta.url));
const text = readFileSync(guide, "utf8");
const examples = [...text.matchAll(/^```typescript\r?\n([^]*?)^```/gm)].map((match) => match[1] ?? "");
const directory = mkdtempSync(join(tmpdir(), "afdata-readme-"));
after(() => rmSync(directory, { recursive: true }));

function run(index: number, ...args: string[]) {
  const library = new URL("../dist/index.js", import.meta.url).href;
  const file = join(directory, `example${index}.mts`);
  writeFileSync(file, (examples[index] ?? "").replace('"agent-first-data"', JSON.stringify(library)));
  return spawnSync(process.execPath, ["--import", "tsx", file, ...args], {
    cwd: fileURLToPath(new URL("..", import.meta.url)),
    encoding: "utf8",
  });
}

test("the first example redacts", () => {
  const ran = run(0);
  assert.deepEqual([ran.status, ran.stderr], [0, ""]);
  assert.equal(JSON.parse(ran.stdout.split("\n")[0] ?? "").result.api_key_secret, "***");
});

test("the command example reports every outcome", () => {
  const done = run(1, guide);
  assert.deepEqual([done.status, done.stderr], [0, ""]);
  assert.equal(JSON.parse(done.stdout).result.line_count, text.split("\n").length - 1);
  for (const [args, code, status] of [[[], "cli_error", 2], [["absent"], "file_unreadable", 1]] as const) {
    const failed = run(1, ...args);
    assert.deepEqual([failed.status, failed.stdout], [status, ""]);
    assert.equal(JSON.parse(failed.stderr).error.code, code);
  }
});
