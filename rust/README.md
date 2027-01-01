# Agent-First Data for Rust

```bash
cargo add agent-first-data
# data/protocol surface only — no CLI compiler, emitter, tracing, or skill admin:
cargo add agent-first-data --no-default-features
```

Add `serde_json` to run the examples below (`cargo add serde_json`).

```rust
use agent_first_data::{OutputFormat, Redactor, json_result, render};
use serde_json::json;

fn main() {
    let event = json_result(json!({
        "api_key_secret": "sk-123",
        "latency_ms": 1280,
        "db_url": "postgres://user:p@ss@db/app?token_secret=abc"
    }))
    .build();

    let redactor = Redactor::new();
    println!("{}", render(event.as_value(), OutputFormat::Json, &redactor));
    println!("{}", render(event.as_value(), OutputFormat::Plain, &redactor));
}
```

Useful names use Rust casing: `render` (the single
`value × format × redactor → String` entry point), `OutputFormat`,
`Redactor`, `redacted_value`, `redact_url_secrets`,
`redact_urls_in_text`, `redact_argv`, `normalize_utc_offset`, `is_valid_rfc3339_date`,
`is_valid_rfc3339_time`, `is_valid_rfc3339`, `is_valid_bcp47`, `is_valid_slug`,
`slugify`, `SlugConfig`, `validate_slug`, `CliSpec`,
`CommandSpec`, `ArgSpec`, `ArgGroup`, `Combination`, `OutputSpec`, `SourcedArg`,
`SourceChannel`, `ValueSource`, `lint_value`, `lint_field_value`,
`build_afdata_cli`, and `decode_protocol_event`.

Check contracts on the actual serialized data. The default input is typed runtime data.

```rust
use agent_first_data::lint::{LintOptions, assert_no_lint_violations, lint_field_value};
use serde_json::json;

assert_no_lint_violations(&json!({"build": "8165", "rows": "1,200"})).unwrap();
let violations = lint_field_value("total_bytes", &json!([12, "8 MB"]), &LintOptions::new());
assert_eq!(violations[0].rule_id, "suffix_type_mismatch");
assert_eq!(violations[0].pointer, "/1");
```

A separately supplied field has the root pointer `""`. Use `lint_value` with
`LintOptions::new().schema_properties(true)` for schema declarations and
`untyped_text_scalars(format.is_untyped_text())` for a document that may be
dotenv or INI. `afdata lint` runs the same checks from the command line.

`Names` says what a program knows about names it did not choose: `secret_names`
and `url_names` for exact names to read as if they had the suffix, and
`foreign_at(route)` or `foreign_at_path(pointer)` for a region whose names
declare nothing here. `Redactor::names` and `LintOptions::names` take the same
value, so redaction and lint agree about every name.

Lint, `validate_protocol_event` and `schema` report the same `Violation`: a
stable `rule_id`, a JSON Pointer, a message, and sometimes a hint.

The general-purpose features below are on by default; `--no-default-features`
opts out. Tracing integration is behind `tracing`:
`tracing::AfdataLayer` is composable and accepts an injected writer,
while `try_init` is the global-subscriber convenience entry point. The whole
CLI surface — `CliSpec`, help-v4, emitters, and the AFDATA adapter — is behind
`cli`; offline JSON Schema validation is behind `schema-validate`, and with both
the shared `validate` command exists too; skill administration is behind
`skill-admin`; stdout/stderr file
redirection is behind `stream-redirect`.
`render` and `OutputFormat` stay available with every feature off.

```rust
use agent_first_data::{Names, OutputFormat, Redactor, tracing};
use tracing_subscriber::EnvFilter;

fn init_logging() -> Result<(), tracing_subscriber::util::TryInitError> {
    tracing::try_init(
        EnvFilter::new("info"),
        OutputFormat::Json,
        Redactor::new().names(Names::new().secret_names(["authorization"])),
    )
}
```

