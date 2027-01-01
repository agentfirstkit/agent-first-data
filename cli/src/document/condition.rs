//! Typed equality shared by row selection, conditional writes and file batches.
use crate::document::{self, CommandError as Error};
use agent_first_data::Redactor;
use agent_first_data::cli::{ArgSpec, CliStop};
use agent_first_data::document::Value;
type ResultOf<T> = Result<T, Error>;

use num_bigint::BigInt;

pub(crate) fn decimal_parts(value: &Value) -> ResultOf<(BigInt, i128)> {
    let invalid = || {
        Error::runtime(
            "invalid_number",
            "Expected a finite decimal within the supported range",
        )
    };
    let parsed;
    let n = if let Value::String(text) = value {
        if text.trim() != text || text.len() > 4096 {
            return Err(invalid());
        }
        parsed = agent_first_data::document::value_from_type(
            agent_first_data::document::ValueType::Number,
            Some(text),
        )
        .map_err(|_| invalid())?;
        &parsed
    } else {
        value
    };
    let (negative, digits, exp) = n.decimal_parts().ok_or_else(invalid)?;
    if digits.len() > 1024 || !(-1024..=1024).contains(&exp) {
        return Err(invalid());
    }
    let mut n = digits.parse::<BigInt>().map_err(|_| invalid())?;
    if negative {
        n = -n;
    }
    Ok((n, exp))
}

pub(crate) fn decimal(value: &Value) -> ResultOf<BigInt> {
    let (n, exp) = decimal_parts(value)?;
    Ok(n * BigInt::from(10).pow((exp + 1024) as u32))
}

pub(crate) const EQUALITY: [&str; 4] = [
    "equals_text",
    "equals_json",
    "not_equals_text",
    "not_equals_json",
];
pub(crate) const ORDERED: [&str; 10] = [
    "gt",
    "gte",
    "lt",
    "lte",
    "before_rfc3339",
    "after_rfc3339",
    "contains",
    "starts_with",
    "ends_with",
    "matches",
];
pub(crate) fn argument(id: &str) -> ArgSpec {
    let flag = format!("--{}", id.replace('_', "-"));
    match id {
        "equals_text" => equals_text_arg(),
        "equals_json" => equals_arg(),
        "not_equals_json" => ArgSpec::option(flag, "JSON")
            .json()
            .about("Different value of the same type"),
        "gt" | "gte" | "lt" | "lte" => {
            ArgSpec::option(flag, "DECIMAL").about("Exact decimal comparison")
        }
        "matches" => {
            ArgSpec::option(flag, "REGEX").about("Match a string with a Rust regular expression")
        }
        "before_rfc3339" | "after_rfc3339" => {
            ArgSpec::option(flag, "TIME").about("Compare RFC 3339 instants")
        }
        _ => ArgSpec::option(flag, "TEXT").about("Case-sensitive string comparison"),
    }
}

#[derive(Clone)]
pub(crate) struct Condition {
    pub(crate) path: String,
    op: Operator,
}
#[derive(Clone)]
enum Operator {
    Present(bool),
    Equal(Value, bool),
    Number(BigInt, &'static str),
    Time(jiff::Timestamp, bool),
    Contains(String),
    Starts(String),
    Ends(String),
    Matches(regex::Regex),
}
fn timestamp(text: &str) -> Option<jiff::Timestamp> {
    if !agent_first_data::is_valid_rfc3339(text) {
        return None;
    }
    text.parse().ok()
}

impl Condition {
    pub(crate) fn evaluate(
        &self,
        root: &Value,
        base: &str,
        addressing: agent_first_data::document::Addressing<'_>,
        redactor: &Redactor,
    ) -> ResultOf<bool> {
        self.evaluate_at(root, &format!("{base}{}", self.path), addressing, redactor)
    }
    pub(crate) fn evaluate_at(
        &self,
        root: &Value,
        path: &str,
        addressing: agent_first_data::document::Addressing<'_>,
        redactor: &Redactor,
    ) -> ResultOf<bool> {
        if let Operator::Present(want) = self.op {
            let found = document::read::query(
                root,
                path,
                addressing,
                redactor,
                document::read::Access::Presence,
            )?
            .1;
            return match found {
                Ok(_) => Ok(want),
                Err(e) if e.is_address_miss() => Ok(!want),
                Err(e) => Err(e.into()),
            };
        }
        let (mut route, found) = document::read::query(
            root,
            path,
            addressing,
            redactor,
            document::read::Access::Value,
        )?;
        let v = found?;
        if document::holds_protected(redactor, &mut route, v) {
            return Err(Error::runtime(
                "document_secret_redacted",
                "Cannot compare a protected value",
            ));
        }
        self.matches(v, path)
    }

