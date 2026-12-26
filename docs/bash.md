# Bash authoring kit

`afdata shell bash` prints a sourceable Bash library. It gives executable
scripts AFDATA-style arguments, config reads, events, and child-process status
without changing the child program's output or interaction model.

```bash
#!/usr/bin/env bash
set -euo pipefail

_AFDATA_BASH_SOURCE="$("${AFDATA_BIN:-afdata}" shell bash)"
source /dev/stdin <<<"$_AFDATA_BASH_SOURCE"
unset _AFDATA_BASH_SOURCE

afdata_args_begin "deploy.sh [OPTIONS] PROJECT [-- WRANGLER_ARG ...]"
afdata_args_option config_path --config PATH "Configuration file" config.toml
afdata_args_flag dry_run --dry-run "Prepare without deploying"
afdata_args_positional project PROJECT "Project to deploy"
afdata_args_rest WRANGLER_ARG "Arguments forwarded to wrangler"
afdata_args_parse "$@"

account_id="$(afdata_cli value "$config_path" /cloudflare/account_id)"
afdata_log info "Preparing ${project} for account ${account_id}"

if [ "$dry_run" = false ]; then
  afdata_run wrangler deploy ${AFDATA_ARGS_REST[@]+"${AFDATA_ARGS_REST[@]}"}
fi

afdata_result "Deployment complete"
```

The library supports Bash 3.2 and later. Sourcing it is silent and does not
change `errexit`, `nounset`, `pipefail`, or any other caller option.

Bash 3.2 — still the stock macOS shell — aborts on `"${arr[@]}"` when the array
is empty and `nounset` is set. `AFDATA_ARGS_REST` is empty whenever the caller
passes no trailing arguments, so forward it with the guarded expansion
`${AFDATA_ARGS_REST[@]+"${AFDATA_ARGS_REST[@]}"}` shown above, and use the same
form for any array of your own that may be empty.

## Loading and pinning

Installing the CLI is sufficient; the Bash library is embedded in the binary:

```bash
cargo install --path . --force
afdata shell bash >/dev/null
```

For scripts that use the installed `afdata` version directly:

```bash
_AFDATA_BASH_SOURCE="$("${AFDATA_BIN:-afdata}" shell bash)"
source /dev/stdin <<<"$_AFDATA_BASH_SOURCE"
unset _AFDATA_BASH_SOURCE
```

The assignment deliberately runs as its own command: under `set -e`, failure
to execute `afdata shell bash` stops the script instead of silently sourcing an
empty stream. `/dev/stdin` plus a here-string works with macOS Bash 3.2; process
substitution (`source <(...)`) is not portable across all Bash 3.2 builds.

For a reviewed, repository-pinned copy:

```bash
mkdir -p scripts/lib
afdata shell bash > scripts/lib/afdata.sh
```

Then source that file relative to the calling script. `bash/afdata.sh` is the
canonical source and is embedded into the `afdata` binary at compile time, so
`cargo install`, Homebrew, Scoop/Git Bash, and release archives all expose the
same `afdata shell bash` command without installing a separate shared-data
directory.

Set `AFDATA_BIN` to an alternate executable path when necessary. Event helpers
use `AFDATA_OUTPUT` (`json` by default) and `AFDATA_OUTPUT_TO` (`split` by
default). Set in the environment, they apply to the script you start and not to
the scripts it starts in turn.

After loading, `AFDATA_BASH_API_VERSION` contains the integer API version of
the helper surface (currently `6`). A script that depends on a pinned helper
contract can check this value immediately after sourcing; incompatible helper
changes increment it. `afdata_cli` is the public escape hatch for invoking the
selected `AFDATA_BIN` without duplicating its path lookup.

## Arguments

Start a declaration, add options, flags, and positional arguments, then parse:

```bash
afdata_args_begin "build.sh [OPTIONS] PACKAGE [-- CARGO_ARG ...]"
afdata_args_option config_path --config PATH "Configuration file" config.toml
afdata_args_flag release --release "Build release artifacts"
afdata_args_positional package PACKAGE "Package to build"
afdata_args_rest CARGO_ARG "Arguments forwarded to cargo"
afdata_args_parse "$@"
```

Declarations assign directly to their named Bash variables. Flags become
`true` or `false`; options and positional arguments are strings; trailing
arguments are preserved in `AFDATA_ARGS_REST`. Both `--config value` and
`--config=value` work, and `--` ends option parsing. A value that begins with
`-` and is not a number needs the `=` form: `--title=--draft`.