The crate root holds what every program uses: building, validating and
rendering events, and redaction. Each further capability is a module, and its
items have that one path: `cli`, `lint`, `slug`, `schema`, `document`, `secret`,
`skill`, `stream_redirect` and `tracing`.

All CLIs using this registry share help-v4. When upgrading from v3,
combine one `shapes[].usage` with `options` and the two `defaults` maps.
An optional numeric argument may appear only in defaults and notes.
The registry and parser accept the same argv as before.

For a closed-world CLI, `cli::CliMain` is the whole lifecycle from `main`: it binds
one handler per action, resolves argv, runs an optional `check`, installs
`--stdout-file`/`--stderr-file`, answers help, version and docs, and settles
write failures (a closed reader of the output is exit 0, any other failed write
exit 1 with `output_write_failed`). A handler is the pure step from a `ResolvedInvocation`
to the program's own command value, `fn(&ResolvedInvocation) -> Result<C,
CliStop>`; it runs before any sink opens, so a refusal never leaves a redirect
file behind. The command then runs with an emitter built from the resolved
`OutputPlan`, which is the only route to stdout and stderr, raw bytes
included. `run_with_plan` is the output half alone, for a plan that came from
somewhere other than the registry.
[`rust/examples/agent_cli.rs`](examples/agent_cli.rs) shows a whole program.
Output that takes more than one event is `json_data` events through
`emit_data`, before the one `result`.

Read a resolved invocation only through its typed accessors: `text`, `flag`,
`integer::<T>`, `json_text`, `source` and their optional and
repeated forms. Asking for an id the matched combination does not declare, as
the wrong type, or as an integer type the declared `range` does not fit is an
`InvocationReadError` — a defect in the program, reported as
`cli_invocation_invalid` at exit 1. Put every fixed bound in the argument's
type, `ArgSpec::integer_in(1..=64)` or `number_in(0.0..=1.0)`, so the caller
gets a usage error at exit 1 instead. A range beyond ±(2^53−1) makes the value a
decimal string in help, defaults and `cli resolve`; the accessor still returns
an integer.

An argument can be supplied through declared channels: `SourcedArg::new(long,
[SourceChannel::...])` added with `CommandSpec::sourced` creates one option per
channel (`--x`, `--x-env`, `--x-file`, `--x-fd`, `--x-prompt`), and
`Combination::group` makes them exclusive. The invocation hands over a
`ValueSource` (`invocation.source(id)`); nothing has been read yet. Call
`ValueSource::read(id)` for an ordinary value or `read_secret()` for a credential
when it is needed. `read` holds the text to the suffix of that name, so
`--wait-ms-env` refuses what `--wait-ms` would: `SourceError::Unfit`, a usage
error at exit 1. `read_secret` returns a `SecretString` (below). Files must be
regular files. Ordinary reads are capped at 16 MiB and keep trailing
whitespace; `read_secret()` and terminal prompts are capped at 1 MiB. Contents
that are no operand's value, such as a document to parse, come as bytes from
`read_bytes_capped(max_bytes)`.

Canonical flags are `--stdout-file` and `--stderr-file`. They redirect the corresponding stream to an append-only file; stdout keeps the selected AFDATA output format, and stderr keeps native diagnostics such as panics and backtraces.

## Secrets in memory

`agent_first_data::secret::SecretString` holds a credential for as long as the
process does. It is available without any Cargo feature. The `_secret` field
suffix keeps a value out of rendered output; this type covers what the process
does with it in between. Use both: `token_secret: SecretString`.

- **Printing.** `Debug` and `Display` render `***`. `expose_secret()` is the
  only way to the text; call it at the boundary that needs it.
- **Reading in.** It implements `Deserialize` and accepts only a string. A
  value of another type is rejected as `a non-string value` without quoting
  it, so `{"pin_secret": 12345}` does not put the PIN in an error. In YAML an
  unquoted `pin_secret: 0123` arrives as an integer and is rejected too, so
  quote numeric-looking secrets (`pin_secret: "0123"`). Use
  `Option<SecretString>` for an optional field.
- **Sending out.** It does not implement `Serialize`. A payload that carries
  the text says so on the field:
  `#[serde(serialize_with = "agent_first_data::secret::serialize_exposed")]`.
  The same function accepts `SecretString`, `&SecretString`,
  `Option<SecretString>` and `Option<&SecretString>`.
