//! Agent Skills `SKILL.md` front-matter validation.
//!
//! This module implements the metadata constraints from the Agent Skills
//! specification. It judges the fields that specification defines and no
//! others: a client may define its own, and those are handed back as they are.
//! It parses only the YAML front matter; Markdown body content is intentionally
//! left unrestricted.

use crate::Violation;
use crate::document::{DocumentResult, yaml_frontmatter};
use crate::lint_input::join_pointer;
use noyalib::{ParserConfig, from_str_with_config};
use serde_json::Value;
use std::collections::BTreeMap;

/// Validated Agent Skill metadata.
#[derive(Clone, Debug, PartialEq)]
pub struct SkillMetadata {
    /// Skill name and directory name.
    pub name: String,
    /// What the skill does and when an agent should use it.
    pub description: String,
    /// License name or reference to a bundled license file.
    pub license: Option<String>,
    /// Optional environment requirements.
    pub compatibility: Option<String>,
    /// Extension metadata defined by clients or skill authors.
    pub metadata: BTreeMap<String, String>,
    /// Experimental, space-separated pre-approved tool declarations.
    pub allowed_tools: Option<String>,
    /// Every top-level field the specification does not define, unjudged. A
    /// misspelled field name ends up here too.
    pub extensions: BTreeMap<String, Value>,
}

/// Validate one `SKILL.md` document and return its typed metadata, or every
/// rule it breaks. A violation's pointer leads into the front matter.
///
/// The YAML parser uses its strict resource and duplicate-key policy. The
/// metadata fields and limits follow the Agent Skills specification; a field it
/// does not define is returned in [`SkillMetadata::extensions`]. A description,
/// and a compatibility note when present, must contain non-whitespace text;
/// length limits count Unicode characters.
pub fn validate_skill(text: &str) -> Result<SkillMetadata, Vec<Violation>> {
    validate(text, None)
}

/// Validate one `SKILL.md` document and require its name to match its directory.
pub fn validate_skill_named(
    text: &str,
    expected_name: &str,
) -> Result<SkillMetadata, Vec<Violation>> {
    validate(text, Some(expected_name))
}

fn validate(text: &str, expected_name: Option<&str>) -> Result<SkillMetadata, Vec<Violation>> {
    let frontmatter = frontmatter_document(text).map_err(|error| {
        vec![Violation::new(
            "skill_front_matter_missing",
            "",
            error.to_string(),
        )]
    })?;
    let fields =
        from_str_with_config::<BTreeMap<String, Value>>(&frontmatter, &ParserConfig::strict())
            .map_err(|error| {
                vec![Violation::new(
                    "skill_front_matter_invalid",
                    "",
                    format!("invalid YAML front matter: {error}"),
                )]
            })?;

    let mut reader = Reader {
        fields,
        violations: Vec::new(),
    };
    let name = reader.required_text("name");
    let description = reader.required_text("description");
    let license = reader.text("license");
    let compatibility = reader.text("compatibility");
    let metadata = reader.text_map("metadata");
    let allowed_tools = reader.text("allowed-tools");
    let Reader {
        fields: extensions,
        mut violations,
    } = reader;

    if let Some(name) = &name {
        check_name(name, expected_name, &mut violations);
    }
    if let Some(description) = &description {
        check_length("description", description, 1024, &mut violations);
    }
    if let Some(compatibility) = &compatibility {
        check_length("compatibility", compatibility, 500, &mut violations);
    }
    match (name, description) {
        (Some(name), Some(description)) if violations.is_empty() => Ok(SkillMetadata {
            name,
            description,
            license,
            compatibility,
            metadata,
            allowed_tools,
            extensions,
        }),
        _ => Err(violations),
    }
}

/// Takes the specification's fields out of the front matter, noting each one
/// that has the wrong type. What is left belongs to someone else.
struct Reader {
    fields: BTreeMap<String, Value>,
    violations: Vec<Violation>,
}

impl Reader {
    /// A field written without a value is an absent one.
    fn take(&mut self, field: &str) -> Option<Value> {
        self.fields.remove(field).filter(|value| !value.is_null())
    }

