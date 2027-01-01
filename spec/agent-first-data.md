# Agent-First Data

**Self-describing structured data for AI agents and humans.**

Field names encode units and semantics. Agents read `latency_ms` and know milliseconds, `api_key_secret` and know to redact — no external schema needed.

This document states the contract and nothing else. How a language spells it is in that library's guide ([Rust](../rust/README.md), [Go](../go/README.md), [Python](../python/README.md), [TypeScript](../typescript/README.md)), how to use the command line is in [the document guide](../docs/document-cli.md) and [the CLI reference](../docs/cli.md), and why the rules have the shape they do is in [the design notes](../docs/design.md). The files under [`fixtures/`](fixtures) fix the answers every implementation gives, and [`api-surface.json`](api-surface.json) lists the core every library shares.

## Overview

1. **[Naming Convention](#part-1-naming-convention)** (required) — encode units and semantics in field names
2. **[Output Processing](#part-2-output-processing)** (required) — one data model in every output format, with secrets redacted
3. **[Protocol Template](#part-3-protocol-template-recommended-optional)** (optional) — structured format with `kind` and its matching payload (required) and `trace` (recommended)
4. **[CLI Contract](#part-4-cli-contract-optional)** (optional) — one registry that declares every legal invocation of a program and answers its help and version

**Parts 1 and 2 are the core.** They apply to any JSON structure. Part 3 is a recommended structure for a program's output, and Part 4 a contract for its command line. Each can be adopted on its own.

## Quick Reference: All Suffixes

| Category | Suffixes | Example |
|:---------|:---------|:--------|
| **Duration** | `_ns`, `_us`, `_ms`, `_s`, `_minutes`, `_hours`, `_days` | `latency_ms: 1280` |
| **Timestamps** | `_epoch_ns`, `_epoch_us`, `_epoch_ms`, `_epoch_s`, `_rfc3339` | `created_at_epoch_ms: 1707868800000` |
| **Size** | `_bytes` | `file_size_bytes: 5242880` |
| **Currency** | `_msats`, `_sats`, `_{code}_cents`, `_{code}_micro`, `_{code}` | `price_usd_cents: 999` |
| **String formats** | `_slug`, `_bcp47`, `_utc_offset`, `_rfc3339_date`, `_rfc3339_time` | `language_bcp47: "zh-CN"`, `invoice_due_rfc3339_date: "2026-06-13"` |
| **Other** | `_percent`, `_secret`, `_url` | `cpu_percent: 85` |

**Every output format preserves the data:** JSON, YAML and Plain keep original keys, scalar types, and numeric values after redaction. YAML writes JSON's data as a multi-line document, and Plain writes it on one line as `path=value` pairs. A suffix never changes how a value is printed.

**Secret protection:** All three formats automatically redact `_secret` fields and scrub secret components (userinfo password, secret-named query params) inside `_url` field values.

**Boundary:** AFDATA names communicate local field semantics. They do not replace schemas for required fields, enum values, numeric ranges, object shapes, or cross-field validation. Use JSON Schema, OpenAPI, database constraints, or typed APIs for those guarantees.

---

# Part 1: Naming Convention

Applies to all structured data: JSON, YAML, TOML, CLI arguments, environment variables, config files, database columns, HTTP payload fields, log fields.

## Design rules

1. **Name conveys meaning.** A reader should understand the field's purpose from the name alone, without seeing surrounding context or documentation. `data` could be anything — `request_body`, `search_results`, `cached_response` say exactly what it contains.
2. **Unit in suffix.** If a numeric value has a unit, encode the unit in the field name suffix.
3. **Secrets marked.** If a value is sensitive, end the field name with `_secret`.
4. **Obvious needs no suffix.** If the meaning is obvious from the name alone, no suffix is needed.
5. **Self-contained.** Never rely on external metadata, companion fields, or documentation to convey what a field contains.

## Suffixes

### How a name matches

A name is a sequence of words. `snake_case`, `SCREAMING_SNAKE_CASE`, `kebab-case` and `camelCase` are spellings of the same sequence, and letter case never decides a match. A suffix is the last one or two words of the name, and the longest registered suffix wins:

| Name | Suffix |
|:-----|:-------|
| `timeout_ms`, `TIMEOUT_MS`, `timeout-ms`, `timeoutMs` | `_ms` |
| `api_key_secret`, `api-key-secret`, `apiKeySecret` | `_secret` |
| `createdAtEpochMs` | `_epoch_ms`, not `_ms` |

This document writes suffixes in snake case. Matching reads a name and never rewrites it: every output keeps the key as it was written.

**Word boundaries.** `_` and `-` always separate words. In camel case a capital starts a word after a lowercase letter, a digit or a non-ASCII character, provided the word has a second character. After another capital it starts a word only when two lowercase letters follow. So `userAPISecret` ends in the word `Secret`, while the capitals that end `isSaaS`, `numGPUs` and `maxVMs` are not unit words. One consequence is that `_s` needs a separator: write `timeout_s` or `timeoutMs`, because `timeoutS` carries no suffix. The exception is a final `S` after the word `Epoch`, where it can only be the unit: `expiresAtEpochS` ends in `_epoch_s`.

**Rates.** A unit after the word `per` divides the quantity and does not measure it, so it is not the name's suffix. What the value measures is named before `per`. When the words before `per` end in a duration, size, percentage or currency suffix, the field is a rate, and its value is a JSON number, fractions and negatives allowed: `cost_usd_micro_per_token: 0.25`, `egress_bytes_per_s: 1048576.5`. The unit may be all there is before `per`, as in `bytes_per_s`, and a rate can itself be divided, as in `bytes_per_s_per_core`. With no such suffix before `per` the name declares nothing: `requests_per_s: 100` counts requests, and an instant or a string format is not an amount that can be divided. In `latency_per_request_ms` the unit does not follow `per` and is a suffix as usual.

**Stems.** A suffix qualifies the words before it. A name that is nothing but a unit or format, such as `epoch_ms`, has no suffix.

`_secret` and `_url` ignore the rules for rates and stems, because a missed match there would disclose a value: `requests_per_secret` and `_secret` are both redacted.

**Option spellings.** A key that starts with `-`, such as `--reveal-secret`, spells a command-line option and describes the option itself. It is not a field name and carries no suffix, so help text keyed by option stays readable. A field that holds an option's value uses the [snake case name](#cli-arguments), such as `api_key_secret`. `redact_argv` judges an option by its name without the leading hyphens.

[`suffix_match.json`](fixtures/suffix_match.json) fixes these answers. Contract checks read every suffix and every rate. Redaction, in every SDK, reads only `_secret` and `_url`, and gives the same answer for them.

`afdata lint` type-checks every suffix below, but only for a present, non-null value: a `null` value means the field is absent/unset, not present-with-the-wrong-type, so it is exempt from the suffix's type constraint. Absence may be written as an omitted key or as an explicit `null` — both are valid; a bare `law_repeal_at_epoch_s: null` is not a `suffix_type_mismatch`.

**Arrays.** A suffix describes scalar values, and an array under a suffixed key is a list of them: `retry_delays_ms: [100, 2500]` is a list of millisecond durations, `seen_epoch_ms: [1707868800000]` a list of instants, `accepted_bcp47: ["zh-CN", "en"]` a list of language tags. The secret and URL collection rules appear under [Redaction](#redaction). Each element is held to the suffix's scalar rule on its own, and a violation is reported at the element (`/retry_delays_ms/1`), so `[100, "2500"]` is a `suffix_type_mismatch` while the field's being an array is not. A `null` element is an absent entry and is exempt, as a `null` field is. An array inside the array is not a list of scalars and is a `suffix_type_mismatch`.

**Text-only formats.** Dotenv and INI carry only text: every value is read as a string. Under a numeric suffix, the string's content must be the decimal spelling of a number accepted by that suffix (`TIMEOUT_MS=5000` passes; `TIMEOUT_MS=5s` is a `suffix_type_mismatch`, and `SIZE_BYTES=-1` still fails the non-negative integer rule). An empty string is equivalent to an absent value and is exempt. This relaxation applies only to untyped text formats; `timeout_ms: "5000"` in JSON, YAML, TOML, or plist remains a `suffix_type_mismatch`.

An object under a unit or format suffix is still a `suffix_type_mismatch`: its keys are names, and a name carries its own suffix. Write fixed keys as fields (`latency_p50_ms`, `latency_p99_ms`). Where the keys are data, or the entries mix units, write an array of records whose fields are suffixed — `[{"host": "a.example", "timeout_ms": 5000}]` rather than `timeout_ms: {"a.example": 5000}`, and `[{"seen_epoch_ms": 1707868800000, "count": 5}]` rather than `[[1707868800000, 5]]`. (`_secret` and `_url` are the exceptions described under [Redaction](#redaction): redaction has to reach every leaf of whatever was marked.)

**Integer portability.** Throughout the tree, a JSON number written as an integer literal must lie in the inclusive range from −9,007,199,254,740,991 to 9,007,199,254,740,991. An integer literal outside that range produces `unsafe_integer` at its JSON Pointer. Decimal and exponent literals carry floating-point semantics, except under an integer suffix.

**Integer suffixes.** A suffix that counts whole units — `_epoch_ns`, `_epoch_us`, `_epoch_ms`, `_epoch_s`, `_bytes` and every currency suffix — takes an integer in either of two spellings: a JSON number whose value is an integer within the portable range, or a string holding the integer in canonical decimal (`0`, or an optional `-` and digits with no leading zero). Both mean the same value, and a consumer accepts both. Here the range holds the value rather than the literal, because the name says the number is a count: `3.0` and `3e0` are the integer 3, while `9007199254740993.0` and `1e16` are an `unsafe_integer`. A producer whose values can leave the portable range writes the string always, so that a field does not change type as it grows: `created_epoch_ns: "1707868800000000000"`. `"+5"`, `"007"`, `"1.0"` and `"1e3"` are not canonical and are a `suffix_type_mismatch`. `_bytes` is never negative in either spelling. Durations and `_percent` are measurements, which may be fractional, and take JSON numbers only. A duration whose integer count can leave the portable range takes a larger unit: nanoseconds do after about 104 days, so an uptime is `uptime_s` or `uptime_ms`, not `uptime_ns`.

**Schema input.** By default, every object is data, including one named `properties`. A JSON Schema, or a description containing schemas, is checked in schema mode (`afdata lint --schema-document`). In this mode an object or boolean entry in a `properties` map declares a property. A scalar or array entry receives the ordinary data check. For example, `{"properties":{"size_bytes":{"type":"integer"}}}` declares a valid schema. As runtime data, its byte count is an object and fails validation. Names match the same way in both modes.

A declared type must admit a value of the suffix's type. For example, `integer`, `number` and `string` each admit a byte count. A URL field can admit a string or a collection of URLs. For a type union, `anyOf`, or `oneOf`, a compatible alternative suffices. Each `allOf` constraint must be compatible. Array element types are checked through `items`. A type conflict is reported at the keyword that demonstrates it. Boolean schemas, unresolved references and declarations without a type supply no type evidence.

Definition names and schema keywords describe declarations. The contents of `default`, `example`, `examples`, `const` and `enum` are instance data, including any nested fields named `properties`. A secret-marked property's `default`, `example`, `const` and each entry in its `examples` and `enum` arrays must be omitted, `null` or the redaction marker `"***"`. A supplied unredacted value produces `secret_schema_value_exposed` at its pointer. Each literal is checked against the enclosing field’s suffix contract, including literals in same-instance branches such as `anyOf`. Each entry in `examples` and `enum` is a separate literal.

### What a name declares

A listed suffix is a declaration, whatever the author had in mind. `contact_us`, `open_hours` and `business_days` end in `_us`, `_hours` and `_days`, so they are durations and `afdata lint` requires a number. There is no exception list to consult. A field that means something else takes another name, such as `contact_page`, `opening_times` or `business_day_names`.

A name without a listed suffix declares nothing. `temp_celsius`, `rate_hz` and `timeout_seconds` may well be clear to a reader, but no rule attaches to them and nothing checks the value. A unit outside the table is still worth writing into the name.

### What `afdata lint` checks

`afdata lint` and the library assertions check only what a name declares. A field named `size_bytes` holding `"8 MB"` violates its declared type. A field named `rows` holding `"1,200"` makes no such declaration and passes.

They do not guess what an undeclared name means, and never suggest that a suffix may be missing. Whether `timeout` or `api_key` needs a suffix is a question for whoever writes or reviews the field.

The document commands apply the same judgment to a value they are about to write: `afdata set`, `add`, `edit`, `object` and `array` refuse one that does not fit its name, and write nothing.

A [foreign region](#redaction) declares nothing, so no name inside one is judged, in data or in the `properties` of a schema it holds. The region's own key and the names on the way to it are. Integer portability does not depend on names and is checked everywhere. `afdata lint --foreign-at PATH` marks a region; in JSON Lines input the path counts from each record. A `-` in the path stands for every element where it meets an array and is an ordinary key where it meets an object.

A caller may also declare names it did not choose: a field listed with `--secret-name` or `--url-name` is judged as if it ended in `_secret` or `_url`.

With no violation, the CLI emits a result whose `code` is `lint_passed` and exits 0. Otherwise it emits a `lint_failed` error and exits 1. The error's `violations` array has entries with `rule_id`, `pointer` and `message`. Either verdict names its input: `file` with the path as given, or `source` for stdin. `afdata validate` reports the same way, with `validation_passed` and `validation_failed`; it holds each record to a schema or contract, except that `--contract event-stream` judges all of them together as one stream. In JSON Lines input every pointer starts with the zero-based index of its record, however many records there are; blank lines are not records, and an input without any holds nothing to report. A parse error identifies the physical line, counting from one.

### Duration

| Suffix | Unit | Example |
|:-------|:-----|:--------|
| `_ns` | nanoseconds | `gc_pause_ns: 450000` |
| `_us` | microseconds | `query_us: 830` |
| `_ms` | milliseconds | `latency_ms: 142` |
| `_s` | seconds | `dns_ttl_s: 3600` |
| `_minutes` | minutes | `session_timeout_minutes: 30` |
| `_hours` | hours | `token_validity_hours: 24` |
| `_days` | days | `cert_validity_days: 365` |

### Timestamps

| Suffix | Format | Example |
|:-------|:-------|:--------|
| `_epoch_ns` | nanoseconds since Unix epoch | `created_epoch_ns: "1707868800000000000"` |
| `_epoch_us` | microseconds since Unix epoch | `changed_epoch_us: 1707868800000000` |
| `_epoch_ms` | milliseconds since Unix epoch | `created_at_epoch_ms: 1707868800000` |
| `_epoch_s` | seconds since Unix epoch | `cached_epoch_s: 1707868800` |
| `_rfc3339` | RFC 3339 date-time string | `expires_rfc3339: "2026-02-14T10:30:00Z"` |

`_epoch_*` values follow the integer suffix rule above. Current-era nanosecond instants lie outside the portable JSON range, so they are written as strings.

`*_rfc3339` names an RFC 3339 `date-time`: a `full-date`, a `T` (or `t`) separator, a `partial-time` with optional fractional seconds, and a **mandatory** `time-offset` — either `Z`/`z` or `±HH:MM`. AFDATA validates this structure: `2026-02-14T10:30:00Z` and `2026-02-14T10:30:00.5+08:00` pass, while a bare `2026-02-14T10:30:00` (no offset), a space separator, or a trailing IANA name is rejected. A leap second (`:60`) is rejected, as for `_rfc3339_time`. For an instant with no wall-clock form, prefer `_epoch_*`.

### Strict string formats

These suffixes identify strings with a strict external format.

| Suffix | Format | Example |
|:-------|:-------|:--------|
| `_slug` | Portable path segment string | `directory_slug: "Café"` |
| `_bcp47` | BCP-47 language tag string | `language_bcp47: "zh-CN"` |
| `_utc_offset` | fixed UTC offset string | `timezone_utc_offset: "+08:00"` |
| `_rfc3339_date` | RFC 3339 full-date string | `invoice_due_rfc3339_date: "2026-06-13"` |
| `_rfc3339_time` | RFC 3339 partial-time string | `market_open_rfc3339_time: "09:30:00"` |

#### Portable path segments (`_slug`)

A slug is a single nonempty UTF-8 path segment of at most 255 bytes. Letters
(Unicode General Category `L*`), decimal digits (`Nd`), and ASCII
`-`, `_`, `.`, and `@` are allowed. Combining marks (`Mn`, `Mc`, `Me`) must
immediately follow a letter, digit, or another attached mark. Characters with
`Default_Ignorable_Code_Point` are excluded, including variation selectors
and Hangul fillers. The shared
[character table](slug-character-table-v1.json) freezes those properties at
Unicode 17.0.0. It applies equally in all SDKs. A table upgrade is an explicit
spec change and keeps all previously admitted scalars in their existing roles.

A slug cannot start with `-` or end in `.`. The part before the first dot
cannot be `con`, `prn`, `aux`, `nul`, `com0` through `com9`, or `lpt0` through
`lpt9`, ignoring ASCII case. Leading and embedded dots are valid, as in `.env`,
`Cargo.toml`, and `v1.2`. A slug may also contain or start with `@`, as in
`user@example.com`, `icon@2x.png`, and `@scope`.

Validation preserves the exact spelling. Case folding, canonical equivalence,
hidden names, extensions, existing directory entries, and shorter filesystem
limits are application concerns. Use exclusive creation and let the filesystem
decide collisions. An application using a slug as an identity key can impose
additional restrictions in its schema.

Generation (`afdata slug generate --raw`) defaults to the portable configuration. It
normalizes to NFC, lowercases, replaces dots and runs
of filtered characters (including `@`) with one delimiter, trims delimiters
at the edges, truncates at the byte cap without splitting a base from its
marks, and validates the result. Explicit options can change the casing, dots, limits,
character set, normalization, delimiter, policy, or fallback. A configured
portable fallback must satisfy both the generation grammar and the portable
contract. An empty slug names nothing, so input that filters to nothing is an
error under every policy unless a fallback is configured, and so is a reserved
segment. With portable defaults, every successful result validates,
repeated generation with the same input and configuration produces identical
bytes, and generating again from a result preserves those bytes. Generation
does not transliterate: a caller that wants other letters replaces them in the
text first.

On success, `afdata slug generate --raw` writes the segment alone to stdout as raw
bytes with no trailing newline. `afdata slug validate` checks a stored value
against the chosen policy and reports `policy` in a result event. Success exits
0, a rejected value exits 1, and invalid command arguments exit 1.

#### Language tags and other string formats

`*_bcp47` names a field whose string value is a BCP-47 language tag, such as `language_bcp47: "zh-CN"` or `content_language_bcp47: "en-US"`. AFDATA validates the tag's *structure* — hyphen-separated ASCII-alphanumeric subtags with a 2–3 letter primary language subtag, or a case-insensitive `x` or `i` lead followed by at least one subtag — which rejects the common POSIX-locale form `zh_CN` (underscore), an over-long primary like `chinese`, and other malformed tags. It does **not** check the IANA subtag registry, so a structurally well-formed but unregistered tag like `zz-ZZ` still passes; a tool needing that stronger guarantee validates further. A private-use `x` marker must introduce at least one subtag.

`*_utc_offset` names a fixed offset from UTC. Canonical persisted and structured output values are `"UTC"` or `±HH:MM`, with `HH` in `00..23` and `MM` in `00..59`; a zero offset is written `"UTC"`. A field holds that form and no other. Examples: `timezone_utc_offset: "+08:00"`, `report_utc_offset: "-05:00"`. This is intentionally not an IANA timezone name: do not use `Asia/Shanghai`, `America/Los_Angeles`, DST rules, or timezone databases in this field. Before storing one, a program can normalize looser input with the function every library has for it, which takes `UTC` or `Z` in any case, and a sign followed by `H`, `HH`, `HHMM`, `H:MM` or `HH:MM`, with ASCII whitespace (space, tab, LF, FF, CR) around it ignored. It refuses anything else.

`*_rfc3339_date` names an RFC 3339 `full-date` string: exactly `YYYY-MM-DD`, such as `invoice_due_rfc3339_date: "2026-06-13"`. It is a calendar date, not an instant, and it does not imply any time, offset, or timezone.

`*_rfc3339_time` names an RFC 3339 `partial-time` string: exactly `HH:MM:SS` with optional fractional seconds, such as `market_open_rfc3339_time: "09:30:00"` or `"09:30:00.123"`. It is a time-of-day, not an instant. It MUST NOT include `Z`, `±HH:MM`, an IANA timezone, or any other timezone annotation; a time without a date cannot be resolved through timezone/DST rules. Use `_rfc3339` or `_epoch_*` for instants.

AFDATA defines no companion timezone-name field. Strict-format fields take no sentinel such as `"auto"`: default behavior belongs to the tool's own configuration semantics.

### Size

| Suffix | Value type | Usage | Example |
|:-------|:-----------|:------|:--------|
| `_bytes` | non-negative integer | Output, APIs, config | `payload_bytes: 456789` |

Byte sizes are always `_bytes`, a whole number of bytes, in inputs and outputs alike. AFDATA has no unit-in-value size string such as `"10MiB"`.

### Percentage

| Suffix | Unit | Example |
|:-------|:-----|:--------|
| `_percent` | percentage | `cpu_percent: 85` |

The value is *in units of percent*: `1` means 1%, `0.2` means 0.2%, `85` means 85%. The `%` unit is exactly 0.01, so a `_percent` value is never a 0–1 fraction — a producer holding a ratio such as `0.999` multiplies by 100 (`99.9`) before writing it. Decimals, negatives, and values above 100 are all valid (a multi-core CPU can report `800`, a delta can be `-5`); AFDATA fixes no global range.

### Currency

Bitcoin:

| Suffix | Unit | Example |
|:-------|:-----|:--------|
| `_msats` | millisatoshis | `balance_msats: 97900` |
| `_sats` | satoshis | `withdrawn_sats: 1234` |

Every currency suffix follows the integer suffix rule above.

Fiat and stablecoins — the suffix names the currency and the scale. Values are signed: positive and negative values represent amounts in the same unit, so refunds, credits, reversals, and deltas do not need a second suffix:

| Suffix | Unit | Currencies | Example |
|:-------|:-----|:-----------|:--------|
| `_{code}_cents` | 1/100 of the currency | those with a minor unit, and stablecoins | `price_usd_cents: 999`, `fare_thb_cents: 15050`, `deposit_usdt_cents: 1000` |
| `_{code}` | the whole currency unit | those without a minor unit | `price_jpy: 1500`, `fare_krw: 15000` |
| `_{code}_micro` | one millionth of the currency | any listed | `cost_usd_micro: 170000` (= $0.17) |

`{code}` is one of the codes listed under `currencies` in the [suffix registry](suffix-registry-v2.json): the ISO 4217 codes with a defined minor unit that were current on or after 2020-01-01, and a short list of stablecoins. The list is frozen data, not a pattern, so only a listed code names a currency: `shipping_fee_cents` and `price_per_unit_cents` name none and carry no suffix. A few codes are also words, such as `ALL` and `TOP`, and a listed suffix is a declaration there too: `price_top_cents` is an amount in Tongan paʻanga. Updating the list is an explicit spec change that only adds codes.

`_cents` means hundredths, whatever the currency calls its minor unit. For a currency divided into thousandths, such as KWD, use `_{code}_micro` when hundredths are too coarse. A currency without a minor unit takes no `_cents`: `price_jpy_cents` carries no suffix, because it cannot say whether it counts yen or hundredths of one.

Amounts too small for cents, such as metered or per-token prices, take `_{code}_micro`, never fractional cents.

### Sensitive

| Suffix | Handling | Example |
|:-------|:---------|:--------|
| `_secret` | redact the entire value/subtree to `***`, except `null`, which stays `null` | `api_key_secret: "sk-or-v1-abc..."` |
| `_url` | redact secret components **inside** the URL value (userinfo password, secret-named query params); the rest of the URL is preserved | `callback_url: "https://h/cb?code_secret=..."` |

Both suffixes apply to a whole subtree, and `null` under either is an absent value. What becomes of a marked value on output is defined under [Redaction](#redaction).

### No suffix needed

Fields whose meaning is obvious from the name alone:

- Paths: `redb_path`, `config_path`
- Counts: `proof_count`, `relay_count`
- Booleans: `search_enabled`, `forward_pulse`
- Identifiers: `method`, `domain`, `model`, `backend`

(URL-valued fields are the exception: end them in `_url` so secrets inside the
URL are scrubbed — see the `_url` suffix above.)

### CLI arguments

Same suffixes, kebab-case:

```
--timeout-ms 5000          # milliseconds
--cache-ttl-s 3600         # seconds
--max-size-bytes 1048576   # bytes as an integer, never a "10MiB" string
--api-key-secret SECRET    # sensitivity marker only; keep live secrets out of argv
--port 8080                # no suffix needed — meaning obvious
```

A flag maps to a JSON field name by replacing hyphens with underscores: `--cache-ttl-s 3600` is `cache_ttl_s: 3600` in a startup log event's `args`.

- `--output` is the only format selector AFDATA recognizes. `--json` belongs to the application.
- Flags are spelled in full, as `--kebab-case`. An application MAY declare a single-letter flag only where it imitates an established interface. A CLI compiled from `cli-spec-v3` (Part 4) has none.
- The help and version handlers claim no short flags: `-h` and `-V` belong to the application.
- A secret-named flag carries the same signal as a field, but argv is outside automatic redaction. A tool that records its invocation MUST redact argv by flag name first (the *redact argv* operation of every library): the value of a secret-named flag becomes `***`, and the value of a URL-named flag is scrubbed as a [URL field](#redaction) is. `secret_names` and `url_names` apply to flags as they do to fields. That does not protect shell history, `/proc`, a parent process, or logs written past the redactor; prefer a source other than argv.

### Environment variables

Same suffixes, `UPPER_SNAKE_CASE`:

```
DATABASE_URL_SECRET=postgres://user:pass@host/db
CACHE_TTL_S=3600
TOKEN_VALIDITY_HOURS=24
RUST_LOG=info
```

### Config files and database columns

Same suffixes, in the surrounding style. A database type that already carries the meaning needs none: `created_at TIMESTAMPTZ` says what it is, while `duration_ms INTEGER` and `payload_bytes INTEGER` need the unit. Struct fields, column aliases and query results keep the suffix of what they hold.

---

# Part 2: Output Processing

Applies to any JSON data, whatever its structure. A value takes one of two paths:

- **Raw serialization** returns it as it is, with nothing redacted. A program that sends a value this way redacts it first.
- **Rendering** writes it for a terminal or a log in one of the formats below, with secrets redacted.

```json
{"user_id": 123, "api_key_secret": "sk-1234567890abcdef", "balance_msats": 50000}
```

**JSON:** `{"api_key_secret":"***","balance_msats":50000,"user_id":123}`

**YAML:**
```yaml
---
api_key_secret: "***"
balance_msats: 50000
user_id: 123
```

**Plain:** `api_key_secret="***" balance_msats=50000 user_id=123`

## Redaction

Every output format redacts a `_secret` field: its value, whether scalar, object or array, becomes the scalar string `***`. `null` is preserved, because a null secret is an absent one; an empty string is a value and is redacted. Config files always store the real value.

**Names that cannot change.** A caller can configure two lists at the serialization boundary. `secret_names` gives the fields it lists the treatment of `_secret`, and `url_names` the treatment of `_url`. Both match exact field names at any depth, with no trimming, case folding, separator normalization, globs, regular expressions or substrings. A `url_names` value that is an array or object is treated at every string leaf; a secret-named child still redacts whole, a benign non-URL string stays unchanged, and a malformed credential-looking one fails closed as under `_url`. There are no named redaction profiles.

**Guarantee boundary.** `_secret` protects a structured field only when that
value passes through an AFDATA redactor or renderer. It does not scrub process
argv, shell history, `/proc`, a parent process, free-form prose, or third-party
logs. Keep live secrets out of argv. A CLI that records its invocation must
call `redact_argv` before logging argv, but that only protects the resulting
structured log; it cannot retroactively protect the process boundary.

**Deliberate reveals.** A serialization boundary that intentionally delivers a value may reveal a secret field by its structural route from the root of the value, spelled as for a foreign region. The exception belongs to that place and not to the name: the same name anywhere else stays masked, and so does the field itself below a secret field that is not revealed too. Only the field's whole-value mask is skipped. Its children still pass through redaction, a revealed `_url` field is still scrubbed, and URL parameters, URL credentials and argv values are not exempt. A route that leads nowhere reveals nothing.

**Foreign regions.** A value sometimes carries data whose names were chosen
elsewhere and follow no AFDATA rule: the rows a query returned, the definitions
in a schema, another program's document. There a key called `api_key_secret` or
`age_ms` is content, and redacting or reformatting it would corrupt what the
caller asked for. The program marks such a region by its structural route from
the root of the value, a sequence of object keys and array-element steps, where
an element step stands for every element.

- Names inside the region are not read, in any format: nothing is masked and
  no URL is scrubbed by name.
- Names on the route, the region's own key included, belong to the enclosing
  value and keep their meaning. A secret one masks the whole region, and a URL
  one scrubs every string in it.
- Everything outside the region is redacted as usual.
- A route that leads nowhere marks nothing. An empty route marks the whole value.

A region is never detected from its contents. Marking one is a statement by the
program that builds the value, which alone knows where the data came from. It
does not apply to argv or a bare URL, which have no structure to route through.

The marker `***` has exactly one meaning in AFDATA output: a value was redacted because its field name, URL query parameter name, explicit `secret_names` entry, or exact `url_names` URL context made it sensitive. It is not used for serialization failures, truncation, unsupported types, or arbitrary “maybe secret” guesses.

### Secrets inside URLs

Key-based redaction cannot reach a secret embedded **inside** a URL string:
`token` in `wss://host/cdp?token=abc` is not its own field. Every library
therefore has two explicit operations, one that redacts a single URL and one
that finds complete scheme URLs in prose and redacts those spans only.

The same secret decision as everywhere else applies, **to the URL's query-parameter names**: a parameter is redacted iff its (form-decoded) name ends in `_secret` in any name style, or matches an exact entry in `secret_names`. No built-in list of "sensitive" parameter names exists: `?token=` is redacted only when the caller lists `token` in `secret_names`.

> **Common credential parameters are not redacted by default.** `?access_token=`, `?api_key=`, `?code=`, `?id_token=`, `?sig=` and `?sessionid=` pass through unchanged unless the name ends in `_secret` or is listed in `secret_names`. A `_url` field name does not make an arbitrary URL safe to log. Rename the parameters you own (`?access_token_secret=`) and list the ones you do not.

Independently of the parameter convention, the **userinfo password** component is always redacted as a structural rule: `scheme://user:pass@host` → `scheme://user:***@host` (the username is preserved; a userinfo with no `:` is left untouched).

**Input must be a single URL.** The standalone helper processes a string iff it begins with a scheme (`^[A-Za-z][A-Za-z0-9+.-]*://`) and contains no whitespace; any other string — including a URL embedded in surrounding prose — is returned unchanged.

**Prose scanning is explicit and URL-only.** It recognizes only structurally
complete scheme URL spans, hands each to the single-URL redactor, and preserves
the surrounding text and punctuation. Structured redaction never applies it by
default, and it never looks for secret-looking names or values.

**The span grammar.** Where a span begins and ends is part of the contract.
Spans are found left to right, and the scan for the next one resumes at
the end of the previous one.

- *Scheme start.* Candidate schemes are looked for at the head of a maximal run
  of scheme bytes (`A`–`Z`, `a`–`z`, `0`–`9`, `+`, `-`, `.`) — a scheme cannot
  begin in the middle of such a run, so the `https` inside `foo-https://h/` is not
  a second candidate and the span starts at `f`. A run that does *not* begin with
  an ASCII letter is retried from its first ASCII letter, so
  `2https://h/?token_secret=x` holds a span that starts at `h`.
- *Span end.* The span runs from the scheme start to the first whitespace
  character, the first text delimiter
  (`"` `'` `<` `>` `` ` `` `，` `。` `；` `！` `？` `）` `》` `】` `」` `』`), or the
  end of the text. Whitespace here is the Unicode `White_Space` property,
  enumerated rather than delegated to each language's native predicate:
  `U+0009`–`U+000D`, `U+0020`, `U+0085`, `U+00A0`, `U+1680`, `U+2000`–`U+200A`,
  `U+2028`, `U+2029`, `U+202F`, `U+205F`, `U+3000`. `U+FEFF` and
  `U+001C`–`U+001F` are not in it: they are ordinary URL bytes, and a span
  containing them stays one span.
- *Trailing trim.* Sentence punctuation is then trimmed back off the end of the
  span (`.` `,` `;` `!` `)` `]` `}` `，` `。` `；` `！` `）` `》` `】`), so
  `see https://h/?token_secret=abc).` keeps its `).` outside the URL.
- *Minimum.* At least one character must survive after `://` once that trim is
  done. A bare `https://` in prose, or `s://` with nothing attached, is not a
  span and nothing is replaced.

Each surviving span is handed to the single-URL redactor and every byte outside
the spans is copied through unchanged.

**Surgical replacement.** Only the secret spans (a secret parameter's value bytes after `=` up to the next `&`/`#`/end; the password bytes after the first `:` in userinfo up to the authority's last `@`) are replaced with the literal `***`. Every other byte — scheme, host, path, benign parameters, percent-encoding, ordering — is preserved exactly. Implementations locate the scheme, authority, query, and fragment spans structurally and form-decode parameter names and nested URL candidates for inspection only, and never require a URL library to accept the whole input. Form decoding replaces `+` with space, decodes valid `%HH` escapes even alongside malformed escapes, preserves malformed escapes literally, and replaces invalid UTF-8 subsequences with U+FFFD. Output equals input outside the redacted spans.

**The fragment is parameters too, when it holds them.** A fragment written as `k=v(&k=v)*` is subject to the same secret-parameter rule as the query. A fragment whose segments contain no `=` carries no parameters and is preserved byte for byte (`#section`, `#`, `#a/b?c`). `secret_names` applies inside the fragment as well.

**A hash route carries its parameters after a `?`.** A hash router reads `#/cb?token=x` as a route followed by parameters at the first `?`, while a form reader keeps that `?` inside a parameter value. Both readings are redacted: the whole fragment first gets the secret-parameter rule, so a secret value absorbs any `?` in it (`#token_secret=a?b` → `#token_secret=***`); then the text after the first `?` that survives gets the rule again (`#a=b?token_secret=x` → `#a=b?token_secret=***`).

**A nested URL in a parameter value is redacted too.** A redirect target (`?next=https://b/cb?token_secret=x`) carries its own parameters. When a parameter value, form-decoded, is itself a single URL whose redaction changes it, the redacted URL replaces the value in place if the value was not encoded, and `***` replaces the whole value if it was, since its encoded bytes cannot be edited surgically. The same rule applies to nested relative references containing `?` or `#` without whitespace, `@` or `://`. Inspection follows at most 16 URLs in a chain, counting the outer URL; any deeper URL value becomes `***` without further inspection.

**A password containing an unencoded delimiter.** `?`, `#` or `/` inside a password ends the authority early:
- When a `:` precedes the first `?`/`#` and an `@` follows it before the first `/`, the userinfo runs to that `@` (how libpq reads the string): `postgres://u:p#x@h/db` → `postgres://u:***@h/db`.
- When the authority has no `@` and its text after the last `:` is not a port number (and it is not a bracketed IPv6 literal), while an `@` appears later in the URL, where the password ends cannot be known and the whole value becomes `***`: `https://u:p/x@h/` → `***`.

An `@` in a path or query after a real host (`https://h:8443/users/@me`, `?email=a@b.com`) matches neither rule and is preserved. `;` is not a parameter separator: WHATWG URL parsing and mainstream servers treat `a=1;b=2` as one parameter, so its value is matched under the name before the first `=` only.

**Automatic application via `_url` or `url_names`.** Redaction applies URL
treatment to any field whose name ends in `_url`, in any name style, and to an exact legacy
field name explicitly listed in `url_names`. No unrelated payload string is
scanned: the trigger is still the field name, exactly like `_secret`. A
configured legacy URL collection recursively applies the treatment to its
string leaves. So `final_url`, `callback_url`, and a configured legacy `relays`
field are scrubbed, while a free-form `error` or `message` field is never
touched even if it contains a URL.
The names inside a [foreign region](#redaction) trigger none of it. Whitespace
around a URL-context value is no part of the URL: it is set aside, and written
back as it was. Whitespace here uses the same explicit Unicode `White_Space` set
enumerated for URL spans above, around the value and inside it. A value that
carries no secret therefore passes through byte-for-byte, and one is protected
exactly when redaction changes it.

A `mailto` URL names an address, so the `@` in it is no credential sigil. The
scheme is matched in any letter case. When the text between `mailto:` and the
first `?` or `#` holds no `:` and no `//`, the rest of the value is redacted as a
relative reference: `mailto:a@b.example?token_secret=x` becomes
`mailto:a@b.example?token_secret=***`. `mailto:user:pass@host` is no address and
is hidden.

Any other value that cannot be read as a clean scheme-prefixed URL
is replaced with `***` rather than silently passing through a likely malformed
secret-bearing value when it carries internal whitespace, an `@` credential
sigil, or a `://` scheme separator — for example a schemeless connection string
`user:pass@host:5432/db`, which has no scheme anchor for the surgical span
logic, or a URL behind a non-whitespace prefix such as a BOM, a zero-width
space, or a label (`链接https://h/?token_secret=…`), whose secret the span logic
cannot reach. A schemeless value free of `@`, `://`, and whitespace is a relative
reference (`/cb?page=2`, `?page=2`, `cb#frag`): it has no authority to scrub,
but its query and fragment are redacted by exactly the parameter rule an
absolute URL gets, so `/cb?code_secret=x` becomes `/cb?code_secret=***` and a
relative value with no secret-named parameter passes through byte-for-byte. The `secret_names` list applies
to query-parameter names inside these values as well. (A field carrying both
meanings, e.g. `token_url_secret`, ends in `_secret` and so its whole value is
redacted to `***`.)

## Output Formats

A CLI selects the format with `--output json|yaml|plain`; the default is the tool's own. A CLI with diagnostic events selects them with `--log`.

**`--log` filters.** The flag takes one filter and may be repeated; like any option, its value is never split. A filter set is built from those entries by one normalization, the same in every SDK: each entry is trimmed of ASCII whitespace (space, tab, LF, FF, CR), its ASCII letters are lowercased (every other character is left as written), duplicates are dropped keeping first-seen order, and empty entries are removed. An empty set enables nothing (filtering is opt-in); the single word `all` enables every event; otherwise an event is enabled iff its ASCII-lowercased name starts with any filter. The set is immutable once built. `--output` and `--output-to` values are matched exactly (no trimming, no case folding) and a rejected value yields the value-safe messages `invalid --output: expected json, yaml, or plain` and `invalid --output-to: expected split, stdout, or stderr`. These rules, with the `cli_error` and version events, are pinned by [`spec/fixtures/cli_primitives.json`](fixtures/cli_primitives.json).

JSON is the canonical format. YAML and Plain mirror it exactly: same keys, same values, different syntax. A document value that JSON cannot hold, such as a non-finite number, is therefore an error in every format, unless redaction has masked it.

**No switch.** Redaction has no setting that turns it off. A value whose names are not this program's own is a [foreign region](#redaction), and an empty route marks the whole of it. A foreign region is about names in a structure, so it does not touch argv or a standalone URL; a program that wants either as it is does not redact it.

**Format characteristics:**
- **JSON** — single-line, original keys, raw values, secrets redacted; strings are escaped only where JSON requires it, so `&`, `<`, `>`, U+2028 and U+2029 are written as themselves
- **YAML** — multi-line, original keys, raw values (same semantics as JSON), keys sorted, secrets redacted by default
- **Plain** — single-line `path=value` pairs, original keys, JSON values, paths sorted, secrets redacted by default

### Native values

SDKs replace ill-formed Unicode in string values and object keys with U+FFFD before redaction and rendering. Finite integer, floating-point and decimal numbers (a decimal type such as Python's `Decimal` included) remain numbers. Non-finite native numbers use the string `<unsupported:number>`. Exceptions use their message. Time values with a known offset use UTC RFC 3339 with the available fractional precision. Byte sequences use standard padded Base64. Mappings with string or integer keys become objects, integer keys written in decimal; a mapping with any other key type is `<unsupported:TYPE>` as a whole. Sets become arrays. Set order follows the language's iteration contract where it guarantees an order. Other values without a supported JSON representation use `<unsupported:TYPE>`, where TYPE is a native type name. The rules are the same for every event kind: an error is built and rendered whatever its fields and trace hold, because refusing one of those values would lose the failure it reports.

### yaml

Each JSON line becomes a YAML document, separated by `---`. Strings are always quoted. YAML is **structure-preserving**, like JSON: it keeps every key and value as written, with numbers in the canonical form under *Number rendering* below. **Secrets automatically redacted.**

A key is bare when it has only ASCII letters, digits, `_`, `-` and `.` and no reader could take it for another type; every other key is quoted. The names quoted for that reason are `true`, `false`, `null`, `.nan`, and `inf`, `infinity`, `nan` and `.inf` with or without a sign, all in upper, lower or mixed case; decimal numbers (`123`, `1e3`, `.5`), with or without a sign; and YAML's hexadecimal and octal integers (`0x1F`, `0o17`). An empty object or array is `{}` or `[]`, at the top level too.

In keys and values, `\\`, `"`, NUL (`\0`), backspace (`\b`), tab (`\t`), line feed (`\n`), vertical tab (`\v`), form feed (`\f`) and carriage return (`\r`) take their short escapes; every other character in U+0000–U+001F, U+007F–U+009F, U+2028, U+2029, U+FFFE and U+FFFF is written as `\uXXXX` with four lowercase hexadecimal digits.

```yaml
---
kind: "log"
log:
  args:
    config_path: "config.yml"
  config:
    api_key_secret: "***"
    dns_ttl_s: 3600
  event: "startup"
---
kind: "result"
result:
  hash: "abc123"
  size_bytes: 456789
trace:
  cost_msats: 2056
  duration_ms: 1280
```

### plain

The JSON document on one line, as `path=value` pairs separated by a space. **Secrets automatically redacted.**

- Objects flatten into paths joined with `.`: `trace.duration_ms=1280`.
- A path segment is the key as written when the key is ASCII letters, digits, `_` and `-`. Any other key, the empty one included, is written as a JSON string: `{"a.b":1}` gives `"a.b"=1`, while `{"a":{"b":1}}` gives `a.b=1`.
- Every other value is compact JSON, with object keys sorted as under *Key ordering* and numbers in the canonical form under *Number rendering*. Strings are always quoted, so `port=80` is a number and `port="80"` is a string. Null is `null`, an array is `["a","b"]`, and an empty object is `{}`.
- A value that is not an object has no path and is written alone.

JSON's own escapes keep a record on one physical line, except that U+0085, U+2028 and U+2029 stay literal, as they do in JSON output.

```
kind="log" log.args.config_path="config.yml" log.config.api_key_secret="***" log.config.dns_ttl_s=3600 log.event="startup"
kind="result" result.hash="abc123" result.size_bytes=456789 trace.cost_msats=2056 trace.duration_ms=1280
```

[`output_formats.json`](fixtures/output_formats.json) pins all three formats for every SDK.

### Number rendering

A number is rendered for YAML/plain by the shared fixture-defined decimal form, applied alike to native numbers and to numbers decoded from JSON. A float whose value is an integer below 10²¹ in magnitude renders as that integer, sign included (`3.0` → `3`, `-0.0` → `-0`, `1.5e+2` → `150`); every other number keeps its digits and takes one notation: positional when its magnitude lies in [10⁻⁶, 10²¹), the range ECMAScript's `Number#toString` uses, and exponent form otherwise, with a lowercase exponent marker, an explicit exponent sign, and no leading zeroes in the exponent (`1234567.5` → `1234567.5`, `1e-5` → `0.00001`, `1e-07` → `1e-7`, `6.022e23` → `6.022e+23`). JSON keeps a decoded number's literal as written, except that a reader may normalize the spelling of its exponent. The rule is decided on the number's decimal text, never through float64, so rendering can change a number's spelling but not its digits (`9007199254740993.0` → `9007199254740993`). Decoded numbers and native integers keep every digit, and a native float renders by the same rule in every language: `1e21` renders `1e+21` and 2⁵³ renders `9007199254740992`, never a refusal.

### Key ordering

YAML sorts keys by UTF-16 code unit order (JCS, [RFC 8785](https://www.rfc-editor.org/rfc/rfc8785) §3.2.3). For ASCII keys — the common case — this equals simple byte-order sorting.

Plain sorts its pairs the same way, by the whole path as written: `args.input_path` < `code` < `config.api_key_secret` < `trace.duration_ms`.

JSON output is unordered, as JSON is.

---

# Part 3: Protocol Template (Recommended, Optional)

A recommended structure for program output. This part is **optional** — adopt it when you want consistent structure across CLI tools, streaming output, or internal protocols.

## Core Fields

**Required:**
- `kind` — protocol discriminator: `"result"`, `"error"`, `"data"`, `"progress"`, or `"log"`
- a payload field whose name matches `kind`

**Recommended:**
- `trace` — execution context (duration, source, resource usage)

`trace`, when present, is a JSON object. `result`, `data`, `progress`, and `log`
payloads are tool-defined valid JSON values. `error` is a JSON object with
required non-empty `code` and `message`, optional `hint` and boolean
`retryable`, and tool-defined extension fields.

## CLI Event Framing

Structured CLI programs emit complete AFDATA protocol v1 events. An event's
`kind` says where it goes (see Channel policy below); how each event is framed
depends on `--output`:

- JSON multi-event output is JSONL/NDJSON: one complete event per line.
- Plain multi-event output is one display event per line.
- YAML multi-event output uses an explicit `---` document boundary for every event.

Machine input is JSON. YAML and plain are display formats.

Channel policy — an event's `kind` alone decides its stream, following Unix
conventions:
- `kind:"result"` and `kind:"data"` → `stdout`: what the caller asked for
- `kind:"error"`, `kind:"progress"` and `kind:"log"` → `stderr`: how it went
- A completed result exits 0, including false or an empty selection. Errors
  exit 1. A child process status belongs in the event as `exit_code`.
  For `file_commit_uncertain` or a lost receipt, verify the target before
  replaying any mutation, even when `retryable` is true.

So `stdout` alone is the whole output of any command, however many events it
takes, and nothing on it is a diagnostic. A command that fails part way leaves a
`stdout` that ends without a `result`, an `error` on `stderr`, and a non-zero
exit; a reader that sees `stdout` end that way has an incomplete output.

**`data` or `progress`.** Ask whether losing the event would cost the caller
something it needs. If it would, the event is `data`: a batch of rows, a page of
a listing, a notification, an address to connect to before the command can
finish. If the caller could do without it, it is `progress`: a percentage, a
phase, a count so far. Output that fits in one event is a single `result` and
needs no `data`.

After `data`, the `result` still states that the output is complete, and holds
what is known only at the end, such as a row count. It does not repeat the data.

A multiplex transport owns lifecycle state per request or logical stream; the
whole connection is not one CLI invocation.

**Failed writes.** An emitter records a failed write, raw bytes included. A
reader that stopped reading the output is success. Any other write failure is
exit **1**, with `output_write_failed` as the error code. The error goes to the
diagnostic stream. An emitter that merges every event onto one writer supplied by
its caller has no such stream and leaves only the exit code; it never writes to a
process stream it was not given. This holds when the
write is the last thing the process does: it fails inside the emitter's own
call, not later and elsewhere. Exit: 0 success, 1 failure. See error.code for details.

An `error`, `progress` or `log` event whose reader has gone is dropped, on
whichever stream it was going to. It is no failed write: the output is still
written, and the command exits as it would have, so a command that failed never
reports success because nobody read why. After any other failed write to a
separate diagnostic stream, the output is still written too.

Destination selection:
- CLI tools SHOULD expose `--output-to <split|stdout|stderr>`, default `split`,
  the routing above. `stdout` and `stderr` merge every event, `error`
  included, onto that one stream. `--output` selects an event's **format**;
  `--output-to` selects its **destination**; the two are orthogonal, and every
  command that emits events accepts every value of both.
- Events keep their order within one stream. Under `split` the order between a
  `stdout` event and a `stderr` event is not observable; a reader that needs
  the order of all events, such as which `log` came before which `data`, asks
  for `--output-to stdout`. `split` is safe for shell capture and pipelines.
- Raw-scalar reader commands (a command whose success output is an unwrapped
  value, not an envelope) are intrinsically `split` and reject a non-default
  `--output-to` as a usage error.

Under `split`, `stderr` carries both the formatted AFDATA `error`/`progress`/
`log` envelopes and native diagnostics such as a panic or a traceback. A
consumer reading the error stream parses AFDATA JSON lines and tolerates
interleaved native, non-JSON bytes.

Optional stream redirection:
- CLI tools and services MAY expose `--stdout-file <PATH>` and `--stderr-file <PATH>`
- unset file flags leave the corresponding stream unchanged
- when enabled, stdout bytes are appended to the `--stdout-file` path instead of the original stdout destination
- when enabled, stderr bytes are appended to the `--stderr-file` path instead of the original stderr destination
- all events can be sent to one file by merging them (`--output-to stdout`)
  and redirecting that stream (`--stdout-file <PATH>`); there is no separate
  events-file flag
- `--output` continues to select stdout format (`json`, `yaml`, `plain`); it does not select stream destinations
- implementations SHOULD install stream redirection before version/help handling, logging/tracing initialization, and other early output
- startup failures to create/open the files SHOULD fail startup with a structured error when a stream is still available
- redirection is a process-level file-descriptor concern applied beneath the
  logical channel routing above; native panics/tracebacks stay raw `stderr` bytes
- no application-level rotation is implied; rotate with external tooling
- this is stream redirection, not a second AFDATA protocol channel and not stream copying

Runtime code writes to `stderr` only through the emitter; native panic output
is the only unstructured `stderr`.

The events of one invocation follow:

```text
(log | progress | data)* -> exactly one (result | error) -> end
```

Log and progress payloads are tool-defined JSON values with no required or reserved payload fields. Traditional logging adapters commonly add `message` and `level`; progress producers may add a human-readable `message`. These are conventions, not protocol requirements.

When an event happened is execution context, so an event of any kind records it as `trace.timestamp_epoch_ms` (integer milliseconds since the Unix epoch), whatever the shape of its payload. Every builder sets it on request, to the current time or to a given one, replacing a `trace` member of that name. A time that belongs to the domain, such as when a record was created, stays in the payload under its own name.

Log fields are redacted **by field name** at emit time — the same `_secret`/`_url` rule as all other output, applied by the formatter, not by scanning rendered values. Emit secrets as named fields (`api_key_secret`) so the rule can see them. Logging a whole object pre-rendered to a single string (e.g. a language's debug/inspect form) defeats redaction, because the inner field names are no longer visible: build a structured value and redact it before logging instead.

The top-level `kind` values are reserved: `log`, `progress`, `data`, `result`, and `error`. Tool-defined codes belong inside the corresponding payload.

An error's `code` names the failure, such as `not_found` or `rate_limit`, rather than a generic `error`.

Progress and log payloads may add tool-defined fields such as `event: "request"` or `phase: "sync"`.

Not all phases are required. A simple CLI tool may emit only a result line. A long-running service may never emit a result.

### Startup Diagnostic Event

`kind: "log"` with `log.event: "startup"`. Optional. Emitted once at the beginning if diagnostic logging is enabled.

```json
{"kind":"log","log":{"message":"startup","level":"info","event":"startup","version":"0.1.0","argv":["tool","--log","startup"],"config":{"api_key_secret":"***","dns_ttl_s":3600},"args":{"config_path":"config.yml"},"env":{"RUST_LOG":null,"DATABASE_URL_SECRET":"***"}}}
```

Startup payload fields are tool-defined. Common fields:
- `version` — tool version string
- `argv` — the command line after `redact_argv`, never the raw array
- `config` — resolved configuration (recommended)
- `args` — parsed CLI arguments (optional)
- `env` — environment variables the program reads (`null` if unset, optional)

### Status

`kind` is the protocol discriminator. `progress` and `log` payload content is tool-defined. Include `trace` for execution context when it helps debugging.

```json
{"kind": "progress", "progress": {"done_files": 3, "total_files": 10, "message": "indexing"}, "trace": {"duration_ms": 500}}
```

```json
{"kind":"log","log":{"message":"POST /v1/chat completed","level":"info","event":"request","method":"POST","path":"/v1/chat","http_status":200},"trace":{"latency_ms":42}}
```

### Data

`kind:"data"` carries one piece of an output that takes more than one event. Its
payload is tool-defined. A command whose pieces have different shapes tells them
apart by a field of the payload.

```json
{"kind":"data","data":{"rows":[{"id":7},{"id":8}]}}
{"kind":"data","data":{"rows":[{"id":9}]}}
{"kind":"result","result":{"row_count":3},"trace":{"duration_ms":41}}
```

### Result

`kind:"result"` MUST be emitted only when the command intent was completely
fulfilled. Any incomplete fulfillment, including partial completion, MUST emit
`kind:"error"`, whatever `data` came before it. An agent watching a stream can
treat either as the unique terminal event.

Provide `trace` when there is execution context to report — duration, data sources, resource usage, query details.

**Success:**
```json
{"kind": "result", "result": {"hash": "abc123", "size_bytes": 456789}, "trace": {"duration_ms": 1280, "tokens_input": 512}}
```

**Error:**

Simple message:
```json
{"kind": "error", "error": {"code": "config_not_found", "message": "config file not found", "retryable": false}, "trace": {"duration_ms": 3}}
```

With actionable hint:
```json
{"kind": "error", "error": {"code": "connection_refused", "message": "connection refused", "hint": "check --host/--port or PGHOST/PGPORT environment variables"}, "trace": {"duration_ms": 3}}
```

The `hint` field is optional. When present, it provides an actionable suggestion for the user or agent to resolve the error. Omit `hint` when no specific remediation is available.

Error details are direct extension fields inside the error payload:
```json
{"kind": "error", "error": {"code": "not_found", "message": "user not found", "retryable": false, "resource": "user", "id": 123}, "trace": {"duration_ms": 8}}
```

### Trace

When an event happened, what an operation cost and where its data came from belong in `trace` rather than in the payload, for example `timestamp_epoch_ms`, `duration_ms`, `source`, `tokens_input`, `cost_msats` or `query`. A tool with nothing to report omits the field: an empty `trace` says no more than its absence, and the builders never write one.

### Validation

Event validation checks one event: its envelope and its payload. Stream validation checks every event and the order of kinds above. There is one set of rules, and every validator and the event schema apply it. Validation is for producers, so it is closed: the only top-level fields are `kind`, the payload it names, and `trace`.

A failure is a typed violation in every SDK, with a stable `rule_id`, a JSON Pointer to the offending place (`""` is the whole input) and a message for a person, which quotes a name as a JSON string. Branch on the `rule_id`, never on the message. An event reports its first violation. A stream reports all of them in order, each pointer starting with the event's index. [`protocol_violations.json`](fixtures/protocol_violations.json) fixes the rules, pointers and messages.

Every other place that refuses an event names the same rule in the same type. An
error builder reports the first call it could not honour, else the first
violation of the event it built; `error_field_reserved` is its own rule, for an
extension field called `code`, `message`, `hint` or `retryable`
([`builder_contract.json`](fixtures/builder_contract.json)). A decoder says
whether the line is not JSON or which rule it breaks. An emitter refuses an
event, or raw output, that comes after the terminal one by the rules for a
stream, with the pointer `""`.

`error.retryable` is optional, and a boolean when present. `true` says the same
request may succeed if repeated, `false` says it will not, and absence says the
producer does not know. A builder writes the field only when its caller sets it,
so `false` is always someone's statement and never a default. A reader
represents absence as an optional or nullable value, distinct from `false`.
Every reader also refuses `NaN` and `Infinity`, which are not JSON numbers.

### Decoding

Every reader decodes a line by the same rules, so a line one library accepts is
accepted by all and reads the same:

- A top-level field other than `kind`, the payload it names and `trace` is
  ignored, so a producer built for a later version of the protocol stays
  readable. The fields a reader does know are still checked, and an unknown
  `kind` is an error, because there is no payload to read.
- A repeated object key is not an error; its last value wins, as with
  `JSON.parse`. That includes the envelope's own keys, so
  `{"kind":"error",…,"kind":"result"}` is a result event.
- Input must be valid Unicode, including values discarded by duplicate keys.
  Readers that accept byte strings require valid UTF-8. Lone surrogate code
  units are invalid both in native strings and in `\u` escapes such as
  `"\ud800"`, `"\udc00"`, and `"\ud800A"`. An escaped pair
  (`"\ud83d\ude00"`) encodes one character (`"😀"`).
- Arrays and objects nest at most 127 deep, counting the envelope object;
  a deeper line is invalid. Brackets inside strings do not count.

These rules are pinned by [`protocol_decode.json`](fixtures/protocol_decode.json).

### Agent consumption

1. Read `kind` on every line and read the same-named payload (`event[kind]`).
2. `kind:"log"` with `log.event:"startup"` describes resolved startup configuration.
3. `kind:"data"` is part of the output; keep it, in order.
4. `kind:"result"` or `kind:"error"` completes the operation. After an `error`, or an end without either, the data received is incomplete.
5. `kind:"log"` and `kind:"progress"` are diagnostics before that terminal event and can be ignored.

### Finite CLI composition

For protocol actions, `--output json` frames events as UTF-8 JSON Lines.
A raw JSON Lines export contains one bare value per line and has no terminal
event. Consumers must distinguish these formats explicitly even when both
files have the same extension.

These rules apply to a finite stage that consumes or produces protocol v1.
They use the existing envelope and channel rules. A raw action keeps its
documented byte format and requires an explicit adapter.

1. Connect one invocation to one input. Use UTF-8 JSON Lines, one complete
   event per line. Keep diagnostics on stderr unless consuming an explicitly
   merged stream. Do not concatenate invocations.
2. Read each event using the protocol reader rules. Keep `data` in order.
   Ignore `progress` and `log` for data processing. A producer defines the
   shape of its payload. Consumers must state whether they consume the data
   sequence or a single terminal payload. Never guess from a field name.
3. A stage may compute speculatively. It MUST withhold irreversible publication
   until it has accepted the input through EOF, including exactly one terminal
   `result`, and satisfied its own constraints. Reject missing completion,
   `error`, malformed input and records after a terminal event. A valid error
   stream passes structural validation but cannot authorize publication.
4. A transforming stage emits its own events. A failed stage MUST NOT emit a
   successful terminal result. In split mode its downstream reader therefore
   sees incomplete stdout. Each stage checks its own input. A diagnostic
   redirection or a shell pipeline exit code cannot substitute for completion.
5. Completion says what the producer promises. A result with zero data records
   is an empty data sequence. A single-result consumer must explicitly select
   the terminal payload and reject unexpected data. Check any application
   condition separately. A consumer cannot infer the producer's process exit
   status, undo external effects or serialize competing writers.

When consuming a complete invocation ending in an error, the afdata CLI
forwards the decoded error event with its trace through the local output
policy, including redaction. A trailing record is a framing error. Split
stderr is not carried by an ordinary pipe. A single-result item source
`--from FILE --at PATH` requires the complete invocation and accepts `-`
for stdin. A script step consumes child data and successful completion
privately. Only the script publishes its successful terminal event.

The CLI MUST resolve pointers against the selected payload in
`query --from-events FILE`. The `--result` option on `query`, `bool` and
`assert` selects the value of `result`, including when that value is null.
An empty pointer selects the payload itself. A consumer using `--items`
resolves subsequent row pointers relative to each expanded item.
The separate item source `--from FILE --at PATH` addresses the complete
terminal event, so its payload is at `/result`.

By default, `--from-events` MUST require a result object with `code` equal
to `collection` and a nonnegative integer `item_count` equal to the number of
input data events before expansion or filtering. An ordinary receipt MUST NOT
establish an empty collection. `--uncounted-events` explicitly accepts an
external producer's own receipt without checking the count. It MUST still
require a single successful terminal and EOF. A terminal error MUST be
forwarded with its trace through local redaction when framing is valid.
Other protocol-v1 producers retain their own result semantics.

A false boolean is a successful judgment (exit 0). A failure exits 1.
A child status belongs in `error.exit_code`. An absent `retryable` means
unknown. Verify an uncertain commit before replay even when retryable.

See the [CLI composition guide](../docs/composition.md) for examples.

## Other transports

HTTP bodies, MCP results and SSE streams can carry the same envelope;
[the transport mappings](../docs/transport-mappings.md) recommend how. These
paths serialize raw values, so a program redacts them first.

---

# Part 4: CLI Contract (Optional)

A program can leave its command line to one registry. The registry declares
every legal invocation, and parsing, help, version output and usage errors all
follow from it. This part is **optional**: the flag names in Part 1 and the
events in Part 3 need no registry.

## Closed-world registry

A CLI claiming help-v4 or closed-world compatibility MUST be compiled from one
serializable `cli-spec-v3` registry, whose exact contract is
[`cli-spec-v3.schema.json`](cli-spec-v3.schema.json). A registry names that
contract in `$schema`, as the schema's `$id`. Each command declares
local `ArgSpec`s and one or more named `Combination`s. A combination consists
only of fixed finite enum values, explicitly required arguments, optional
arguments whose arbitrary subsets are legal, and an output contract. Every
other application argument is forbidden. An invocation is legal only when it
matches exactly one combination. Zero matches return
`code:"cli_unregistered_combination"`, `retryable:false`, and exit 1. Its
message names what kept the closest shape from matching — the missing
arguments, or the ones that cannot be used together — by registered spelling.
Multiple matches are a spec build error, not a runtime priority decision.

The registry is data, so a script or program that already needs the `afdata`
command — including Bash, Zsh, and PowerShell scripts using `afdata shell bash`,
`afdata shell zsh`, or `afdata shell powershell` — can declare its contract in JSON, YAML, or TOML
(either a full `cli-spec-v3` registry or a compact single-command script spec)
and leave the rules to it: `afdata cli resolve` judges a command line against
the spec and emits a standard protocol `result` event with the resolved values,
the text to print, or a usage error. A program that must run without the command
parses argv with its own language. [`cli_resolve.json`](fixtures/cli_resolve.json)
fixes these answers for one registry. A spec is written by the program's own
author, so it is held to its schema strictly wherever it is compiled: an unknown
or repeated member is an error. Ignored, a misspelled `required` would require
nothing.

The registry is the only truth source for tokenization, type validation,
combination matching, resolved typed values, output planning, and help.
Applications MUST NOT maintain a second clap/argparse/flag definition,
post-parse `requires`/`conflicts` policy, ignored compatibility option, or
application global. The full command path comes first, followed by that
command's options and positionals. Built-in lifecycle/output names are
reserved where AFDATA parses them and nowhere else. `--help`, `--output`,
`--output-to`, `--stdout-file`, and `--stderr-file` are parsed at every
command, so no command may declare them. `--version` and `--docs` are answered
by the root command alone, so a **subcommand MAY declare its own**: in
`tool release --version 1.2.0` that version is the release's, and the command
path is fixed before that command's arguments are parsed, so the two spellings
are never ambiguous. Where a subcommand declares neither, `--version` and
`--docs` past the root stay an unregistered combination.

## Argument values

`value_type` is an object whose `kind` is `flag`, `string`, `integer`,
`number`, `json` or `enum`, together with the constraints that kind has: an
inclusive `range` for `integer` and `number`, the closed set of `values`
for `enum`, and `nonempty` for `string`. An empty string is text like any other
unless `nonempty` is true; then it is a usage error, as is an empty default. An
operand that names a file, a directory or anything else that must exist declares
it, because an unset variable in the caller's command line arrives as an empty
string.

Without a `range`, an `integer` lies within the portable range of Part 1. A
`range` that reaches beyond it makes the argument wide: by the integer suffix
rule of Part 1, its value is then a decimal string wherever it leaves the
program — in a default, in help, and in what `afdata cli resolve` returns —
however small the value is, and so is a bound outside the portable range. The
type a reader sees never depends on the size of the value.

An argument's id follows the suffixes of Part 1, as a field's name does. A type
no value of which fits the suffix is a build error, so `--timeout-ms` takes a
number rather than text. So is a default, an enum value or a range bound that
does not fit it. A value that does not fit is a usage error before the command
runs. A name that declares nothing constrains nothing.

An argument whose id ends in `_secret` is secret, and nothing else marks one. It
cannot declare a default, which would publish the credential with the program. A
long option is spelled as its id, with `-` for `_`, so the name a reader or a log
filter sees is the name that decides.

## One option, one value

Every option takes at most one value. A value is never split or inspected to
find another meaning inside it: no prefix selects a source, and no separator
joins two operands into one token.

## Value sources

When an operand can arrive in more than one way, each way is its own option,
bound to the operand by `source: {operand, channel}`: `argv` (`--NAME`, the
value itself), `env` (`--NAME-env VAR`), `file` (`--NAME-file PATH`, the whole
UTF-8 file verbatim, `-` for stdin, `./-` for a file of that name), `fd`
(`--NAME-fd N`, `N >= 3`) and `prompt` (`--NAME-prompt`, no value, read from
the controlling terminal without echo and never from stdin). A host offers only
the channels it needs, and adds a channel of its own as an ordinary option in
the same group. Source arguments cannot declare defaults: a default is a value,
never an instruction to read the host's environment or filesystem. A source
selects no part of a document; reading a value out of one is a separate
operation whose output can be piped in.

The registry judges a source's spelling and does not read it. A stream can be
read once, so a command line in which two values name stdin, or the same
descriptor, is a usage error. The application
reads it only when its command needs the value, or has
`afdata cli resolve --read-sources` read it once the whole command line is
legal. Files are capped at 16 MiB; stdin and descriptors are
capped at the caller's budget, or 1 MiB for a secret, as is a prompt. The value
read is held to the suffix of the operand's name exactly as one typed on the
command line is, and one that does not fit is the same usage error; the error
names the source and never quotes the value. Empty
strings are values, not missing sources. A
`prompt` channel is refused unless the operand ends in `_secret`.

## Argument groups

A combination MAY declare `groups` over its optional arguments, judged from
argv before anything is read. `members` are alternative spellings of one item;
`required` demands at least one item; without `repeatable` at most one is
accepted, and spellings are never mixed. A member declared repeatable may still
occur more than once there: its occurrences are the list of values of that one
item, as when a body is either one raw value or any number of fields. In a
repeatable group each occurrence is an item of its own. `keys` names arguments
of which exactly one must occur immediately before each item, and none anywhere
else, pairing a name with a value without joining them in one token. Several
keys also say what each item is for, as `--set PATH` and `--add PATH` do. Under
keys each occurrence is an item as well. A handler that needs the interleaving
reads it as a list of occurrences in command-line order.

An optional `companions` map pairs a member ID with the ID of a long
option taking a value. Each occurrence of that member needs its companion
before the next key or member of this group. Other arguments can intervene.
Members may share a companion. No companion can stand alone, have a
default or belong to a second group. For repeated pairs use a repeatable
group and repeatable options. For example, `--from FILE --at PATH` can
alternate with `--text TEXT` without making the pointer optional for files.
This addition to cli-spec v2.1 leaves groups without companions unchanged.

## Help

The same registry generates help in **one** round trip.
`myapp [command] --help` returns all legal shapes, their shared options and
defaults, and the next-level `... --help` commands. There is no second help
level or recursive mode. `--docs` renders the whole registry as Markdown.

JSON and YAML help carry a protocol-v1 terminal result with `result.code`
equal to `help`. The `$schema` in `result.help` identifies the model in
[`cli-help-v4.schema.json`](cli-help-v4.schema.json). JSON is the default.
`--output plain` carries the same information.

To read help-v4, choose one `shapes[].usage`, add the command's `options`
and read both `defaults` maps. Missing arrays and maps are empty.

- Each generated usage keeps positional arguments, required arguments,
  fixed values and options specific to that shape. Brackets mark optional
  arguments, including fixed arguments satisfied by a default. Closed sets
  list their values inline, as in `--output <json|yaml|plain>`.
- `options` lists optional switches and complete optional groups accepted
  by every shape. Preserve each group and any ordering constraints. A shared
  switch can occur anywhere its grammar allows.
- `defaults` gives public values used on omission. A standalone numeric
  option may appear only in `defaults` and `notes`. Its public default
  must be a single JSON number. The option must be optional, ungrouped
  and have no fixed value. Plain help shows the value beside its note,
  e.g. `[--limit=12]  Total bytes`, and names the applicable shapes
  when the default is local.
- Command defaults apply to every shape. A shape adds only its own defaults.
  The keys never overlap. Both maps and `notes` use argument spellings.
  Secret values use placeholders. URL defaults stay private.
- Subcommands sort deterministically. Shapes keep registration order.

Readers migrating from help-v3 must include `options` and `defaults` when
listing accepted arguments. `afdata validate --contract cli-help` accepts
both versions by their declared schema. Command-specific idempotency, runtime
errors, side effects and recovery belong in the owning tool's documentation.

## Output arguments and usage errors

Two shapes of one command never match the same argv; a registry where they could
is refused when it is built. A required group counts: a shape that needs one of
its members is distinct from a shape that accepts none of them.

Output arguments do not select a business combination and do not participate
in overlap checks. The compiler first selects exactly one application shape,
then validates output only against that combination's closed `raw` or
`protocol` contract. Parse and match failures do not trust unresolved output
arguments: stdout remains empty, stderr receives one JSON error event,
and the process exits 1. The error is `retryable:false`, and its `code` names
the failure:

| `error.code` | The invocation |
|---|---|
| `cli_invalid_utf8` | holds an argument that is not UTF-8 |
| `cli_unknown_command` | names no registered command |
| `cli_unknown_argument` | passes an argument the command does not have |
| `cli_missing_argument_value` | ends an argument before its value |
| `cli_invalid_argument_value` | gives a value its argument does not accept |
| `cli_duplicate_argument` | repeats an argument that is given once |
| `cli_unexpected_positional` | has a positional no shape takes |
| `cli_unregistered_combination` | combines arguments as no registered shape does |

`message` holds a safe argument spelling or the failure category, and `hint` the
next command to run. Neither ever carries a raw value. `argument_position` is the
word at fault, counted from 1 after the program name, and is absent when no
single word is, as for a combination no shape allows. A CLI without a registry
can report the generic `cli_error`, with the same `retryable` and exit code. A
program that has its argv judged by `afdata cli resolve` (directly or through
the Bash, Zsh, and PowerShell shell helpers) gets the named codes. See
[`protocol-v1-event.schema.json`](protocol-v1-event.schema.json).

## Version

A registry with a `version` automatically adds version as a root-only lifecycle
combination. A program that has no version, such as a script, leaves `version`
out; it answers no `--version` and may declare an argument of that name.
Version emits
`{"kind":"result","result":{"code":"version","name":"<name>","version":"<semver>"}}`
through `CliSpec.lifecycle_output`. The payload also includes the human-facing
`display_name` and opaque `build` when those values are configured and
nonempty. Past the root the spelling is the application's: a subcommand that
declares `--version` receives its own argument, and one that does not rejects
the token as `cli_unregistered_combination`.
