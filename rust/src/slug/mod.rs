//! Configurable generation and validation of single path segments.

use std::borrow::Cow;
use std::fmt;
use unicode_normalization::UnicodeNormalization;

use crate::slug_value::{MAX_SLUG_BYTES, PortableSlugRule, portable_slug_violation};

mod pipeline;
mod validation;

use pipeline::{apply_transliteration, filter_chars, truncate};

use validation::{
    validate_fallback, validate_local_path_segment, validate_replacement_delimiter,
    validate_url_path_segment,
};

/// Rules used by [`slugify`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlugConfig {
    /// Character inserted for each run of filtered input characters.
    pub replacement_delimiter: char,
    /// Lowercase transliterated input before character filtering.
    pub lowercase_enabled: bool,
    /// Maximum number of Unicode scalar values to keep after lowercasing.
    pub max_slug_chars: Option<usize>,
    /// Maximum UTF-8 byte length after lowercasing.
    pub max_slug_bytes: Option<usize>,
    /// Normalization applied after transliteration and maintained through casing.
    pub normalization: SlugNormalization,
    /// Character set kept after transliteration and optional lowercasing.
    pub allowed_character_set: AllowedCharacterSet,
    /// How dots are handled before other filtered characters become delimiters.
    pub dot_handling_policy: DotHandlingPolicy,
    /// Optional transliteration applied before lowercasing and character filtering.
    pub transliteration_policy: TransliterationPolicy,
    /// Optional validation applied after empty-output handling.
    pub validation_policy: SlugValidationPolicy,
    /// Behavior when the generated slug is empty.
    pub empty_output_policy: EmptyOutputPolicy,
}

impl Default for SlugConfig {
    fn default() -> Self {
        Self::portable()
    }
}

impl SlugConfig {
    /// Configuration for AFDATA `_slug` fields.
    pub fn portable() -> Self {
        Self {
            replacement_delimiter: '-',
            lowercase_enabled: true,
            max_slug_chars: None,
            max_slug_bytes: Some(MAX_SLUG_BYTES),
            normalization: SlugNormalization::Nfc,
            allowed_character_set: AllowedCharacterSet::Portable,
            dot_handling_policy: DotHandlingPolicy::ReplaceAllDots,
            transliteration_policy: TransliterationPolicy::None,
            validation_policy: SlugValidationPolicy::Portable,
            empty_output_policy: EmptyOutputPolicy::KeepEmptySlug,
        }
    }
}

/// Normalization policy for generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlugNormalization {
    /// Preserve the spelling of canonically equivalent character sequences.
    None,
    /// Compose canonically equivalent sequences to NFC.
    Nfc,
}

/// Character sets that can pass through the slug filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AllowedCharacterSet {
    /// Rust's Unicode alphanumeric predicate. It keeps the combining marks that
    /// carry the Unicode `Alphabetic` property — most dependent vowel signs —
    /// and filters the rest, so viramas and tone marks still split a word.
    UnicodeAlphanumericCharacters,
    /// ASCII letters and digits only.
    AsciiAlphanumericCharacters,
    /// Unicode letter categories plus Unicode decimal digits. Every combining
    /// mark becomes a delimiter, so scripts that write vowels, viramas, or tones
    /// as marks are split mid-word.
    UnicodeLettersAndDecimalDigits,
    /// [`Self::UnicodeLettersAndDecimalDigits`] plus combining marks (Mn, Mc,
    /// Me) that follow a kept character, so `ไม่ใช่`, `नमस्ते`, and `தமிழ்` stay
    /// whole. A mark with nothing kept before it is filtered like any other
    /// character, so a slug never begins with one or carries one after a
    /// delimiter or a dot.
    UnicodeLettersMarksAndDecimalDigits,
    /// Frozen portable slug character set. Dots and the replacement delimiter
    /// are handled by the same policies as for the other sets.
    Portable,
}

/// Dot handling before all other filtered characters become delimiters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DotHandlingPolicy {
    /// Treat every dot as a delimiter.
    ReplaceAllDots,
    /// Preserve every dot.
    PreserveAllDots,
    /// Preserve a dot only when the previous and next characters are decimal
    /// digits that the character set keeps.
    PreserveDotsBetweenDecimalDigits,
}

/// Transliteration applied before lowercasing and character filtering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransliterationPolicy {
    /// Do not transliterate.
    None,
    /// Replace static string patterns with static replacement strings. At each
    /// position the longest matching pattern wins, so pattern order in the slice
    /// does not matter. Empty or repeated patterns are rejected before the input
    /// is processed, including repetitions with the same replacement.
    StaticReplacementMap(&'static [(&'static str, &'static str)]),
}

/// A target surface a single path segment is checked against.
///
/// These are surface checks only: they say whether a value can stand as one
/// segment, not whether a [`SlugConfig`] could have produced it. [`slugify`]
/// applies one after generation and empty-output handling, and
/// [`validate_slug`] applies one to a value that already exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlugValidationPolicy {
    /// Do not validate the resulting slug.
    None,
    /// One local filesystem path segment: not empty, not `.` or `..`, and free
    /// of `/`, `\`, Unicode whitespace and control characters.
    ///
    /// Nothing platform-specific is checked: a value that passes can still be
    /// refused or altered by a particular filesystem, for example for `:` or a
    /// trailing `.` on Windows, a reserved device name such as `con`, or a byte
    /// length over the filesystem's limit.
    LocalPathSegment,
    /// One URL path segment before percent-encoding: everything
    /// [`Self::LocalPathSegment`] requires, and free of `?`, `#` and raw `%`.
    ///
    /// The segment is still raw UTF-8; percent-encode it with a URL library's
    /// path-segment API before building a URL.
    UrlPathSegment,
    /// The portable AFDATA `_slug` contract.
    Portable,
}

/// Behavior when the generated slug is empty.
///
/// A fallback must not be empty, and it is checked before any input is read:
/// a fallback that breaks its rules is refused for every input, not only for
/// the rare one whose slug comes out empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmptyOutputPolicy {
    /// Return the empty slug.
    KeepEmptySlug,
    /// Replace the empty slug with a fallback held to the same rules.
    ///
    /// The fallback is checked against the configuration that produced the
    /// slug it stands in for — character set, delimiter, dot policy, case and
    /// `max_slug_chars` — as well as the target surface, so every slug this
    /// configuration returns, generated or not, follows the same
    /// [`GeneratedSlugRule`]s. A value that breaks one is refused with
    /// [`SlugError::FallbackViolatesConfig`].
    UseFallbackSlug(String),
    /// Replace the empty slug with a fallback inserted exactly as written.
    ///
    /// Useful for a stored identifier a caller cannot regenerate. The portable
    /// target requires the generation grammar as well as the target contract.
    /// Other targets check the fallback against their surface rules.
    UseVerbatimFallbackSlug(String),
}

