//! Transliteration, character filtering and bounded scalar truncation.
use crate::slug_value::{SlugCharacter, slug_character};

use super::validation::{is_combining_mark, keeps, preserves_dot, preserves_punctuation};
use super::{
    AllowedCharacterSet, DotHandlingPolicy, SlugConfig, SlugError, SlugValidationPolicy,
    TransliterationPolicy,
};
use std::borrow::Cow;

pub(super) fn apply_transliteration(
    input: &str,
    policy: TransliterationPolicy,
) -> Result<Cow<'_, str>, SlugError> {
    let map = match policy {
        TransliterationPolicy::None => return Ok(Cow::Borrowed(input)),
        TransliterationPolicy::StaticReplacementMap(map) => map,
    };

    super::validation::validate_transliteration_map(map)?;
    if map.is_empty() {
        return Ok(Cow::Borrowed(input));
    }

    let mut output: Option<String> = None;
    let mut remaining = input;
    while !remaining.is_empty() {
        if let Some((pattern, replacement)) = map
            .iter()
            .filter(|(pattern, _)| remaining.starts_with(*pattern))
            .max_by_key(|(pattern, _)| pattern.len())
        {
            // Copy the untouched prefix only when a replacement is needed.
            let output = output.get_or_insert_with(|| {
                let mut output = String::with_capacity(input.len());
                output.push_str(&input[..input.len() - remaining.len()]);
                output
            });
            output.push_str(replacement);
            remaining = &remaining[pattern.len()..];
            continue;
        }

        let Some(ch) = remaining.chars().next() else {
            break;
        };
        if let Some(output) = &mut output {
            output.push(ch);
        }
        remaining = &remaining[ch.len_utf8()..];
    }

    Ok(output.map_or(Cow::Borrowed(input), Cow::Owned))
}

/// Apply the character and dot policies to cased input.
pub(super) fn filter_chars(input: &str, config: &SlugConfig) -> String {
    let mut output = String::with_capacity(input.len());
    let mut previous: Option<char> = None;
    let mut previous_kept = false;
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        let kept = keeps(ch, previous_kept, config.allowed_character_set);
        if kept
            || preserves_punctuation(ch, config)
            || (ch == '.'
                && preserves_dot(
                    previous.filter(|_| previous_kept),
                    chars.peek().copied(),
                    config,
                ))
        {
            output.push(ch);
        } else {
            push_replacement_delimiter(&mut output, config.replacement_delimiter);
        }
        previous = Some(ch);
        previous_kept = kept;
    }

    output
}

fn push_replacement_delimiter(output: &mut String, replacement_delimiter: char) {
    if output.is_empty() || output.ends_with(replacement_delimiter) {
        return;
    }
    output.push(replacement_delimiter);
}

/// Keep at most `max_chars` Unicode scalar values, then drop a trailing
/// `replacement_delimiter` the cut may have exposed. Filtering collapses interior
/// runs to one delimiter, so cutting mid-run can leave the slug ending in the
/// delimiter; trimming it keeps the result clean and never above `max_chars`.
/// A decimal-only dot exposed at the end is dropped because it lost its next digit.
///
/// A cut that lands on a combining mark backs up past the character it belongs
/// to, dropping that whole character rather than leaving its base without the
/// marks that complete it: `ไม่` cut to two scalars is `ไ`, not `ไม`, which is a
/// different word.
pub(super) fn truncate(mut value: String, config: &SlugConfig) -> String {
    let max_chars = config.max_slug_chars.unwrap_or(usize::MAX);
    let max_bytes = config.max_slug_bytes.unwrap_or(usize::MAX);
    let replacement_delimiter = config.replacement_delimiter;
    let mut cluster_start = 0;
    let mut cutoff = None;
    for (count, (offset, ch)) in value.char_indices().enumerate() {
        let mark = if config.allowed_character_set == AllowedCharacterSet::Portable {
            matches!(slug_character(ch), Some(SlugCharacter::Mark))
        } else {
            is_combining_mark(ch)
        };
        let continues_cluster = ch != replacement_delimiter && mark;
        if count == max_chars || offset + ch.len_utf8() > max_bytes {
            cutoff = Some(if continues_cluster {
                cluster_start
            } else {
                offset
            });
            break;
        }
        if !continues_cluster {
            cluster_start = offset;
        }
    }
    if let Some(cutoff) = cutoff {
        value.truncate(cutoff);
    }
    while value.ends_with(replacement_delimiter)
        || (value.ends_with('.')
            && (config.dot_handling_policy == DotHandlingPolicy::PreserveDotsBetweenDecimalDigits
                || config.validation_policy == SlugValidationPolicy::Portable))
    {
        value.pop();
    }
    value
}
