# AFDATA document CLI

The `afdata` CLI reads and edits values in JSON, TOML, YAML, dotenv and INI
files, and reads Markdown, property lists and JSON Lines, by JSON Pointer.
Choose a command by what the next program needs: a shell variable, a JSON parser
and a consumer of AFDATA events need different representations of the same value.

This guide describes the CLI in this source tree. See the
[command reference](cli.md) for accepted arguments and the
[document guide](../skills/agent-first-data/references/documents.md) for
addressing, format-specific edits and recovery.

## Follow a value through the CLI

Suppose `settings.json` contains both a string and a boolean.

<!-- file: settings.json -->
```json
{"label":"false","enabled":false,"items":[],"note":null}
```

`value` writes the same five bytes for both. `read` hands a JSON parser the
value with its type, and `type` answers when only the distinction matters.

```console
$ afdata value settings.json /label
false
$ afdata value settings.json /enabled
false
$ afdata read settings.json /label
"false"
$ afdata read settings.json /enabled
false
$ afdata type settings.json /label
string
```

| Decision | Example | What it controls |
| --- | --- | --- |
| Source | File or standard input | Where bytes come from |
| Decoder | JSON or TOML | How bytes become a tree of values |
| Address | `/items/0/name` (a JSON Pointer) | Which value is selected |
| Operation | `type`, `count`, `set` | What to do with the selection |
| Disclosure | `get` masks, `read` and `value` refuse | Which contents may leave the process |
| Representation | Event, JSON document or scalar bytes | What the next reader can recover |
| Destination | stdout, stderr or the edited file | Where the result goes |

These are decisions, not a promise that every command accepts every option.
For example, a read can consume stdin, while an in-place edit needs a file.
A document's input format is independent of the rendering of a CLI event.

## Choose the output contract

| Need | Command | Successful output |
| --- | --- | --- |
| Structured result with protocol metadata | `get FILE [PATH]` | AFDATA result event |
| Preserve types for another program | `read FILE [PATH] [--to FORMAT]` | A new document; JSON is one compact line |
| Capture a scalar in a shell | `value FILE PATH` | Scalar bytes with no added newline |
| Read several scalars in one parse | `values FILE PATH...` | One record per value, newline or `--nul` framing |
| Ask type or size | `type`, `count` | A type name or count with no added newline |
| Test or require a condition | `test`, `assert` | Nothing. The exit code is the answer |
| Enumerate children | `keys`, `paths` | Literal names or identifiers, or reusable paths |
| Construct a new value | `object`, `array` | A JSON document, or another format with `--to` |

Raw commands do not accept protocol routing flags. Check the exit status
before using captured output. A successful empty string writes zero bytes.
Shell command substitution also strips trailing newlines. Use `read` for a
lossless string boundary, or `values --nul` for a sequence of strings that
can contain newlines but no NUL. See [Bash authoring](bash.md).

## Presence, type and cardinality

This table assumes a readable document, an ordinary non-sensitive field, and
no fallback options. Quotation marks in the first column describe the input.
The `test has` column shows the exit code, and the `value` column raw output.

| Selected input | `test has` | `type` | `count` | `value` | `read` |
| --- | --- | --- | --- | --- | --- |
| Missing member, index or identity | 1 | error | error | error | error |
| `null` | 0 | null | error | error | `null` |
| `""` | 0 | string | error | zero bytes | `""` |
| `"false"` | 0 | string | error | `false` | `"false"` |
| `false` | 0 | boolean | error | `false` | `false` |
| `0` | 0 | number | error | `0` | `0` |
| `[]` | 0 | array | 0 | error | `[]` |
| `{}` | 0 | object | 0 | error | `{}` |

- A path that runs through a scalar or null is a structural error for every
  command, not an absence, and `test has` exits 2 for it.
- `type` uses the six JSON categories. Integer and floating-point storage
  both report `number`.
- `count` counts immediate children. A string has no child count, even when
  empty. `count FILE PATH --missing-ok` gives zero for an absent or null value.
- `value --default-text TEXT` and `read --default-json JSON` replace a missing or
  null selection. Empty strings, zero and false survive. A fallback cannot
  repair invalid syntax or a structural error, and the root takes none.

A fallback stands in for a missing or null value and nothing else.