/// Slug generation result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlugResult {
    /// Generated slug.
    pub slug: GeneratedSlug,
    /// Whether the final slug differs from the input.
    pub changed_from_input: bool,
}

/// The result's type reflects its configured validation target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GeneratedSlug {
    /// A checked AFDATA `_slug` value.
    Portable(SlugValue),
    /// A string generated under any other target.
    Text(String),
}

impl GeneratedSlug {
    /// Borrow the result as text.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Portable(value) => value.as_str(),
            Self::Text(value) => value,
        }
    }

    /// Consume the result and return its text.
    pub fn into_string(self) -> String {
        match self {
            Self::Portable(value) => value.0,
            Self::Text(value) => value,
        }
    }
}

/// A string checked against the AFDATA `_slug` contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlugValue(String);

impl SlugValue {
    /// Borrow the validated path segment.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for SlugValue {
    type Error = SlugError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        validate_slug(&value, SlugValidationPolicy::Portable)?;
        Ok(Self(value))
    }
}

/// Errors returned by slug generation or validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlugError {
    /// A static transliteration map contains an empty pattern.
    EmptyTransliterationPattern,
    /// A static transliteration map repeats a pattern, even with the same replacement.
    DuplicateTransliterationPattern,
    /// A path segment cannot be empty.
    EmptyPathSegment,
    /// A path segment cannot contain `/` or `\`.
    PathSegmentSeparator { character: char },
    /// A path segment cannot contain Unicode whitespace.
    PathSegmentWhitespace { character: char },
    /// A path segment cannot contain control characters.
    PathSegmentControlCharacter { character: char },
    /// A path segment cannot be `.` or `..`.
    PathSegmentDotValue,
    /// A URL path segment cannot contain URL delimiter or raw percent characters.
    UrlPathSegmentReservedCharacter { character: char },
    /// A [`EmptyOutputPolicy::UseFallbackSlug`] value does not satisfy the
    /// configuration that produced the slug it replaces.
    ///
    /// Either choose a fallback the configuration could itself have produced,
    /// or say the value is exempt with
    /// [`EmptyOutputPolicy::UseVerbatimFallbackSlug`]. The remedy is named here
    /// and not in the message: the message is shared by every surface, and a
    /// caller outside the Rust API has no such name to type.
    FallbackViolatesConfig {
        /// Which rule of the generated grammar it broke.
        rule: GeneratedSlugRule,
    },
    /// The replacement delimiter is a character this configuration would also
    /// keep from the input, so the two could not be told apart.
    ///
    /// Choose one the filter removes, such as `-` or `_`. As with the fallback
    /// above, the remedy belongs to each surface, not to the shared message.
    AmbiguousReplacementDelimiter {
        /// The configured delimiter.
        delimiter: char,
        /// Which part of the configuration also claims it.
        conflict: DelimiterConflict,
    },
    /// An [`EmptyOutputPolicy`] fallback is empty, so it would replace an
    /// empty slug with another empty slug.
    EmptyFallbackSlug,
    /// The value fails the portable path segment contract.
    InvalidPortableSlug(PortableSlugRule),
    /// A supplied value does not satisfy the configured generation grammar.
    ValueViolatesConfig(GeneratedSlugRule),
}

/// A rule every slug [`slugify`] generates under a given [`SlugConfig`]
/// satisfies, and that a [`EmptyOutputPolicy::UseFallbackSlug`] value is held
/// to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GeneratedSlugRule {
    /// It has more Unicode scalar values than `max_slug_chars` allows.
    LengthLimit,
    /// NFC normalization is enabled but the value is not NFC.
    NotNfc,
    /// The selected target requires a nonempty segment.
    Empty,
    /// Portable generation cannot retain a trailing dot.
    TrailingDot,
    /// It begins or ends with the replacement delimiter.
    DelimiterAtEdge,
    /// It has two replacement delimiters in a row.
    RepeatedDelimiter,
    /// It contains a character the character set, attachment rule for
    /// combining marks, or dot policy would have filtered out.
    FilteredCharacter {
        /// The first such character.
        character: char,
    },
    /// Lowercasing is enabled and it contains a character lowercasing changes.
    NotLowercase {
        /// The first such character.
        character: char,
    },
}

/// The part of a [`SlugConfig`] that also claims its replacement delimiter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DelimiterConflict {
    /// The allowed character set keeps it from the input.
    KeptByCharacterSet,
    /// The dot handling policy preserves it from the input.
    PreservedByDotPolicy,
    /// Lowercasing is enabled and changes it, so it would be the one uncased
    /// character in an otherwise lowercased slug.
    ChangedByLowercasing,
}

/// Name a scalar in a one-line diagnostic. A combining mark would fuse with the
/// opening backtick, and whitespace or a control character is invisible or
/// breaks the line, so those are named by code point alone.
fn write_scalar(f: &mut fmt::Formatter<'_>, character: char) -> fmt::Result {
    if validation::is_combining_mark(character)
        || character.is_whitespace()
        || character.is_control()
    {
        write!(f, "U+{:04X}", character as u32)
    } else {
        write!(f, "`{character}` (U+{:04X})", character as u32)
    }
}

impl fmt::Display for GeneratedSlugRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotNfc => f.write_str("it is not in NFC"),
            Self::Empty => f.write_str("the target requires a nonempty segment"),
            Self::TrailingDot => f.write_str("it ends in a dot"),
            Self::LengthLimit => write!(f, "it is longer than the maximum slug length"),
            Self::DelimiterAtEdge => write!(
                f,
                "a generated slug never begins or ends with the replacement delimiter"
            ),
            Self::RepeatedDelimiter => write!(
                f,
                "a generated slug never repeats the replacement delimiter"
            ),
            Self::FilteredCharacter { character } => {
                write!(f, "it contains ")?;
                write_scalar(f, *character)?;
                write!(f, ", which this configuration would have filtered out")
            }
            Self::NotLowercase { character } => {
                write!(f, "lowercasing is enabled and ")?;
                write_scalar(f, *character)?;
                write!(f, " is not lowercase")
            }
        }
    }
}

impl fmt::Display for DelimiterConflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::KeptByCharacterSet => "the allowed character set keeps it from the input",
            Self::PreservedByDotPolicy => "the dot handling policy preserves it from the input",
            Self::ChangedByLowercasing => {
                "lowercasing changes it, so it would be the only uncased character in the slug"
            }
        })
    }
}