The declarations form a `cli-spec-v2` registry, and `afdata_args_parse` hands it
to `afdata cli resolve` together with the arguments. A script therefore follows
the same rules, reports the same errors, and prints the same help as any CLI
compiled from a registry. Nothing is assigned until the whole command line is
legal, and every argument must be valid UTF-8.

An option or flag may be supplied once: a repeat (`--config a --config b`,
`--dry-run --dry-run`, a second `--output`) emits `cli_duplicate_argument` and
exits `2`, as the CLI does. An option that takes several values says so:

```bash
afdata_args_enum channel --channel CHANNEL "Release channel" stable stable beta
afdata_args_list tags --tag TAG "Tag to publish"
```

`afdata_args_enum VAR FLAG NAME DESC DEFAULT VALUE...` accepts only the listed
values and shows them in help; any other is `cli_invalid_argument_value`. An
empty `DEFAULT` means none, and `VAR` is then empty when the option is omitted.
`afdata_args_list VAR FLAG NAME DESC [TYPE]` makes `VAR` an array holding one element
for each time the option is given, in order. `TYPE` is `string`, the default,
`integer` or `number`. It has no default value. Expand it as
`${tags[@]+"${tags[@]}"}`: before Bash 4.4, `set -u` refuses a plain
`"${tags[@]}"` when the array is empty.

`afdata_args_integer` and `afdata_args_number` take the arguments of
`afdata_args_option` and accept only a number, so the script never checks one
itself. A flag's name is a declaration, as a field's is: `--timeout-ms` declared
with `afdata_args_option` is refused, because `_ms` is a number. The integers are
those every JSON reader keeps exact, ±(2^53−1); a larger one, such as an
`_epoch_ns`, is a decimal string, so declare it with `afdata_args_option`.

```bash
afdata_args_integer jobs --jobs N "Parallel jobs" 4
afdata_args_number timeout_ms --timeout-ms MS "Deadline" 5000
```

A positional has a type too. With its name in place of the flag,
`afdata_args_integer`, `afdata_args_number` and `afdata_args_enum` declare a
positional and take what `afdata_args_positional` takes; the values of an
enumeration follow `required` or `optional`:

```bash
afdata_args_integer keep KEEP "Backups to keep"
afdata_args_enum channel CHANNEL "Release channel" optional stable beta
```

`afdata_args_required VAR...` makes options declared before it mandatory, so the
script never checks for an empty value. A list then needs at least one value, and
a source any one of its channels. An option with a default cannot be required.
For trailing arguments, name `AFDATA_ARGS_REST`: at least one is then needed.

```bash
afdata_args_option target --target NAME "Where to deploy"
afdata_args_required target
```

`afdata_args_nonempty VAR...` refuses an empty string for text arguments
declared before it: options, lists, positionals, and trailing arguments by the
name `AFDATA_ARGS_REST`. `--target "$dir"` with an
unset `dir` arrives as one, and required alone accepts it. Use it for every
path. An optional argument that is not given is still empty.

```bash
afdata_args_option out_dir --out-dir DIR "Where to write" build
afdata_args_nonempty out_dir
```

### Values that should not be typed

Everything on a command line is visible to `ps` and kept in shell history.
`afdata_args_source` offers other ways to pass one value, each as its own option:

```bash
afdata_args_source token --token-secret TOKEN "API token" env file prompt
```

| Channel | Option | Value |
| --- | --- | --- |
| `argv` | `--token-secret VALUE` | the value itself |
| `env` | `--token-secret-env VAR` | an environment variable |
| `file` | `--token-secret-file PATH` | a whole file, verbatim; `-` is stdin |
| `fd` | `--token-secret-fd N` | an inherited descriptor, 3 or above |
| `prompt` | `--token-secret-prompt` | asked for on the terminal without echo; only for a `_secret` flag |

`token` holds the value itself after `afdata_args_parse`, whichever option was
used, and is empty when none was. A caller may use at most one of them. Leave out `argv`
for a credential. The value is read once the whole command line is legal; an
unset variable exits `1` with `value_source_unreadable`, an unreadable file with
`file_io_failed`. The name holds the value to its suffix whichever way it came:
text for `--wait-ms-env` exits `2`, as it does for `--wait-ms`. So do two
options that name stdin or the same descriptor, which can be read only once. The bytes are
kept as they are, trailing newline included, so write a secret file with
`printf %s`. In Git Bash, give `PATH` as `C:/…`.

