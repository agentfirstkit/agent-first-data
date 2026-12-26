# Design decisions

The [specification](../spec/agent-first-data.md) says what AFDATA requires.
This page records why the rules have the shape they do, for whoever is about to
change one.

## Naming

**No guessing.** Contract checks act on names that declare something and stay
silent about the rest. A list of words that look like a unit or a secret is
never complete, and an incomplete hint teaches its reader to take silence for
approval. So `contact_us` is a duration, because the table says so, and
`timeout` is nothing at all.

**A suffix has one spelling.** `secret`, `url`, `secrets` and `callback_urls`
carry no suffix, and that is settled. `_secret` and `_url` are marks an author
puts on a name, not words to look for wherever they occur: a field called
`secret` may hold a flag or a reference, and masking it would be a guess. A
plural adds nothing, because a suffix already covers a list: write
`callbacks_url` or `api_keys_secret`. For names that somebody else chose, the
caller lists them in `secret_names` or `url_names`.

**A rate is read from its numerator.** `bytes_per_s` and
`cost_usd_micro_per_token` used to declare nothing, because the unit at the end
is a divisor. Yet the name does say what the value measures, before `per`. The
grammar needs no list of rates: the same suffixes are looked up in another
position. The value is a number rather than the numerator's own type, since a
quotient of whole units is rarely whole.

**Bytes only.** A size string such as `"10MiB"` makes every reader parse a unit
before it can compare or add, and `_size` already means a count in
`page_size` and `pool_size`. The unit is chosen once, when the field is named.

**Currencies are data.** The registered codes are a frozen list. A pattern for
three letters would read `price_per_unit_cents` as a currency called `unit`.
Millionths exist because cents are too coarse for metered prices, and fractional
cents would bring floating point back into money.

**Time zones have no field of their own.** A date in one field and an IANA zone
in another can be separated on the way. A value that needs both is better
served by a self-contained standard such as RFC 9557.

**Long flags.** `-s` could be anything, and an agent reading help cannot tell.
A short flag that imitates an established interface is the exception, because
there the meaning comes from outside. `--json` is left alone for the same
reason that `-h` is: AFDATA would gain a second spelling and the application
would lose a name, for example for a `--json <FILE>` input.

## Redaction

**The name decides.** Redaction reads field names, never values. Scanning text
for things that look secret misses some and mangles others, and nobody can say
in advance which.

**`null` is not masked.** `***` in the place of an unset secret would report it
as configured.

**Foreign regions are declared.** Rows from a query and definitions in a schema
have names that somebody else chose. Only the program that builds the value
knows where they came from, so it says so by position. Detecting such a region
from its contents would let the contents switch redaction off.

**One set of naming options on the command line.** `--secret-name`,
`--url-name` and `--foreign-at` describe the names in a document, so every
command that redacts takes all of them and means the same by each. `lint` does
not redact, but it reads names for the type they declare, so it takes them too.
What `get` masks, `read` refuses. Disclosure is a separate question, answered by
selecting a path and passing `--reveal-secret`; a list of names to reveal would
be a second answer to it.

**URL spans are cut by enumeration.** The libraries must cut the same bytes out
of the same message, and their languages disagree about whitespace: JavaScript's
`\s` holds U+FEFF but not U+0085, and Python's `str.isspace()` holds
U+001C–U+001F. Ending a span early leaves the rest of the query readable, and
ending it late swallows the prose after it. The set is generous because anything
a reader sees as a space ends the URL, and leaves out the characters that are
ordinary URL bytes.

**URLs are edited, not parsed and rebuilt.** A malformed URL can still carry a
credential, and URL libraries disagree about malformed input. An access token
often arrives in a fragment, and hand-written connection strings hold `#` and
`/` in passwords, so both have rules of their own. The limit on nested URLs
bounds the work a hostile redirect chain can cause.

**One judgment of a URL.** It is protected exactly when redaction would change
it. The command that masks and the one that refuses therefore agree
without a second rule, and so does a program that compares the two itself. For
that to hold, redaction leaves a clean value alone to the last byte, whitespace
around it included. `mailto` is named because its grammar puts an address before
the `@` and has no place for a password; in any other scheme without `//`,
`user:password@host` reads the same way, so it stays hidden.

**There is no switch for redaction.** Data that is not this program's own is a
foreign region, and the empty route covers a whole value. A program that wants a
URL or a command line as it is does not call the redactor.

## Output

**A suffix never changes how a value is printed.** The formats differ in layout
only, so what a person reads in a terminal is what a program reads in JSON.

**Numbers are decided by their text.** Every language's shortest-float formatter
changes notation at a different magnitude, and passing through a float would
lose digits. Log filters fold ASCII only for a similar reason: Unicode case
mapping differs between runtimes, and the same filter would select different
events.

