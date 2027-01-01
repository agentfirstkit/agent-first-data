# Composition

Compose structured queries, decimal summaries, event pipelines, file staging, and preflighted multi-file plans with fail-closed publication semantics.

## Publish a finite result

Use `query FILE` for an array or a table. Use `--input-format` for stdin or
an ambiguous filename, `--within PATH` for a nested array, `--directory DIR`
for a scan or `--files MANIFEST --root DIR` for exact members. CSV and TSV
cells are strings. Check headers with `--require-column` even on empty input.
`--no-input-header` reads arrays. `--no-header` suppresses the output header.

```bash
afdata query jobs.json --require /active --type boolean \
  --where /active --equals-json true --require /name --type string \
  --select /name --unique --sort --output-file names.json
afdata query jobs.csv --field job --at /id --field state --at /state \
  --no-header --to tsv --raw
afdata summarize jobs.json --group-by /team --group-by /state --number /cost --raw
```

Place a requirement before a filter to check every input, or after it to check
surviving rows. Project before choosing `--unique-by` and `--sort-by` keys.
Use `--numeric` for numeric order, `--order desc` to reverse it, then
`--offset` and `--limit` to page the result.

A query emits data events followed by a collection receipt. Pass the complete
invocation to `query --from-events -`. It checks the terminal count and EOF
before publishing. Paths address payloads. Use `--result` for a single result
without data, or `--uncounted-events` for an external producer whose receipt
cannot prove completeness. Check the producer's process status as well.

Choose one destination. Protocol output is the default. `--raw` exports bytes
after validation. `--output-file FILE` publishes the bytes and returns a receipt.
Use `--replace` for an existing file. Both `--under ROOT` and `--under-tmp` can apply to the same file. The destination must satisfy every supplied fence. `--to` and `--reveal-secret`, where supported, require
one of these export modes. Use JSON for typed records and JSON Lines for one
value per line. Use `--to nul` for a NUL-delimited list of strings.

## Coordinate files

Use `file stage --files paths.json --root src --destination out --preserve-tree`
to retain relative paths. Use `plan check plan.json` and `plan apply plan.json`
with the same `--root` and `--under`. Paths default to the plan directory
or the current directory for stdin. The plan schema is `spec/plan-v1.schema.json`.
Apply rechecks inputs. It assumes a single writer and attempts reverse recovery
on failure. It cannot promise crash atomicity. Inspect the affected files and
any recovery report before replaying a failed operation.

### Guard a batch update

For `plan check` or `plan apply` with `--set`, conditions start at each
file's root. If any file fails a `--when` predicate, the whole batch is
skipped. Then `--where` selects files, `--require-count` checks the size
of that selection and `--expect` checks each selected document before
publication. A failed expectation leaves every file unchanged.