```console
$ afdata value settings.json /note --default-text none
none
$ afdata read settings.json /absent --default-json '[]'
[]
$ afdata count settings.json /absent --missing-ok
0
$ afdata value settings.json /label/x --default-text none
{"error":{"actual_kind":"string","code":"document_type_mismatch","file":"settings.json","message":"path `/label` is string, cannot traverse further","path":"/label","retryable":false},"kind":"error"}
```

## Testing and asserting

`afdata test` asks a question and `afdata assert` states a requirement. Both
take the same four conditions and answer with the same exit codes:

| Condition | Holds when |
| --- | --- |
| `contains FILE --text TEXT` | The exact text occurs in a UTF-8 file |
| `has-line FILE --text LINE` | A whole line is exactly this text. The line ending is not part of it |
| `has FILE [PATH]` | `PATH` exists in a document. Null counts as present |
| `equals FILE [PATH] --json JSON` | The value at `PATH` is this typed value. `--text` compares with a string |

| Exit code | Meaning | `test` writes | `assert` writes |
| --- | --- | --- | --- |
| 0 | It holds | nothing | nothing |
| 1 | It was judged, and does not hold | nothing | an `assertion_failed` error |
| 2 | It could not be judged | the error | the error |

`--not` exchanges 0 and 1 and leaves 2 alone. A shell's `!` turns 2 into success
as well, so a missing file would pass for a file without the text. For the two
text conditions, `--count N` asks for exactly `N` occurrences instead.

```console
$ afdata assert equals settings.json /enabled --text false
{"error":{"actual_kind":"boolean","code":"assertion_failed","expected_kind":"string","file":"settings.json","hint":"--text compares with a string; --json compares with any type","message":"path `/enabled` does not hold the expected value","negated":false,"path":"/enabled","predicate":"equals","retryable":false},"kind":"error"}
$ afdata test equals settings.json /enabeld --not --json true
{"error":{"code":"document_path_not_found","file":"settings.json","message":"path `/enabeld` not found","path":"/enabeld","retryable":false},"kind":"error"}
```

`equals` needs the path to exist, or a misspelled one would pass as unequal. Ask
`has` first about an optional field.

`--each PARENT` asks about `PATH` under every child of a container, and one that
answers yes is enough. With `--not`, none may. Children need not share a shape:
one without `PATH` is a no. This is how to look for an event in a stream:

```bash
afdata assert equals events.jsonl /error/code --each '' --text not_found
```

A search for nothing, or for a line with a line break in it, exits 2, since no
input could answer it. The whole input is read before the answer, so a program
that pipes into `-` is never cut off.

Comparing with a secret confirms or denies a guess at it, so `equals` refuses
protected values without `--reveal-secret`, and takes the secret itself only
from a file, a descriptor or `--text-env`. An `assertion_failed` error holds
neither the text sought nor what the input held.