    pub(crate) fn presence(path: &str, expected: bool) -> Result<Self, CliStop> {
        Ok(Self {
            path: document::checked_path("PATH", path)?,
            op: Operator::Present(expected),
        })
    }

    pub(crate) fn new(path: &str, id: &str, text: &str) -> Result<Self, CliStop> {
        let invalid = || {
            CliStop::invalid_argument(
                "Invalid comparison",
                "Supply a typed operand for the selected operator",
            )
        };
        let op = match id {
            "equals_text" | "not_equals_text" => {
                Operator::Equal(Value::String(text.to_owned()), id == "not_equals_text")
            }
            "equals_json" | "not_equals_json" => Operator::Equal(
                agent_first_data::document::value_from_type(
                    agent_first_data::document::ValueType::Json,
                    Some(text),
                )
                .map_err(|_| invalid())?,
                id == "not_equals_json",
            ),
            "gt" | "gte" | "lt" | "lte" => Operator::Number(
                decimal(&Value::String(text.to_owned())).map_err(|_| invalid())?,
                ORDERED.into_iter().find(|s| *s == id).ok_or_else(invalid)?,
            ),
            "before_rfc3339" | "after_rfc3339" => {
                Operator::Time(timestamp(text).ok_or_else(invalid)?, id == "after_rfc3339")
            }
            "contains" => Operator::Contains(text.into()),
            "starts_with" => Operator::Starts(text.into()),
            "ends_with" => Operator::Ends(text.into()),
            "matches" => Operator::Matches(crate::text::compile(text)?),
            _ => return Err(invalid()),
        };
        Ok(Self {
            path: document::checked_path("PATH", path)?,
            op,
        })
    }

    pub(crate) fn matches(&self, actual: &Value, path: &str) -> ResultOf<bool> {
        let string = || {
            actual.as_str().ok_or_else(|| {
                Error::runtime("document_type_mismatch", "Expected a string").field("path", path)
            })
        };
        Ok(match &self.op {
            Operator::Present(want) => *want,
            Operator::Equal(expected, invert) => {
                check_type(actual, path, expected.kind_name())?;
                actual.equivalent(expected) != *invert
            }
            Operator::Number(n, mode) => {
                let x = decimal(actual)?;
                match *mode {
                    "gt" => x > *n,
                    "gte" => x >= *n,
                    "lt" => x < *n,
                    _ => x <= *n,
                }
            }
            Operator::Time(time, after) => {
                let x = timestamp(string()?).ok_or_else(|| {
                    Error::runtime("invalid_timestamp", "Expected an RFC 3339 instant")
                        .field("path", path)
                })?;
                if *after { x > *time } else { x < *time }
            }
            Operator::Contains(t) => string()?.contains(t),
            Operator::Starts(t) => string()?.starts_with(t),
            Operator::Ends(t) => string()?.ends_with(t),
            Operator::Matches(re) => re.is_match(string()?),
        })
    }
}

pub(crate) fn where_arg() -> ArgSpec {
    ArgSpec::option("--where", "PATH").about("Filter by JSON Pointer")
}

pub(crate) fn equals_text_arg() -> ArgSpec {
    ArgSpec::option("--equals-text", "TEXT")
        .about("Exact string. Wrong type fails. Use --equals-text=VALUE for leading dashes")
}

pub(crate) fn equals_arg() -> ArgSpec {
    ArgSpec::option("--equals-json", "JSON")
        .json()
        .about("Typed equality. Wrong type fails")
}

pub(crate) fn check_type(v: &Value, path: &str, kind: &str) -> ResultOf<()> {
    if kind == "nonempty-string" {
        check_type(v, path, "string")?;
        if v.as_str() == Some("") {
            return Err(
                Error::runtime("empty_selection", "Expected a nonempty string").field("path", path),
            );
        }
    } else if !document::matches_type(v, kind) {
        return Err(
            Error::runtime("document_type_mismatch", "Value has the wrong type")
                .field("path", path)
                .field("expected_kind", kind)
                .field("actual_kind", v.kind_name()),
        );
    }
    Ok(())
}
