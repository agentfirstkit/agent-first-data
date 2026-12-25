//! The suffix grammar: which registered suffix, if any, ends a name.
//!
//! [`classify`] is the only place a name is matched. Redaction and contract
//! checks both act on its answer, so a name cannot be a secret to one of them
//! and an ordinary field to the other.
//!
//! A name is a sequence of words, and `snake_case`, `SCREAMING_SNAKE_CASE`,
//! `kebab-case` and `camelCase` are spellings of the same sequence. A suffix
//! is the last one or two words. The longest registered match wins.

/// The registered suffixes. `spec/suffix-registry-v2.json` is the contract;
/// a test holds this list and the currency codes below to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Suffix {
    Ns,
    Us,
    Ms,
    S,
    Minutes,
    Hours,
    Days,
    EpochS,
    EpochMs,
    EpochUs,
    EpochNs,
    Rfc3339,
    Rfc3339Date,
    Rfc3339Time,
    Bcp47,
    Slug,
    UtcOffset,
    Bytes,
    Percent,
    Msats,
    Sats,
    /// Hundredths of a currency that has a minor unit.
    CurrencyCents,
    /// Millionths of any listed currency.
    CurrencyMicro,
    /// Whole units of a currency that has no minor unit.
    CurrencyUnit,
    Secret,
    Url,
}

/// What a value under a suffix must be: the registry's `value` member.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ValueType {
    /// A JSON number.
    Number,
    /// A JSON integer, or its canonical decimal string where the integer may
    /// leave the range every JSON reader keeps exact.
    Integer,
    /// [`Self::Integer`], zero or more.
    NonNegativeInteger,
    Rfc3339,
    Rfc3339Date,
    Rfc3339Time,
    Bcp47,
    Slug,
    UtcOffset,
    /// A URL string, or a collection whose leaves are URL strings.
    Url,
    /// Any JSON value.
    Any,
}

impl Suffix {
    pub(crate) const fn value_type(self) -> ValueType {
        match self {
            Self::Ns
            | Self::Us
            | Self::Ms
            | Self::S
            | Self::Minutes
            | Self::Hours
            | Self::Days
            | Self::Percent => ValueType::Number,
            Self::EpochS
            | Self::EpochMs
            | Self::EpochUs
            | Self::EpochNs
            | Self::Msats
            | Self::Sats
            | Self::CurrencyCents
            | Self::CurrencyMicro
            | Self::CurrencyUnit => ValueType::Integer,
            Self::Bytes => ValueType::NonNegativeInteger,
            Self::Rfc3339 => ValueType::Rfc3339,
            Self::Rfc3339Date => ValueType::Rfc3339Date,
            Self::Rfc3339Time => ValueType::Rfc3339Time,
            Self::Bcp47 => ValueType::Bcp47,
            Self::Slug => ValueType::Slug,
            Self::UtcOffset => ValueType::UtcOffset,
            Self::Url => ValueType::Url,
            Self::Secret => ValueType::Any,
        }
    }

    /// Whether the suffix measures an amount, which a rate can divide: the
    /// registry's `rate_numerators` categories.
    pub(crate) const fn is_quantity(self) -> bool {
        matches!(
            self,
            Self::Ns
                | Self::Us
                | Self::Ms
                | Self::S
                | Self::Minutes
                | Self::Hours
                | Self::Days
                | Self::Bytes
                | Self::Percent
                | Self::Msats
                | Self::Sats
                | Self::CurrencyCents
                | Self::CurrencyMicro
                | Self::CurrencyUnit
        )
    }
}

/// The registry's spelling of a value type, which tests hold to the shipped file.
#[cfg(test)]
impl ValueType {
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Number => "number",
            Self::Integer => "integer",
            Self::NonNegativeInteger => "non_negative_integer",
            Self::Rfc3339 => "rfc3339",
            Self::Rfc3339Date => "rfc3339_date",
            Self::Rfc3339Time => "rfc3339_time",
            Self::Bcp47 => "bcp47",
            Self::Slug => "slug",
            Self::UtcOffset => "utc_offset",
            Self::Url => "url",
            Self::Any => "any",
        }
    }
}