- **Comparing.** There is no `==`. `ct_eq` compares two values in time that
  does not depend on where they differ; their length is not hidden. Compare
  passwords through a password hashing function, never directly.
- **Dropping.** The buffer the value owns is zeroed on drop, and every clone is
  zeroed separately. Copies made before the value was constructed (a request
  body, an environment block) and buffers a format keeps while deserializing
  are outside its reach.
- With the `schemars` feature it has the JSON Schema of a string.

Go, Python and TypeScript have no counterpart, because they cannot reliably
wipe a string: the runtime may copy it and decides when its memory is reused.

## Behavior Notes

- Default redaction replaces every `_secret` or configured secret-name subtree with `***`, including objects and arrays.
- `_url` fields scrub userinfo passwords and secret-named query parameters; surrounding whitespace is written back as it was. Internal whitespace, or an `@` or `://` in a value that is not a clean `scheme://` URL, redacts the whole field. A `mailto:` address (no `:` or `//` before the first `?` or `#`) keeps its `@`, and only its parameters are redacted.
- `Names::url_names` applies that URL treatment to exact legacy field names
  and recurses through collections. `redact_urls_in_text` is the explicit
  scheme-URL-only prose helper; ordinary structured redaction never scans prose.
- `decode_protocol_event` ignores top-level fields it does not know, so an event from a later version of the protocol still reads. Validation rejects them, because it checks a producer.
- `Redactor::reveal_at` reveals the one secret field at that route, for a value a caller asked to be handed. A route is spelled as for `Names::foreign_at` and starts at the root of the value being redacted: for an event an emitter writes, `[PathStep::Field("result".into()), PathStep::Field("token_secret".into())]`. The same name anywhere else stays masked, what the field holds is redacted by its own names, and URL parameters and argv receive no exemption.
- A value taken out of its document keeps the names above it through its route: `document::locate` (or `Document::locate`) returns the node with its `PathStep`s — object keys and index-free array element steps — and `Redactor::value_at(&steps, &value)` renders it exactly as the whole redacted document shows it. `Redactor::is_secret_path(&steps)` gates printing it raw. Never judge a path by its last segment with `is_secret_name`.
- YAML and Plain keep original keys and values and sort by UTF-16 code unit order. Plain is one line of `path=value` pairs whose values are compact JSON, so strings are always quoted.
- Logging records use `kind:"log"` with a nested `log` payload and a separate `level` field, so error-level logs are not terminal protocol errors.
- `timestamp_now()` on any event builder records the current time as `trace.timestamp_epoch_ms`, and `timestamp_epoch_ms(ms)` a given one; the payload is untouched.
- `file::copy_verified(source, target, existing_target)` compares a staged regular file to its source before installation. The destination remains untouched on a mismatch.
- `file::AtomicWrite::new(bytes).unix_mode(0o600).existing_target(ExistingTarget::Refuse).write(path)` is `write_atomic` with explicit permission bits (Unix) and a refuse-existing option.
- Use `AfdataLayer::new(...).with_writer(...)` when composing tracing or
  retaining a `StructuredLogHandle`; use `try_init` when a global subscriber is
  the desired convenience. Tracing `TRACE` maps to AFDATA `debug`; adapter-owned
  `level` and `message` cannot be overridden by span or event fields. The time of
  each event is in `trace.timestamp_epoch_ms`.
- Build new CLIs from one `CliSpec`. Register each command-local argument and
  every legal `Combination`, call `build()`, bind exact `action_id` handlers,
  and resolve to `BoundOutcome<R>`. Parsing, typed values, output planning, and
  help-v4 come from the registry; the application retains its command lifetime,
  redaction options, emission strategy, and exit policy.