impl fmt::Display for SlugError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyTransliterationPattern => {
                write!(f, "transliteration patterns must not be empty")
            }
            Self::DuplicateTransliterationPattern => {
                write!(f, "transliteration patterns must be unique")
            }
            Self::EmptyPathSegment => write!(f, "path segment must not be empty"),
            Self::PathSegmentSeparator { character } => {
                write!(f, "path segment must not contain separator `{character}`")
            }
            Self::PathSegmentWhitespace { character } => {
                write!(
                    f,
                    "path segment must not contain whitespace U+{:04X}",
                    *character as u32
                )
            }
            Self::InvalidPortableSlug(rule) => {
                write!(
                    f,
                    "value must be a portable slug path segment ({})",
                    rule.name()
                )
            }
            Self::ValueViolatesConfig(rule) => {
                write!(f, "value does not satisfy this configuration: {rule}")
            }
            Self::EmptyFallbackSlug => write!(f, "fallback slug must not be empty"),
            Self::FallbackViolatesConfig { rule } => write!(
                f,
                "fallback slug does not satisfy this configuration: {rule}"
            ),
            Self::AmbiguousReplacementDelimiter {
                delimiter,
                conflict,
            } => {
                write!(f, "replacement delimiter ")?;
                write_scalar(f, *delimiter)?;
                write!(f, " is ambiguous: {conflict}")
            }
            Self::PathSegmentControlCharacter { character } => {
                write!(
                    f,
                    "path segment must not contain control character U+{:04X}",
                    *character as u32
                )
            }
            Self::PathSegmentDotValue => write!(f, "path segment must not be `.` or `..`"),
            Self::UrlPathSegmentReservedCharacter { character } => write!(
                f,
                "URL path segment must not contain reserved character `{character}`"
            ),
        }
    }
}

impl std::error::Error for SlugError {}

/// Generate a slug from a title or other text using the supplied rules.
///
/// The configuration and its fallback are checked first. The pipeline then
/// applies transliteration, normalization, casing, character and dot filtering,
/// delimiter trimming, truncation, empty-output handling and target validation.
pub fn slugify(input: &str, config: &SlugConfig) -> Result<SlugResult, SlugError> {
    validate_replacement_delimiter(config)?;
    validate_fallback(config)?;
    let transliterated = apply_transliteration(input, config.transliteration_policy)?;
    let normalized = normalize(transliterated, config.normalization);
    // Case mapping runs before the filter, not after it. Unicode case mapping
    // is not one scalar for one scalar — `U+0130` lowercases to `i` and a
    // combining dot — so lowercasing filtered output would put scalars in the
    // slug the character set never admitted.
    let cased = if config.lowercase_enabled {
        normalize(Cow::Owned(normalized.to_lowercase()), config.normalization)
    } else {
        normalized
    };
    let truncated = truncate(filter_chars(&cased, config), config);
    let slug = match (&config.empty_output_policy, truncated.is_empty()) {
        (
            EmptyOutputPolicy::UseFallbackSlug(fallback)
            | EmptyOutputPolicy::UseVerbatimFallbackSlug(fallback),
            true,
        ) => fallback.clone(),
        _ => truncated,
    };

    let changed_from_input = slug != input;
    let slug = match config.validation_policy {
        SlugValidationPolicy::Portable => GeneratedSlug::Portable(SlugValue::try_from(slug)?),
        policy => {
            validate_slug(&slug, policy)?;
            GeneratedSlug::Text(slug)
        }
    };
    Ok(SlugResult {
        changed_from_input,
        slug,
    })
}

