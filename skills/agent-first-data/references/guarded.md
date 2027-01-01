# Guarded Bash

Choose the one operation that matches the request. Return only the
requested command. Never paste a list of examples. Use actual paths
from the request. The runner supplies positional arguments only. Use "$1" for the root directory, "$2" for the second argument, "$3" for the third. No named environment variables are supplied.

A single afdata command validates its own input and returns nonzero on
failure. Do not add setup, pre-reads, backups, tests, cleanup or exit.
Only direct afdata calls are allowed. No external commands, redirects,
substitutions, loops or functions. If several operations are essential,
put one on each line. The runner stops on error.

| Task | One independent example | Guarantees |
| --- | --- | --- |
| Set an existing boolean to a desired state | `afdata set "$1/app.json" /debug --require-type boolean --json false` | Missing or wrong type fails. Already at target succeeds. Use --expect /debug --equals-json true only if the task explicitly forbids repeating a transition. |
| Replace one literal occurrence | `afdata text replace "$1/guide.md" --old="$2" --new="$3" --count 1` | Checks UTF-8 and exact match count before writing. |
| Inventory regular files | `afdata file list "$1/src" --recursive --suffix .rs --relative --output-file "$1/list.json"` | Includes hidden entries. Sorted relative paths, JSON array, empty allowed. Missing directory fails. |
| Collect protocol pages | `afdata query --from-events "$1/input.jsonl" --items /records --require /id --type nonempty-string --where /ok --equals-json true --select /id --nonempty --unique --sort --output-file "$1/ids.json"` | Checks every selected id before filtering. Rejects errors, missing or extra terminals and trailing data before publication. |

Query pointers start at the event payload. For
`{"kind":"data","data":{"records":[]}}` use `--items /records`.
Within that array, --where and --select start at each element.
Use /value for a terminal value with --result. --require-count
checks final output rows. Completion is checked automatically.

### Guard a batch update

For `plan check` or `plan apply` with `--set`, conditions start at each
file's root. If any file fails a `--when` predicate, the whole batch is
skipped. Then `--where` selects files, `--require-count` checks the size
of that selection and `--expect` checks each selected document before
publication. A failed expectation leaves every file unchanged.