In a script that loads the Bash kit, use [`afdata_test` and
`afdata_assert`](bash.md#conditions-and-assertions).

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

A UTF-8 byte-order mark is about the file and not its format. Every reader skips
it and every edit keeps it.

Every command that reads a document settles its format the same way:
`--input-format` when given, JSON for `-` (stdin), and otherwise the file's
extension. A file whose extension names no format is `document_format_unknown`;
its contents are never sampled for a guess. JSON Lines is declared the same way:
`--input-format jsonl`, or the extension `.jsonl` or `.ndjson`. A
Markdown file requires an explicit choice of `markdown`, `toml-frontmatter` or
`yaml-frontmatter`.

A JSON Lines file, such as a saved event stream, is addressed as the array of
its records, starting at `/0`:

<!-- file: events.jsonl -->
```json
{"kind":"data","data":{"id":7}}
{"kind":"data","data":{"id":8}}
{"kind":"result","result":{"row_count":2}}
```

```console
$ afdata count events.jsonl
3
$ afdata value events.jsonl /2/result/row_count
2
$ afdata values events.jsonl /kind --each ''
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
{"kind":"result","result":{"changed":true,"code":"document_set","file":"app.toml","format":"toml","path":"/server/port"}}
$ afdata add app.toml /server/tags b
{"kind":"result","result":{"changed":true,"code":"document_added","file":"app.toml","format":"toml","path":"/server/tags"}}
$ cat app.toml
# listener
[server]
port = 9090 # public
tags = ["a", "b"]
$ afdata read app.toml /server --to yaml
port: 9090
tags:
  - a
  - b
$ afdata read app.toml /server --to dotenv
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

In Git Bash, use `afdata_cli value "$file" /name` or
`afdata_into names values "$file" /name --each /items`. Put the input file
(or `-`) immediately after the verb. The Bash kit converts an absolute POSIX
input path with `cygpath -m` and disables MSYS argument conversion for that
invocation so JSON Pointers arrive unchanged. Use Windows paths such as
`C:/data/input.json` for additional file arguments or when options precede the
input. For direct binary calls, scope the setting to the command, for example
`MSYS2_ARG_CONV_EXCL='*' afdata value C:/data/input.json /name`.

## Construct values without losing types

Every value is an item, and each way of supplying one is its own option.

| Item | Meaning |
| --- | --- |
| `false`, `--text false` | String |
| `--json false` | Boolean |
| `--json-file FILE` (`-` is stdin), `--json-fd N`, `--json-env VAR` | One JSON value, type preserved |
| `--text-file FILE`, `--text-fd N`, `--text-env VAR` | The content as one string |

An object pairs `--field NAME` with the item after it. Array order follows
argument order. Field names are literal and may not repeat.

The nested array below stays one
element. To carry a typed value from one document into another, read it and
supply the result as JSON:

```console
$ printf '%s' '[1,2]' | afdata array first --json false --json-file - last
["first",false,[1,2],"last"]
$ afdata read settings.json /enabled | afdata object --field flag --json-file -
{"flag":false}
```

The object holds the boolean `false`, not a string. Stdin can be read once. Descriptors start
at 3. `--max-input-bytes` (16 MiB by default) bounds everything one command
reads.

A name declares the type of its value here as it does to `lint`. `set`, `add`,
`edit`, `object` and `array` refuse a value at odds with its name, or with a name
inside it, as `document_suffix_mismatch` with exit 2, before anything is written:

```console
$ afdata object --field timeout_ms 5000
{"error":{"code":"document_suffix_mismatch","hint":"pass it with --json to keep its type, or mark names chosen elsewhere with --foreign-at","message":"cannot write `/timeout_ms`: \"timeout_ms\" must be a number","path":"/timeout_ms","retryable":false},"kind":"error"}
$ afdata object --field timeout_ms --json 5000
{"timeout_ms":5000}
```

Only the value being written is judged, so a file with other mismatches can be
edited, and mended one value at a time. In a document whose names were chosen
elsewhere, such as a translation file with a `contact_us` text, mark them with
`--foreign-at`; the empty path marks the whole document.

## Change several values at once

`edit` makes several changes with one atomic write. `--set PATH` and
`--add PATH` each take the value right after them, to write at the path or to
append to the array there, and `--unset PATH` removes one. They run in
command-line order, each on what the ones before it left. If any is refused, the
file keeps its original bytes.

<!-- file: service.json -->
```json
{"host":"old.example","port":80,"tags":["web"],"legacy":true}
```

```console
$ afdata edit service.json --set /host --text new.example --set /port --json 443 --add /tags --text public --unset /legacy
{"kind":"result","result":{"changed":true,"code":"document_edited","file":"service.json","format":"json","paths":["/host","/port","/tags","/legacy"]}}
$ afdata edit service.json --set /port --json 8443 --set /host/name --text x
{"error":{"actual_kind":"string","code":"document_type_mismatch","file":"service.json","message":"path `/host` is string, cannot traverse further","path":"/host","retryable":false},"kind":"error"}
$ afdata value service.json /port
443
```

Use it whenever a reader of the file must not see one change without the other.

## Decide what may be disclosed

A value is protected when its path holds a `*_secret` field, and a `*_url` field
is protected when its URL carries credentials. When a document's names do not
follow that convention, say so. Every command that redacts takes the same
options, each repeatable:

| Option | Meaning |
| --- | --- |
| `--secret-name FIELD` | Treat this exact field name like `*_secret` |
| `--url-name FIELD` | Treat this exact field name like `*_url`, in every string of a collection |
| `--foreign-at PATH` | The names below this path were chosen elsewhere, so they protect nothing |

`--foreign-at` takes a JSON Pointer from the root of the document, or from the
payload with `emit`. `-` stands for every element where it meets an array, and
is an ordinary key where it meets an object. Names on the way to the region keep
their meaning: a secret one still hides everything below it. A path that leads
nowhere marks nothing, and the rest of the document stays protected. `lint`
takes the same options: it judges no name inside the region, and holds a listed
field to what the suffix would declare.

<!-- file: schema.json -->
```json
{"properties":{"api_key_secret":{"type":"string"}},"relays":["wss://u:pw@relay.example"]}
```

```console
$ afdata get schema.json /properties
{"kind":"result","result":{"code":"document","format":"json","path":"/properties","value":{"api_key_secret":"***"}}}
$ afdata get schema.json /properties --foreign-at /properties
{"kind":"result","result":{"code":"document","format":"json","path":"/properties","value":{"api_key_secret":{"type":"string"}}}}
$ afdata get schema.json /relays --url-name relays
{"kind":"result","result":{"code":"document","format":"json","path":"/relays","value":["wss://u:***@relay.example"]}}
```

`get` masks protected values. `read`, `value` and `values` refuse the whole call
unless `--reveal-secret` is given, so a mask never travels on as if it were
data. They refuse exactly what `get` would show changed.

A secret's name and whether it is set are public: `get` and `keys` show the
name, and `has` answers `true` or `false`. What it holds is not. `type`,
`count`, `keys` and `paths` refuse a secret, and every query refuses a path
beneath one, whether or not it exists. A `null` secret is an unset one and
hides nothing, so `value --default-text` gives its default there.

`object` and `array` refuse protected data read from a file, a variable or a
prompt unless `--reveal-secret` is given. Never send constructor output
containing secrets to a log.

To write a secret into a document, keep it out of argv with `--text-env`,
`--text-prompt`, `--text-file` or `--text-fd`; a secret on argv is refused with
`document_secret_argv` and exit 2 by every command that writes a document, and
`--reveal-secret` does not allow it. `set`, `add`, `edit` and `object` take all of them.
`--text-prompt` asks without echo, so it is refused, before anyone is asked, for
a field that is not a secret. A trailing newline on a stream is data.

<!-- file: account.json -->
```json
{"user":"reviewer","api_key_secret":"sk-example"}
```

```console
$ afdata get account.json /api_key_secret
{"kind":"result","result":{"code":"document","format":"json","path":"/api_key_secret","value":"***"}}
$ afdata value account.json /api_key_secret
{"error":{"code":"document_secret_redacted","file":"account.json","hint":"pass --reveal-secret","message":"path `/api_key_secret` names a secret","path":"/api_key_secret","retryable":false},"kind":"error"}
$ afdata value account.json /api_key_secret --reveal-secret
sk-example
```

Decide whether the recipient may see the original **before** choosing the
command. Never reconstruct secrets by searching for a mask in the output.

## Failure boundaries in scripts

A pipeline transports bytes. A producer can send a complete JSON value and
then fail. The reader can accept that value before the shell learns the
producer's exit status. Bash `pipefail` helps report the failure, but cannot
undo a write. When a write depends on producer success, finish the producer,
check its status, then start the edit. Protect and clean up any staged data.
For a bounded, non-sensitive scalar, a checked shell assignment can be enough
if trailing newlines do not matter.

File redirection also runs before the command. Never use
`afdata read settings.json > settings.json`. The shell can truncate the file
before afdata reads it. Use the document editor for in-place changes.

| Situation | What the caller should do |
| --- | --- |
| Replace a container with a string intentionally | One `set` with `--replace`. An `unset` followed by a failed `set` leaves the value deleted |
| Change values that belong together | One `edit`. Separate calls leave the file between states when a later one fails |
| Append to an existing array | `add FILE /items VALUE`. Repeating the command appends again unless identities are declared |
| Repeat an `unset` or an identical `set` | It succeeds with `changed: false` |
| A write fails before atomic replacement | The original file remains intact |
| Directory synchronization fails after replacement (`file_commit_uncertain`) | Reopen the file and verify its contents before retrying, especially for appends |
| Press Ctrl-C at `--text-prompt` | The terminal is restored and the file is unchanged |
| Several commands belong in order | Join them with `&&`, or use `set -euo pipefail`. A newline, `;` and `\|\| break` all lose a failure in the middle |
| Two writers can edit the same file | Serialize their edits. Atomic replacement alone does not prevent a later writer from overwriting earlier changes |

See [mutation safety and errors](../skills/agent-first-data/references/documents.md#mutation-safety-and-errors)
for file restrictions and stable error codes.