    fn text(&mut self, field: &str) -> Option<String> {
        match self.take(field)? {
            Value::String(text) => Some(text),
            _ => {
                self.wrong_type(&join_pointer("", field), field, "a string");
                None
            }
        }
    }

    fn required_text(&mut self, field: &str) -> Option<String> {
        if self.fields.get(field).is_none_or(Value::is_null) {
            self.fields.remove(field);
            self.violations.push(Violation::new(
                "skill_field_missing",
                join_pointer("", field),
                format!("{field} is required"),
            ));
            return None;
        }
        self.text(field)
    }

    fn text_map(&mut self, field: &str) -> BTreeMap<String, String> {
        let pointer = join_pointer("", field);
        let mut map = BTreeMap::new();
        match self.take(field) {
            None => {}
            Some(Value::Object(entries)) => {
                for (key, value) in entries {
                    if let Value::String(text) = value {
                        map.insert(key, text);
                    } else {
                        let name = format!("{field} value `{key}`");
                        self.wrong_type(&join_pointer(&pointer, &key), &name, "a string");
                    }
                }
            }
            Some(_) => self.wrong_type(&pointer, field, "a mapping"),
        }
        map
    }

    fn wrong_type(&mut self, pointer: &str, name: &str, expected: &str) {
        self.violations.push(Violation::new(
            "skill_field_type",
            pointer,
            format!("{name} must be {expected}"),
        ));
    }
}

/// The front matter as a YAML document that begins at the file's first line: the
/// opening `---` is YAML's own document marker, so the parser counts the lines
/// of the file.
fn frontmatter_document(text: &str) -> DocumentResult<String> {
    let parts = yaml_frontmatter(text)?;
    Ok(format!("{}{}", parts.pre, parts.frontmatter))
}

fn check_name(name: &str, expected_name: Option<&str>, violations: &mut Vec<Violation>) {
    let mut broken =
        |rule: &str, message: String| violations.push(Violation::new(rule, "/name", message));
    if !(1..=64).contains(&name.chars().count()) {
        broken(
            "skill_field_length",
            "name must contain between 1 and 64 characters".to_string(),
        );
    }
    if !name
        .bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        broken(
            "skill_name_characters",
            "name may contain only lowercase ASCII letters, digits, and hyphens".to_string(),
        );
    }
    if name.starts_with('-') || name.ends_with('-') || name.contains("--") {
        broken(
            "skill_name_hyphens",
            "name must not start or end with a hyphen or contain consecutive hyphens".to_string(),
        );
    }
    if let Some(expected) = expected_name
        && name != expected
    {
        broken(
            "skill_name_mismatch",
            format!("skill name {name:?} does not match directory name {expected:?}"),
        );
    }
}

