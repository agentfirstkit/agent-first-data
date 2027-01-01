# Short Bash examples for afdata

Each block runs independently. Stop the script on the first failed command
with `set -e`. See [document commands](document-cli.md) for supported formats,
input limits and output options.

## Choose a guard

If `flag.json` must contain a boolean, setting it to its current value is a
successful no-op. A missing field or a string such as `"false"` fails.

```bash
# Set an existing boolean, including one already true.
afdata set flag.json /active --require-type boolean --json true
```

To reject a repeated transition, require the exact old value.

```bash
# Require an actual transition.
afdata set flag.json /active --expect /active --equals-json false --json true
```

## Change existing values

These commands are independent writes. The first checks the original value
and changes it in the same edit. Set `file`, `old` and `new` to the filename
and literal strings for the last command.

```bash
# Check and change one document atomically, in order.
afdata edit app.json --expect /mode --equals-text draft --set /mode --text ready
afdata set config.yaml /pool/size --require-type integer --expect /pool/size --equals-json 8 --json 16
afdata set service.toml /server/host --require-type string --text localhost
# Literal UTF-8 replacement requires exactly one match by default.
afdata text replace "$file" --old="$old" --new="$new"
```

## Branch on the JSON value

Set `file` to the path of a JSON document. The quotes in the case patterns
are part of the JSON value. An embedded newline stays escaped.

```bash
mode=$(afdata read --raw "$file" /mode --require-type string) || exit 1
case "$mode" in
    '"draft"') afdata set "$file" /mode --expect /mode --equals-json "$mode" --text ready || exit 1 ;;
    '"ready"') : ;;
    *) exit 1 ;;
esac
```

## Transform records

The JSON array contains objects with a `members` array. The CSV input
has a header and the JSON Lines input contains one object per line.

```bash
# Expand, filter, sort and deduplicate strings before replacing the output.
afdata query groups.json --items /members \
  --where /active --equals-json true --select /name --nonempty \
  --sort --unique --output-file names.json >/dev/null
# Named columns with a header. Check input headers even with zero rows.
afdata query jobs.csv --require-column id --require-column state \
  --where /state --equals-text ok --field job --at /id --to csv --output-file ready.csv >/dev/null
# Headerless rows. Use --to jsonl for typed arrays.
afdata query rows.jsonl --field id --at /id --field size --at /size --no-header --to tsv --raw
```

## List and copy files

Set `dir` to the input directory and `report` to a path outside it.
The copy examples use regular files `a` and `b` in `src` and an existing
empty directory `out`. Each destination must be new.

```bash
# Sorted JSON array including hidden files. Publish outside the input.
afdata file list "$dir" --recursive --suffix .txt --relative --output-file "$report"
afdata file copy "$src/a" "$out/single" --verify-content
# Trusted relative names, existing directory, all bytes verified.
afdata file stage --files - --root "$src" --leaf-only --destination "$out" \
    --require-count 2 <<<'["a","b"]'
```