/// The registry entry a variant stands for, which tests hold to the shipped file.
#[cfg(test)]
impl Suffix {
    pub(crate) const ALL: [Self; 26] = [
        Self::Ns,
        Self::Us,
        Self::Ms,
        Self::S,
        Self::Minutes,
        Self::Hours,
        Self::Days,
        Self::EpochS,
        Self::EpochMs,
        Self::EpochUs,
        Self::EpochNs,
        Self::Rfc3339,
        Self::Rfc3339Date,
        Self::Rfc3339Time,
        Self::Bcp47,
        Self::Slug,
        Self::UtcOffset,
        Self::Bytes,
        Self::Percent,
        Self::Msats,
        Self::Sats,
        Self::CurrencyCents,
        Self::CurrencyMicro,
        Self::CurrencyUnit,
        Self::Secret,
        Self::Url,
    ];

    /// The registry's spelling, in snake case.
    pub(crate) const fn spelling(self) -> &'static str {
        match self {
            Self::Ns => "_ns",
            Self::Us => "_us",
            Self::Ms => "_ms",
            Self::S => "_s",
            Self::Minutes => "_minutes",
            Self::Hours => "_hours",
            Self::Days => "_days",
            Self::EpochS => "_epoch_s",
            Self::EpochMs => "_epoch_ms",
            Self::EpochUs => "_epoch_us",
            Self::EpochNs => "_epoch_ns",
            Self::Rfc3339 => "_rfc3339",
            Self::Rfc3339Date => "_rfc3339_date",
            Self::Rfc3339Time => "_rfc3339_time",
            Self::Bcp47 => "_bcp47",
            Self::Slug => "_slug",
            Self::UtcOffset => "_utc_offset",
            Self::Bytes => "_bytes",
            Self::Percent => "_percent",
            Self::Msats => "_msats",
            Self::Sats => "_sats",
            Self::CurrencyCents => "_{code}_cents",
            Self::CurrencyMicro => "_{code}_micro",
            Self::CurrencyUnit => "_{code}",
            Self::Secret => "_secret",
            Self::Url => "_url",
        }
    }

    pub(crate) const fn category(self) -> &'static str {
        match self {
            Self::Ns | Self::Us | Self::Ms | Self::S | Self::Minutes | Self::Hours | Self::Days => {
                "duration"
            }
            Self::EpochS | Self::EpochMs | Self::EpochUs | Self::EpochNs | Self::Rfc3339 => {
                "timestamp"
            }
            Self::Rfc3339Date | Self::Rfc3339Time | Self::Bcp47 | Self::Slug | Self::UtcOffset => {
                "strict_string"
            }
            Self::Bytes => "size",
            Self::Percent => "percentage",
            Self::Msats
            | Self::Sats
            | Self::CurrencyCents
            | Self::CurrencyMicro
            | Self::CurrencyUnit => "currency",
            Self::Secret | Self::Url => "sensitive",
        }
    }
}

/// ISO 4217 currencies without a minor unit.
pub(crate) const WITHOUT_MINOR_UNIT: &[&str] = &[
    "BIF", "CLP", "DJF", "GNF", "ISK", "JPY", "KMF", "KRW", "PYG", "RWF", "UGX", "UYI", "VND",
    "VUV", "XAF", "XOF", "XPF",
];

