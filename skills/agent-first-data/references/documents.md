# Reading and editing documents

## Read, check and update one value

A JSON Pointer starts at the document root. For example, in a Rust package
directory, read the package name as a scalar without its JSON quotes.

```bash
afdata read Cargo.toml /package/name --to text --raw
```

<!-- file: service.json -->
```json
{"enabled":false,"workers":4}
```

```console
$ afdata read service.json /enabled --raw
false
$ afdata type service.json /workers --raw
number
$ afdata bool compare service.json /workers --gte 4 --raw
true
$ afdata bool equals service.json /enabled --equals-json true --raw
false
```

Both answers exit 0. Stop on failure before interpreting stdout. A missing
operand, a type mismatch or a malformed document exits 1. Use `assert` for
a required condition, or put the guard on the write itself.

<!-- runs -->
```bash
afdata set service.json /enabled --json true --expect /enabled --equals-json false
```

```console
$ afdata read service.json /enabled --raw
true
$ afdata count service.json --raw
2
```

## Keep records together

<!-- file: jobs.json -->
```json
[{"id":"b","cost":2},{"id":"a","cost":10}]
```

```console
$ afdata read jobs.json /0/id --raw
"b"
$ afdata read jobs.json /0/id --to text --raw
b
$ afdata read jobs.json /0/note --default-json null --raw
null
$ afdata bool has jobs.json /0/note --raw
false
$ afdata count jobs.json --raw
2
$ afdata query jobs.json --select /id --raw
["b","a"]
$ afdata query jobs.json --select /id --sort --to lines --raw
a
b
$ afdata query jobs.json --select /cost --sort --numeric --raw
[2,10]
$ afdata query jobs.json --where /cost --gt 3 --select /id --raw
["a"]
```

## Values and in-place edits

| Input | Value model | In-place edit boundary |
| --- | --- | --- |
| JSON | Objects, arrays, strings, numbers, booleans, null | Typed edits, including null |
| TOML | Tables, arrays and typed scalars | No null. An element of an array of tables is a table |
| YAML | Mappings, sequences and scalars supported by the reader | Edits keep the layout a value has, block or flow. A key supplied by `<<` or an alias is refused where the edit would change other places |
| dotenv | Flat map of strings | String values only |
| INI | Root strings and sections of strings | `/key`, `/section/key` or a whole `/section`, string values only |
| TOML or YAML frontmatter | Metadata in the chosen format | Only the metadata changes. Body bytes survive |
| Markdown body | CommonMark structure and source ranges | Read-only |
| Property list | Supported dictionary, array and scalar values | Read-only |
| JSON Lines | An array with one element per line that is not blank | Read-only |
| CSV and TSV | An array of objects keyed by header names, with string cells | Set an existing cell, append a complete row or remove a row |

## Address array elements by identity

An undeclared array uses zero-based indexes. For a stable name, pair
`--id-at ARRAY_POINTER` with `--id-field FIELD`. Each entry needs a unique
string identity. Escape `~` and `/` in pointer segments as `~0` and `~1`,
or use `afdata path --raw`. A dash in a declaration addresses each element
of an intervening array.

```bash
afdata read config.json /identities/me/email --id-at /identities --id-field name --raw
afdata read config.json /groups/0/members/me/email --id-at /groups/-/members --id-field name --raw
afdata set jobs.csv /a1/state --id-at '' --id-field id --text done
```

Use `--where` separately for selection by a predicate. With a row filter,
`unset FILE ''` removes the matching row. For multiple removals give the
expected `--count` or choose `--all`. In `edit`, removal of the entire
row must be the last step. A failed check leaves the original bytes intact.

## Building JSON in a shell

Use `object` for named fields and `array` for ordered items. Each field
takes one value. Pass strings with `--text` and typed values with `--json`.
Use `--` before arbitrary positional strings. Capture errors before using
a constructed value and keep sensitive exports out of logs.

```bash
files=$(afdata array --raw -- "$@") || exit 1
afdata object --raw --field files --json "$files" --field port --json 8080
afdata object --field limits --from-document settings.json --at /limits --output-file config.json
```

Use `--from FILE --at /result/value` for a complete result event.
See [protocol completion](cli-protocol.md#consume-a-completed-invocation)
for the different pointer root used by `--result`.
