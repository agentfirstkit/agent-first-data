use crate::arguments::optional_string;
use crate::command::Command;
use crate::output::build_error_event;
use agent_first_data::{
    AllowedCharacterSet, ArgSpec, CliStop, Combination, CommandSpec, DotHandlingPolicy,
    EmptyOutputPolicy, GeneratedSlug, OutputSpec, ProcessEmitter, ResolvedInvocation, SlugConfig,
    SlugError, SlugNormalization, SlugValidationPolicy, json_error, slugify, validate_slug,
};
use serde_json::json;

pub(super) fn generate_command(output: OutputSpec) -> CommandSpec {
    let common_options = [
        "delimiter",
        "no_lowercase",
        "max_chars",
        "charset",
        "dots",
        "validation",
        "normalization",
    ];
    // Transliteration is intentionally absent: its policy carries a `'static`
    // replacement map that a CLI cannot build from runtime input, so callers who
    // need it reach for the library.
    let mut command = CommandSpec::new(["slug", "generate"])
        .about("Generate a slug from text, using portable slug defaults")
        .arg(ArgSpec::positional("input", 0, "TEXT").about("Text to slugify"))
        .arg(
            ArgSpec::option("--delimiter", "CHAR")
                .default("-")
                .about("Delimiter inserted for each run of filtered characters"),
        )
        .arg(
            ArgSpec::flag("--no-lowercase")
                .about("Keep the original case instead of lowercasing the slug"),
        )
        .arg(
            ArgSpec::option_i64("--max-chars", "N")
                // The largest count every supported target's `usize` holds.
                .range(0, i64::from(u32::MAX))
                .about("Cap the slug to at most N Unicode characters"),
        )
        .arg(ArgSpec::option_i64("--max-bytes", "BYTES")
            .range(0, i64::from(u32::MAX))
            .about("Cap the slug to this UTF-8 byte length"))
        .arg(ArgSpec::flag("--no-byte-limit")
            .about("Remove the generation byte limit; the validation policy still applies"))
        .arg(ArgSpec::option_enum("--normalization", ["nfc", "none"])
            .about("Unicode normalization policy"))
        .arg(
            ArgSpec::option_enum(
                "--charset",
                [
                    "portable",
                    "unicode-alphanumeric",
                    "ascii-alphanumeric",
                    "unicode-letters-digits",
                    "unicode-letters-marks-digits",
                ],
            )
            .value_name("CHARSET")

            .about("Character set kept from the input after filtering"),
        )
        .arg(
            ArgSpec::option_enum("--dots", ["replace", "preserve", "preserve-between-digits"])
                .value_name("DOTS")
                .default("replace")
                .about("How input dots are handled before other characters become delimiters"),
        )
        .arg(
            ArgSpec::option_enum("--validation", ["portable", "none", "local-path", "url-path"])
                .value_name("VALIDATION")

                .about("Validation applied to the generated slug"),
        )
        .arg(
            ArgSpec::option("--fallback", "SLUG").about(
                "Slug substituted when the generated slug would otherwise be empty; must satisfy the same character set, delimiter, dot, case and length rules",
            ),
        )
        .arg(
            ArgSpec::option("--fallback-verbatim", "SLUG").about(
                "Same, inserted exactly as written for a value that must match something already stored; portable validation also requires the fallback to satisfy the generation grammar",
            ),
        );
    for (id, about, fallback) in [
        (
            "slug-generate",
            "Generate a slug and check it against the selected target",
            None,
        ),
        (
            "slug-generate-fallback",
            "Replace an empty slug with a fallback that satisfies the configuration",
            Some("fallback"),
        ),
        (
            "slug-generate-fallback-verbatim",
            "Replace an empty slug with a stored value",
            Some("fallback_verbatim"),
        ),
    ] {
        let required = ["input"].into_iter().chain(fallback);
        command = command
            .combination(
                Combination::new(id)
                    .action("slug_generate")
                    .about(about)
                    .required(required.clone())
                    .optional(common_options.into_iter().chain(["max_bytes"]))
                    .output(output.clone()),
            )
            .combination(
                Combination::new(format!("{id}-unbounded"))
                    .action("slug_generate")
                    .about(format!("{about}, with no byte limit during generation"))
                    .required(required.chain(["no_byte_limit"]))
                    .optional(common_options)
                    .output(output.clone()),
            );
    }
    command
}