/// ISO 4217 currencies with a minor unit.
#[rustfmt::skip]
pub(crate) const WITH_MINOR_UNIT: &[&str] = &[
    "AED", "AFN", "ALL", "AMD", "ANG", "AOA", "ARS", "AUD", "AWG", "AZN", "BAM", "BBD",
    "BDT", "BGN", "BHD", "BMD", "BND", "BOB", "BOV", "BRL", "BSD", "BTN", "BWP", "BYN",
    "BZD", "CAD", "CDF", "CHE", "CHF", "CHW", "CLF", "CNY", "COP", "COU", "CRC", "CUC",
    "CUP", "CVE", "CZK", "DKK", "DOP", "DZD", "EGP", "ERN", "ETB", "EUR", "FJD", "FKP",
    "GBP", "GEL", "GHS", "GIP", "GMD", "GTQ", "GYD", "HKD", "HNL", "HRK", "HTG", "HUF",
    "IDR", "ILS", "INR", "IQD", "IRR", "JMD", "JOD", "KES", "KGS", "KHR", "KPW", "KWD",
    "KYD", "KZT", "LAK", "LBP", "LKR", "LRD", "LSL", "LYD", "MAD", "MDL", "MGA", "MKD",
    "MMK", "MNT", "MOP", "MRU", "MUR", "MVR", "MWK", "MXN", "MXV", "MYR", "MZN", "NAD",
    "NGN", "NIO", "NOK", "NPR", "NZD", "OMR", "PAB", "PEN", "PGK", "PHP", "PKR", "PLN",
    "QAR", "RON", "RSD", "RUB", "SAR", "SBD", "SCR", "SDG", "SEK", "SGD", "SHP", "SLE",
    "SLL", "SOS", "SRD", "SSP", "STN", "SVC", "SYP", "SZL", "THB", "TJS", "TMT", "TND",
    "TOP", "TRY", "TTD", "TWD", "TZS", "UAH", "USD", "USN", "UYU", "UYW", "UZS", "VED",
    "VES", "WST", "XAD", "XCD", "XCG", "YER", "ZAR", "ZMW", "ZWG", "ZWL",
];

pub(crate) const STABLECOINS: &[&str] = &[
    "DAI", "EURC", "FDUSD", "PYUSD", "TUSD", "USDC", "USDP", "USDS", "USDT",
];

fn listed(codes: &[&str], word: &str) -> bool {
    codes.iter().any(|code| code.eq_ignore_ascii_case(word))
}

pub(crate) fn lacks_minor_unit(code: &str) -> bool {
    listed(WITHOUT_MINOR_UNIT, code)
}

pub(crate) fn has_minor_unit(code: &str) -> bool {
    listed(WITH_MINOR_UNIT, code) || listed(STABLECOINS, code)
}

/// Split the last word off a name, dropping one separator between them.
/// `None` when the name is a single word.
///
/// `_` and `-` always separate. In `camelCase` a capital starts a word:
///
/// - after a lowercase letter, digit or non-ASCII character, when the word has
///   a second character, so the final capital of `SaaS` is not a word. The one
///   exception is a final `S` after the word `Epoch`, as in `createdAtEpochS`,
///   which can only be the unit;
/// - after another capital, when two lowercase letters follow, so `APIKey`
///   splits while the plural `GPUs` stays whole.
pub(crate) fn split_last_word(name: &str) -> Option<(&str, &str)> {
    let bytes = name.as_bytes();
    let lower_at = |at: usize| bytes.get(at).is_some_and(u8::is_ascii_lowercase);
    for index in (0..bytes.len()).rev() {
        if matches!(bytes[index], b'_' | b'-') {
            return Some((&name[..index], &name[index + 1..]));
        }
        if index == 0 || !bytes[index].is_ascii_uppercase() {
            continue;
        }
        let previous = bytes[index - 1];
        let starts_word = if previous.is_ascii_uppercase() {
            lower_at(index + 1) && lower_at(index + 2)
        } else if previous.is_ascii_lowercase() || previous.is_ascii_digit() || !previous.is_ascii()
        {
            bytes.get(index + 1).is_some_and(u8::is_ascii_alphanumeric)
                || (&name[index..] == "S"
                    && last_word(&name[..index]).eq_ignore_ascii_case("epoch"))
        } else {
            false
        };
        if starts_word {
            return Some(name.split_at(index));
        }
    }
    None
}

/// The last word of a name, which is the whole name when it has only one.
fn last_word(name: &str) -> &str {
    split_last_word(name).map_or(name, |(_, word)| word)
}

const ONE_WORD: &[(&str, Suffix)] = &[
    ("ns", Suffix::Ns),
    ("us", Suffix::Us),
    ("ms", Suffix::Ms),
    ("s", Suffix::S),
    ("minutes", Suffix::Minutes),
    ("hours", Suffix::Hours),
    ("days", Suffix::Days),
    ("rfc3339", Suffix::Rfc3339),
    ("bcp47", Suffix::Bcp47),
    ("slug", Suffix::Slug),
    ("bytes", Suffix::Bytes),
    ("percent", Suffix::Percent),
    ("msats", Suffix::Msats),
    ("sats", Suffix::Sats),
    ("secret", Suffix::Secret),
    ("url", Suffix::Url),
];

