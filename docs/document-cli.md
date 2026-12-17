# AFDATA document CLI

Choose a command by what the next program needs. A shell variable, a JSON
parser and a consumer of AFDATA events need different representations of the
same value. This guide describes the CLI in this source tree. See the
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
| Read several scalars in one parse | `values FILE PATH...` | One record per value, newline or `--null` framing |
| Test existence, type or size | `has`, `type`, `count` | A boolean, type name or count with no added newline |
| Enumerate children | `keys`, `paths` | Literal names or identifiers, or reusable paths |
| Construct a new value | `object`, `array` | A JSON document, or another format with `--to` |

Raw commands do not accept protocol routing flags. Check the exit status
before using captured output. A successful empty string writes zero bytes.
Shell command substitution also strips trailing newlines. Use `read` for a
lossless string boundary, or `values --null` for a sequence of strings that
can contain newlines but no NUL. See [Bash authoring](bash.md).

## Presence, type and cardinality

This table assumes a readable document, an ordinary non-sensitive field, and
no fallback options. Quotation marks in the first column describe the input.
The `value` column shows raw output.

| Selected input | `has` | `type` | `count` | `value` | `read` |
| --- | --- | --- | --- | --- | --- |
| Missing member, index or identity | false | error | error | error | error |
| `null` | true | null | error | error | `null` |
| `""` | true | string | error | zero bytes | `""` |
| `"false"` | true | string | error | `false` | `"false"` |
| `false` | true | boolean | error | `false` | `false` |
| `0` | true | number | error | `0` | `0` |
| `[]` | true | array | 0 | error | `[]` |
| `{}` | true | object | 0 | error | `{}` |

- `has` exits successfully for either boolean. A path that runs through a
  scalar or null is a structural error for every command, not an absence.
- `type` uses the six JSON categories. Integer and floating-point storage
  both report `number`.
- `count` counts immediate children. A string has no child count, even when
  empty. `count FILE PATH --missing-ok` gives zero for an absent or null value.
- `value --default-text TEXT` and `read --default JSON` replace a missing or
  null selection. Empty strings, zero and false survive. A fallback cannot
  repair invalid syntax or a structural error, and the root takes none.

Check the status of `has` before testing the answer. In Bash, a failed
command inside a string comparison can otherwise look like a missing key.

```bash
present="$(afdata has settings.json /enabled)" || exit "$?"
if [ "$present" = true ]; then
  afdata type settings.json /enabled
fi
```

For the example above this prints `boolean`, even though the stored value
is false. A missing file stops the script before the comparison.

A fallback stands in for a missing or null value and nothing else.

```console
$ afdata value settings.json /note --default-text none
none
$ afdata read settings.json /absent --default '[]'
[]
$ afdata count settings.json /absent --missing-ok
0
$ afdata value settings.json /label/x --default-text none
{"error":{"code":"document_type_mismatch","message":"path `/label` is string, cannot traverse further","retryable":false},"kind":"error","trace":{}}
```

## What each format can represent

The table describes the document commands in a full CLI build. Reading a
tree, creating a new encoding and editing existing source have different
requirements. A target format that cannot hold a value exactly is refused.

| Input | Value model | In-place edit boundary |
| --- | --- | --- |
| JSON | Objects, arrays, strings, numbers, booleans, null | Typed edits, including null |
| TOML | Tables, arrays and typed scalars | No null. Edit arrays of tables by element |
| YAML | Mappings, sequences and scalars supported by the reader | Source layout matters. Appending to a flow sequence is refused |
| dotenv | Flat map of strings | String values only |
| INI | Root strings and sections of strings | `/key` or `/section/key`, string values only |
| TOML or YAML frontmatter | Metadata in the chosen format | Only the metadata changes. Body bytes survive |
| Markdown body | CommonMark structure and source ranges | Read-only |
| Property list | Supported dictionary, array and scalar values | Read-only |

Use `-` as the document file for stdin. It defaults to JSON. Supply
`--input-format` for another reading. A Markdown file requires an explicit
choice of `markdown`, `toml-frontmatter` or `yaml-frontmatter`.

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
{"kind":"result","result":{"changed":true,"code":"document_set","file":"app.toml","format":"toml","path":"/server/port"},"trace":{}}
$ afdata add app.toml /server/tags b
{"kind":"result","result":{"changed":true,"code":"document_added","file":"app.toml","format":"toml","path":"/server/tags"},"trace":{}}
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
{"error":{"code":"document_unrepresentable","message":"dotenv cannot hold this value exactly: dotenv does not support save: dotenv values are strings","retryable":false},"kind":"error","trace":{}}
```

### Reading, encoding and editing have different guarantees

| Operation | What survives | What to check |
| --- | --- | --- |
| Select a value | Its type in the document model | A string that looks like a number is still a string |
| Encode as JSON | Representable values after the disclosure policy runs | Comments, quoting and format-specific types can disappear |
| Edit in place | Unchanged source around the edited value | The format and layout must support the edit |

For example, a property list date projects to a UTC timestamp string and
A TOML datetime is read as a string, a YAML key that is not a
string becomes its text, a custom YAML tag is dropped, and aliases are read as copies. binary data projects to a base64 string. Converting those strings back
requires knowing their original types. A JSON number also cannot represent
a non-finite float. A JSON read refuses that value.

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
| `--json-file FILE` (`-` is stdin), `--json-fd N` | One JSON value, type preserved |
| `--text-file FILE`, `--text-fd N` | The content as one string |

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

## Decide what may be disclosed

A value is protected when its path holds a `*_secret` field or a field named by
`--secret-name`. A `*_url` field is protected when its URL carries
credentials.

`get` masks protected values. `read`, `value` and `values` refuse the whole call
unless `--reveal-secret` is given, so a mask never travels on as if it were
data. Structural queries refuse to look beneath a secret.

`object` and `array` write what they are given, literals included, and refuse
protected data taken from an external source unless `--reveal-secret` is given.
Never send constructor output containing secrets to a log.

To write a secret into a document, keep it out of argv with `set --text-env`,
`--text-prompt`, `--text-file` or `--text-fd`. A trailing newline on a stream is
data.

<!-- file: account.json -->
```json
{"user":"reviewer","api_key_secret":"sk-example"}
```

```console
$ afdata get account.json /api_key_secret
{"kind":"result","result":{"code":"document","format":"json","path":"/api_key_secret","value":"***"},"trace":{}}
$ afdata value account.json /api_key_secret
{"error":{"code":"document_secret_redacted","message":"path `/api_key_secret` names a secret; pass --reveal-secret","retryable":false},"kind":"error","trace":{}}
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
| Append to an existing array | `add FILE /items VALUE`. Repeating the command appends again unless identities are declared |
| Repeat an `unset` or an identical `set` | It succeeds with `changed: false` |
| A write fails before atomic replacement | The original file remains intact |
| Directory synchronization fails after replacement (`document_commit_uncertain`) | Reopen the file and verify its contents before retrying, especially for appends |
| Press Ctrl-C at `--text-prompt` | The terminal is restored and the file is unchanged |
| Two writers can edit the same file | Serialize their edits. Atomic replacement alone does not prevent a later writer from overwriting earlier changes |

See [mutation safety and errors](../skills/agent-first-data/references/documents.md#mutation-safety-and-errors)
for file restrictions and stable error codes.