`afdata_args_positional VAR NAME DESC [required|optional]` defaults to
`required`; an optional positional is shown as `[<NAME>]` in help, is the empty
string when omitted, and no required positional may follow it. The optional
`DEFAULT` of `afdata_args_option` is the variable's initial value and is listed
in the `defaults:` line of `--help`, except under a `_url` name, where it may
hold a credential. A `_secret` option cannot have one: the script would carry the
secret, and `afdata_args_parse` exits `1` with `cli_spec_invalid`. Declared
positionals fill first; every further positional lands in `AFDATA_ARGS_REST`,
shown in help as `[<NAME>...]`. Put the rest after `--` when it may begin with
`-`, so it is not read as an option.
Application variable names may not start with the reserved `_afdata_`,
`_AFDATA_`, or `AFDATA_` prefixes.

Every parser automatically supports:

- `--help`
- `--docs`, the same interface as a Markdown reference
- `--output json|yaml|plain`
- `--output-to split|stdout|stderr`

Only long kebab-case application flags are accepted. `--help` prints plain text;
`--help --output json` returns the help-v3 event. Help takes no other argument
and exits with status `0`. Malformed arguments exit with status `2` after one
strict JSON error event on stderr, whatever `AFDATA_OUTPUT` and
`AFDATA_OUTPUT_TO` say. Its code names the failure: `cli_unknown_argument`,
`cli_missing_argument_value`, `cli_duplicate_argument`,
`cli_unexpected_positional`, or `cli_unregistered_combination` when a required
argument is missing. A script has no version, so it may declare `--version` as
an option of its own. `cli_error` is left for misuse of the kit's own functions.
The selected format and destination are this script's own. A script it starts
with `afdata_call` takes them over; one started any other way writes as if it
were run on its own, so capturing its output with `$(...)` gives the same bytes
whatever this script was told.

### Subcommands and exclusive shapes

The declarations above describe one command whose options combine freely. A
script with subcommands, or with options that only some calls may combine, keeps
a complete `cli-spec-v2` registry in a file and loads it instead:

```bash
afdata_args_registry "$script_dir/tool.cli.json"
afdata_args_parse "$@"

case "$AFDATA_ARGS_ACTION" in
  test_named) run_suites ${suite[@]+"${suite[@]}"} ;;
  test_all) run_all "$jobs" ;;
esac
```

`afdata_args_registry FILE` replaces `afdata_args_begin` and every declaration;
adding one afterwards is a usage error. `afdata_args_parse` then sets
`AFDATA_ARGS_ACTION` to the `action_id` of the shape that matched, and one
variable for each argument of its command, named by the argument's id:

| Argument | Variable |
| --- | --- |
| flag | `true` or `false` |
| `repeatable` | an array, empty when not given |
| `source` | the value itself, under the operand's id |
| any other | a string: the default, or empty, when not given |

An argument of the command that the matched shape does not take is `false` or
empty, whatever default it declares. Arguments of other commands are not set at
all. `AFDATA_ARGS_ORDER` lists
the id of each argument typed, in order, for a script that has to pair repeated
groups. A shape whose `output` is `raw` behaves as after
`afdata_args_raw_output`. An inherited `AFDATA_OUTPUT` or `AFDATA_OUTPUT_TO`
replaces the registry's default in every shape that offers it. The registry may
not declare `file_sinks`, and its fields are in the
[specification](../spec/agent-first-data.md); check it with
`afdata validate tool.cli.json --contract cli-spec`.

## Scripts whose stdout is a bare value

Some scripts exist to be captured: they print one path or token for a caller's
`$(...)`. Such a script must not let `--output-to stdout`, or an inherited
`AFDATA_OUTPUT_TO=stdout`, mix its events into the captured value. This is the
Bash counterpart of the CLI's raw commands (`value`, `file guard`), which write a
bare value and reject `--output` and `--output-to`.

Declare it with `afdata_args_raw_output`, between `afdata_args_begin` and
`afdata_args_parse`. The declaration is shell-internal state, never inherited,
so a child script is unaffected. Calling it before `afdata_args_begin` (which
resets the declaration) or after `afdata_args_parse` is a usage error (status 2):

```bash
afdata_args_begin "locate.sh [OPTIONS] NAME"
afdata_args_raw_output
afdata_args_positional name NAME "Name to locate"
afdata_args_parse "$@"

afdata_log info "Resolving ${name}"
printf '%s' "/opt/tools/${name}"
```

With the declaration the parser rejects `--output` and `--output-to`
(exit `2`), every event the kit emits goes to stderr whatever
`AFDATA_OUTPUT_TO` the script was given, and `afdata_result` and `afdata_data`
are function usage errors (status `2`) because the script writes its value itself. Errors still
reach stderr with the usual exit status.