**`kind` decides the stream.** With results alone on stdout, `x=$(tool …)` never
captures an error as data and `tool … | next` never feeds one to the next
program. That holds for one `result` and for any number of `data` events before
it, so a command never has to say which sort it is. Splitting gives up the order
between the streams, and a reader that needs it asks for `--output-to stdout`.

**A closed pipe has to fail inside the write.** A runtime that dies of SIGPIPE
(Go), or reports a failed write later (Node), would otherwise turn
`prog | head` into a crash or a silent success. The emitters ignore the signal
and write synchronously.

**A reader that leaves has judged only what it was reading.** Whoever closes the
output has had enough of it, so there is nothing left to fail at. Whoever closes
the diagnostics has said nothing about the output or the outcome. Were both
read alike, a log collector that exited would lose a command its result, and
`tool … && next` would go on after a failure. So the kind of the event decides,
as it does for the stream.

## Protocol

**Readers are open, producers are closed.** A decoder ignores top-level fields
it does not know, so adding one does not break the readers already installed.
Validation still rejects them, because it answers a producer's question: is
this event what the protocol describes today? An unknown `kind` stays an error
for both. It would leave a reader with no payload and no way to tell whether
the stream has ended.

**Output that arrives in pieces has its own kind.** `progress` is a diagnostic, so
a reader may drop it, and output may not be dropped. Marking the rows as
`progress` and the command as a stream would leave a reader unable to tell the
two apart from the event itself. With `data`, the kind says everything a reader
and a router need, and no command has a mode.

A command therefore needs no `--stream` or `--result-only` either: every
execution ends with one terminal event. Diagnostics are asked for, with `--log`
or a shorthand for it, and never depend on whether a stream is a terminal, a
file or a pipe.

**`kind` is not the exit status.** `result` says the command did what it was
asked, even when a condition the tool defines, such as a search without a match,
exits non-zero. Usage errors exit 2, and a tool documents any other status
itself: a global table from codes to statuses would hold for no tool in
particular.

**`error` is flat and closed only where readers depend on it.** `code`,
`message`, `hint` and `retryable` mean the same in every tool. What else a tool
has to say goes beside them, because a `details` wrapper would add a level and
no information.

**Cancellation is an ordinary error.** A tool that notices it and can still write
ends with an error of its own, such as `cancelled`. A code reserved for it would
promise more than any program can keep: once the destination is closed nothing
can be written, and a reader that saw no terminal event knows only that the
outcome is unknown.

**`retryable` has no default.** `false` is a statement by the program that
failed. A required field would only push programs into writing `false` where
they do not know.

**Nesting is bounded.** A hostile line could otherwise exhaust a recursive
decoder's stack. The limit is the one the Rust reader's JSON parser has.

## Input formats

**JSON Lines is declared.** Stdin and a file are one JSON document unless the
extension or `--input-format jsonl` says otherwise. Deciding
by the number of values would let one record and two records of the same log
produce different pointers and different framing, and would report a typo in a
document as a bad stream. Record numbers start at zero because they are the
first segment of a JSON Pointer. To the document commands such a file is the
array of its records, so nothing about addressing is new. A file without records
is an empty array and no error, as an idle log is; that a stream must end is what
`event-stream` checks. It is read-only: its
records are written by whoever appends to it, and an edit that replaces the file
would drop what was appended meanwhile.

**What `validate` checks against is always named.** A contract or a schema is
the question, and how the input is framed is not part of it. Nor is a `$schema`
in the input, which often holds an editor's relative path: it helps to find a
schema where none was named. Every contract
judges records one at a time, except `event-stream`, which is about their order,
so it takes them all together. Given one document that is no array it refuses,
because a stream read as a single event would pass or fail for the wrong reason.

## Editing documents

**`edit` is its own command.** `set`, `add` and `unset` name one path, and their
positional value is what makes them short to write. Several edits need the path
beside each value, which no positional can give. What they share is the edit
itself: `edit` runs the same steps on one document and writes it once, with an
option for each of them.

**Where a value comes from does not make it a secret.** A variable, a file and a
descriptor carry settings and credentials alike, and the name a value lands
under decides which it is. The prompt is the exception: it hides what is typed,
which promises secrecy. Under a name that does not keep the promise the next
read would print the answer, so the command refuses before it asks. An array
built by `array` has no names, so it takes no prompt.

**A document refuses a secret from argv; an event masks it.** By the time a
command reads its arguments, `ps` and the shell history already have them, and a
document would store the secret as well. Refusing teaches the caller another
way. An event is printed redacted and stored nowhere, and refusing one would lose
the failure report that happened to mention a credential.

**A write is held to the name.** `lint` finds a mismatch only when somebody runs
it, and `set FILE /timeout_ms 5000` writes text, since a bare value is text. The
command line refuses the same mistake in `--timeout-ms`. The editor therefore
applies the rule of `lint` to the value it is about to write, and to nothing else:
what the document held before is not this write's doing, and refusing it would
stop the edits that repair it. An event is not held to its names, for the reason
it masks a secret: refusing one would lose a failure report.