- The bound run branch owns its handler. `BoundCliSpec::call_every_combination()`
  checks handler argument ids with synthetic invocations and runs every handler.
  Use it only for pure projections from argv to command values.
- `CliError` carries a closed rule plus caller-safe `message` and `hint` —
  never raw argument values. `cli_error_event` renders it as a protocol
  event; `exit_code()` is the process status.
- `synthetic_invocations()` generates type-correct argv for every combination
  and every fixed `one_of` member, so the same registered shapes can be
  round-trip tested independently of help placeholders.
- Use `document::DocumentFile::open` for a bounded read, `create_atomic` for a
  parsed first commit, `decode` for a typed read, and `edit` for a checked
  transactional edit. A TOML array of tables is edited by element or replaced
  whole; its elements are always tables.
- `lint_value`, `validate_protocol_event`, and redaction-canary
  assertions test final serialized boundaries in-process. Canary assertions
  inspect successive decoding layers, including JSON escapes around
  percent-encoded nested URLs.
- Protocol payloads are `serde_json::Value` built with `arbitrary_precision`,
  so decode and render keep every digit. Cargo unifies that feature across the
  whole dependency graph, including builds with default features disabled:
  convert at another serializer's typed boundary, or it may render
  `serde_json`'s private number marker.
- `stream-redirect` redirects Unix file descriptors or Windows process standard handles. Keep the guard alive until output is complete. Handles already cached by other Windows runtimes are unaffected.


## Document API

Document reads and edits for Rust callers. The CLI behaviour they mirror is described in the document workflow reference of the bundled skill.

In Rust, paths are JSON Pointers and arrays are addressed by index unless the
document is told which field identifies their elements:
`document.declare_identities([ArrayIdentity::new("/users", "id")])` makes
`/users/ada/email` a path every read and edit accepts. An identifier is a string,
or an integer spelled in decimal. Echo one value
with `Document::locate(path)` (or `document::locate`), which returns it with its
structural route: `Redactor::value_at(&located.steps, &value)` renders it as the
whole redacted document shows it, and `Redactor::is_secret_path(&located.steps)`
gates a read --raw. `document::children` lists the elements of a container.

`DocumentFile::open(path, OpenOptions::new())` opens once, checks regular-file
metadata on that handle, and limits the actual read to one byte beyond the cap,
so a path replacement or later growth cannot bypass the limit. The cap is
`DEFAULT_MAX_BYTES` (16 MiB) unless `.max_bytes(n)` sets another, and
`.format(format)` reads a file whose extension does not name its format. Choose
`.symlinks(file::SymlinkPolicy::NoFollow)` when the final path component must not be a symlink.
A platform without an atomic no-follow open refuses that policy instead of
simulating it with a racy precheck. On Unix, a special file such as a FIFO is
rejected without blocking.

In Rust, `Document::decode<T>()` deserializes the complete document, and
`DocumentFile::edit` stages edits on a clone, checks the result, then commits
once:

```rust,ignore
let config = file.edit(
    EditOptions::new(),
    |draft| draft.set("/port", Value::Integer(9090)),
    Document::decode::<Config>,
)?;
```

The check returns whatever the caller needs back: a decoded model here,
`|draft| draft.decode_against(schema)` for one a schema accepts, or `|_| Ok(())`
for nothing. A failed edit or check leaves both the in-memory handle and the
file as they were. `EditOptions::new().unix_mode(0o600)` installs the file with
those permissions; otherwise it keeps its own. Like every `unix_mode` here, it
exists on Unix only.

