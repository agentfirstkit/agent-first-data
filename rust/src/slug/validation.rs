//! Shared character, fallback and path policies for generated and supplied slugs.
use super::{
    AllowedCharacterSet, DelimiterConflict, DotHandlingPolicy, EmptyOutputPolicy,
    GeneratedSlugRule, SlugConfig, SlugError, SlugNormalization, SlugValidationPolicy,
};
use crate::slug_value::{SlugCharacter, slug_character};
use std::collections::BTreeSet;
use unicode_general_category::{GeneralCategory, get_general_category};

/// Check the configured fallback before any input is read.
pub(super) fn validate_fallback(config: &SlugConfig) -> Result<(), SlugError> {
    let (fallback, generated) = match &config.empty_output_policy {
        EmptyOutputPolicy::KeepEmptySlug => return Ok(()),
        EmptyOutputPolicy::UseFallbackSlug(fallback) => (fallback, true),
        EmptyOutputPolicy::UseVerbatimFallbackSlug(fallback) => (fallback, false),
    };
    if fallback.is_empty() {
        return Err(SlugError::EmptyFallbackSlug);
    }
    if generated || config.validation_policy == SlugValidationPolicy::Portable {
        validate_generated_grammar(fallback, config)
            .map_err(|rule| SlugError::FallbackViolatesConfig { rule })?;
    }
    super::validate_slug(fallback, config.validation_policy)
}

/// Hold a value to the grammar the pipeline would have produced.
///
/// This reads `value` the way [`super::pipeline::filter_chars`] writes its
/// output, through the same [`keeps`] and [`preserves_dot`], so the two cannot
/// drift apart without the generated-grammar test noticing.
pub(super) fn validate_generated_grammar(
    value: &str,
    config: &SlugConfig,
) -> Result<(), GeneratedSlugRule> {
    if config
        .max_slug_chars
        .is_some_and(|max| value.chars().count() > max)
        || config.max_slug_bytes.is_some_and(|max| value.len() > max)
    {
        return Err(GeneratedSlugRule::LengthLimit);
    }
    if config.normalization == SlugNormalization::Nfc && !unicode_normalization::is_nfc(value) {
        return Err(GeneratedSlugRule::NotNfc);
    }
    if config.validation_policy == SlugValidationPolicy::Portable && value.ends_with('.') {
        return Err(GeneratedSlugRule::TrailingDot);
    }
    if value.is_empty() && config.validation_policy != SlugValidationPolicy::None {
        return Err(GeneratedSlugRule::Empty);
    }
    if value.starts_with(config.replacement_delimiter)
        || value.ends_with(config.replacement_delimiter)
    {
        return Err(GeneratedSlugRule::DelimiterAtEdge);
    }
    let mut previous: Option<char> = None;
    let mut previous_kept = false;
    let mut chars = value.chars().peekable();
    while let Some(scalar) = chars.next() {
        if scalar == config.replacement_delimiter && previous == Some(scalar) {
            return Err(GeneratedSlugRule::RepeatedDelimiter);
        }
        let kept = keeps(scalar, previous_kept, config.allowed_character_set);
        let ok = kept
            || scalar == config.replacement_delimiter
            || preserves_punctuation(scalar, config)
            || (scalar == '.'
                && preserves_dot(
                    previous.filter(|_| previous_kept),
                    chars.peek().copied(),
                    config,
                ));
        if !ok {
            return Err(GeneratedSlugRule::FilteredCharacter { character: scalar });
        }
        if config.lowercase_enabled && scalar.to_lowercase().next() != Some(scalar) {
            return Err(GeneratedSlugRule::NotLowercase { character: scalar });
        }
        previous = Some(scalar);
        previous_kept = kept;
    }
    Ok(())
}

/// Refuse a delimiter this configuration would also keep from the input.
///
/// The delimiter plays three parts at once: a character a caller may type, the
/// marker for a run of filtered characters, and the sentinel trimmed off both
/// ends. Those only stay distinct while the delimiter is one the filter would
/// never keep. With `a` as the delimiter, `alpha beta` and `lpha beta` would
/// both come out `lphabet` — the boundary is not inserted because the output
/// already ends in `a`, and the trim then eats real letters off real words.
/// Two different inputs, one slug, and characters the caller wrote silently
/// gone. So the invariant is checked before any input is read.
pub(super) fn validate_replacement_delimiter(config: &SlugConfig) -> Result<(), SlugError> {
    let delimiter = config.replacement_delimiter;
    let conflict = if keeps(delimiter, true, config.allowed_character_set) {
        Some(DelimiterConflict::KeptByCharacterSet)
    } else if delimiter == '.' && config.dot_handling_policy != DotHandlingPolicy::ReplaceAllDots {
        Some(DelimiterConflict::PreservedByDotPolicy)
    } else if config.lowercase_enabled && delimiter.to_lowercase().next() != Some(delimiter) {
        // Lowercasing runs before the delimiter is inserted, so an uppercase
        // delimiter would be the one uppercase character in an otherwise
        // lowercased slug.
        Some(DelimiterConflict::ChangedByLowercasing)
    } else {
        None
    };
    match conflict {
        Some(conflict) => Err(SlugError::AmbiguousReplacementDelimiter {
            delimiter,
            conflict,
        }),
        None => Ok(()),
    }
}

