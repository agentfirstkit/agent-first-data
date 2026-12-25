//! Feature-independent validation of the portable slug field contract.

use std::sync::LazyLock;

#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SlugCharacter {
    Letter,
    Digit,
    Mark,
}

#[derive(serde::Deserialize)]
struct CharacterRange {
    first: u32,
    last: u32,
    kind: SlugCharacter,
}

#[derive(serde::Deserialize)]
struct CharacterTable {
    ranges: Vec<CharacterRange>,
}

static TABLE: LazyLock<CharacterTable> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../spec/slug-character-table-v1.json"))
        .unwrap_or_else(|error| unreachable!("invalid bundled slug table: {error}"))
});

pub(crate) fn slug_character(character: char) -> Option<SlugCharacter> {
    let scalar = u32::from(character);
    let index = TABLE.ranges.partition_point(|range| range.last < scalar);
    let range = TABLE.ranges.get(index)?;
    (range.first <= scalar).then_some(range.kind)
}

pub(crate) const MAX_SLUG_BYTES: usize = 255;

pub(crate) fn starts_with_device_name(value: &str) -> bool {
    let stem = value.split('.').next().unwrap_or_default().as_bytes();
    match stem {
        [a, b, c] => {
            let lower = [
                a.to_ascii_lowercase(),
                b.to_ascii_lowercase(),
                c.to_ascii_lowercase(),
            ];
            matches!(&lower, b"con" | b"prn" | b"aux" | b"nul")
        }
        [a, b, c, b'0'..=b'9'] => {
            let lower = [
                a.to_ascii_lowercase(),
                b.to_ascii_lowercase(),
                c.to_ascii_lowercase(),
            ];
            matches!(&lower, b"com" | b"lpt")
        }
        _ => false,
    }
}

/// First failed rule when checking a portable slug path segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortableSlugRule {
    /// The segment is empty.
    Empty,
    /// The segment exceeds the UTF-8 byte limit.
    TooLong,
    /// The segment starts with a hyphen.
    LeadingHyphen,
    /// The segment ends with a dot.
    TrailingDot,
    /// The segment starts with a reserved device name.
    ReservedDeviceName,
    /// A combining mark does not follow a base character or attached mark.
    UnattachedMark(char),
    /// The character is outside the portable slug alphabet.
    DisallowedCharacter(char),
}

impl PortableSlugRule {
    /// The rule's stable name, which an error event carries as `rule_id`.
    #[cfg(feature = "slug")]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::TooLong => "too_long",
            Self::LeadingHyphen => "leading_hyphen",
            Self::TrailingDot => "trailing_dot",
            Self::ReservedDeviceName => "reserved_device_name",
            Self::UnattachedMark(_) => "unattached_mark",
            Self::DisallowedCharacter(_) => "disallowed_character",
        }
    }

    /// The offending character, when the rule identifies one.
    #[cfg(feature = "slug")]
    pub const fn character(self) -> Option<char> {
        match self {
            Self::LeadingHyphen => Some('-'),
            Self::TrailingDot => Some('.'),
            Self::UnattachedMark(character) | Self::DisallowedCharacter(character) => {
                Some(character)
            }
            _ => None,
        }
    }
}

/// What is wrong with the value, to follow a colon. The character itself is left
/// to [`character`](PortableSlugRule::character).
impl std::fmt::Display for PortableSlugRule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => f.write_str("it is empty"),
            Self::TooLong => write!(f, "it is longer than {MAX_SLUG_BYTES} bytes"),
            Self::LeadingHyphen => f.write_str("it starts with a hyphen"),
            Self::TrailingDot => f.write_str("it ends in a dot"),
            Self::ReservedDeviceName => {
                f.write_str("it starts with a device name that Windows reserves, such as `con`")
            }
            Self::UnattachedMark(_) => {
                f.write_str("it has a combining mark that follows no letter or digit")
            }
            Self::DisallowedCharacter(_) => {
                f.write_str("it has a character other than a letter, digit, `-`, `_`, `.` or `@`")
            }
        }
    }
}

/// Check whether a string meets the feature-independent `_slug` contract.
pub fn is_valid_slug(value: &str) -> bool {
    portable_slug_violation(value).is_none()
}

pub(crate) fn portable_slug_violation(value: &str) -> Option<PortableSlugRule> {
    if value.is_empty() {
        return Some(PortableSlugRule::Empty);
    }
    if value.len() > MAX_SLUG_BYTES {
        return Some(PortableSlugRule::TooLong);
    }
    if value.starts_with('-') {
        return Some(PortableSlugRule::LeadingHyphen);
    }
    if value.ends_with('.') {
        return Some(PortableSlugRule::TrailingDot);
    }
    if starts_with_device_name(value) {
        return Some(PortableSlugRule::ReservedDeviceName);
    }
    let mut attached = false;
    for character in value.chars() {
        attached = match slug_character(character) {
            Some(SlugCharacter::Letter | SlugCharacter::Digit) => true,
            Some(SlugCharacter::Mark) if attached => true,
            Some(SlugCharacter::Mark) => return Some(PortableSlugRule::UnattachedMark(character)),
            None if matches!(character, '-' | '_' | '.' | '@') => false,
            None => return Some(PortableSlugRule::DisallowedCharacter(character)),
        };
    }
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn shared_slug_fixtures() {
        let cases: Vec<(String, bool)> =
            serde_json::from_str(include_str!("../../spec/fixtures/slug.json")).unwrap();
        for (value, valid) in cases {
            assert_eq!(super::is_valid_slug(&value), valid, "{value:?}");
        }
    }
}