fn check_length(field: &str, value: &str, maximum: usize, violations: &mut Vec<Violation>) {
    let pointer = join_pointer("", field);
    if value.trim().is_empty() {
        violations.push(Violation::new(
            "skill_field_blank",
            pointer,
            format!("{field} must contain non-whitespace text"),
        ));
    } else if value.chars().count() > maximum {
        violations.push(Violation::new(
            "skill_field_length",
            pointer,
            format!("{field} must contain between 1 and {maximum} characters"),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = concat!(
        "---\n",
        "name: code-review\n",
        "description: Reviews code. Use when checking a patch.\n",
        "license: MIT\n",
        "compatibility: Requires git\n",
        "metadata:\n",
        "  author: example-org\n",
        "allowed-tools: Bash(git:*) Read\n",
        "---\n",
        "# Code review\n",
    );

    fn broken(text: &str) -> Vec<(String, String)> {
        validate_skill(text)
            .unwrap_err()
            .into_iter()
            .map(|violation| (violation.rule_id, violation.pointer))
            .collect()
    }

    fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
        expected
            .iter()
            .map(|(rule, pointer)| ((*rule).to_string(), (*pointer).to_string()))
            .collect()
    }

    #[test]
    fn validates_spec_fields() {
        let metadata = validate_skill_named(VALID, "code-review").unwrap();
        assert_eq!(metadata.name, "code-review");
        assert_eq!(metadata.metadata["author"], "example-org");
        assert_eq!(metadata.allowed_tools.as_deref(), Some("Bash(git:*) Read"));
        assert!(metadata.extensions.is_empty());
    }

    #[test]
    fn rejects_duplicate_fields() {
        let duplicate = "---\nname: first\nname: second\ndescription: valid\n---\n";
        assert_eq!(
            broken(duplicate),
            pairs(&[("skill_front_matter_invalid", "")])
        );
    }

    #[test]
    fn hands_back_fields_the_specification_does_not_define() {
        let input = concat!(
            "---\n",
            "name: first\n",
            "description: valid\n",
            "argument-hint: '[file]'\n",
            "nested:\n",
            "  enabled: true\n",
            "---\n",
        );
        let metadata = validate_skill(input).unwrap();
        assert_eq!(
            serde_json::to_value(&metadata.extensions).unwrap(),
            serde_json::json!({"argument-hint": "[file]", "nested": {"enabled": true}})
        );
    }

    #[test]
    fn reports_every_broken_rule_where_it_is() {
        let input = concat!(
            "---\n",
            "name: Bad--Name\n",
            "license: 2\n",
            "metadata:\n",
            "  a/b: 1\n",
            "---\n",
        );
        assert_eq!(
            broken(input),
            pairs(&[
                ("skill_field_missing", "/description"),
                ("skill_field_type", "/license"),
                ("skill_field_type", "/metadata/a~1b"),
                ("skill_name_characters", "/name"),
                ("skill_name_hyphens", "/name"),
            ])
        );
    }

    #[test]
    fn rejects_a_directory_mismatch() {
        let violations = validate_skill_named(VALID, "other-name").unwrap_err();
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].rule_id, "skill_name_mismatch");
    }

    #[test]
    fn supports_crlf_frontmatter() {
        let input = "---\r\nname: code-review\r\ndescription: valid\r\n---\r\n# Body\r\n";
        assert!(validate_skill(input).is_ok());
    }

    #[test]
    fn reads_front_matter_as_documents_do() {
        for input in [
            "\u{feff}---\nname: a\ndescription: b\n---\n",
            "--- \nname: a\ndescription: b\n--- \n",
            "---\nname: a\ndescription: b\n---",
        ] {
            assert!(validate_skill(input).is_ok(), "{input:?}");
        }
        for input in [
            "",
            "---",
            "body\n",
            "---\nname: a\n",
            "---\nname: a\n  ---\n",
        ] {
            assert_eq!(
                broken(input),
                pairs(&[("skill_front_matter_missing", "")]),
                "{input:?}"
            );
        }
        // The line is the file's own.
        let duplicate = validate_skill("---\nname: a\nname: b\n---\n").unwrap_err();
        assert!(duplicate[0].message.contains("line 3"), "{duplicate:?}");
    }

    #[test]
    fn rejects_blank_descriptions_and_present_but_blank_compatibility() {
        for blank in ["", " ", "\\n\\t", "\u{3000}"] {
            for field in ["description", "compatibility"] {
                let other = if field == "description" {
                    ""
                } else {
                    "description: valid\n"
                };
                let input = format!("---\nname: code-review\n{other}{field}: \"{blank}\"\n---\n");
                assert_eq!(
                    broken(&input),
                    pairs(&[("skill_field_blank", &format!("/{field}"))]),
                    "{field}: {blank:?}"
                );
            }
        }
    }

    #[test]
    fn metadata_limits_count_unicode_characters_without_rewriting_content() {
        let description = format!(" {} ", "字".repeat(1022));
        let input = format!("---\nname: code-review\ndescription: '{description}'\n---\n");
        assert_eq!(validate_skill(&input).unwrap().description, description);
        let too_long = format!(
            "---\nname: code-review\ndescription: '{}'\n---\n",
            "字".repeat(1025)
        );
        assert_eq!(
            broken(&too_long),
            pairs(&[("skill_field_length", "/description")])
        );
    }
}