pub(super) fn validate_command(output: OutputSpec) -> CommandSpec {
    CommandSpec::new(["slug", "validate"])
        .about("Validate an existing value as a path segment")
        .arg(ArgSpec::positional("value", 0, "VALUE").about("Value to validate as a path segment"))
        .arg(
            ArgSpec::option_enum("--policy", ["portable", "local-path", "url-path"])
                .value_name("POLICY")
                .default("portable")
                .about("Path-segment kind to validate against"),
        )
        .combination(
            Combination::new("slug-validate")
                .action("slug_validate")
                .required(["value"])
                .optional(["policy"])
                .output(output),
        )
}

pub(super) fn bind_generate(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    // The registry has no single-character type, so this is the one argument
    // whose shape the parser cannot decide. It is refused here, before any
    // output sink opens, with the parser's own classification.
    let mut characters = invocation.text("delimiter")?.chars();
    let (Some(delimiter), None) = (characters.next(), characters.next()) else {
        return Err(CliStop::invalid_argument(
            "--delimiter must be exactly one character",
            "pass a single character, for example --delimiter -",
        ));
    };
    let empty_output_policy = if invocation.declares("fallback") {
        EmptyOutputPolicy::UseFallbackSlug(invocation.text("fallback")?.to_string())
    } else if invocation.declares("fallback_verbatim") {
        EmptyOutputPolicy::UseVerbatimFallbackSlug(
            invocation.text("fallback_verbatim")?.to_string(),
        )
    } else {
        EmptyOutputPolicy::KeepEmptySlug
    };
    let defaults = SlugConfig::default();
    let config = SlugConfig {
        max_slug_bytes: if invocation.declares("no_byte_limit") {
            None
        } else {
            invocation
                .optional_integer::<usize>("max_bytes")?
                .or(defaults.max_slug_bytes)
        },
        normalization: match optional_string(invocation, "normalization")?.as_deref() {
            Some("nfc") => SlugNormalization::Nfc,
            Some("none") => SlugNormalization::None,
            _ => defaults.normalization,
        },
        replacement_delimiter: delimiter,
        lowercase_enabled: !invocation.flag("no_lowercase")?,
        max_slug_chars: invocation.optional_integer::<usize>("max_chars")?,
        allowed_character_set: match optional_string(invocation, "charset")?.as_deref() {
            Some("portable") => AllowedCharacterSet::Portable,
            Some("unicode-alphanumeric") => AllowedCharacterSet::UnicodeAlphanumericCharacters,
            Some("ascii-alphanumeric") => AllowedCharacterSet::AsciiAlphanumericCharacters,
            Some("unicode-letters-digits") => AllowedCharacterSet::UnicodeLettersAndDecimalDigits,
            Some("unicode-letters-marks-digits") => {
                AllowedCharacterSet::UnicodeLettersMarksAndDecimalDigits
            }
            _ => defaults.allowed_character_set,
        },
        dot_handling_policy: match invocation.text("dots")? {
            "preserve" => DotHandlingPolicy::PreserveAllDots,
            "preserve-between-digits" => DotHandlingPolicy::PreserveDotsBetweenDecimalDigits,
            _ => DotHandlingPolicy::ReplaceAllDots,
        },
        validation_policy: optional_string(invocation, "validation")?
            .as_deref()
            .map_or(defaults.validation_policy, policy_of),
        empty_output_policy,
        ..defaults
    };
    Ok(Command::SlugGenerate {
        input: invocation.text("input")?.to_string(),
        config,
    })
}

pub(super) fn bind_validate(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    Ok(Command::SlugValidate {
        value: invocation.text("value")?.to_string(),
        policy: policy_of(invocation.text("policy")?),
    })
}

fn policy_name(policy: SlugValidationPolicy) -> &'static str {
    match policy {
        SlugValidationPolicy::None => "none",
        SlugValidationPolicy::LocalPathSegment => "local-path",
        SlugValidationPolicy::UrlPathSegment => "url-path",
        SlugValidationPolicy::Portable => "portable",
    }
}