Rust `file::write_atomic(path, bytes)`, beside `file::AtomicWrite` and
`file::ExistingTarget`, exposes the same durable atomic file
replacement primitive. Existing regular-file permissions survive, along with
the owner and group on Unix where the process may apply them. A writer that
cannot restore the owner becomes it, as with `sed -i`; a group that cannot be
restored aborts before installation when the mode grants that group access.
Extended attributes and ACLs are not copied. New files
start owner-only on Unix (Windows inherits the directory ACL), and
symlinks and special files are refused. Only the one name is replaced: another
hard link keeps the old contents. `DocumentFile`, `TextFile` and
`file::copy`/`file::rename` change a file for all of its names and refuse a
hard-linked one. Parent directories
must exist. `FileError::CommitUncertain` means installation has already happened
and only the directory sync after it failed. In a function that returns
`io::Result`, `?` turns a `FileError` into an `io::Error` of the matching kind.

`AtomicWrite::new(bytes)` is the same write with options: `.unix_mode(0o600)` sets explicit permission bits on the new file (Unix
only; the method does not exist on Windows, where a new file takes the
directory's inherited ACL, so a caller writes the `cfg(unix)` itself), and
`.existing_target(ExistingTarget::Refuse)` refuses an existing target of any kind without touching it —
`FileError::TargetExists` is the distinguishable refusal. `.write(path)`
runs the same sequence, including the directory fsync.

For a Rust library caller's first write, use
`DocumentFile::create_atomic(path, document, CreateOptions::new())`. It accepts
only an already-parsed `Document`, creates a private same-directory temporary
file, fsyncs it, and defaults to no-clobber mode with Unix permissions `0o600`.
Choose `.unix_mode(...)` deliberately when different permissions are required,
and `.existing_target(ExistingTarget::Replace)` only when replacing an existing
target is intended. The raw
atomic text writer is not public.

## Files and Text

`file` also holds the primitives above, whatever features are on. Its feature
`file` (in `default`) adds changing files themselves. Whatever is about to
change is a `CheckedPath`, which only `Guard::check` makes, so an unchecked path
does not compile:

```rust
use agent_first_data::file::{self, ExistingTarget, Guard};
# use std::path::Path;
# fn publish(built: &Path, site: &Path, name: &str) -> Result<(), Box<dyn std::error::Error>> {
let guard = Guard::new().under(site);
let target = guard.check(site.join(name))?;
file::copy(built, &target, ExistingTarget::Refuse)?;
file::remove(&guard.check(site.join("old"))?)?;
# Ok(())
# }
```

`copy` and `rename` put the source at exactly the target path. `rename` stays on
one volume. `remove` and `trash` succeed when there is nothing there, and the
returned `Cleared::changed` says so. A target that somebody else creates in the
meantime is refused, not replaced. `FileError::code()` is the stable code the
CLI prints.

The `text` module finds and replaces literal text. `TextFile::open` reads a
UTF-8 file, `replace(old, new, count)` changes it in memory only when the text
occurs exactly `count` times, and `save()` writes it atomically and says whether
anything changed. `find` locates text anywhere in a string, `find_lines` only
where it is a whole line. Content with paths belongs to `DocumentFile`. Neither module
exists in the other SDKs; they call the `afdata` CLI.

## Path Segments

`is_valid_slug` checks the `_slug` field contract and is always available.
With the `slug` feature, `validate_slug` reports a failed portable check as
`SlugError::InvalidPortableSlug(rule)`, or `SlugError::EmptyPathSegment` for
an empty value. The CLI reports the portable failure as
`invalid_portable_slug`. Every code that covers several rules has a `rule_id`
(`SlugError::rule_id`) and, when the rule names one, the
`character` and its `character_code_point` (`U+200D`), since a rejected
character is often invisible.

Generation lives behind the `slug` feature (in `default`; for this alone,
`cargo add agent-first-data --no-default-features --features slug`).

```rust
use agent_first_data::slug::{
    AllowedCharacterSet, DotHandlingPolicy, EmptyOutputPolicy, GeneratedSlug, SlugConfig,
    SlugError, SlugValidationPolicy, slugify, validate_slug,
};

fn main() -> Result<(), SlugError> {
    // The default is the portable configuration: NFC, lowercase, the frozen `_slug`
    // character table, dots replaced, a 255-byte cap, and the result checked
    // against the `_slug` contract.
    let config = SlugConfig::default();
    assert_eq!(slugify("Hello, 世界!", &config)?.slug.as_str(), "hello-世界");
    assert_eq!(slugify("नमस्ते ไม่ใช่", &config)?.slug.as_str(), "नमस्ते-ไม่ใช่");

    // Input with nothing to keep is an error unless a fallback names it.
    assert_eq!(slugify("!!!", &config), Err(SlugError::EmptyPathSegment));
    let named = SlugConfig {
        empty_output_policy: EmptyOutputPolicy::UseFallbackSlug("untitled".to_string()),
        ..SlugConfig::default()
    };
    assert_eq!(slugify("!!!", &named)?.slug.as_str(), "untitled");

    // Each rule is one field. Narrowing the character set or keeping version dots
    // still yields a `_slug` value, because the validation target is unchanged.
    let versions = SlugConfig {
        allowed_character_set: AllowedCharacterSet::AsciiAlphanumericCharacters,
        dot_handling_policy: DotHandlingPolicy::PreserveDotsBetweenDecimalDigits,
        ..SlugConfig::default()
    };
    let result = slugify("Release Notes v1.2", &versions)?;
    assert!(matches!(result.slug, GeneratedSlug::Portable(_)));
    assert_eq!(result.slug.as_str(), "release-notes-v1.2");

    // A value that already exists is checked against a target without generating.
    assert_eq!(validate_slug("Cargo.toml", SlugValidationPolicy::Portable), Ok(()));
    assert_eq!(
        validate_slug("a?b", SlugValidationPolicy::UrlPathSegment),
        Err(SlugError::UrlPathSegmentReservedCharacter { character: '?' })
    );
    Ok(())
}
```

- One call makes one segment. Never pass a whole filesystem path or URL.
- The validation target decides the result's type. `Portable` returns
  `GeneratedSlug::Portable(SlugValue)`, the only form that belongs in a
  `_slug` field. `LocalPathSegment`, `UrlPathSegment`, and `None` are looser
  structural checks and return `GeneratedSlug::Text`.
- `LocalPathSegment` refuses an empty value, `.`, `..`, `/`, `\`, whitespace,
  and control characters; `UrlPathSegment` adds `?`, `#`, and `%`. Neither
  knows device names, trailing dots, or byte limits; `Portable` does.
- The result is raw UTF-8, never percent-encoded. Put it into a URL through a
  URL library's path-segment encoder.
- `max_slug_bytes` and `max_slug_chars` never separate a base character from
  the combining marks after it, and a delimiter or dot the cut exposes is
  removed.
- `replacement_delimiter` must be a character the configuration filters out.
  One the character set keeps, a dot a dot policy preserves, or a character
  lowercasing changes is `AmbiguousReplacementDelimiter` for every input.
- `UseFallbackSlug` must be a value the configuration could have produced.
  `UseVerbatimFallbackSlug` is for a value that must match something already
  stored and is checked against the target only; under `Portable` it must
  satisfy the generation grammar as well. Both are checked before any input is
  read.
- `slugify` does not transliterate or guess a language. To turn `ß` into `ss`,
  replace it in the text before the call.
- `validate_generated_slug` asks whether a stored value is one a given
  configuration could have produced, not only whether it fits the target.
- A slug is a readable name, not an identity. Different inputs can produce the
  same slug; create the directory exclusively, or allocate an identifier and
  keep the slug beside it. Changing any field changes the slugs it produces,
  so compare old and new output over stored values before changing one.

## Reference

- Formal cross-language contract: [spec/agent-first-data.md](https://github.com/agentfirstkit/agent-first-data/blob/main/spec/agent-first-data.md)
- Conformance fixtures: [spec/fixtures](https://github.com/agentfirstkit/agent-first-data/tree/main/spec/fixtures)
- Agent skill: [skills/agent-first-data/SKILL.md](https://github.com/agentfirstkit/agent-first-data/blob/main/skills/agent-first-data/SKILL.md)