## Questions

**An answer of no is not a failure, and neither is a failure an answer.** A shell
has one branch for everything that is not 0, so a program that exits 1 for both
"it is not there" and "the file could not be read" makes every script that asks
it guess. `test` keeps them apart as 1 and 2. `--not` is an option because only
the program can negate the one and leave the other.

**`test` and `assert` are two commands.** To a question, no is a complete answer,
and an error event for it would say that something went wrong. To a requirement
it is the failure to report. A switch on one command would leave each caller to
remember which of the two it had asked for.

**A question that no input could answer is refused.** Text that is empty is found
everywhere, and a line that holds a line break is found nowhere. Both come from
a variable that was never set or a file read with its final newline, and both
would pass for a real answer.

**Comparing is reading.** Whoever may ask whether a secret equals a guess can go
on guessing, so `equals` asks for the same `--reveal-secret` that printing the
value does. That a secret is set stays public, as in every listing of names.

## Command lines

**An argument's name is a declaration.** `--timeout-ms` ends in the suffix that a
field `timeout_ms` does, and means the same. A registry that reads it as text
would accept `5s` and leave every program to refuse it in its own words. The same
holds for `--timeout-ms-env`: where a value was kept does not change what its
name says, so it is judged again when it has been read.

**A registry is read strictly.** Readers of a protocol ignore what they do not
know, because the writer may be newer. A registry has no other writer: the
program carries its own, so an unknown member is a spelling mistake, and a
misspelled constraint that constrains nothing is found only by the call it should
have refused.

**A library never needs the command.** Go, Python and TypeScript could hand argv to
`afdata cli resolve`, as the Bash kit does. A program built that way would fail
on a machine without `afdata`, and an upgrade of `afdata` to the next contract
would break it although nobody had touched it. Those languages have parsers of
their own, so their libraries leave argv to them. The Bash kit is no exception:
it comes out of the command, so a script that has the one has the other.

**One level of help.** The only thing a shorter first level could leave out is
the optional arguments, and a caller who stopped there would not know they
existed.

**Prompts are for secrets.** Prompting blocks the program and hides what is
typed, which only a credential justifies.

## Errors

**One fact, one code.** A caller who meets a missing file can do the same about it
whichever command was reading, so the code names what happened and not who found
out. What differs from case to case is in fields: the `file`, the `reason`, the
`line`. A message is for a person, and nothing branches on it.

**The remedy has its own field.** What happened is in `message` and what to do
about it in `hint`. A remedy names options of one program, and a caller that has
options of its own drops or replaces the hint without cutting a sentence in two.

**An error is safe to print.** A parser quotes the line it stopped at, and that
line may hold a secret. Printing an error is what everybody does first, so what it
prints by default quotes nothing, and the parser's own text has to be asked for by
name.

## Files and text

**Only what other tools leave ambiguous.** A command belongs here when the usual
one changes meaning with what is on disk, or succeeds without having done
anything, and when the unambiguous version holds for everybody. `cp`, `mv`, `rm`
and literal `sed` pass. `mkdir` does not need replacing. Searching a tree has no
answer that holds for everybody: which files to ignore is policy.

**Groups say what is changed.** `afdata set` changes a value in a document,
`afdata text` a piece of text, and `afdata file` the file itself. A bare `afdata
remove` would leave the reader to guess which.

**One command changes one thing.** With several files, a total count can be
right while each file is wrong: none in the one that should match, one in the
one that should not. `&&` composes commands and names the file that failed.

**No patterns.** A pattern matches what its author did not think of, which is
what the count is there to catch. Literal text needs no escaping, and no dialect
to remember. Patterns stay with `sed`.

**A count is an assertion.** `text replace` expects one occurrence unless told
otherwise. A second one means the text does not identify the place, and none
means the file is not what the caller believes.

**Outcomes can be repeated, actions cannot.** `remove` and `trash` state how
things should be afterwards, so doing them again succeeds with
`changed: false`. A second `copy` or `rename` finds a target, or no source, and
fails, because it cannot know that the first one was its own.

**`rename` stays on one volume.** Across volumes it would have to copy and then
delete, and an interruption between the two leaves both or half. It refuses, and
the caller writes `copy && remove`, where each step says what it did.

**The check and the change are one command.** A guard whose answer is
substituted into another command loses its exit status there. `file guard`
remains for the commands this program does not have. In Rust the same rule is a
type: what changes a file takes a `CheckedPath`.

**The final name is claimed by the system.** Looking whether a target exists and
then writing it leaves a gap for somebody else. The exclusive rename of the
platform closes it, and also allows changing only the case of a name, which a
look beforehand would refuse.
