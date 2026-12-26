<!-- Canonical focused reference for the installed Agent-First Data skill. -->

# Safe structured-document workflow

Use `afdata` document commands instead of `sed`, regex replacement, or a
generic reserializer when reading or editing JSON, TOML, YAML, dotenv, INI, or
Markdown frontmatter, and when reading Markdown structure or property lists.
Edits preserve unrelated comments, order, quoting, anchors, and body text.

## Contents

- [Select the command](#select-the-command)
- [Addresses](#addresses)
- [Read safely](#read-safely)
- [Write values](#write-values)
- [Secrets](#secrets)
- [Names declare types on write](#names-declare-types-on-write)
- [Building JSON in a shell](#building-json-in-a-shell)
- [Arrays whose elements have identities](#arrays-whose-elements-have-identities)
- [Markdown](#markdown)
- [Property lists](#property-lists)
- [Mutation safety and errors](#mutation-safety-and-errors)
- [Exit criteria](#exit-criteria)

## Select the command

| Need | Command |
|---|---|
| A document or subtree as an AFDATA result event, secrets masked | `get FILE [PATH]` |
| A document or subtree as a new document | `read FILE [PATH] [--to FORMAT] [--default-json JSON]` |
| One scalar for shell use | `value FILE PATH [--default-text TEXT]` |
| Many scalars from one parse | `values FILE PATH... [--each PARENT] [--nul] [--missing-ok] [--default-text TEXT]` |
| Whether a path exists, or holds a value | `test has FILE PATH [--not]`, `test equals FILE PATH --json=VALUE [--not]` |
| Require it, with an error when it is not so | `assert has`, `assert equals`, same arguments |
| The same of any child of a container or any event of a stream | `test equals FILE PATH --each PARENT --text=VALUE` |
| Type, number of children | `type FILE [PATH]`, `count FILE [PATH] [--missing-ok]` |
| Children as literal names, or as reusable paths | `keys FILE [PATH]`, `paths FILE [PATH]` |
| Build a path from free text | `path -- SEGMENT...` |
| Build a JSON object or array | `object (--field NAME ITEM)...`, `array ITEM... [--to FORMAT]` |
| Write one value, creating missing object parents | `set FILE PATH ITEM [--replace]` |
| Append one element to an existing array | `add FILE PATH ITEM` |
| Delete one value | `unset FILE PATH` |
| Make several changes in one atomic write | `edit FILE --set PATH VALUE --add PATH VALUE --unset PATH` |

Run `afdata <command> --help` for the exact arguments. Reads accept `-` for
stdin and parse it as JSON unless `--input-format` says otherwise. Edits take a
file.

`test` and `assert` write nothing to stdout. Exit 0 is yes, 1 is no, and 2 is
"could not be judged": an unreadable file, a path through a scalar, a secret,
or, for `equals` without `--each`, a path that is not there. `--not` exchanges 0
and 1 only; never write `! afdata test`. `equals` compares types too: `--text 80`
is a string and `--json 80` a number. It compares a secret only with
`--reveal-secret` and a value from `--text-env`, a file or a descriptor.

## Addresses

A `PATH` is a JSON Pointer (RFC 6901): `/server/port`, `/items/0/name`. The
empty string is the document root, and `""` is also how to say so where a path
is required. Inside a segment `~1` is `/` and `~0` is `~`; every other
character, including `.`, is literal. An array segment is a decimal index
without a leading zero. `-` never addresses an array element. A path has at
most 128 segments.

Build a path from free text (URLs, file names, versions) with
`afdata path -- SEGMENT...`, never with a hand-written replacement. It prints no
trailing newline. Assign it, then read:

```bash
p="$(afdata path -- "$url")" && afdata value urls.json "$p"
```

INI root strings are `/key` and section entries are `/section/key`. dotenv
paths have exactly one segment. An INI root key and a section cannot share a
name. For an extensionless or `.conf` file, pass `--input-format ini`.

## Read safely

Choose by what the next program needs.

- `value` writes the bytes of one scalar with no newline. It rejects objects,
  arrays and null, so the string `{}` and an empty object stay
  distinguishable.
- `read` writes JSON types faithfully: a string keeps its quotes, `false` stays
  a boolean. `--to toml|yaml|dotenv|ini` writes another format, and refuses
  with `document_unrepresentable` or `document_unsupported_operation`, writing
  nothing, when that format cannot hold the value exactly.
- `get` wraps the value in a result event and is the only one that masks
  secrets instead of refusing.

On failure stdout is empty and the error event is on stderr, so substitution
cannot capture an error as data:

```bash
port="$(afdata value config.toml /server/port --default-text 8080)"
```

`$(...)` strips trailing newlines. Use `values --nul` or `read` when they are
data.

### Presence, type and cardinality

| Selected input | `has` | `type` | `count` | `value` | `read` |
|---|---|---|---|---|---|
| Missing member, index or identity | `false` | error | error | error | error |
| `null` | `true` | `null` | error | error | `null` |
| `""` | `true` | `string` | error | no bytes | `""` |
| `false` | `true` | `boolean` | error | `false` | `false` |
| `[]`, `{}` | `true` | `array`, `object` | `0` | error | `[]`, `{}` |

`has` exits successfully for either answer; check its status before comparing
the text. A path that runs **through** a string, number, boolean or null is a
structural error (`document_type_mismatch`) for every command, and no fallback
hides it.

Fallbacks cover only absence and null:

| Command | Fallback | Effect |
|---|---|---|
| `read PATH` | `--default-json JSON` | writes that JSON value |
| `value`, `values` | `--default-text TEXT` | writes that text |
| `count PATH` | `--missing-ok` | `0` |
| `keys PATH`, `paths PATH`, `values --each PARENT` | `--missing-ok` | no records |

The root takes no fallback. A present empty string, zero or `false` is a value
and is never replaced.

### Size

`--max-input-bytes` (16 MiB by default) bounds everything one command reads:
documents, item files, descriptors and streams together. Only regular files are
accepted as files. Exceeding it is `input_too_large`.

### Iteration

`--each PARENT` reads the given paths relative to every child of `PARENT`. The
output is one record per child, in child order, holding its values in the order
the paths were given:

```bash
afdata values Cargo.toml /name /path --each /bin --default-text ''
```

`values` without `--nul` emits one line per value and fails with
`document_unframeable` when a value holds a newline. `keys` and `paths`
likewise need `--nul` for a name holding a newline. A NUL fits neither form;
read such a value alone with `value`.

Read all the fields of a record from one call, one `read` per path. Write the
output to a file first, so that a failed read reaches `set -e`:

```bash
afdata_mktemp tmp
afdata_cli values config.json /name /email --each /items --default-text '' > "$tmp"
while IFS= read -r name && IFS= read -r email; do
  printf '%s %s\n' "$name" "$email"
done < "$tmp"
```

`--default-text` keeps a record whole when a child lacks a field. Without the
kit, use `afdata` and a file from `mktemp`. For a single path, `afdata_into`
fills an array: `afdata_into names values config.json /name --each /items`.

Never assign the output to a variable and feed a loop with `<<<`: trailing empty
values disappear and an empty result still runs once.

## Write values

Every value is an **item**, and each way of supplying one is its own option.

| Item | Supplies |
|---|---|
| `TEXT` or `--text TEXT` | a string |
| `--json JSON` | one JSON value of any type |
| `--text-file FILE`, `--json-file FILE` | the same from a file, `-` for stdin |
| `--text-fd N`, `--json-fd N` | the same from an inherited descriptor, 3 and up |
| `--text-env VAR`, `--json-env VAR` | the same from an environment variable |
| `--text-prompt` | a secret string asked for on the terminal, for a secret field only; `set`, `add`, `edit`, `object` |

```bash
afdata set config.toml /server/port --json 8080
afdata set config.toml /server/name web
afdata set config.json /routes --json '[{"path":"/"}]'
afdata add config.toml /features fast
```

Text from a file or stream is taken exactly, a trailing newline included.

- Bare `TEXT` never silently changes a type: over a boolean or number it is
  refused. `--text` says the string is intended.
- Replacing a value with a different kind of container, or a container with a
  scalar, needs `--replace`.
- `set` creates missing object parents. It never creates or extends an array;
  use `add`, which requires the array to exist.
- `unset` of something already absent succeeds. So does writing the value that
  is already there. Both report `"changed": false` and leave the file alone.

When several changes belong together, make them with one `edit`, never a row of
`set` calls: they are written atomically, or not at all when one is refused.

```bash
afdata edit config.toml --set /server/port --json 443 --set /server/name --text web --add /features --text fast --unset /server/legacy
```

Each `--set PATH` and `--add PATH` takes the value right after it; there is no
bare `TEXT` here.
Edits run in command-line order, each on what the ones before it left.

The result event is `document_set`, `document_added` or `document_unset` with
`format`, `file`, `path` and `changed`, or `document_edited` with `paths` in
place of `path`.

Format limits: TOML has no null, and an element of its arrays of tables is always
an object. dotenv and INI hold strings only. An edit
inside a YAML flow collection (`tags: [a, b]`) stays in flow style. Markdown structure and property lists
are read-only.

## Secrets

A value is protected when a field on its path is named `*_secret`, or when it is
a `*_url` that redaction changes: one with a credential, or one that does not
read as a single URL. Every command that redacts takes these, each
repeatable, for a document whose names do not say so:

- `--secret-name FIELD` treats an exact name like `*_secret`.
- `--url-name FIELD` treats an exact name like `*_url`.
- `--foreign-at PATH` marks a region whose names were chosen elsewhere (a JSON
  Schema's `/properties`, query rows). Its names protect nothing; `-` stands for
  every array element. Prefer it to `--reveal-secret`, which turns protection
  off for everything selected.

| Command | Protected data |
|---|---|
| `get` | masked; a path beneath a secret is refused, present or not |
| `read`, `value`, `values` | the whole command is refused unless `--reveal-secret` |
| `has` | answers for a secret; refused for anything beneath one |
| `type`, `count`, `keys`, `paths` | refused for a secret and anything beneath it |
| `object`, `array` | protected data read from elsewhere is refused unless `--reveal-secret`; a literal is always refused |

A `null` secret is unset and hides nothing. To ask whether a credential is
configured, use `has` and `value --default-text`, not `--reveal-secret`.

Write a secret without putting it in argv:

```bash
afdata set config.json /api_key_secret --text-prompt
afdata set config.json /api_key_secret --text-env API_KEY
printf %s "$token" | afdata set config.json /api_key_secret --text-file -
```

A literal secret in argv is `document_secret_argv` in every command that writes
a document. `emit` masks it instead, because an event is printed redacted. `--text-prompt` writes only
into a protected field; name the field with `--secret-name` when its name does
not already say so.

## Names declare types on write

`set`, `add`, `edit`, `object` and `array` refuse a value that does not fit the
suffix of its name, as `lint` would report it: `document_suffix_mismatch`, exit 2,
nothing written. A bare TEXT is a string, so write a number with `--json`:

```bash
afdata set app.toml /timeout_ms --json 5000
```

If the document's names were chosen elsewhere, so that `contact_us` is a text and
not a duration, mark them with `--foreign-at PATH`, or `--foreign-at ''` for the
whole document. That also stops its `_secret` names from protecting anything.

## Building JSON in a shell

Do not splice variables into a `printf '{"k":"%s"}'` template. `object` and
`array` escape what they are given and print one line of compact JSON. They do
not redact, so never send their output to a log when it holds a secret.

```bash
# a config file
afdata object --field name "$name" --field port --json 8080 > config.json

# a result event payload
payload="$(afdata object --field path "$file" --field bytes --json "$size")"
afdata_result --json "$payload"

# a string array from the positional parameters
files="$(afdata array -- "$@")"
afdata object --field files --json "$files"

# embed part of another document, keeping its types
afdata read settings.json /limits | afdata object --field limits --json-file -
```

Each `--field NAME` takes the item that follows it. Names are literal and may
not repeat. Array elements keep argument order. Write `--` before positional
text that comes from a variable, so a value such as `--json` stays text.

A pipeline cannot undo a write when its producer fails. When the next step edits
a file, finish the producer and check its status first.

## Arrays whose elements have identities

By default an array segment is an index. To address elements by a field,
declare the array and the field together, once per array:

```bash
afdata value config.json /identities/me/email --id-at /identities --id-field name
```

Where the way to an array crosses another, `-` in `--id-at` is every element, as
in `--foreign-at`. One declaration then covers the members of all groups, however
PATH names the group:

```bash
afdata value config.json /groups/0/members/me/email --id-at /groups/-/members --id-field name
```

At an object `-` is an ordinary key, and in PATH it is never a wildcard. Two
declarations that could name the same array are a usage error.

At a declared array the segment is that exact identifier and never an index.
Elements must carry the field as a string or as an integer within ±(2^53−1),
which a path spells in decimal, and identifiers must be unique: otherwise the
command fails (`document_identity_invalid`, `document_ambiguous_match`) rather
than choosing one. `7` and `"7"` are the same identifier. A missing one is
`document_identity_not_found`. `add` refuses an identifier already in use
(`document_identity_exists`).

A secret field cannot identify elements, and `keys`, `paths` and `--each`
refuse an array whose identifiers are protected URLs: an identifier travels in
paths, listings and error messages.

Each declared array must lie on the way to, or beneath, a path the command
asks for. A declaration anywhere else is refused before the file is read, so a
misspelled `--id-at` cannot silently fall back to indices.

`keys` and `paths` on a declared array list identifiers, and the paths they
print are accepted back with the same declaration:

```bash
afdata_into listed paths runtimes.json /runtimes --id-at /runtimes --id-field name
for p in ${listed[@]+"${listed[@]}"}; do
  afdata value runtimes.json "$p/name" --id-at /runtimes --id-field name
done
```

`set` cannot rename or remove the identifier its own path selects
(`document_identity_changed`).

Markdown needs no declaration: a segment that is not an index matches an
element's heading or text (see below).

## Markdown

A `.md` file has several valid readings, so none of them is ever auto-detected —
name the one you want:

- `--input-format toml-frontmatter` edits a `+++` metadata block;
- `--input-format yaml-frontmatter` edits a `---` metadata block;
- `--input-format markdown` reads the body's CommonMark blocks.

The two frontmatter readings edit only the metadata block and leave the body
byte-for-byte unchanged.

`markdown` is **read-only**, and a mutating verb does not accept the value at
all: `set`/`unset`/`add` reject `--input-format markdown` while parsing
argv (`cli_invalid_argument_value`, exit 2). `lint` rejects it too — it judges
field names against the naming convention, and these names are afdata's own.

A heading owns everything under it until the next heading of its own level or
shallower, so the document reads as a tree of sections. Anything before the
first heading is `preamble`.

```
/preamble/blocks    everything before the first heading, in source order
/preamble/paragraph its CommonMark paragraph blocks (skips non-paragraph blocks)
/preamble/blockquote its blockquote blocks only
/h1/0/text          the first level-1 heading's text
/h1/0/level         1
/h1/0/source_start_line, /h1/0/source_end_line the whole section's inclusive range
/h1/0/heading_end_line the inclusive end of the heading itself
/h1/0/paragraph     that section's paragraphs only
/h1/0/blockquote    that section's blockquotes only
/h1/0/blocks        that section's blocks, all kinds, in source order
/h1/0/h2/0          its first level-2 subsection
```

A first-line `+++` or `---` and a matching closing line at column zero
bracket frontmatter, even when a blank line follows the opening fence. The
Markdown parser can also recognise YAML metadata closed by `...`; that closing
line can come before a later `---` in the body. A standalone `---` with no
closing delimiter is a thematic break. Use `***` for an unambiguous opening
thematic break.

The structural view represents frontmatter as
`{type: "frontmatter", format: "toml"|"yaml", text: ""}`. To read the fields of
a matching-fence block with secret redaction, use
`--input-format toml-frontmatter` or `yaml-frontmatter`.

Each block carries `type`, `text`, and 1-based inclusive `source_start_line` /
`source_end_line`, plus `language` on a code block, `format` on a
frontmatter block, and `ordered` on a list. Prose `text` is flattened plain
text: emphasis unwrapped, code spans reduced to their content, links to their
text, images to their alt text, inline HTML tags dropped, and line breaks
joined. Code and HTML blocks remain verbatim, while frontmatter text is empty.
Block kinds: `paragraph`, `code`, `blockquote`, `list`, `item`, `html`, `rule`,
`frontmatter`.

What flattening drops is kept in `inlines`, on every paragraph, heading, and
section: an ordered tree of `text`, `code`, `html`, `line_break`, and
`emphasis`/`strong`/`link`, which nest their own `inlines`. `link` and `image`
carry `destination_url`; an image's alt text is its flattened `text`. Each
node has a `text`, so a word addresses a link too:

```bash
afdata value README.md '/h1/0/h2/bash/paragraph/kit guide/inlines/guide/destination_url' --input-format markdown
```

Section `source_start_line` / `source_end_line` cover the heading and everything
the section owns, including child sections. The heading begins at the same
`source_start_line`; `heading_end_line` marks its inclusive end and therefore
includes both lines of a setext heading. These ranges use source lines rather
than byte offsets so Bash, Python, and JavaScript consumers can splice complete
blocks safely for UTF-8 under LF and CRLF input. A file containing a lone CR is
refused, as described below. afdata still does no Markdown-to-Markdown
serialization.

**Address by content, not position.** A non-numeric segment matches an
element's `text` as a case-insensitive substring, so a memorable word out of a
heading is a far steadier address than an index that moves:

```bash
afdata value README.md /h1/0/text --input-format markdown              # the title
afdata value README.md /h1/0/paragraph/0/text --input-format markdown  # the synopsis
afdata value README.md /h1/0/h2/suffixes/text --input-format markdown  # a section by name
```

Matching several elements is `document_ambiguous_match`, which reports the
candidate `indices` without copying document text into an error — pick a word
that separates. Matching none is `document_identity_not_found`.

**Line numbers are 1-based, inclusive, and count `\n`** — the same lines `sed`,
`awk`, `head`, `git diff`, and an editor count, so a range goes straight to
them:

```bash
end=$(afdata value README.md /h1/0/paragraph/0/source_end_line --input-format markdown)
sed -n "1,${end}p" README.md      # the title and synopsis, exactly
```

A file containing a bare `\r` (classic pre-2002 Mac line endings) is refused
rather than numbered: CommonMark ends a line there and those tools do not, so
no single number would be right for both readers. LF and CRLF are unaffected —
both rules agree on them.

Apply your own layout convention on top; do not assume one is built in. "The
title is the H1" and "the synopsis is the first paragraph" are your project's
rules, so assert them. A README opening with a badge line puts that badge in
`preamble` and still has its title at `/h1/0` — but a file whose first heading
is an `h2`, or which has no heading at all, has no `h1` member, and reading
`/h1/0/text` fails loudly rather than inventing one.

Outside metadata blocks, the reader uses CommonMark. GFM tables read as
paragraphs, and footnotes, task lists, and strikethrough are disabled. Heading
sections nest by level; a blockquote, a list, and each list `item` also report
their child blocks under `blocks`, so walk `blocks` recursively to find every
`code` fence, including one inside a list item.

`paragraph` means exactly what CommonMark parsed as a paragraph. Badge syntax
and GFM-looking table rows are therefore paragraphs, not magically skipped
decoration. If your layout says the first paragraph is a synopsis, enforce that
badge/table syntax does not occupy that position.

## JSON Lines

A `.jsonl` or `.ndjson` file, or stdin with `--input-format jsonl`, is the array
of its records: `/0` is the first, and blank lines are not records. It is
**read-only**. Read a saved event stream this way instead of looping over lines:

```bash
afdata values events.jsonl /kind --each ''        # one kind per record
afdata value events.jsonl /0/data/id              # one value of the first record
```

## Property lists

`.plist` files are detected from the extension; `-` reads stdin with
`--input-format plist`. The format is **read-only**: `set`/`unset`/`add` reject
`--input-format plist` while parsing argv (`cli_invalid_argument_value`, exit 2);
`lint` reads it. A write verb on a plist detected by extension fails at runtime
with `document_unsupported_operation`. Values map one to one:

| plist | value |
|---|---|
| `dict` | object |
| `array` | array |
| `string` | string |
| `integer` | integer |
| `real` | float |
| `true` / `false` | bool |
| `date` | RFC 3339 string in UTC, e.g. `2026-11-08T03:00:00Z` |
| `data` | standard base64 string |

XML and binary property lists (`bplist` magic) are both read, with the same
value mapping. A binary plist read as another format fails with
`document_parse_failed` and a hint naming `--input-format plist`. An XML one
that ends early or refers to a value by `IDREF` is refused with its line. Of two
equal keys in a `dict` the last counts, as macOS reads it.

## Mutation safety and errors

Mutations are atomic and source-preserving. They refuse symlink targets and,
on Unix, multi-link hardlink targets. No partial file is observable, and every
failure before atomic installation leaves the original untouched. A
parent-directory fsync can fail after a complete replacement was installed;
that error means durability is unconfirmed, so reopen the path to determine
the committed state before retrying. Saves are last-writer-wins: if two handles
edit the same file, the later save replaces the earlier one. Callers must
serialize concurrent edits themselves.

Branch on stable `error.code`, not message text, and take the details from
fields: `path` is the JSON Pointer the failure is about, and `index`, `indices`,
`length`, `identifier`, `id_field`, `segment`, `expected_kind` and
`actual_kind` are there where the case has them. Common runtime codes include:

- `document_path_not_found`, `document_identity_not_found`
- `document_type_mismatch`: the path runs through a non-container, or `add`
  found something other than an array
- `document_null_value`
- `document_invalid_path`: the address does not fit the array it meets, such as
  `/items/00`; text that is no JSON Pointer is the usage error below
- `document_identity_invalid`, `document_identity_exists`,
  `document_identity_changed`, `document_ambiguous_match`
- `document_not_scalar`, `document_not_container`
- `document_secret_redacted`, `document_secret_argv`
- `document_suffix_mismatch`: the value does not fit what its name declares
- `document_unframeable`: a value or a child name holds a newline or a NUL that
  the chosen record separator cannot carry
- `document_non_finite_number`
- `document_unrepresentable`: the target, named in `format`, cannot hold the
  value exactly
- `document_unsupported_operation`: the format or layout, named in `format`,
  cannot express the `operation`; change the command, path or format
- `document_format_unknown`: the file is there, and its extension names no
  format; pass `--input-format`
- `document_parse_failed`: the file is malformed
- `document_source_refused`: the file parses and afdata declines to answer
  about it, such as Markdown holding a bare `\r`
- `document_shared_node`, `document_write_would_corrupt`
- `document_empty`: there is nothing to parse
- `document_kind_change`: a `set` would replace a container or change a value's
  type without being told to; exits 2

What goes wrong with a file has the same code in every command that touches one,
and the path in `file`:

- `file_io_failed`: the system refused; `reason` says why in one word, such as
  `not_found` or `permission_denied`
- `file_unsupported_operation`: `reason` is `directory`, `symlink`,
  `special_file` or `hard_linked` when the path is not one plain file, and names
  the refused step otherwise, such as `cross_volume`
- `file_target_exists`: `target_kind` says what is there
- `file_remove_incomplete`: some of a directory is gone and the rest is not;
  removing it again continues
- `guard_*`: a location that may not be changed; `argument_id` says which
  argument named it, `root` the `--under` root it is outside of, and
  `link_target` where a link leads
- `file_commit_uncertain`: the new file is in place but its durability is
  unconfirmed; read it before retrying, above all before repeating an `add`
- `input_too_large`, with the limit in `max_bytes`, and `input_not_utf8`, with
  the length of the valid text before the first bad byte in `valid_bytes`: these
  two also cover stdin and descriptors, which `source` then names

`document_shared_node` means a YAML edit would change more keys than the one
named, because the bytes are shared: the path runs through an alias, sits inside
a value that other sites alias, or names a key a mapping only inherits through
a `<<` merge (`unset` cannot remove one; `set` writes an entry of its own that
overrides it). Write the alias site itself to give it a value of its own, then
edit.

`file_target_exists` is the expected no-clobber result from
`create_atomic`; decide explicitly whether the existing file wins or a
subsequent call may opt into replacement.

`create_atomic` also refuses a document whose format disagrees with the path
(`document_unsupported_operation`), because installing it would produce a file
the next `open` rejects. Replacing an existing file keeps that file's
permissions unless a mode is named explicitly. Replacement also preserves the
Unix owner and group where the process may apply them. An owner that cannot be
restored becomes the writer, as with `sed -i`; a group that cannot be restored
leaves the original in place when the mode grants that group access. Extended
attributes and ACLs are not copied.

Writing a whole sequence or mapping into YAML *is* supported, including inside
Markdown frontmatter, and keeps every byte outside that value: surrounding
keys, their comments, key order, quote styles, and the body. What it cannot
keep are comments and blank lines *inside* the collection being replaced —
those go with the value they annotated. Editing a single element (`/tags/1`) or
appending one leaves its neighbours, and their comments, untouched.

`document_write_would_corrupt` means the edit was rendered, read back, and
found unparseable or different from the requested value, so it was refused before reaching disk. The file is
unchanged. Treat it as a bug in the tool, not as something to retry.

No error message quotes document content: a parse failure reports the format
and position, a type mismatch reports the path and the type it found.

A usage error exits 2: `cli_invalid_argument_value` when a value is unusable, a
path that is no JSON Pointer included, and another `cli_*` code when the
arguments match no registered command shape, in which case nothing was read.
`document_kind_change`, `document_secret_argv` and `document_suffix_mismatch`
exit 2 as well: the value given has to change, and nothing was written. Other
failures exit 1.

## Exit criteria

1. The format and path are explicit.
2. Reads cannot leak a secret.
3. Secret writes avoid argv.
4. A value that is not a string is written with `--json`.
5. Unrelated source text remains unchanged.
6. The result or stable error code is checked.