The caller captures it directly. Do not route it through `afdata_call`, which
exists for children that take part in the parent's event stream and would not
hand back the bare value:

```bash
tool_path="$(./locate.sh widget)"
```

Use this form only for a script whose whole job is that one value; a script
that reports a result belongs on `afdata_result`.

## Config and events

In Git Bash, use `afdata_cli value "$file" /name` or
`afdata_into names values "$file" /name --each /items`. Put the input file
(or `-`) immediately after the verb. The Bash kit converts an absolute POSIX
input path with `cygpath -m` and disables MSYS argument conversion for that
invocation so JSON Pointers arrive unchanged. Use Windows paths such as
`C:/data/input.json` for additional file arguments or when options precede the
input. For direct binary calls, scope the setting to the command, for example
`MSYS2_ARG_CONV_EXCL='*' afdata value C:/data/input.json /name`.

Read a config value with `afdata_cli value FILE PATH [--default-text TEXT]`, so
format detection, JSON Pointer paths, empty-stdout-on-failure behavior, and
the secret gate apply, along with `--input-format`, `--id-at`, `--id-field`
and `--reveal-secret`. There is no shorter wrapper to learn:

```bash
host="$(afdata_cli value config.toml /server/host --default-text localhost)"
token_secret="$(afdata_cli value config.toml /service/token_secret --reveal-secret)"
```

To build the JSON a config file or `afdata_result --json` needs, use
`afdata object` and `afdata array` instead of `printf` templates; see the
[documents reference](../skills/agent-first-data/references/documents.md), "Building JSON in a shell".

### Iterating a container safely

`afdata paths`, `keys` and `values` print one entry per line, which is
convenient until a key or value contains a newline, which JSON permits. The line
form cannot frame such data, so it refuses: `paths` or `keys` on a name with a
newline, and `values` on a multiline value, exit 1 with `document_unframeable`.
Use `--nul` or `afdata_into` for data you do not control.

`afdata_into ARRAY_NAME VERB ARGS...` reads the entries into a Bash array with
NUL framing, so every entry survives intact and an empty entry stays an empty
element. `VERB` is `values`, `keys` or `paths`; `--nul` is added for you:

```bash
afdata_into names values config.json '' --each /names --missing-ok
for name in ${names[@]+"${names[@]}"}; do
  afdata_log info "found ${name}"
done
```

Call it as a plain command, not inside `$(...)`, so afdata's exit status reaches
`set -e`. On failure the array is left empty and afdata's status is returned;
the helper returns, it never exits. `ARRAY_NAME` must be a plain variable name.
It works on Bash 3.2 (no `mapfile`, no namerefs) by reading through a temporary
file that is removed before it returns. It reads scalar arrays and object keys
or child paths. For an array of objects, `values FILE PATH... --each PARENT`
writes one record per child, its values in the order the paths were given, so
one loop reads them with one `read` per path:

```bash
afdata_mktemp tmp
afdata_cli values config.json /name /email --each /items --default-text '' > "$tmp"
while IFS= read -r name && IFS= read -r email; do
  afdata_log info "${name} <${email}>"
done < "$tmp"
```

When you would rather not fill an array, use `--nul` yourself; NUL is the one
byte a key or value cannot contain:

```bash
afdata_mktemp tmp
afdata_cli paths config.json --nul > "$tmp"
while IFS= read -r -d "" path; do
  afdata_log info "found ${path}"
done < "$tmp"
```

Use `--nul` whenever the output is consumed by a program rather than read by a
person. `keys` and `values` take the same flag.

The event helpers are thin wrappers around `afdata emit`:

```bash
afdata_log info "Starting build"       # log event, stderr under split routing
afdata_progress "Compiling" --field done_files --json=3  # progress event, stderr
afdata_data --json '{"id":7}'          # one piece of the output, stdout
afdata_result "Build complete"         # result event, stdout
afdata_result --json '{"duration_ms":12,"count":3}'  # typed, redacted result
afdata_error build_failed "Build failed" "Inspect the compiler output"
```

A script whose output is a sequence emits each piece with `afdata_data` and ends
with one `afdata_result`. Use it for what the caller needs, and
`afdata_progress` for what it could do without. Output that fits in one event is
a single `afdata_result`.

Log levels are `debug`, `info`, `warn`, and `error`. Event messages, error
codes, and supplied hints must be nonempty. `afdata_args_begin` checks
inherited `AFDATA_OUTPUT` and `AFDATA_OUTPUT_TO` and reports invalid values
as JSON on stderr with the script's usage.

