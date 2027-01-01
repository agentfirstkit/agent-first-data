<!-- Canonical focused reference for the installed Agent-First Data skill. -->

# Naming, redaction, and output

Read this reference for field naming, suffix behavior, redaction, rendering,
environment variables, configs, and database columns. For exact machine
metadata, also inspect `suffix-registry-v2.json`.

## Contents

- [Naming rule](#naming-rule)
- [Value constraints](#value-constraints)
- [Secret and URL redaction](#secret-and-url-redaction)
- [Rendering contract](#rendering-contract)
- [Other naming surfaces](#other-naming-surfaces)
- [Boundary checklist](#boundary-checklist)

## Naming rule

The field name is part of the schema. Encode a unit or strict format when the
raw JSON type does not make it unambiguous.

| Meaning | Suffixes |
|---|---|
| Duration | `_ns`, `_us`, `_ms`, `_s`, `_minutes`, `_hours`, `_days` |
| Instant | `_epoch_s`, `_epoch_ms`, `_epoch_us`, `_epoch_ns`, `_rfc3339` |
| Strict string | `_slug`, `_bcp47`, `_utc_offset`, `_rfc3339_date`, `_rfc3339_time` |
| Size | `_bytes` |
| Percentage | `_percent` |
| Bitcoin | `_sats`, `_msats` |
| Fiat, stablecoins | `_{code}_cents` (`_usd_cents`), `_{code}_micro` (`_usd_micro`), `_{code}` for a currency without cents (`_jpy`) |
| Sensitive value/subtree | `_secret` |
| Whole URL requiring internal scrubbing | `_url` |

A suffix is the last one or two words of the name, and the longest match wins.
Follow the surrounding data's own style: `timeout_ms`, `TIMEOUT_MS`,
`timeout-ms`, and `timeoutMs` all carry `_ms`. A final single capital is not
read as a word, so `timeoutS` carries no suffix; count in milliseconds there.
The one exception is `EpochS`, as in `expiresAtEpochS`, which carries `_epoch_s`.

A unit after `per` is a denominator, not a suffix. When a duration, size,
percentage or currency suffix stands before `per`, the field is a rate and
takes a JSON number, fractions allowed: `bytes_per_s`,
`cost_usd_micro_per_token`. `requests_per_s` declares nothing. Name rates that
way.

Use no suffix when the field is already unambiguous, such as `retry_count`,
`method`, `model`, or a native `TIMESTAMPTZ` database column. URL fields are the
exception: use `_url` so embedded credentials can be scrubbed.

## Value constraints

- Durations and percentages are JSON numbers, fractions allowed.
- `_epoch_*`, `_bytes`, and every currency suffix are integers, written as a
  JSON integer or as its canonical decimal string (`"1707868800000000000"`,
  never `"007"` or `"1.0"`). Accept both. When a field's values can pass
  2^53-1, as `_epoch_ns` does today, always write the string: a number past it
  fails however it is spelled, `1e16` included.
- `_rfc3339` includes `Z` or an explicit `±HH:MM` offset.
- `_rfc3339_date` is `YYYY-MM-DD`; `_rfc3339_time` is
  `HH:MM:SS[.fraction]` with no timezone.
- `_utc_offset` is `UTC` or a nonzero `±HH:MM`, not an IANA timezone name.
  Normalize looser input such as `+8` before storing it.
- `_id` is an opaque identifier with no prescribed contents. `_slug` is a
  portable path segment with a frozen Unicode character set. Generate it with
  `afdata slug generate --raw` or check a stored value with `afdata slug validate`.
- `_bcp47` uses hyphen-separated language subtags such as `zh-CN`, not
  `zh_CN`.
- `_bytes` is never negative. Do not write unit-bearing strings such as
  `"10MiB"`.
- `_percent` is in percent units: `85` means 85%, not 0.85.
- Currency amounts are signed, so refunds, credits, and deltas may
  be negative. `_cents` is 1/100 and `_micro` 1/1,000,000 of the currency;
  never use floating cents. `code` must be a code in the registry's
  `currencies` lists, so `shipping_fee_cents` names no currency: write
  `shipping_fee_usd_cents`. A currency without a minor unit takes its bare code
  and whole units: `price_jpy`, `fare_krw`, never `price_jpy_cents`.
- A listed last word is a declaration whatever the author meant: `contact_us`
  is microseconds and `open_hours` a duration. Rename a field that means
  something else. A unit outside the registry, as in `temp_celsius`, declares
  nothing and is never checked.
- `null` means absent/unset and is exempt from suffix type checks.
- Unit and format suffixes also accept arrays of their scalar type. A violation
  identifies the element by its JSON Pointer. A secret marker covers an entire
  subtree. URL collections accept URL strings at their leaves and honor
  secret-marked children.

Do not put magic values such as `"auto"` in strict-format fields. Define such
behavior in the owning tool's config semantics.

## Secret and URL redaction

`_secret` redacts the entire value or subtree to `***`, in every name style:
`api_key_secret`, `API_KEY_SECRET`, `api-key-secret`, `apiKeySecret`. For legacy
names that cannot change, configure exact `secret_names` at the output
boundary. Matching against that list does not trim, case-fold, normalize, glob,
regex-match, or substring-match.

`***` means AFDATA redacted a secret. Do not reuse it for truncation,
serialization failure, or guessed sensitivity.

`_url` scrubs:

- the password in URL userinfo; and
- query and fragment parameters whose names end in `_secret` or match
  configured exact secret names.

Fragments are redacted under both readings: a secret value absorbs any `?` in
it, and parameters after the first surviving `?` (a hash route) are checked
too.
Parameter values containing URLs are checked recursively. An encoded nested
URL with secrets is replaced whole. Inspection follows at most 16 URLs in a
chain, counting the outer URL, and redacts any deeper URL value to `***`.

Malformed percent escapes do not disable inspection: valid escapes alongside
them still decode for matching. Unchanged URL bytes retain their original
encoding.

It does not automatically scrub generic `access_token`, `api_key`, `code`, or
`sig` parameters. Rename parameters you control or configure their exact names.
A schemeless credential-looking or internally whitespace-containing URL fails
closed to `***`. A `mailto:` address keeps its `@`, and whitespace around a URL
is kept. A URL field is protected exactly when redaction changes it.

For legacy URL fields that cannot be renamed, configure exact `url_names` at
the output boundary. Matching does not case-fold or guess. A matching string is
handled like `_url`; arrays and nested collections recurse into string leaves,
while ordinary non-URL strings stay unchanged. Secret-named children still
redact as secrets, and URL query names continue to use the same `secret_names`.

AFDATA never scans arbitrary prose by default. Use `redact_url_secrets` for one
standalone URL. Use the separate, explicit `redact_urls_in_text` helper when a
message may contain complete scheme URLs; it only recognizes those URL spans
and never scans the surrounding text for secret-looking values.

A CLI that records its own invocation (startup diagnostics, audit trail, crash
report) must pass argv through `redact_argv` first, or a `--*-secret` flag's
value and the password in a `--*-url` flag's land in the log verbatim. It
redacts by flag name, not by value shape: free text and positionals are left
alone.

This is a structured-output guarantee, not process-boundary protection.
`_secret` cannot scrub shell history, process argv, `/proc`, a parent process,
or third-party logs. Keep live secrets out of argv whenever a non-argv source
is available.

## Rendering contract

Use one `render(value, format, options)` boundary:

| Format | Contract |
|---|---|
| JSON | One line, original keys/types/order, redacted |
| YAML | Multi-line, original keys/types, JCS/UTF-16 key order, redacted |
| Plain | One line of `path=value` pairs, original keys/types, sorted by path, redacted |

No format strips a suffix or reformats a value by it.

Plain joins nested keys with `.` and writes every value as compact JSON:
`api_key_secret="***" server.port=80 tags=["a","b"] note=null`. Strings are
always quoted. A key with any character outside ASCII letters, digits, `_` and
`-` is a JSON string in the path, so `"a.b"=1` and `a.b=1` differ.

## Other naming surfaces

- Environment variables use the same suffixes in `UPPER_SNAKE_CASE`, for
  example `CACHE_TTL_S` and `DATABASE_URL_SECRET`.
- Config keys use the same suffix and type rules as emitted data.
- Generic database types retain suffixes (`duration_ms INTEGER`,
  `api_key_secret TEXT`). Native semantic types do not need redundant suffixes.
- ORM fields preserve the database/wire name; do not silently shorten
  `duration_ms` to `duration`.

## Boundary checklist

1. Confirm every ambiguous number carries a unit.
2. Confirm strict strings carry the correct format suffix.
3. Confirm every secret-bearing path is named or explicitly configured.
4. Apply redaction before every serializer, including HTTP/MCP/SSE.
5. Keep JSON/YAML schema-preserving.
6. Run `afdata lint` against representative serialized values. Use `--schema-document`
   for declarations. It checks only what names declare, so a pass says nothing
   about a field that declares no unit or sensitivity: go through each numeric
   and credential field yourself.

Mark data whose names were chosen elsewhere, such as query rows or a schema's
definitions, with `foreign_at` (`foreignAt` in TypeScript, `ForeignAt` in Go)
and its route. Names inside are not read; everything around it is still
redacted. Redaction has no off switch. `afdata lint --foreign-at PATH`
marks the same region for the checks, which then judge no name inside it, and
`--secret-name` and `--url-name` have a listed field judged as its suffix would
be.

Use `reveal_at` (`revealAt` in TypeScript, `RevealAt` in Go) only at an
intentional delivery boundary. It takes the route of the one secret field a
caller asked for, from the root of the event: `result`, then `token_secret`. The
same name anywhere else stays masked; nested children, URL parameters, URL
credentials, and argv retain their normal redaction. Prefer this to disabling redaction for the whole event.
