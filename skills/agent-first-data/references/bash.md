<!-- Canonical focused reference for the installed Agent-First Data skill. -->

# AFDATA Bash authoring

Use the bundled Bash 3.2+ authoring kit for argument parsing, config reads,
structured events, and child-process handling. Do not rebuild these pieces with
custom long-option parsing or ad hoc JSON.

## Contents

- [Load](#load)
- [Declare arguments](#declare-arguments)
- [Config and events](#config-and-events)
- [Portable path segments](#portable-path-segments)
- [Changing files](#changing-files)
- [Conditions, assertions and captured output](#conditions-assertions-and-captured-output)
- [Child processes](#child-processes)
- [Scripts that print a bare value](#scripts-that-print-a-bare-value)
- [Forwarding trailing arguments](#forwarding-trailing-arguments)
- [Minimal pattern](#minimal-pattern)

## Load

```bash
_AFDATA_BASH_SOURCE="$("${AFDATA_BIN:-afdata}" shell bash)"
source /dev/stdin <<<"$_AFDATA_BASH_SOURCE"
unset _AFDATA_BASH_SOURCE
```

Pin `AFDATA_BIN` when reproducibility requires a specific binary.

A script that loads the kit needs `afdata` on every machine that runs it, not
only the one it was written on. When adding the first such script to a
project, add `afdata` to the project's setup instructions and CI.

## Declare arguments

Call `afdata_args_begin`, declare options in help order, then parse:

```bash
afdata_args_begin "build.sh [OPTIONS] PACKAGE [-- CARGO_ARG ...]"
afdata_args_option profile --profile NAME "Build profile" "dev"
afdata_args_flag release --release "Build release artifacts"
afdata_args_positional package PACKAGE "Package to build"
afdata_args_rest CARGO_ARG "Arguments forwarded to cargo"
afdata_args_parse "$@"
```

Use `afdata_args_option`, `afdata_args_integer`, `afdata_args_number`,
`afdata_args_enum`, `afdata_args_list`, `afdata_args_source`,
`afdata_args_flag`, `afdata_args_positional`, and `afdata_args_rest`. For a
closed set of values use `afdata_args_enum VAR FLAG NAME DESC DEFAULT VALUE...`
instead of checking the value in the script; an empty `DEFAULT` means none. For
an option given several times use `afdata_args_list VAR FLAG NAME DESC [TYPE]`,
never a delimited string: `VAR` becomes an array, expanded as
`${VAR[@]+"${VAR[@]}"}`. Declare a number with `afdata_args_integer` or
`afdata_args_number` instead of testing it in the script; a flag such as
`--timeout-ms`, whose suffix declares a number, accepts nothing else. For a
positional, give its name in place of the flag:
`afdata_args_integer keep KEEP "Backups to keep"`,
`afdata_args_enum mode MODE "Mode" required fast full`.

Make options mandatory with `afdata_args_required VAR...` after declaring them,
and refuse an empty string with `afdata_args_nonempty VAR...`, instead of testing
for either in the script. Every path is nonempty: `--out-dir "$dir"` with an
unset `dir` arrives as an empty string. Both also take `AFDATA_ARGS_REST`, once
`afdata_args_rest` has declared it: `afdata_args_required AFDATA_ARGS_REST` is for
a script that needs at least one file.

For subcommands, or options that only some calls may combine, do not check
`$1` or conflicts by hand. Write a `cli-spec-v2` registry file, check it with
`afdata validate FILE --contract cli-spec`, and load it in place of
`afdata_args_begin` and the declarations:

```bash
afdata_args_registry "$script_dir/tool.cli.json"
afdata_args_parse "$@"
```

Dispatch on `AFDATA_ARGS_ACTION`, the matched `action_id`. Every argument of the
matched command is a variable named by its id: `true` or `false` for a flag, an
array when repeatable, the value itself for a sourced operand, and otherwise a
string that is empty when not given.

Never take a credential on the command line. Declare it with
`afdata_args_source VAR --NAME-secret VALUE_NAME DESC CHANNEL...`, choosing from
`env`, `file`, `fd` and `prompt`; `VAR` then holds the value itself. Leave out
`argv`, which `ps` and shell history show, and never give a secret a default.

The kit owns help, usage errors, AFDATA output flags, and
structured output routing — never redeclare `--output`, `--output-to`,
`--help`, or `--docs`. `afdata_args_rest` takes only a display name and a description;
trailing arguments always land in `AFDATA_ARGS_REST`, never a variable you name,
and collect every positional after the declared ones; pass `--` first when a
value may begin with `-`.
`afdata_args_positional VAR NAME DESC [required|optional]` defaults to required;
an optional one is empty when omitted and must come after all required ones.
The optional `DEFAULT` of `afdata_args_option` appears in `--help`, which
prints plain text and takes no other argument except `--output` and
`--output-to`.

`afdata cli resolve` judges the arguments, so a script obeys the rules of every
closed-world CLI. A usage error is one strict JSON event on stderr with exit 2
and a code that names it (`cli_unknown_argument`, `cli_missing_argument_value`,
`cli_duplicate_argument`, `cli_unregistered_combination` for a missing required
argument); `cli_error` means the kit itself was misused. An option value that
begins with `-` and is not a number needs `--name=VALUE`; use that form whenever
the value comes from a variable.
Usage errors name the option or argument category but never echo a supplied
value. Output selectors from an argv are committed only after that whole argv
parses successfully, so a malformed call cannot redirect or reformat its own
usage error. Preserve both properties in wrapper diagnostics.

## Config and events

- Read a raw scalar config value with `afdata_cli value FILE PATH [--default-text TEXT]`; there is no wrapper.
- `afdata_into ARRAY VERB ARGS...` reads `values`, `keys` or `paths` into a Bash array, NUL-framed; call it as a plain command, not in `$(...)`.
- `afdata_log LEVEL MESSAGE` emits a structured log.
- `afdata_progress MESSAGE` emits a progress event. Counts go in fields that name what they count, such as `--field done_bytes --json="$n"`.
- `afdata_data MESSAGE | VALUE` emits one piece of an output that is a sequence. Use it for what the caller needs, and progress for what it could do without.
- `afdata_result MESSAGE | VALUE` emits terminal success, after any data. `VALUE` is one typed value: `--json JSON`, `--json-file FILE`, `--text TEXT` and so on.
- `afdata_error CODE MESSAGE [HINT]` emits terminal failure.

`afdata_log`, `afdata_progress` and `afdata_error` take any number of
`--field NAME` pairs after those arguments, each with one typed value as in
`afdata object`. Put a path, count or id in its own field instead of the message:

```bash
afdata_log info "Copied files" --field target_path --text="$dir" --field files --json="$n"
```

Join a value from a variable with `=`; after a space, one starting with `-` is refused.
A result or data message from a variable is `--text="$message"`.

All of them pass the other options of `afdata emit` on. Put durations and other
execution context in `--trace '{"duration_ms":12}'`, record the event's time with
`--timestamp-now`, and mark rows whose names are not yours with
`--foreign-at /rows`.

Event messages, error codes, and supplied hints must be nonempty. Invalid
inherited `AFDATA_OUTPUT` or `AFDATA_OUTPUT_TO` produces a JSON usage
diagnostic on stderr when `afdata_args_begin` runs.

Keep secret values in `_secret`-named structured fields. Never interpolate a
secret into a free-form message or child-command description.

## Portable path segments

Use `afdata_cli slug generate -- TEXT` to write a checked `_slug` segment to
stdout, and `afdata_cli slug validate -- VALUE` to check a stored one. Create the
directory exclusively so the filesystem handles collisions.

```bash
directory_slug="$(afdata_cli slug generate -- "$title")"
mkdir -- "$root/$directory_slug"
```

## Changing files

Use `afdata_cli file` and `afdata_cli text`, with the result sent to `/dev/null`
when only a failure matters. A refusal stays on stderr and `errexit` stops the
script:

```bash
afdata_cli file remove "$work_dir" --under-tmp >/dev/null
afdata_cli file trash "$doc" --under "$library" >/dev/null
afdata_cli file copy "$built" "$out_dir/$name" --under "$out_dir" >/dev/null
afdata_cli file rename "$draft" "$final" --replace >/dev/null
afdata_cli text replace "$file" --old "$old" --new "$new" >/dev/null
```

`DST` is the final path, not a directory to put `SRC` into, and its parent must
exist. `rename` stays on one volume; across volumes use `copy && remove`. Pass
multi-line text by descriptor: `--old-fd 3 --new-fd 4 3<<'OLD' 4<<'NEW'`, or
from files with `--old-file` and `--new-file` in Git Bash, which cannot pass a
descriptor to a native program. A here-document ends with a newline, and that
newline is part of the text.

Choose between the two removals in the source, never at runtime. Build output,
staging directories, and `mktemp` scratch go to `file remove`: they are meant
to disappear, and trashing every run's scratch space fills a person's trash with
things nobody will restore. Files a person owns go to `file trash`, where the
desktop keeps expiry and restore.

`file trash` fails with `trash_unavailable` when this target cannot be made
reversible, and touches nothing. Work that must proceed anyway wanted
`file remove` and should say so. `trash_not_reversible` says the entry is
already gone and cannot be restored, and `trash_incomplete` says the run stopped
somewhere unknown. Neither is a retry; both want a person to look.

For a command afdata does not have, `file guard PATH` prints the resolved path
and fails closed to blank stdout. Assign it first:

```bash
target="$(afdata_cli file guard "$out_dir/$name" --under "$out_dir")"
tar -xf "$archive" -C "$target"
tar -xf "$archive" -C "$(afdata_cli file guard "$out_dir")"   # never: cannot stop
```

Put the check ahead of the first command that touches the filesystem, including
the `mkdir -p` that creates the directory about to be written. It accepts a path
that does not exist yet.

Check the operand the command will actually receive, not a prefix of it. A
suffix holding a variable must be part of the checked path, since an empty or
`..` suffix is exactly what containment exists to catch. A suffix written
literally at the call site can be neither, so check the directory once and write
literal names beneath it.

Choose `--under ROOT` as the directory whose entire contents you would accept
losing. A checkout root reads as safe and is the wrong answer: it leaves every
sibling directory reachable. The root belongs to the call site. A helper shared
by callers that write all over a checkout cannot name one; leave `--under` out
there, which still refuses an unset value, `/`, `$HOME` and the current
directory, and give the root in the callers that have a tight one.

A `..` segment is refused (`guard_traversal_segment`) rather than normalized
away. On Windows a rooted path that names no drive (`/c/...`, `\\dir`) is refused
too (`guard_unnamed_drive`): pass `C:/...`. In Git Bash the paths of `file` are
converted for you.

In Git Bash, use `afdata_cli value "$file" /name` or
`afdata_into names values "$file" /name --each /items`. Put the input file
(or `-`) immediately after the verb, and do the same for `text`. The Bash kit converts an absolute POSIX
input path with `cygpath -m` and disables MSYS argument conversion for that
invocation so JSON Pointers arrive unchanged. Use Windows paths such as
`C:/data/input.json` for additional file arguments or when options precede the
input. For direct binary calls, scope the setting to the command, for example
`MSYS2_ARG_CONV_EXCL='*' afdata value C:/data/input.json /name`.

## Conditions, assertions and captured output

Bash takes every status but 0 for "no", ignores `set -e` in a function that `if`
calls, and loses the status of a command in several places. Use one form for
each job:

| Job | Write | Never |
|---|---|---|
| Branch on a document or event stream | `if afdata_test has FILE /p; then`, `if afdata_test equals FILE /p --json=true; then` | `grep -q '"k":true'`, `[ "$(cmd)" = ... ]`, `2>/dev/null \|\| x=false` |
| Require something of one | `afdata_assert equals FILE /error/code --each '' --input-format jsonl --text=code` | `cmd \| grep -q`, counting lines to find an index |
| Branch on or require text | capture it, then `afdata_test contains - --text="$want" <<<"$out"`, or `has-line` for a whole line; `afdata_assert` takes the same | `cmd \| grep -q`, `printf '%s' "$out" \| grep -q`: `grep` stops early, the writer dies of `SIGPIPE`, and `pipefail` turns the match into a failure. Without the kit, `cmd \| grep ... >/dev/null` reads to the end |
| Search with a pattern or in several files, compare files, ask git | `if afdata_ask grep -Eq "$pattern" "$file"; then`, `if ! afdata_ask cmp -s a b; then`, `afdata_ask git diff --quiet` | a bare `if grep -q ... "$file"`: a missing file passes for "not found", and a check that should fail passes |
| Negate | `--not`, or `!` before `afdata_test` and `afdata_ask` | `! afdata test ...`, `! grep ... "$file"`: "could not be judged" becomes yes; `! afdata_assert` |
| Collect what a search finds | `afdata_lines hits grep -n ... \|\| [ "$?" -eq 1 ]` | `hits="$(grep ... \|\| true)"`: a search that did not run finds nothing |
| Capture into a local variable | `local out`, then `out="$(cmd)"`; `afdata_try out err status cmd` when failure is expected | `local out="$(cmd)"`, `export out="$(cmd)"`, `<<<"$(cmd)"`: the status is lost |
| Read lines or records, and count them | `afdata_lines arr cmd ...`, `afdata_lines -0 arr cmd ...`, then `${#arr[@]}`; `afdata_into` for a document | `mapfile` (not in Bash 3.2), `cmd \| while read` (a subshell), `< <(cmd)` (no status), a loop over `<<<"$out"` (runs once for nothing), `grep -c` (exits 1 for none) |
| Loop over an array, or pass it on, when it may be empty | `for x in ${arr[@]+"${arr[@]}"}; do`, `all+=(${arr[@]+"${arr[@]}"})` | a plain `"${arr[@]}"`: on Bash 3.2, which macOS has, `set -u` ends the script when nothing was found |
| Take the first lines | `head -n 3 <<<"$out"`, or `cmd \| sed -n 1,3p`, which reads to the end | `cmd \| head -n 3`: `SIGPIPE` again |

`afdata_test` and `afdata_ask` return 0 or 1 and end the script on anything else.
`afdata_assert` ends it unless the condition holds. Both print their own error,
so add no `2>/dev/null`, and no `|| fail` to an assertion. Call them in the script's own shell,
never on the right of a pipe or inside `$(...)`. Join a value from a variable
with `=`. Capture a command's output before searching it, `<<<"$out"`.
Without the kit, `afdata test` and `afdata assert` take the same arguments; tell
exit 1 from 2 yourself.

## Child processes

Use `afdata_run command args...`. It executes the child directly, preserving
stdin, stdout, stderr, TTY interaction, colors, prompts, and exit status.
Start/completion are log events; failure becomes terminal
`child_process_failed`, with the status in `exit_code`. A shell function works
too: it runs in a subshell and stops at its first failure, unless the call itself
is tested (`||`, `if`), where Bash ignores `set -e`.

For a noninteractive command whose successful output is irrelevant, use
`afdata_run --quiet`. It discards successful child output to save tokens and
replays combined output on stderr if the child fails. Never use quiet mode for
prompts, interactive commands, or servers.

When an AFDATA Bash parent calls another AFDATA Bash script and the parent must
own the only terminal result, use `afdata_call`. It preserves child data, logs and
errors but converts a successful child result to an informational log, whose
`result` field holds a typed value. The child writes in the parent's format and
to its destination. A script started any other way, `$(...)` included, writes as
if it were run on its own; never set `AFDATA_OUTPUT` for it or unset anything
first.

For a background process (a daemon under acceptance test) use the lifecycle
helpers, never hand-rolled `kill` loops: `afdata_spawn OUT ERR COMMAND ...`
(pid in `AFDATA_SPAWN_PID`, own process group, `ERR` may be `&1`),
`afdata_wait_line OUT PID SECONDS` (first line; `1` on timeout, `3` when the process
exited without a complete line),
`afdata_stop SIGNAL TARGET [SECONDS]` (`-pid` signals the group, escalates to
KILL, always reaps) and `afdata_timeout SECONDS COMMAND ...` (`124` on timeout, `0` seconds allows unlimited runtime).
SECONDS are whole numbers; a fraction or non-number is a usage error (status `2`),
and so is an empty pid, which would otherwise read as a stopped process.
Always stop what you spawn before the script exits.

`afdata_timeout` stops the whole process group of the command, and the command
runs in a subshell, so a function's assignments do not reach the caller. For
scratch space use `afdata_mktemp [-d] VAR` (guarded, removed at exit, chained onto
your EXIT trap) instead of hand-written `mktemp` plus a trap; to stage beside the
final place, write `TMPDIR="$parent" afdata_mktemp -d VAR`. To capture a
command's output and status without tripping `set -e`, use
`afdata_try OUT_VAR ERR_VAR STATUS_VAR COMMAND ...` (`&1` as `ERR_VAR` merges stderr into `OUT_VAR`).

## Scripts that print a bare value

A script whose stdout is captured by a caller's `$(...)` (one path or token)
declares it with `afdata_args_raw_output` between `afdata_args_begin` and
`afdata_args_parse` (any other position is a usage error, status 2), then writes the value with `printf '%s'`. Kit events go to
stderr, `--output` and `--output-to` are rejected, and `afdata_result` is a
usage error. Capture it directly, not through `afdata_call`.

```bash
afdata_args_begin "locate.sh [OPTIONS] NAME"
afdata_args_raw_output
afdata_args_positional name NAME "Name to locate"
afdata_args_parse "$@"
printf '%s' "/opt/tools/${name}"
```

## Forwarding trailing arguments

Bash 3.2 — the stock macOS shell — treats `"${arr[@]}"` on an *empty* array as
an unbound variable under `set -u`, aborting the script mid-run. Always expand a
possibly-empty array with the guarded form, here and in every loop:

```bash
afdata_run cargo build ${AFDATA_ARGS_REST[@]+"${AFDATA_ARGS_REST[@]}"}
```

Run `afdata shell check SCRIPT` on every Bash script you write or change, before
you run it or hand it over, and make each correction it gives. It checks this one
rule only, so test the script as well.

Prefer plain branches over building an array when the choice is a single flag.

## Minimal pattern

```bash
#!/usr/bin/env bash
set -euo pipefail

_AFDATA_BASH_SOURCE="$("${AFDATA_BIN:-afdata}" shell bash)"
source /dev/stdin <<<"$_AFDATA_BASH_SOURCE"
unset _AFDATA_BASH_SOURCE

afdata_args_begin "build.sh [OPTIONS] PACKAGE [-- CARGO_ARG ...]"
afdata_args_flag release --release "Build release artifacts"
afdata_args_positional package PACKAGE "Package to build"
afdata_args_rest CARGO_ARG "Arguments forwarded to cargo"
afdata_args_parse "$@"

afdata_log info "Building ${package}"
if [ "$release" = true ]; then
  afdata_run cargo build --release ${AFDATA_ARGS_REST[@]+"${AFDATA_ARGS_REST[@]}"}
else
  afdata_run cargo build ${AFDATA_ARGS_REST[@]+"${AFDATA_ARGS_REST[@]}"}
fi
afdata_result "Build complete"
```

In a repository checkout, consult `docs/bash.md` only when an API detail or
edge case is not covered here.

Use `afdata_result --json '{"count":3}'` for typed result
payloads; the JSON value is parsed and redacted before emission, and
`afdata_result "message"` stays the form for a plain message. Successful child
results become redacted diagnostic text so the outer script remains the
terminal-result owner.
