use serde::Serialize;
use std::fmt;

/// One broken rule: which rule, where, and what is wrong.
///
/// Lint, protocol, JSON Schema and skill validation all report in this type, and
/// so do the event builders, the decoder and the emitter. `rule_id` is stable,
/// so branch on it and never on `message`, which is for a person.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Violation {
    pub rule_id: String,
    /// JSON Pointer to the offending place; `""` is the whole input.
    pub pointer: String,
    pub message: String,
    /// What to do about it, where that is not plain from the message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

impl Violation {
    pub fn new(
        rule_id: impl Into<String>,
        pointer: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            rule_id: rule_id.into(),
            pointer: pointer.into(),
            message: message.into(),
            hint: None,
        }
    }
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}: {}", self.rule_id, self.pointer, self.message)
    }
}

impl std::error::Error for Violation {}