`afdata_log`, `afdata_progress` and `afdata_error` take more payload members
after their own arguments. Each is a `--field NAME` and one typed value, spelled
as `afdata object` spells them:

```bash
afdata_log info "Copied files" --field target_path --text="$dir" --field files --json="$n"
afdata_error copy_failed "Copy failed" --field target_path --text="$dir"
```

A field keeps its name and type, where a value written into the message has to
be parsed back out. Join a value from a variable with `=`: after a space, one
that starts with `-` is refused, because it could be an option.

`afdata_data` and `afdata_result` take a message or one typed value in any of
those spellings: `--text`, `--json`, `--text-file`, `--json-file`, `--text-fd`,
`--json-fd`, `--text-env` or `--json-env`. Give a message that comes from a variable as `--text="$message"`,
so that none is taken for an option.

Every event helper passes the other options of `afdata emit` on: `--trace` with a
JSON object of execution context, `--timestamp-now`, and the naming options
`--secret-name`, `--url-name` and `--foreign-at`:

```bash
afdata_result --json-file "$rows_file" --foreign-at /rows --trace '{"duration_ms":12}'
afdata_log info "Copied files" --timestamp-now
```

`afdata_error` returns status `1`. AFDATA deliberately does not scan free-form
messages for secrets, so never interpolate a secret into a message. Keep
sensitive values in a `_secret`-named field, which is masked, or out of output entirely.

The equivalent CLI commands are available without sourcing the library:

```bash
afdata emit log info "Starting build"
afdata emit progress "Compiling" --field done_files --json 3 --field total_files --json 10
afdata emit data --json '{"id":7}'
afdata emit result "Build complete"
afdata emit result --json '{"count":3}' --trace '{"duration_ms":12}'
afdata emit error build_failed "Build failed" --hint "Inspect compiler output"
```

### Reading lines of any command

`afdata_lines [-0] ARRAY_NAME COMMAND [ARG ...]` does the same for the output of
any command, one element per line, or per NUL-terminated record with `-0`:

```bash
afdata_lines -0 scripts git ls-files -z -- '*.sh'
for script in ${scripts[@]+"${scripts[@]}"}; do
  bash -n "$script"
done
afdata_log info "Checked scripts" --field script_count --json="${#scripts[@]}"
```

It exists because each usual way loses something. `mapfile` is not in the Bash
3.2 of macOS. A loop fed by `< <(command)` never learns that the command failed.
One at the end of a pipe runs in a subshell and loses its variables. One fed by
`<<<"$out"` runs once for no output at all.

The command's exit status is returned, with the array left empty when it is not
0. A last line without a newline is still a line, and a carriage return stays in
its line. A shell function runs in a subshell, as in `afdata_try`.

### Arrays that may be empty

Under `set -u`, Bash before 4.4 ends the script at `"${files[@]}"` when `files`
is empty, and macOS has Bash 3.2. Neither `bash -n` nor a run on a newer Bash
shows it. `${files[@]+"${files[@]}"}` gives the same words and works on every
version. `afdata shell check` finds what is not written that way:

```bash
afdata shell check scripts/build.sh scripts/deploy.sh
```

It exits 0, or 1 with a `shell_check_failed` error whose `violations` each name
the `file`, `line` and `rule_id`, and for an array the `replacement`:

- `unguarded_array_expansion`: `${name[@]}` or `${name[*]}` outside
  `${name[@]+...}`. For `*` the replacement is `${name[*]-}`, which stays one word
  in quotes. Counting with `${#name[@]}`, listing with `${!name[@]}`, a
  slice, and `"$@"` accept an empty list and pass.
- `unterminated_syntax`: a quote, expansion, here-document or parenthesis has no
  end, so the script could not be judged.

An array passes unguarded only when the file itself shows that it has an
element: each `name=(...)` lists a word that cannot vanish, unlike `$x`, `*.txt`
or `"$@"`, and no command is given the bare name, as in `read -a name` or
`local name`. A test such as `[ "${#name[@]}" -gt 0 ]` is not followed, so write
the guard there too.

This is the only rule. A script that passes may still be wrong in any other
way, and text for another shell, as in `bash -c '...'`, is not read.

## Conditions and assertions