/// Whether a `.` survives filtering.
///
/// `kept_previous` is the character before the dot when the character set kept
/// it, and `None` otherwise. Under
/// [`DotHandlingPolicy::PreserveDotsBetweenDecimalDigits`] both neighbours must
/// be decimal digits the character set keeps: a digit the filter removes is
/// not there to be between. The next character is judged as standing alone,
/// which a decimal digit always does.
pub(super) fn preserves_dot(
    kept_previous: Option<char>,
    next: Option<char>,
    config: &SlugConfig,
) -> bool {
    match config.dot_handling_policy {
        DotHandlingPolicy::ReplaceAllDots => false,
        DotHandlingPolicy::PreserveAllDots => true,
        DotHandlingPolicy::PreserveDotsBetweenDecimalDigits => {
            matches!(
                (kept_previous, next),
                (Some(previous), Some(next))
                    if is_decimal_digit(previous, config.allowed_character_set)
                        && is_decimal_digit(next, config.allowed_character_set)
                        && keeps(next, false, config.allowed_character_set)
            )
        }
    }
}

fn is_decimal_digit(ch: char, set: AllowedCharacterSet) -> bool {
    if set == AllowedCharacterSet::Portable {
        matches!(slug_character(ch), Some(SlugCharacter::Digit))
    } else {
        is_unicode_decimal_digit(ch)
    }
}

pub(super) fn preserves_punctuation(ch: char, config: &SlugConfig) -> bool {
    config.allowed_character_set == AllowedCharacterSet::Portable
        && ch != config.replacement_delimiter
        && matches!(ch, '-' | '_')
}

/// Whether the character set keeps `ch`, given whether the character before it
/// was kept. Only a combining mark depends on that context: it is kept where it
/// completes a kept character and filtered where it would stand alone.
pub(super) fn keeps(
    ch: char,
    previous_kept: bool,
    allowed_character_set: AllowedCharacterSet,
) -> bool {
    match allowed_character_set {
        AllowedCharacterSet::Portable => match slug_character(ch) {
            Some(SlugCharacter::Letter | SlugCharacter::Digit) => true,
            Some(SlugCharacter::Mark) => previous_kept,
            None => false,
        },
        AllowedCharacterSet::UnicodeAlphanumericCharacters => ch.is_alphanumeric(),
        AllowedCharacterSet::AsciiAlphanumericCharacters => ch.is_ascii_alphanumeric(),
        AllowedCharacterSet::UnicodeLettersAndDecimalDigits => {
            is_unicode_letter(ch) || is_unicode_decimal_digit(ch)
        }
        AllowedCharacterSet::UnicodeLettersMarksAndDecimalDigits => {
            is_unicode_letter(ch)
                || is_unicode_decimal_digit(ch)
                || (previous_kept && is_combining_mark(ch))
        }
    }
}

pub(super) fn is_combining_mark(ch: char) -> bool {
    !ch.is_ascii()
        && matches!(
            get_general_category(ch),
            GeneralCategory::NonspacingMark
                | GeneralCategory::SpacingMark
                | GeneralCategory::EnclosingMark
        )
}

fn is_unicode_letter(ch: char) -> bool {
    if ch.is_ascii() {
        return ch.is_ascii_alphabetic();
    }
    matches!(
        get_general_category(ch),
        GeneralCategory::UppercaseLetter
            | GeneralCategory::LowercaseLetter
            | GeneralCategory::TitlecaseLetter
            | GeneralCategory::ModifierLetter
            | GeneralCategory::OtherLetter
    )
}

fn is_unicode_decimal_digit(ch: char) -> bool {
    if ch.is_ascii() {
        return ch.is_ascii_digit();
    }
    get_general_category(ch) == GeneralCategory::DecimalNumber
}

pub(super) fn validate_local_path_segment(value: &str) -> Result<(), SlugError> {
    if value.is_empty() {
        return Err(SlugError::EmptyPathSegment);
    }
    if value == "." || value == ".." {
        return Err(SlugError::PathSegmentDotValue);
    }

    for ch in value.chars() {
        match ch {
            '/' | '\\' => return Err(SlugError::PathSegmentSeparator { character: ch }),
            _ if ch.is_whitespace() => {
                return Err(SlugError::PathSegmentWhitespace { character: ch });
            }
            _ if ch.is_control() => {
                return Err(SlugError::PathSegmentControlCharacter { character: ch });
            }
            _ => {}
        }
    }

    Ok(())
}

pub(super) fn validate_url_path_segment(value: &str) -> Result<(), SlugError> {
    validate_local_path_segment(value)?;

    for ch in value.chars() {
        if matches!(ch, '?' | '#' | '%') {
            return Err(SlugError::UrlPathSegmentReservedCharacter { character: ch });
        }
    }

    Ok(())
}

/// Reject ambiguous maps before applying even an empty input.
pub(super) fn validate_transliteration_map(map: &[(&str, &str)]) -> Result<(), SlugError> {
    if map.iter().any(|(pattern, _)| pattern.is_empty()) {
        return Err(SlugError::EmptyTransliterationPattern);
    }
    let mut patterns = BTreeSet::new();
    if map.iter().any(|(pattern, _)| !patterns.insert(*pattern)) {
        return Err(SlugError::DuplicateTransliterationPattern);
    }

    Ok(())
}