fn normalize(value: Cow<'_, str>, policy: SlugNormalization) -> Cow<'_, str> {
    if policy == SlugNormalization::Nfc && !unicode_normalization::is_nfc(&value) {
        Cow::Owned(value.nfc().collect())
    } else {
        value
    }
}

/// Check an existing value against the configuration's grammar and validation target.
pub fn validate_generated_slug(value: &str, config: &SlugConfig) -> Result<(), SlugError> {
    validate_replacement_delimiter(config)?;
    validate_fallback(config)?;
    if let TransliterationPolicy::StaticReplacementMap(map) = config.transliteration_policy {
        validation::validate_transliteration_map(map)?;
    }
    validation::validate_generated_grammar(value, config)
        .map_err(SlugError::ValueViolatesConfig)?;
    validate_slug(value, config.validation_policy)
}

/// Check an existing `value` against one target surface.
///
/// Only the surface is checked; see [`SlugValidationPolicy`] for what each
/// policy covers. [`SlugValidationPolicy::None`] accepts every value. Every
/// other policy reports an empty value as [`SlugError::EmptyPathSegment`], so
/// generation that kept nothing is told apart from a value that breaks a rule.
pub fn validate_slug(value: &str, policy: SlugValidationPolicy) -> Result<(), SlugError> {
    match policy {
        SlugValidationPolicy::None => Ok(()),
        SlugValidationPolicy::LocalPathSegment => validate_local_path_segment(value),
        SlugValidationPolicy::UrlPathSegment => validate_url_path_segment(value),
        SlugValidationPolicy::Portable => match portable_slug_violation(value) {
            None => Ok(()),
            Some(PortableSlugRule::Empty) => Err(SlugError::EmptyPathSegment),
            Some(rule) => Err(SlugError::InvalidPortableSlug(rule)),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::validation::{keeps, validate_generated_grammar};
    use super::*;

    fn unicode_config() -> SlugConfig {
        SlugConfig {
            max_slug_bytes: None,
            normalization: SlugNormalization::None,
            allowed_character_set: AllowedCharacterSet::UnicodeAlphanumericCharacters,
            validation_policy: SlugValidationPolicy::None,
            ..SlugConfig::default()
        }
    }

    fn slug(input: &str, config: &SlugConfig) -> Result<String, SlugError> {
        slugify(input, config).map(|result| result.slug.into_string())
    }

    fn unicode_local_path_config() -> SlugConfig {
        SlugConfig {
            replacement_delimiter: '-',
            lowercase_enabled: true,
            max_slug_chars: None,
            allowed_character_set: AllowedCharacterSet::UnicodeAlphanumericCharacters,
            dot_handling_policy: DotHandlingPolicy::ReplaceAllDots,
            transliteration_policy: TransliterationPolicy::None,
            validation_policy: SlugValidationPolicy::LocalPathSegment,
            max_slug_bytes: None,
            normalization: SlugNormalization::None,
            empty_output_policy: EmptyOutputPolicy::KeepEmptySlug,
        }
    }

    fn url_path_segment_config() -> SlugConfig {
        SlugConfig {
            replacement_delimiter: '-',
            lowercase_enabled: true,
            max_slug_chars: None,
            allowed_character_set: AllowedCharacterSet::UnicodeLettersAndDecimalDigits,
            dot_handling_policy: DotHandlingPolicy::PreserveDotsBetweenDecimalDigits,
            transliteration_policy: TransliterationPolicy::None,
            validation_policy: SlugValidationPolicy::UrlPathSegment,
            max_slug_bytes: None,
            normalization: SlugNormalization::None,
            empty_output_policy: EmptyOutputPolicy::KeepEmptySlug,
        }
    }

    fn ascii_local_path_config_with_fallback() -> SlugConfig {
        SlugConfig {
            replacement_delimiter: '-',
            lowercase_enabled: true,
            max_slug_chars: None,
            allowed_character_set: AllowedCharacterSet::AsciiAlphanumericCharacters,
            dot_handling_policy: DotHandlingPolicy::ReplaceAllDots,
            transliteration_policy: TransliterationPolicy::None,
            validation_policy: SlugValidationPolicy::LocalPathSegment,
            max_slug_bytes: None,
            normalization: SlugNormalization::None,
            empty_output_policy: EmptyOutputPolicy::UseFallbackSlug("fallback".to_string()),
        }
    }

    #[test]
    fn default_config_is_minimal_and_keeps_empty() {
        let config = unicode_config();

        assert_eq!(
            slugify("", &config),
            Ok(SlugResult {
                slug: GeneratedSlug::Text(String::new()),
                changed_from_input: false,
            })
        );
        assert_eq!(slug("!!!", &config), Ok(String::new()));
    }

    #[test]
    fn unicode_local_path_segment_examples_pass_when_non_empty() {
        let config = unicode_local_path_config();

        assert_eq!(
            slug("現在的Nobody，未來的Somebody！", &config),
            Ok("現在的nobody-未來的somebody".to_string())
        );
        assert_eq!(
            slug("牙好，胃口就好，身体倍儿棒，吃嘛嘛香。", &config),
            Ok("牙好-胃口就好-身体倍儿棒-吃嘛嘛香".to_string())
        );
        assert_eq!(
            slug("お元気ですか？", &config),
            Ok("お元気ですか".to_string())
        );
        assert_eq!(
            slug("Ubuntu 16.04", &config),
            Ok("ubuntu-16-04".to_string())
        );
    }

    #[test]
    fn portable_validation_names_an_empty_slug_like_every_other_target() {
        assert_eq!(
            slug("!!!", &SlugConfig::portable()),
            Err(SlugError::EmptyPathSegment)
        );
        assert_eq!(
            validate_slug("", SlugValidationPolicy::Portable),
            Err(SlugError::EmptyPathSegment)
        );
        assert_eq!(
            validate_slug("con", SlugValidationPolicy::Portable),
            Err(SlugError::InvalidPortableSlug(
                PortableSlugRule::ReservedDeviceName
            ))
        );
    }

    #[test]
    fn local_path_segment_validation_rejects_empty_slug_after_keep_empty() {
        assert_eq!(
            slug("!!!", &unicode_local_path_config()),
            Err(SlugError::EmptyPathSegment)
        );
    }

    #[test]
    fn url_path_segment_examples_pass() {
        let config = url_path_segment_config();

        assert_eq!(
            slug("Ubuntu 16.04", &config),
            Ok("ubuntu-16.04".to_string())
        );
        assert_eq!(
            slug("T.U.S.F.G.E.3.0.8", &config),
            Ok("t-u-s-f-g-e-3.0.8".to_string())
        );
        assert_eq!(
            slug(".18 increased ! ", &config),
            Ok("18-increased".to_string())
        );
        assert_eq!(
            slug("お元気ですか？", &config),
            Ok("お元気ですか".to_string())
        );
    }

    #[test]
    fn ascii_local_path_segment_examples_pass_with_configured_fallback() {
        let config = ascii_local_path_config_with_fallback();

        assert_eq!(slug("Hello 世界", &config), Ok("hello".to_string()));
        assert_eq!(
            slug("Ubuntu 16.04", &config),
            Ok("ubuntu-16-04".to_string())
        );
        assert_eq!(slug("你好，世界", &config), Ok("fallback".to_string()));
    }

    #[test]
    fn preserve_all_dots_keeps_every_dot() {
        let config = SlugConfig {
            dot_handling_policy: DotHandlingPolicy::PreserveAllDots,
            ..unicode_config()
        };

        assert_eq!(slug("A.B..C", &config), Ok("a.b..c".to_string()));
    }

    #[test]
    fn ascii_character_set_removes_non_ascii_letters() {
        let config = SlugConfig {
            allowed_character_set: AllowedCharacterSet::AsciiAlphanumericCharacters,
            ..unicode_config()
        };

        assert_eq!(slug("Cafe 世界 42", &config), Ok("cafe-42".to_string()));
    }

    #[test]
    fn decimal_dots_require_digits_kept_by_the_character_set() {
        let config = SlugConfig {
            allowed_character_set: AllowedCharacterSet::AsciiAlphanumericCharacters,
            dot_handling_policy: DotHandlingPolicy::PreserveDotsBetweenDecimalDigits,
            ..unicode_config()
        };
        for (input, expected) in [
            ("١.2", "2"),
            ("1.٢", "1"),
            ("a١.2", "a-2"),
            ("1.٢b", "1-b"),
            ("1.2", "1.2"),
        ] {
            let actual = slug(input, &config).expect("valid configuration");
            assert_eq!(actual, expected, "{input}");
            validate_generated_grammar(&actual, &config).expect("generated grammar");
        }
        assert_eq!(
            slug(
                "١.2",
                &SlugConfig {
                    dot_handling_policy: DotHandlingPolicy::PreserveAllDots,
                    ..config
                }
            ),
            Ok(".2".to_string())
        );
    }

    #[test]
    fn unicode_letters_decimal_digits_excludes_letter_numbers() {
        let config = SlugConfig {
            allowed_character_set: AllowedCharacterSet::UnicodeLettersAndDecimalDigits,
            ..unicode_config()
        };

        assert_eq!(slug("Chapter \u{2163}", &config), Ok("chapter".to_string()));
    }

    #[test]
    fn unicode_alphanumeric_keeps_letter_numbers() {
        let config = SlugConfig {
            allowed_character_set: AllowedCharacterSet::UnicodeAlphanumericCharacters,
            ..unicode_config()
        };

        assert_eq!(
            slug("Chapter \u{2163}", &config),
            Ok("chapter-\u{2173}".to_string())
        );
    }

    #[test]
    fn static_transliteration_runs_before_filtering() {
        static MAP: &[(&str, &str)] = &[("Æ", "AE"), ("東京", "Tokyo")];
        let config = SlugConfig {
            allowed_character_set: AllowedCharacterSet::AsciiAlphanumericCharacters,
            transliteration_policy: TransliterationPolicy::StaticReplacementMap(MAP),
            ..unicode_config()
        };

        assert_eq!(slug("Æther 東京", &config), Ok("aether-tokyo".to_string()));
    }

    #[test]
    fn transliteration_prefers_the_longest_match() {
        static MAP: &[(&str, &str)] = &[("a", "1"), ("ab", "8"), ("abc", "9")];
        static REVERSED: &[(&str, &str)] = &[("abc", "9"), ("ab", "8"), ("a", "1")];

        for map in [MAP, REVERSED] {
            let config = SlugConfig {
                transliteration_policy: TransliterationPolicy::StaticReplacementMap(map),
                ..unicode_config()
            };
            // Unique overlapping patterns retain their longest-match result
            // regardless of slice order.
            for (input, expected) in [
                ("abc", "9"),
                ("abx", "8x"),
                ("ax", "1x"),
                ("界abc終", "界9終"),
                ("界x終", "界x終"),
                ("", ""),
            ] {
                assert_eq!(slug(input, &config), Ok(expected.to_string()));
            }
        }
    }

    #[test]
    fn duplicate_transliteration_patterns_are_rejected_before_input() {
        static SAME: &[(&str, &str)] = &[("ab", "x"), ("other", "z"), ("ab", "x")];
        static SAME_REORDERED: &[(&str, &str)] = &[("other", "z"), ("ab", "x"), ("ab", "x")];
        static CONFLICT: &[(&str, &str)] = &[("ab", "x"), ("ab", "y")];
        static CONFLICT_REVERSED: &[(&str, &str)] = &[("ab", "y"), ("ab", "x")];
        for map in [SAME, SAME_REORDERED, CONFLICT, CONFLICT_REVERSED] {
            let config = SlugConfig {
                transliteration_policy: TransliterationPolicy::StaticReplacementMap(map),
                ..unicode_config()
            };
            for input in ["", "ordinary", "ab"] {
                assert_eq!(
                    slugify(input, &config),
                    Err(SlugError::DuplicateTransliterationPattern)
                );
            }
        }
        assert_eq!(
            SlugError::DuplicateTransliterationPattern.to_string(),
            "transliteration patterns must be unique"
        );
    }

    #[test]
    fn empty_transliteration_patterns_take_precedence_over_repetitions() {
        static EMPTY_FIRST: &[(&str, &str)] = &[("", "z"), ("ab", "x"), ("ab", "y")];
        static EMPTY_LAST: &[(&str, &str)] = &[("ab", "y"), ("ab", "x"), ("", "z")];
        static EMPTY_REPEATED: &[(&str, &str)] = &[("", "x"), ("", "y")];
        for map in [EMPTY_FIRST, EMPTY_LAST, EMPTY_REPEATED] {
            let config = SlugConfig {
                transliteration_policy: TransliterationPolicy::StaticReplacementMap(map),
                ..unicode_config()
            };
            for input in ["", "ordinary", "ab"] {
                assert_eq!(
                    slugify(input, &config),
                    Err(SlugError::EmptyTransliterationPattern)
                );
            }
        }
    }

    #[test]
    fn empty_transliteration_pattern_is_rejected() {
        static MAP: &[(&str, &str)] = &[("", "x")];
        let config = SlugConfig {
            transliteration_policy: TransliterationPolicy::StaticReplacementMap(MAP),
            ..unicode_config()
        };

        assert_eq!(
            slugify("anything", &config),
            Err(SlugError::EmptyTransliterationPattern)
        );
    }

    #[test]
    fn max_slug_chars_runs_after_lowercase_and_can_trigger_fallback() {
        let lower_before_max = SlugConfig {
            max_slug_chars: Some(1),
            ..unicode_config()
        };
        assert_eq!(slug("\u{0130}", &lower_before_max), Ok("i".to_string()));

        // A zero-character budget cannot hold a fallback either: the budget is
        // the configuration's, and the fallback stands in for what it would
        // have produced.
        let fallback_after_max = SlugConfig {
            max_slug_chars: Some(0),
            empty_output_policy: EmptyOutputPolicy::UseFallbackSlug("fallback".to_string()),
            ..unicode_config()
        };
        assert_eq!(
            slug("abc", &fallback_after_max),
            Err(SlugError::FallbackViolatesConfig {
                rule: GeneratedSlugRule::LengthLimit
            })
        );
        let verbatim_after_max = SlugConfig {
            empty_output_policy: EmptyOutputPolicy::UseVerbatimFallbackSlug("fallback".to_string()),
            ..fallback_after_max
        };
        assert_eq!(slug("abc", &verbatim_after_max), Ok("fallback".to_string()));
    }

    #[test]
    fn every_scalar_in_a_slug_is_one_the_character_set_admits() {
        // `İ` lowercases to `i` plus a combining dot. Lowercasing after the
        // filter let that dot into the slug even though the character set would
        // not have kept it, so `allowed_character_set` stopped describing the
        // output. Now the mapping happens first and the dot is a filtered run
        // like any other.
        let config = unicode_config();
        let slugged = slug("\u{0130}stanbul", &config).expect("a slug");
        assert_eq!(slugged, "i-stanbul");
        for scalar in slugged.chars() {
            assert!(
                keeps(scalar, true, config.allowed_character_set)
                    || scalar == config.replacement_delimiter,
                "U+{:04X} is in the slug but not in its alphabet",
                scalar as u32
            );
        }

        // ASCII-only sees the same expansion and keeps neither half of it.
        let ascii = SlugConfig {
            allowed_character_set: AllowedCharacterSet::AsciiAlphanumericCharacters,
            ..unicode_config()
        };
        for scalar in slug("\u{0130}stanbul", &ascii).expect("a slug").chars() {
            assert!(scalar.is_ascii_alphanumeric() || scalar == '-');
        }
    }

    #[test]
    fn a_delimiter_the_filter_would_keep_is_refused_before_any_input_is_read() {
        // With `a` as the delimiter these two inputs both used to produce
        // `lphabet`: the run boundary was skipped because the output already
        // ended in `a`, and the trim then ate real letters. Different inputs,
        // one slug.
        let ambiguous = SlugConfig {
            replacement_delimiter: 'a',
            ..unicode_config()
        };
        for input in ["alpha beta", "lpha beta"] {
            assert!(matches!(
                slugify(input, &ambiguous),
                Err(SlugError::AmbiguousReplacementDelimiter { delimiter: 'a', .. })
            ));
        }

        // A dot policy that preserves dots claims `.` the same way.
        assert!(matches!(
            slugify(
                "a.b c",
                &SlugConfig {
                    replacement_delimiter: '.',
                    dot_handling_policy: DotHandlingPolicy::PreserveAllDots,
                    ..unicode_config()
                }
            ),
            Err(SlugError::AmbiguousReplacementDelimiter { delimiter: '.', .. })
        ));
        // ...and is fine when the policy replaces them.
        assert_eq!(
            slug(
                "a.b c",
                &SlugConfig {
                    replacement_delimiter: '.',
                    dot_handling_policy: DotHandlingPolicy::ReplaceAllDots,
                    ..unicode_config()
                }
            ),
            Ok("a.b.c".to_string())
        );

        // A delimiter lowercasing would change cannot be the one uncased
        // character in a lowercased slug. Under ASCII-only, `Ä` gets past the
        // character-set rule and is caught by this one.
        assert_eq!(
            slugify(
                "a b",
                &SlugConfig {
                    replacement_delimiter: 'Ä',
                    allowed_character_set: AllowedCharacterSet::AsciiAlphanumericCharacters,
                    lowercase_enabled: true,
                    ..unicode_config()
                }
            ),
            Err(SlugError::AmbiguousReplacementDelimiter {
                delimiter: 'Ä',
                conflict: DelimiterConflict::ChangedByLowercasing,
            })
        );
        // The same delimiter is fine when nothing is being lowercased.
        assert_eq!(
            slug(
                "a b",
                &SlugConfig {
                    replacement_delimiter: 'Ä',
                    allowed_character_set: AllowedCharacterSet::AsciiAlphanumericCharacters,
                    lowercase_enabled: false,
                    ..unicode_config()
                }
            ),
            Ok("aÄb".to_string())
        );

        // The ordinary delimiters stay ordinary.
        for delimiter in ['-', '_', '~'] {
            assert!(
                slugify(
                    "hello world",
                    &SlugConfig {
                        replacement_delimiter: delimiter,
                        ..unicode_config()
                    }
                )
                .is_ok(),
                "`{delimiter}` must remain usable"
            );
        }
    }

    #[test]
    fn decimal_dot_truncation_always_satisfies_fallback_grammar() {
        for input in [
            "Ubuntu 16.04",
            "Release 2024.10 notes",
            "版本 １２.３４ xyz",
        ] {
            for limit in 1..=input.chars().count() {
                let mut config = SlugConfig {
                    max_slug_chars: Some(limit),
                    dot_handling_policy: DotHandlingPolicy::PreserveDotsBetweenDecimalDigits,
                    ..unicode_config()
                };
                let generated = slug(input, &config).unwrap();
                assert!(!generated.ends_with('.'), "{input} at {limit}");
                if !generated.is_empty() {
                    config.empty_output_policy =
                        EmptyOutputPolicy::UseFallbackSlug(generated.clone());
                    assert_eq!(slug("!!!", &config).unwrap(), generated);
                }
            }
        }
        for (input, limit, expected) in [
            ("Ubuntu 16.04", 10, "ubuntu-16"),
            ("Release 2024.10 notes", 13, "release-2024"),
        ] {
            let config = SlugConfig {
                max_slug_chars: Some(limit),
                dot_handling_policy: DotHandlingPolicy::PreserveDotsBetweenDecimalDigits,
                ..unicode_config()
            };
            assert_eq!(slug(input, &config).unwrap(), expected);
        }
        let config = SlugConfig {
            max_slug_chars: Some(2),
            dot_handling_policy: DotHandlingPolicy::PreserveAllDots,
            ..unicode_config()
        };
        assert_eq!(slug("a.b", &config).unwrap(), "a.");
    }

    #[test]
    fn generated_fallback_rejects_repeated_delimiters_but_verbatim_keeps_them() {
        let mut config = SlugConfig {
            empty_output_policy: EmptyOutputPolicy::UseFallbackSlug("a--b".into()),
            ..unicode_config()
        };
        assert_eq!(
            slug("!!!", &config),
            Err(SlugError::FallbackViolatesConfig {
                rule: GeneratedSlugRule::RepeatedDelimiter,
            })
        );
        config.empty_output_policy = EmptyOutputPolicy::UseVerbatimFallbackSlug("a--b".into());
        assert_eq!(slug("!!!", &config).unwrap(), "a--b");
        config.empty_output_policy = EmptyOutputPolicy::UseFallbackSlug("a-b".into());
        assert_eq!(slug("!!!", &config).unwrap(), "a-b");
    }

    #[test]
    fn truncation_strips_trailing_delimiter_the_cut_exposes() {
        let config = SlugConfig {
            max_slug_chars: Some(6),
            ..unicode_config()
        };
        // "hello-world" cut to 6 chars is "hello-"; the exposed delimiter is dropped.
        assert_eq!(slug("hello world", &config), Ok("hello".to_string()));

        // A cut that lands mid-word keeps the partial word unchanged.
        let mid_word = SlugConfig {
            max_slug_chars: Some(4),
            ..unicode_config()
        };
        assert_eq!(slug("hello world", &mid_word), Ok("hell".to_string()));

        // A cut landing right after a delimiter drops it, leaving the leading token.
        let after_delimiter = SlugConfig {
            max_slug_chars: Some(2),
            ..unicode_config()
        };
        assert_eq!(slug("a bb cc", &after_delimiter), Ok("a".to_string()));
    }

    #[test]
    fn validation_runs_after_fallback() {
        let valid_fallback = ascii_local_path_config_with_fallback();
        assert_eq!(slug("你好", &valid_fallback), Ok("fallback".to_string()));

        // A verbatim fallback is judged only by the target surface, so this is
        // where surface validation is the thing that catches it.
        let invalid_fallback = SlugConfig {
            empty_output_policy: EmptyOutputPolicy::UseVerbatimFallbackSlug(
                "bad/fallback".to_string(),
            ),
            validation_policy: SlugValidationPolicy::LocalPathSegment,
            ..unicode_config()
        };
        assert_eq!(
            slug("!!!", &invalid_fallback),
            Err(SlugError::PathSegmentSeparator { character: '/' })
        );
    }

    #[test]
    fn a_fallback_must_satisfy_the_configuration_it_stands_in_for() {
        // The case the report names: an ASCII-only, length-capped configuration
        // used to accept any fallback at all and still report it as validated.
        let ascii_capped = |fallback: &str| SlugConfig {
            allowed_character_set: AllowedCharacterSet::AsciiAlphanumericCharacters,
            max_slug_chars: Some(8),
            empty_output_policy: EmptyOutputPolicy::UseFallbackSlug(fallback.to_string()),
            ..unicode_config()
        };
        for (fallback, expected) in [
            (
                "Ünïcode",
                GeneratedSlugRule::FilteredCharacter { character: 'Ü' },
            ),
            ("MixedCase", GeneratedSlugRule::LengthLimit),
            ("waytoolongfallback", GeneratedSlugRule::LengthLimit),
            ("-leading", GeneratedSlugRule::DelimiterAtEdge),
        ] {
            assert_eq!(
                slug("!!!", &ascii_capped(fallback)),
                Err(SlugError::FallbackViolatesConfig { rule: expected }),
                "fallback {fallback:?}"
            );
        }
        // One the configuration could itself have produced is fine.
        assert_eq!(
            slug("!!!", &ascii_capped("untitled")),
            Ok("untitled".to_string())
        );

        // And a caller who must match something already stored says so.
        assert_eq!(
            slug(
                "!!!",
                &SlugConfig {
                    allowed_character_set: AllowedCharacterSet::AsciiAlphanumericCharacters,
                    max_slug_chars: Some(8),
                    empty_output_policy: EmptyOutputPolicy::UseVerbatimFallbackSlug(
                        "Legacy Ünïcode Name".to_string()
                    ),
                    ..unicode_config()
                }
            ),
            Ok("Legacy Ünïcode Name".to_string())
        );
    }

    #[test]
    fn a_broken_fallback_is_refused_for_input_that_never_needs_it() {
        let config = |policy| SlugConfig {
            validation_policy: SlugValidationPolicy::LocalPathSegment,
            empty_output_policy: policy,
            ..unicode_config()
        };
        for (policy, expected) in [
            (
                EmptyOutputPolicy::UseFallbackSlug("Bad".into()),
                SlugError::FallbackViolatesConfig {
                    rule: GeneratedSlugRule::NotLowercase { character: 'B' },
                },
            ),
            (
                EmptyOutputPolicy::UseVerbatimFallbackSlug("bad/fallback".into()),
                SlugError::PathSegmentSeparator { character: '/' },
            ),
            (
                EmptyOutputPolicy::UseFallbackSlug(String::new()),
                SlugError::EmptyFallbackSlug,
            ),
            (
                EmptyOutputPolicy::UseVerbatimFallbackSlug(String::new()),
                SlugError::EmptyFallbackSlug,
            ),
        ] {
            for input in ["hello", "!!!", ""] {
                assert_eq!(
                    slugify(input, &config(policy.clone())),
                    Err(expected.clone()),
                    "{input:?}"
                );
            }
        }
        assert_eq!(
            SlugError::EmptyFallbackSlug.to_string(),
            "fallback slug must not be empty"
        );
    }

    #[test]
    fn no_validation_accepts_raw_unsafe_value() {
        assert_eq!(validate_slug("", SlugValidationPolicy::None), Ok(()));
        assert_eq!(validate_slug("../x", SlugValidationPolicy::None), Ok(()));
    }

    #[test]
    fn ambiguous_delimiter_diagnostics_name_the_code_point() {
        let marks = SlugConfig {
            allowed_character_set: AllowedCharacterSet::UnicodeLettersMarksAndDecimalDigits,
            ..unicode_config()
        };
        for (delimiter, named) in [
            ('\u{301}', "replacement delimiter U+0301 is ambiguous"),
            (
                '\u{3164}',
                "replacement delimiter `\u{3164}` (U+3164) is ambiguous",
            ),
            ('a', "replacement delimiter `a` (U+0061) is ambiguous"),
        ] {
            let error = slugify(
                "a b",
                &SlugConfig {
                    replacement_delimiter: delimiter,
                    ..marks.clone()
                },
            )
            .expect_err("the character set keeps this delimiter");
            assert!(
                matches!(error, SlugError::AmbiguousReplacementDelimiter { .. }),
                "{error:?}"
            );
            assert!(error.to_string().starts_with(named), "{error}");
        }
    }

    #[test]
    fn whitespace_diagnostics_identify_invisible_characters_without_line_breaks() {
        for character in [' ', '\t', '\n', '\r', '\u{a0}', '\u{2003}'] {
            let error = validate_slug(
                &format!("a{character}b"),
                SlugValidationPolicy::LocalPathSegment,
            )
            .expect_err("whitespace is forbidden");
            let message = error.to_string();
            assert!(message.contains(&format!("U+{:04X}", character as u32)));
            assert!(!message.contains(['\n', '\r', '\t']));
        }
    }

    #[test]
    fn local_path_segment_validation_rejects_unsafe_values() {
        assert_eq!(
            validate_slug("", SlugValidationPolicy::LocalPathSegment),
            Err(SlugError::EmptyPathSegment)
        );
        assert_eq!(
            validate_slug("a/b", SlugValidationPolicy::LocalPathSegment),
            Err(SlugError::PathSegmentSeparator { character: '/' })
        );
        assert_eq!(
            validate_slug("a\\b", SlugValidationPolicy::LocalPathSegment),
            Err(SlugError::PathSegmentSeparator { character: '\\' })
        );
        assert_eq!(
            validate_slug("a b", SlugValidationPolicy::LocalPathSegment),
            Err(SlugError::PathSegmentWhitespace { character: ' ' })
        );
        assert_eq!(
            validate_slug("a\u{0007}b", SlugValidationPolicy::LocalPathSegment),
            Err(SlugError::PathSegmentControlCharacter {
                character: '\u{0007}'
            })
        );
        assert_eq!(
            validate_slug(".", SlugValidationPolicy::LocalPathSegment),
            Err(SlugError::PathSegmentDotValue)
        );
        assert_eq!(
            validate_slug("..", SlugValidationPolicy::LocalPathSegment),
            Err(SlugError::PathSegmentDotValue)
        );
    }

    #[test]
    fn url_path_segment_validation_rejects_url_delimiters_and_raw_percent() {
        assert_eq!(
            validate_slug("a?b", SlugValidationPolicy::UrlPathSegment),
            Err(SlugError::UrlPathSegmentReservedCharacter { character: '?' })
        );
        assert_eq!(
            validate_slug("a#b", SlugValidationPolicy::UrlPathSegment),
            Err(SlugError::UrlPathSegmentReservedCharacter { character: '#' })
        );
        assert_eq!(
            validate_slug("a%b", SlugValidationPolicy::UrlPathSegment),
            Err(SlugError::UrlPathSegmentReservedCharacter { character: '%' })
        );
        assert_eq!(
            validate_slug("a/b", SlugValidationPolicy::UrlPathSegment),
            Err(SlugError::PathSegmentSeparator { character: '/' })
        );
        assert_eq!(
            validate_slug("safe-現在-16.04", SlugValidationPolicy::UrlPathSegment),
            Ok(())
        );
    }

    fn marks_config() -> SlugConfig {
        SlugConfig {
            allowed_character_set: AllowedCharacterSet::UnicodeLettersMarksAndDecimalDigits,
            ..unicode_config()
        }
    }

    #[test]
    fn only_the_marks_set_keeps_words_written_with_combining_marks_whole() {
        let alphanumeric = unicode_config();
        let letters_digits = SlugConfig {
            allowed_character_set: AllowedCharacterSet::UnicodeLettersAndDecimalDigits,
            ..unicode_config()
        };
        let marks = marks_config();
        // Thai and Lao tone marks, a Devanagari virama, a Tamil pulli: none of
        // them carries the `Alphabetic` property, so only the marks set keeps them.
        for (input, alphanumeric_slug, letters_digits_slug) in [
            ("ไม่ใช่", "ไม-ใช", "ไม-ใช"),
            ("ກ່ອນ", "ກ-ອນ", "ກ-ອນ"),
            ("नमस्ते", "नमस-ते", "नमस-त"),
            ("தமிழ்", "தமிழ", "தம-ழ"),
        ] {
            assert_eq!(
                slug(input, &alphanumeric),
                Ok(alphanumeric_slug.to_string())
            );
            assert_eq!(
                slug(input, &letters_digits),
                Ok(letters_digits_slug.to_string())
            );
            assert_eq!(slug(input, &marks), Ok(input.to_string()));
        }
        assert_eq!(slug("नमस्ते दुनिया", &marks), Ok("नमस्ते-दुनिया".to_string()));
        // A decomposed accent completes its letter instead of splitting it.
        assert_eq!(
            slug("Cafe\u{301} Noir", &marks),
            Ok("cafe\u{301}-noir".to_string())
        );
        // The set admits the combining dot `İ` lowercases to, so it stays.
        assert_eq!(
            slug("\u{0130}stanbul", &marks),
            Ok("i\u{307}stanbul".to_string())
        );
    }

    #[test]
    fn a_mark_with_nothing_kept_before_it_is_filtered() {
        let marks = marks_config();
        assert_eq!(slug("\u{301}abc", &marks), Ok("abc".to_string()));
        assert_eq!(slug("a \u{301}b", &marks), Ok("a-b".to_string()));
        assert_eq!(slug("\u{E48}\u{E48}", &marks), Ok(String::new()));
        let dots = SlugConfig {
            dot_handling_policy: DotHandlingPolicy::PreserveAllDots,
            ..marks_config()
        };
        assert_eq!(slug("1.\u{301}2", &dots), Ok("1.-2".to_string()));
    }

    #[test]
    fn truncation_never_leaves_a_character_without_its_marks() {
        let cut = |max| SlugConfig {
            max_slug_chars: Some(max),
            ..marks_config()
        };
        // ไ ม ่ ใ ช ่: a cut after `ม` would drop its tone mark and spell a
        // different word, so the whole character goes.
        assert_eq!(slug("ไม่ใช่", &cut(2)), Ok("ไ".to_string()));
        assert_eq!(slug("ไม่ใช่", &cut(3)), Ok("ไม่".to_string()));
        assert_eq!(slug("ไม่ใช่", &cut(1)), Ok("ไ".to_string()));
        assert_eq!(slug("\u{E44}\u{E21}\u{E48}", &cut(0)), Ok(String::new()));

        // The default set keeps Devanagari vowel signs, so it gets the same
        // protection: न म स - त े cut to five is not `नमस-त`.
        let default_cut = SlugConfig {
            max_slug_chars: Some(5),
            ..unicode_config()
        };
        assert_eq!(slug("नमस्ते", &default_cut), Ok("नमस".to_string()));
    }

    #[test]
    fn the_marks_set_refuses_a_mark_as_its_delimiter() {
        let config = SlugConfig {
            replacement_delimiter: '\u{301}',
            ..marks_config()
        };
        assert_eq!(
            slugify("a b", &config),
            Err(SlugError::AmbiguousReplacementDelimiter {
                delimiter: '\u{301}',
                conflict: DelimiterConflict::KeptByCharacterSet,
            })
        );
    }

    #[test]
    fn a_fallback_under_the_marks_set_follows_the_same_attachment_rule() {
        let fallback = |value: &str| SlugConfig {
            empty_output_policy: EmptyOutputPolicy::UseFallbackSlug(value.to_string()),
            ..marks_config()
        };
        assert_eq!(slug("!!!", &fallback("ไม่-ใช่")), Ok("ไม่-ใช่".to_string()));
        for orphaned in ["\u{301}a", "a-\u{301}b"] {
            assert_eq!(
                slug("!!!", &fallback(orphaned)),
                Err(SlugError::FallbackViolatesConfig {
                    rule: GeneratedSlugRule::FilteredCharacter {
                        character: '\u{301}'
                    },
                }),
                "{orphaned:?}"
            );
        }
    }

    #[test]
    fn rule_messages_name_no_rust_symbol_and_stay_on_one_line() {
        for (error, expected) in [
            (
                SlugError::FallbackViolatesConfig {
                    rule: GeneratedSlugRule::LengthLimit,
                },
                "fallback slug does not satisfy this configuration: it is longer than the maximum slug length",
            ),
            (
                SlugError::FallbackViolatesConfig {
                    rule: GeneratedSlugRule::FilteredCharacter {
                        character: '\u{dc}',
                    },
                },
                "fallback slug does not satisfy this configuration: it contains `\u{dc}` (U+00DC), which this configuration would have filtered out",
            ),
            (
                SlugError::FallbackViolatesConfig {
                    rule: GeneratedSlugRule::FilteredCharacter { character: '\n' },
                },
                "fallback slug does not satisfy this configuration: it contains U+000A, which this configuration would have filtered out",
            ),
            (
                SlugError::FallbackViolatesConfig {
                    rule: GeneratedSlugRule::NotLowercase { character: 'B' },
                },
                "fallback slug does not satisfy this configuration: lowercasing is enabled and `B` (U+0042) is not lowercase",
            ),
            (
                SlugError::AmbiguousReplacementDelimiter {
                    delimiter: '.',
                    conflict: DelimiterConflict::PreservedByDotPolicy,
                },
                "replacement delimiter `.` (U+002E) is ambiguous: the dot handling policy preserves it from the input",
            ),
        ] {
            assert_eq!(error.to_string(), expected);
        }
        // A fallback with a space reports the space by code point.
        assert_eq!(
            slug(
                "!!!",
                &SlugConfig {
                    empty_output_policy: EmptyOutputPolicy::UseFallbackSlug("a b".into()),
                    ..unicode_config()
                }
            ),
            Err(SlugError::FallbackViolatesConfig {
                rule: GeneratedSlugRule::FilteredCharacter { character: ' ' },
            })
        );
    }
}