`afdata_test CONDITION FILE [ARG ...]` is [`afdata
test`](document-cli.md#testing-and-asserting) for `if` and `while`, and
`afdata_assert` is `afdata assert` for a script's requirements:

```bash
if afdata_test has "$config" /server/port; then
  port="$(afdata_cli value "$config" /server/port)"
fi
if afdata_test has-line - --not --text="$target" <<<"$installed"; then
  afdata_run rustup target add "$target"
fi
afdata_assert equals "$events" /error/code --each '' --input-format jsonl --text=not_found
```

Bash knows only success and failure, and takes "the file is not there" for "no".
So both end the shell, with the error on stderr and afdata's exit status, when
the question could not be judged. `afdata_test` returns 0 for yes and 1 for no
and writes nothing for either. `afdata_assert` ends the shell for a no as well.
It does so even inside a function that `if`, `&&` or `||` tests, where Bash
ignores `set -e` and any other failing command would be passed over.

- `--not` and `!` both negate `afdata_test`, since the shell has ended before `!`
  could turn an error into a yes. `afdata_assert` negates with `--not` only.
- Call them in the script's own shell. On the right of a pipe, or inside `(...)`
  or `$(...)`, only the subshell would end. Capture the output first, then pass
  it with `<<<"$out"`.
- Never pipe into `grep -q`, `head` or another program that stops early. The
  writer is killed by `SIGPIPE`, and `pipefail` makes a match look like a
  failure whenever the output is long or the machine is busy.

They take no pattern, and only one file. `afdata_ask COMMAND [ARG ...]` makes any
program that answers with 0, 1 and more behave like `afdata_test`: `grep`, `cmp`,
`diff`, `git diff --quiet`, `git merge-base --is-ancestor`:

```bash
if afdata_ask grep -Eq '^version = "0\.' "$manifest"; then
  afdata_log info "Still before 1.0"
fi
if ! afdata_ask git diff --cached --quiet; then
  git commit -m "$message"
fi
```

A bare `if grep -q "$key" "$log"; then fail ...` passes when `$log` is not there.
With `afdata_ask` the shell ends with the program's status and a
`child_process_failed` error. For the lines themselves, `afdata_lines hits grep
...` returns 1 when there are none; write `|| [ "$?" -eq 1 ]` after it when
that is no error.

## Portable path segments

The kit adds no functions here either. `afdata_cli slug generate` writes the
generated `_slug` segment as raw text on stdout, and `afdata_cli slug validate`
checks a stored value. Put `--` before a value that comes from a variable, so
one that begins with `-` is not read as an option. Use exclusive directory
creation so a collision fails at the point of creation.

```bash
directory_slug="$(afdata_cli slug generate -- "$title")"
mkdir -- "$root/$directory_slug"
```

## Changing files

The kit adds no functions here. `afdata file` and `afdata text` are commands, so
a script and a one-off command write the same thing. In a script, call them
through `afdata_cli`, and send the result to `/dev/null` when only the failure
matters:

```bash
afdata_cli file remove "$work_dir" --under-tmp >/dev/null
afdata_cli file remove "$out_dir/$name" --under "$out_dir" >/dev/null
afdata_cli file copy "$built" "$out_dir/$name" --under "$out_dir" >/dev/null
afdata_cli text replace "$file" --old "$old" --new "$new" >/dev/null
```

A failure keeps its error on stderr and its exit status, so `errexit` stops the
script. `>/dev/null 2>&1` silences both and keeps the status.

| Command | Meaning |
| --- | --- |
| `file copy SRC DST` | Copy a file or a whole directory to exactly `DST` |
| `file rename SRC DST` | Rename to exactly `DST`, on the same volume |
| `file remove PATH` | Delete it. Nothing there is success, with `changed: false` |
| `file trash PATH` | Move it to the trash, or refuse. It never deletes instead |
| `text find FILE --text TEXT` | Count literal text and list the lines it starts on |
| `text replace FILE --old TEXT --new TEXT` | Replace literal text that occurs exactly once, or `--count N` times |

`DST` is the final path, never a directory to put something into, and its parent
must exist. An existing `DST` is refused; `--replace` allows replacing one
regular file and keeps that file's permissions. Links and special files are not
followed or replaced.

A count that is not the one expected is `text_count_mismatch`, and the file is
unchanged.

Each file or directory appears at `DST` complete or not at all, and `text
replace` installs the whole new file in one step. Nothing is locked: when
somebody else edits the same file meanwhile, the last writer wins. Several
commands are not one change; a failure leaves the earlier ones done. Prepare a
directory beside its final place and `file rename` it when it must appear at
once.

`--under ROOT` requires every location that changes to be inside `ROOT`: both
ends of `rename`, and only `DST` of `copy`. `--under .` is the current
directory, and `--under-tmp` the system temp area.

In an `EXIT` trap that cleans several paths, `errexit` makes the first refusal
abort the trap and the later paths are never reached; append `|| :` per command
when every path must be tried.

Which of `remove` and `trash` to use is a decision made in the source, not
guessed at runtime. Build output and `mktemp` scratch are removed, because
trashing every run's scratch fills a person's trash with things nobody will
restore. A person's own files go to the trash, where the system owns expiry and
restore. When an entry cannot be made reversible, `file trash` fails with
`trash_unavailable` and touches nothing: no trash on the host, a network
location, a volume whose trash is switched off, or an entry too large for it.
`trash_not_reversible` says the entry is gone and cannot be restored, and
`trash_incomplete` says the run stopped somewhere unknown, so look before
retrying.

For a command that is not here, `file guard PATH` runs the same checks and
prints the resolved path. A path that ends with a newline is refused
(`guard_trailing_newline`), since `$(...)` would drop it. Assign it first. Inside another command's argument its
exit status is lost, and `rm -f` succeeds on an operand that names nothing:

```bash
target="$(afdata_cli file guard "$out_dir/$name" --under "$out_dir")"
tar -xf "$archive" -C "$target"
```

`afdata_mktemp [-d] VAR` creates a temporary file (directory with `-d`) under
`$TMPDIR` (`/tmp` when unset), stores the absolute path in `VAR`, and removes it
when the shell exits. To prepare something beside its final place, so that
`file rename` stays on one volume, set `TMPDIR` for that call:
`TMPDIR="$parent" afdata_mktemp -d stage`. The cleanup deletes only inside the
directory the path was created in. It is
chained onto an `EXIT` trap the caller already set, which runs first and must
not call `exit` (the cleanup would be skipped); a trap set afterwards
replaces it, and the next `afdata_mktemp` call re-attaches it.

Each shell removes only what it created: a subshell `(...)`, or a function run by
`afdata_try`, removes its own paths when it ends and leaves its caller's files
and `EXIT` trap alone. So do not call `afdata_mktemp` inside `$(...)` to hand the
path out, since it is gone by then. On Bash 3.2 a path can stay behind when the
subshell is a function in the background or in a pipe, or when an `EXIT` trap was
set before the subshell's first `afdata_mktemp`.

`afdata_try OUT_VAR ERR_VAR STATUS_VAR COMMAND [ARG ...]` captures stdout into
`OUT_VAR`, stderr into `ERR_VAR` and the exit status into `STATUS_VAR`, and
always returns 0, so `set -e` never fires on the captured failure. The literal
`&1` as `ERR_VAR` merges stderr into `OUT_VAR`, the same convention as
`afdata_spawn`:

```bash
afdata_try out err status some-command --flag
[ "$status" -eq 3 ] || fail "unexpected status $status: $err"
afdata_try out '&1' status some-command --flag
```

The command runs in a subshell, so a function's variable assignments do not
reach the caller.

## Child processes

`afdata_run [--quiet] COMMAND [ARG ...]` emits a start log, runs the command,
then emits a completion log or a terminal `child_process_failed` error. It
returns the child's exact exit status even though the terminal error emitter
itself uses status `1`. Each event names the program in `command_name`, and the
error holds its status in `exit_code`.

The child's stdin, stdout, stderr, signals, colors, prompts, progress bars, and
TTY access pass through unchanged. This is intentional: output from `cargo`,
`npm`, `wrangler`, and similar programs is not relabeled as AFDATA log events.
Only messages owned by the Bash script are structured. Command arguments are
also omitted from wrapper logs because they may contain secrets.

```bash
afdata_run cargo test --all-features
afdata_run npm publish
afdata_run wrangler login   # remains interactive

# Token-efficient noninteractive mode: discard successful child output, but
# replay the combined output on stderr when the child fails.
afdata_run --quiet cargo test --all-features
```

The command runs in a subshell, as in `afdata_try` and `afdata_timeout`. A shell
function given to one of them therefore stops at its first failure under
`set -e`, and its variable assignments do not reach the caller. Bash ignores
`set -e` in everything a tested call runs, so do not write `afdata_run build ||
...` or `if afdata_run build` around a function of several commands.

Use `afdata_run` for a raw child that is required for the enclosing operation.
A child failure is terminal, so run an expected or recoverable probe directly
inside `if` and describe the recovery with `afdata_log` instead. Also invoke a
command directly when its output is captured or piped as data: the enclosing
redirection applies to the wrapper too, so lifecycle events could enter the
captured stream.

When one AFDATA Bash script orchestrates another and the parent will emit the
final result, use `afdata_call`:

```bash
afdata_call "$SCRIPT_DIR/build-assets.sh"
afdata_call "$SCRIPT_DIR/deploy.sh"
afdata_result "Release complete"
```

`afdata_call [--] COMMAND [ARG ...]` preserves the child's live data, logs, errors,
TTY, and exit status, but marks the child as participating in its parent's
event stream: the child writes in the parent's format, to the parent's
destination. A successful child `afdata_result` becomes an `info` log,
and a typed value becomes that log's `result` field;
the outermost script therefore remains the only owner of the terminal result.
A child error remains terminal. The place in the stream belongs to that one
child, and to a script it replaces itself with through `exec`. What the child
starts in turn is on its own unless the child uses `afdata_call` again. This
cooperation applies only to children that
load this Bash kit. For another AFDATA CLI whose successful result is merely an
internal check, capture or suppress that result explicitly; for a raw program,
use `afdata_run`.

`--quiet` is an explicit child-output policy, independent of AFDATA log format
and routing. It buffers combined stdout/stderr in memory, discards it after a
successful command, and is intended only for noninteractive work. Buffering in
memory rather than a temporary file means an interrupted or signalled script
leaves nothing to clean up. Successful output is discarded to save tokens;
failed output is replayed to stderr before the terminal structured error. Do
not use it for prompts, progress that must remain visible, servers, or commands
whose successful output is a result the caller needs.

Passthrough mode deliberately permits native child bytes alongside AFDATA
events. Use `--quiet`, `afdata_call`, or explicit capture when a consumer needs
a protocol-only stream with exactly one terminal event.

### Background processes

A script that starts a daemon for an acceptance run needs the same steps every
time: start it, wait for its first line, wait for it with a deadline, and stop it
without leaving a zombie. The kit provides them:

```bash
afdata_spawn out.log "&1" my-daemon --port 0   # sets AFDATA_SPAWN_PID
line="$(afdata_wait_line out.log "$AFDATA_SPAWN_PID" 10)" || exit 1
afdata_stop INT "-$AFDATA_SPAWN_PID"           # whole group; TERM-ignorers get KILL
afdata_timeout 30 some-command arg             # 124 when it ran past 30 seconds
```

- `afdata_spawn OUT ERR COMMAND [ARG ...]` runs the command with stdin from
  `/dev/null`, stdout to `OUT`, stderr to `ERR` (the literal `&1` merges it
  into `OUT`), in its own process group so a signal reaches its descendants.
  It enables `set -m` only for the launch and restores the caller's monitor
  state, so the kit's promise not to change shell options holds.
- `afdata_wait_line OUT PID SECONDS` prints the first complete line of `OUT`.
  It returns `1` on timeout. If `PID` exits first, it still prints a complete
  line written before exiting and returns `0`; with no complete line (nothing
  written, or only a partial line) it prints nothing and returns `3`.
  `SECONDS` is a whole number.
- `afdata_stop SIGNAL TARGET [SECONDS]` signals a pid, or `-pid` for the whole
  group, waits `SECONDS` (default 10, whole seconds) for all of it to exit,
  escalates to `KILL` with a `warn` log that holds `pid` and `signal`, and always
  reaps the child. A group
  still runs while any descendant does, even after its first process has exited.
  It returns `0` once the target is gone. `SIGNAL` is a name. An empty `TARGET`,
  `0` and `-1` are usage errors, status `2`: a variable that was never set does
  not read as a process that has stopped, and no call reaches every process.
- `afdata_timeout SECONDS COMMAND [ARG ...]` (whole seconds; anything else is a
  usage error, status `2`) keeps the caller's stdin and
  redirections and runs the command in its own process group. A command that
  runs too long has its whole group stopped with `afdata_stop TERM` (KILL after
  5 seconds), so children it started cannot hold a `$(...)` pipe open; it logs a
  `warn` that holds `command_name` and `timeout_s`, and returns `124`. A timeout of `0` runs the command without a time
  limit in the caller's foreground process group. A command that finishes
  returns its own exit status. The
  command runs in a subshell: a function's variable assignments do not reach the
  caller. The wait uses `command sleep`, so a caller-defined `sleep` function
  does not affect the deadline. With a positive limit, give the command
  non-interactive input because its process group runs in the background.
- A command started by `afdata_spawn` or `afdata_timeout` never carries the
  caller's `EXIT` trap, so stopping it early cannot run the caller's cleanup
  in the child.

Deadlines count `sleep 0.1` ticks rather than reading a clock, because Bash 3.2
has no sub-second clock; a deadline can arrive late but never early. Job-control
notices such as `Terminated: 15` are suppressed during `afdata_stop`.