const TWO_WORDS: &[(&str, &str, Suffix)] = &[
    ("epoch", "s", Suffix::EpochS),
    ("epoch", "ms", Suffix::EpochMs),
    ("epoch", "us", Suffix::EpochUs),
    ("epoch", "ns", Suffix::EpochNs),
    ("rfc3339", "date", Suffix::Rfc3339Date),
    ("rfc3339", "time", Suffix::Rfc3339Time),
    ("utc", "offset", Suffix::UtcOffset),
];

/// The longest registered suffix that ends `name`, and the stem before it.
fn longest_match(name: &str) -> Option<(Suffix, &str)> {
    let (head, last) = split_last_word(name)?;
    let (before, previous) = split_last_word(head).unwrap_or(("", head));
    if let Some((_, _, suffix)) = TWO_WORDS.iter().find(|(first, second, _)| {
        last.eq_ignore_ascii_case(second) && previous.eq_ignore_ascii_case(first)
    }) {
        return Some((*suffix, before));
    }
    if last.eq_ignore_ascii_case("cents") && has_minor_unit(previous) {
        return Some((Suffix::CurrencyCents, before));
    }
    if last.eq_ignore_ascii_case("micro")
        && (has_minor_unit(previous) || lacks_minor_unit(previous))
    {
        return Some((Suffix::CurrencyMicro, before));
    }
    one_word(last).map(|suffix| (suffix, head))
}

/// The suffix that a single word spells.
fn one_word(word: &str) -> Option<Suffix> {
    ONE_WORD
        .iter()
        .find(|(spelling, _)| word.eq_ignore_ascii_case(spelling))
        .map(|(_, suffix)| *suffix)
        .or_else(|| lacks_minor_unit(word).then_some(Suffix::CurrencyUnit))
}

/// The registered suffix that ends `name`.
///
/// A unit or format needs something to describe, so it does not match without
/// a stem. After the word `per` it is a denominator: `requests_per_s` counts
/// requests, not seconds. Neither exception applies to `_secret` and `_url`,
/// where a missed match would disclose a value.
///
/// A name without a suffix can still be a rate; [`declared_value`] answers
/// what a value must be either way.
///
/// A name that starts with `-` spells a command-line option, as the keys of
/// help notes do. It is not a field name and has no suffix.
pub(crate) fn classify(name: &str) -> Option<Suffix> {
    if name.starts_with('-') {
        return None;
    }
    let (suffix, stem) = longest_match(name)?;
    let sensitive = matches!(suffix, Suffix::Secret | Suffix::Url);
    let measures = !stem.is_empty() && !last_word(stem).eq_ignore_ascii_case("per");
    (sensitive || measures).then_some(suffix)
}

/// What `name` declares about its value: the type its suffix requires, or a
/// number when the name is a rate.
pub(crate) fn declared_value(name: &str) -> Option<ValueType> {
    classify(name)
        .map(Suffix::value_type)
        .or_else(|| is_rate(name).then_some(ValueType::Number))
}

/// Whether `name` reads `X_per_Y` with a measured numerator: `X` ends in a
/// unit of quantity, or is itself a rate. The unit may be all of `X`, because
/// in `bytes_per_s` the denominator says what is described.
fn is_rate(name: &str) -> bool {
    if name.starts_with('-') {
        return false;
    }
    let mut head = name;
    while let Some((before, word)) = split_last_word(head) {
        if word.eq_ignore_ascii_case("per") {
            return head.len() < name.len() && (ends_in_quantity(before) || is_rate(before));
        }
        head = before;
    }
    false
}

/// Whether the last words of a numerator are a unit that measures an amount.
/// An instant or a format has no amount to divide.
fn ends_in_quantity(numerator: &str) -> bool {
    let (suffix, stem) = match longest_match(numerator) {
        Some(found) => found,
        None if split_last_word(numerator).is_none() => match one_word(numerator) {
            Some(suffix) => (suffix, ""),
            None => return false,
        },
        None => return false,
    };
    suffix.is_quantity() && !last_word(stem).eq_ignore_ascii_case("per")
}

pub(crate) fn has_suffix(name: &str, suffix: Suffix) -> bool {
    classify(name) == Some(suffix)
}
