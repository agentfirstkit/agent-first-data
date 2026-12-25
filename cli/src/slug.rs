use crate::arguments::optional_string;
use crate::command::Command;
use crate::output::{build_error_event, write_raw};
use agent_first_data::ErrorBuilder;
use agent_first_data::cli::{
    ArgGroup, ArgSpec, CliStop, Combination, CommandSpec, OutputSpec, ProcessEmitter,
    ResolvedInvocation,
};
use agent_first_data::slug::{
    AllowedCharacterSet, DotHandlingPolicy, EmptyOutputPolicy, SlugConfig, SlugError,
    SlugNormalization, SlugValidationPolicy, slugify, validate_slug,
};
use serde_json::json;

pub(super) fn generate_command(output: OutputSpec) -> CommandSpec {
    CommandSpec::new(["slug", "generate"])
        .about(
            "Generate a slug from text with portable defaults, and print it with no trailing \
             newline",
        )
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
            ArgSpec::option("--max-chars", "N")
                // The largest count every supported target's `usize` holds.
                .integer_in(1..=i64::from(u32::MAX))
                .about("Cap the slug to at most N Unicode characters"),
        )
        .arg(ArgSpec::option("--max-bytes", "BYTES")
            .integer_in(1..=i64::from(u32::MAX))
            .about("Cap the slug to this UTF-8 byte length instead of 255"))
        .arg(ArgSpec::flag("--no-byte-limit")
            .about("Remove the generation byte limit; the policy still applies"))
        .arg(ArgSpec::option("--normalization", "VALUE")
            .one_of(["nfc", "none"])
            .default("nfc")
            .about("Unicode normalization policy"))
        .arg(
            ArgSpec::option("--charset", "CHARSET")
                .one_of([
                    "portable",
                    "ascii-alphanumeric",
                    "unicode-letters-digits",
                    "unicode-letters-marks-digits",
                ])
                .default("portable")
                .about("Character set kept from the input after filtering"),
        )
        .arg(
            ArgSpec::option("--dots", "DOTS")
                .one_of(["replace", "preserve", "preserve-between-digits"])
                .default("replace")
                .about("How input dots are handled before other characters become delimiters"),
        )
        .arg(
            ArgSpec::option("--policy", "POLICY")
                .one_of(["portable", "local-path", "url-path", "none"])
                .default("portable")
                .about("Path-segment kind to validate the generated slug against"),
        )
        .arg(
            ArgSpec::option("--fallback", "SLUG").about(
                "Slug substituted when the generated slug would otherwise be empty; must satisfy the same character set, delimiter, dot, case and length rules",
            ),
        )
        .arg(
            ArgSpec::option("--fallback-verbatim", "SLUG").about(
                "Same, inserted exactly as written for a value that must match something already stored; the portable policy also requires the fallback to satisfy the generation grammar",
            ),
        )
        .combination(
            Combination::new("slug-generate")
                .action("slug_generate")
                .required(["input"])
                .optional([
                    "delimiter",
                    "no_lowercase",
                    "max_chars",
                    "charset",
                    "dots",
                    "policy",
                    "normalization",
                ])
                .group(ArgGroup::new(["max_bytes", "no_byte_limit"]))
                .group(ArgGroup::new(["fallback", "fallback_verbatim"]))
                .output(output),
        )
}

pub(super) fn validate_command(output: OutputSpec) -> CommandSpec {
    CommandSpec::new(["slug", "validate"])
        .about("Validate an existing value as a path segment")
        .arg(ArgSpec::positional("value", 0, "VALUE").about("Value to validate as a path segment"))
        .arg(
            ArgSpec::option("--policy", "POLICY")
                .one_of(["portable", "local-path", "url-path"])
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
    let empty_output_policy = if let Some(slug) = optional_string(invocation, "fallback")? {
        EmptyOutputPolicy::UseFallbackSlug(slug)
    } else if let Some(slug) = optional_string(invocation, "fallback_verbatim")? {
        EmptyOutputPolicy::UseVerbatimFallbackSlug(slug)
    } else {
        EmptyOutputPolicy::Reject
    };
    let config = SlugConfig {
        max_slug_bytes: if invocation.flag("no_byte_limit")? {
            None
        } else {
            invocation
                .optional_integer::<usize>("max_bytes")?
                .or(SlugConfig::portable().max_slug_bytes)
        },
        normalization: match invocation.text("normalization")? {
            "none" => SlugNormalization::None,
            _ => SlugNormalization::Nfc,
        },
        replacement_delimiter: delimiter,
        lowercase_enabled: !invocation.flag("no_lowercase")?,
        max_slug_chars: invocation.optional_integer::<usize>("max_chars")?,
        allowed_character_set: match invocation.text("charset")? {
            "ascii-alphanumeric" => AllowedCharacterSet::AsciiAlphanumericCharacters,
            "unicode-letters-digits" => AllowedCharacterSet::UnicodeLettersAndDecimalDigits,
            "unicode-letters-marks-digits" => {
                AllowedCharacterSet::UnicodeLettersMarksAndDecimalDigits
            }
            _ => AllowedCharacterSet::Portable,
        },
        dot_handling_policy: match invocation.text("dots")? {
            "preserve" => DotHandlingPolicy::PreserveAllDots,
            "preserve-between-digits" => DotHandlingPolicy::PreserveDotsBetweenDecimalDigits,
            _ => DotHandlingPolicy::ReplaceAllDots,
        },
        validation_policy: policy_of(invocation.text("policy")?),
        empty_output_policy,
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
        Ok(result) => write_raw(emitter, result.slug.as_str().as_bytes()),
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
            "code": "slug_valid",
            "policy": policy_name(policy),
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

/// Report a slug failure. A configuration that contradicts itself is a usage
/// error (exit 2), answered by the option that set it.
fn finish_slug_error(
    emitter: &mut ProcessEmitter,
    error: &SlugError,
    action_hint: Option<&'static str>,
) -> u8 {
    let usage_hint = match error {
        SlugError::FallbackViolatesConfig { .. } => {
            Some("pass a --fallback that satisfies this configuration")
        }
        SlugError::EmptyFallbackSlug => {
            Some("pass a nonempty value, or omit the fallback to refuse an empty result")
        }
        SlugError::AmbiguousReplacementDelimiter { .. } => {
            Some("pass a --delimiter this configuration filters out, such as `-` or `_`")
        }
        _ => None,
    };
    let exit_code = if usage_hint.is_some() { 2 } else { 1 };
    let builder = ErrorBuilder::from(error).hint(usage_hint.or(action_hint));
    emitter.finish(build_error_event(builder), exit_code)
}