pub(super) fn generate(input: &str, config: &SlugConfig, emitter: &mut ProcessEmitter) -> u8 {
    match slugify(input, config) {
        Ok(result) => {
            let mut payload = json!({
                "code": "slug_generate",
                "validation": policy_name(config.validation_policy),
                "changed_from_input": result.changed_from_input,
            });
            match &result.slug {
                GeneratedSlug::Portable(value) => payload["value_slug"] = json!(value.as_str()),
                GeneratedSlug::Text(value) => payload["value"] = json!(value),
            }
            emitter.finish_result(payload)
        }
        // Only generation can answer an empty segment with a fallback, so the
        // remedy is named here and not for a value handed to `slug validate`.
        Err(SlugError::EmptyPathSegment) => finish_slug_error(
            emitter,
            &SlugError::EmptyPathSegment,
            Some("the input has no character this configuration keeps; pass --fallback to name it"),
        ),
        Err(error) => finish_slug_error(emitter, &error, None),
    }
}

pub(super) fn validate(
    value: &str,
    policy: SlugValidationPolicy,
    emitter: &mut ProcessEmitter,
) -> u8 {
    match validate_slug(value, policy) {
        Ok(()) => emitter.finish_result(json!({
            "code": "slug_validate",
            "validation": policy_name(policy),
            "valid": true,
        })),
        Err(error) => finish_slug_error(emitter, &error, None),
    }
}

fn policy_of(name: &str) -> SlugValidationPolicy {
    match name {
        "portable" => SlugValidationPolicy::Portable,
        "local-path" => SlugValidationPolicy::LocalPathSegment,
        "url-path" => SlugValidationPolicy::UrlPathSegment,
        _ => SlugValidationPolicy::None,
    }
}

fn finish_slug_error(
    emitter: &mut ProcessEmitter,
    error: &SlugError,
    action_hint: Option<&'static str>,
) -> u8 {
    let (code, exit_code, hint) = slug_error_contract(error);
    let mut builder = match error {
        SlugError::InvalidPortableSlug(rule) => {
            let mut builder = json_error(code, "value must be a portable slug path segment")
                .field("rule_id", json!(rule.name()));
            // The rejected character is often one a reader cannot see (a
            // zero-width joiner, a bidi control), so it is named as well as
            // quoted.
            if let Some(character) = rule.character() {
                builder = builder.field("character", json!(character)).field(
                    "character_code_point",
                    json!(format!("U+{:04X}", u32::from(character))),
                );
            }
            builder
        }
        _ => json_error(code, &error.to_string()),
    };
    if let Some(hint) = action_hint.or(hint) {
        builder = builder.hint(hint);
    }
    emitter.finish(build_error_event(builder), exit_code)
}

fn slug_error_contract(error: &SlugError) -> (&'static str, u8, Option<&'static str>) {
    match error {
        SlugError::InvalidPortableSlug(_) => ("invalid_portable_slug", 1, None),
        SlugError::ValueViolatesConfig(_) => ("value_violates_config", 1, None),
        SlugError::EmptyTransliterationPattern => ("empty_transliteration_pattern", 2, None),
        SlugError::DuplicateTransliterationPattern => {
            ("duplicate_transliteration_pattern", 2, None)
        }
        SlugError::FallbackViolatesConfig { .. } => (
            "fallback_violates_config",
            2,
            Some("pass a --fallback that satisfies this configuration"),
        ),
        SlugError::EmptyFallbackSlug => (
            "empty_fallback_slug",
            2,
            Some("omit the fallback to keep an empty slug, or pass a nonempty value"),
        ),
        SlugError::AmbiguousReplacementDelimiter { .. } => (
            "ambiguous_replacement_delimiter",
            2,
            Some("pass a --delimiter this configuration filters out, such as `-` or `_`"),
        ),
        SlugError::EmptyPathSegment => ("empty_path_segment", 1, None),
        SlugError::PathSegmentSeparator { .. } => ("path_segment_separator", 1, None),
        SlugError::PathSegmentWhitespace { .. } => ("path_segment_whitespace", 1, None),
        SlugError::PathSegmentControlCharacter { .. } => {
            ("path_segment_control_character", 1, None)
        }
        SlugError::PathSegmentDotValue => ("path_segment_dot_value", 1, None),
        SlugError::UrlPathSegmentReservedCharacter { .. } => {
            ("url_path_segment_reserved_character", 1, None)
        }
    }
}
