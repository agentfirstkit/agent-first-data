# Reading and editing documents

For record selection and exports see [composition](composition.md).
The [format table](#what-each-format-can-represent) lists what can change in place.

## Read the right value

A pointer follows the input structure. An object key containing a slash
needs escaping, and a numeric-looking string keeps its quotes in JSON.

<!-- file: labels.json -->
```json
{"build/id":"007","workers":4}
```

```console
$ afdata path --raw 'build/id'
/build~1id
$ afdata read labels.json /build~1id --raw
"007"
$ afdata read labels.json /build~1id --raw --to text
007
$ afdata bool equals labels.json /build~1id --equals-text 007 --raw
true
$ afdata bool compare labels.json /workers --gte 2 --lt 8 --raw
true
$ afdata read labels.json /note --default-json null --raw
null
```

For a completed invocation, `--result` starts at the payload. Reading
the same bytes as an ordinary document retains the envelope.

<!-- file: gate.json -->
```json
{"kind":"result","result":{"ready":true}}
```

```console
$ afdata bool equals gate.json /ready --result --equals-json true --raw
true
$ afdata read gate.json /result/ready --raw
true
```

## Guard a change

To pause exactly two ready jobs only while the queue is open, check the
queue at the document root and the state of each job relative to its row.

<!-- file: queue.json -->
```json
{"open":true,"jobs":[{"state":"ready","locked":false},{"state":"busy"},{"state":"ready","locked":false}]}
```

<!-- runs -->
```bash
afdata set queue.json /state --text paused --when /open --equals-json true \
  --within /jobs --where /state --equals-text ready --count 2 \
  --expect /locked --equals-json false
```

A closed queue skips the write. A different number of ready jobs or a locked
target fails the command and preserves the file. Use `--all` for any positive
number of matches. In `edit`, expectations see previous edits to the row.
A supplied `--schema` validates the final document before publication.

### Remove matching rows

`afdata unset jobs.csv '' --where /state --equals-text done --all` removes
complete matching rows. With `--where` an empty relative pointer names the
row itself. Use `--within /jobs` for a nested array. In `edit`, put
`--unset ''` last. Higher indexes are removed first. Without a row filter
the empty pointer would remove the document root and is refused.
For a CSV cell, set an empty string to clear its contents.

In the updated queue, removing the two paused jobs leaves the busy job.

<!-- runs -->
```bash
afdata unset queue.json '' --within /jobs --where /state --equals-text paused --count 2
```

```console
$ afdata count queue.json /jobs --raw
1
$ afdata read queue.json /jobs/0/state --raw
"busy"
```

## What each format can represent

The table describes the document commands in a full CLI build. Reading a
tree, creating a new encoding and editing existing source have different
requirements. A target format that cannot hold a value exactly is refused.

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

A UTF-8 byte-order mark is about the file and not its format. Every reader skips
it and every edit keeps it.

Every command that reads a document settles its format the same way:
`--input-format` when given, JSON for `-` (stdin), and otherwise the file's
extension. A file whose extension names no format is `document_format_unknown`;
its contents are never sampled for a guess. JSON Lines is declared the same way:
`--input-format jsonl`, or the extension `.jsonl` or `.ndjson`. A
Markdown file requires an explicit choice of `markdown`, `toml-frontmatter` or
`yaml-frontmatter`.

For a table, declare `--input-format csv` or `--input-format tsv` or use
`.csv` or `.tsv`. The header names the fields. The first data record is `/0`.
Use `query` with an explicit field order to choose columns.

<!-- file: jobs.csv -->
```csv
id,task
001,"Build, test"
002,Deploy
```

```console
$ afdata query jobs.csv --field task --at /task --field id --at /id --to csv --raw --no-header
"Build, test",001
Deploy,002
```

The output has no header. Read it with `query --input-format csv - --no-input-header`
to keep the first record. Each row is then an array of strings.

For a named table, `read --raw` preserves the input header order, even with
zero rows. For other sources it needs a nonempty array of objects with the
same keys and only string values. It writes the keys in sorted order.
For explicit column selection or conversion of numbers and booleans to
text, use [collection and export](composition.md).
Both forms quote embedded delimiters and line breaks and double embedded quotes.

`set` replaces just the selected cell. `add` at the root appends a complete
row in header order. `unset` removes a whole row. Use `--text ''` to clear
a cell. Changing the header, dropping a single cell or writing a non-string
would change the table's shape or meaning and fails before publication.

```console
$ afdata set jobs.csv /1/task --text 'Ship, verify'
{"kind":"result","result":{"changed":true,"code":"document_set","file":"jobs.csv","format":"csv","path":"/1/task","skipped":false}}
$ afdata read --raw jobs.csv --to csv
id,task
001,"Build, test"
002,"Ship, verify"
```

`validate`, `edit --schema`, `lint` and `render` work on individual records. A finding at
`/1/task` points into the second data record even if the first spans lines.

A JSON Lines file, such as a saved event stream, is addressed as the array of
its records, starting at `/0`:

<!-- file: events.jsonl -->
```json
{"kind":"data","data":{"id":7}}
{"kind":"data","data":{"id":8}}
{"kind":"result","result":{"row_count":2}}
```

```console
$ afdata count --raw events.jsonl
3
$ afdata read --raw --to text events.jsonl /2/result/row_count
2
$ afdata query events.jsonl --select /kind --raw --to lines
data
data
result
```

`lint`, `render` and `validate` judge or print its records one at a time. A file
without records is an array of none: there is nothing to print or to find fault
with, though `--contract event-stream` still misses the terminal event.

A bare `set` value is a string; `--json` supplies any other type, and replacing
one kind of value with another is explicit. An edit preserves unrelated source
syntax and checks the result before atomic replacement. Converting a tree
to JSON cannot preserve comments or quoting choices.

<!-- file: app.toml -->
```toml
# listener
[server]
port = 8080 # public
tags = ["a"]
```

```console
$ afdata set app.toml /server/port --json 9090
{"kind":"result","result":{"changed":true,"code":"document_set","file":"app.toml","format":"toml","path":"/server/port","skipped":false}}
$ afdata add app.toml /server/tags b
{"kind":"result","result":{"changed":true,"code":"document_added","file":"app.toml","format":"toml","path":"/server/tags","skipped":false}}
$ cat app.toml
# listener
[server]
port = 9090 # public
tags = ["a", "b"]
$ afdata read --raw app.toml /server --to yaml
port: 9090
tags:
  - a
  - b
$ afdata read --raw app.toml /server --to dotenv
{"error":{"code":"document_unrepresentable","file":"app.toml","format":"dotenv","message":"dotenv cannot hold this value exactly: dotenv values are strings","retryable":false},"kind":"error"}
```

### Reading, encoding and editing have different guarantees

| Operation | What survives | What to check |
| --- | --- | --- |
| Select a value | Its type in the document model | A string that looks like a number is still a string |
| Encode as JSON | Representable values after the disclosure policy runs | Comments, quoting and format-specific types can disappear |
| Edit in place | Unchanged source around the edited value | The format and layout must support the edit |

Some types have no JSON equivalent, and reading them changes their form:

- A property list date becomes a UTC timestamp string, and property list
  binary data becomes a base64 string.
- A TOML datetime becomes a string.
- A YAML key that is not a string becomes its text, a custom YAML tag is
  dropped, and an alias is read as a copy.

Converting those strings back requires knowing their original types. A JSON
number also cannot represent a non-finite float, so a read refuses that value, whichever
`--output` it was asked for.

In Git Bash, use `afdata_cli read --raw --to text "$file" /name` or
`afdata_into names query "$file" --select /name --within /items`. Put the input file
(or `-`) immediately after the verb. The Bash kit converts an absolute POSIX
input path with `cygpath -m` and disables MSYS argument conversion for that
invocation so JSON Pointers arrive unchanged. Use Windows paths such as
`C:/data/input.json` for additional file arguments or when options precede the
input. For direct binary calls, scope the setting to the command, for example
`MSYS2_ARG_CONV_EXCL='*' afdata read --raw --to text C:/data/input.json /name`.
