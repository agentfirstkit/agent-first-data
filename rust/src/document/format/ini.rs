//! INI Core v1: a deliberately small, deterministic INI dialect.
//!
//! Entries before the first `[section]` header belong to the document root and
//! are addressed by their bare key. Refusing them was a smaller dialect but not
//! a truthful one: a flat `key=value` file — phoenixd's `phoenix.conf`, most of
//! `/etc/*.conf`, php.ini's preamble — is the shape people most often need one
//! value out of, and having no reader for it pushed callers back to `grep | cut`,
//! which is what this module exists to replace.
//!
//! The cost is one ambiguity, and it is refused rather than resolved: a root key
//! and a section of the same name would both address the same top-level name, so
//! a document containing both is a parse error.

use super::keep_bom;
use crate::document::{DocumentError, DocumentResult, Value};
use std::collections::BTreeMap;

const MAX_INI_VALUE_BYTES: usize = 1024 * 1024;

/// The section name entries before the first header carry. Not a real section:
/// it is how "at the document root" is spelled inside the lexer.
const ROOT: &str = "";

#[derive(Debug, Clone, Copy)]
struct IniEntry<'a> {
    section: &'a str,
    key: &'a str,
}

/// Parsed INI Core v1 source document. The lexer used for semantic loading and
/// source editing is intentionally shared so both paths enforce the same
/// section/key/duplicate rules.
#[derive(Debug)]
pub struct IniDocument<'a> {
    source: &'a str,
    entries: Vec<IniEntry<'a>>,
    sections: BTreeMap<&'a str, usize>,
}

impl<'a> IniDocument<'a> {
    pub fn parse(source: &'a str) -> DocumentResult<Self> {
        let source = source.strip_prefix('\u{feff}').unwrap_or(source);
        let mut entries = Vec::new();
        let mut current: Option<&str> = None;
        let mut sections = BTreeMap::<&str, usize>::new();
        for (index, raw) in source.lines().enumerate() {
            let line_number = index + 1;
            let line = raw.trim_suffix('\r');
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
                continue;
            }
            if trimmed.starts_with('[') {
                let Some(name) = trimmed.strip_circumfix('[', ']') else {
                    return parse_error(line_number, 1, "invalid section header");
                };
                let name = name.trim();
                if name.is_empty() || name.contains(['[', ']']) {
                    return parse_error(line_number, 1, "section name must be non-empty");
                }
                if sections.insert(name, line_number).is_some() {
                    return parse_error(line_number, 1, "duplicate section");
                }
                if entries
                    .iter()
                    .any(|entry: &IniEntry<'_>| entry.section == ROOT && entry.key == name)
                {
                    return parse_error(
                        line_number,
                        1,
                        "section name collides with a root entry of the same name",
                    );
                }
                current = Some(name);
                continue;
            }
            // `""` is the root: entries before the first header. Addressed by
            // bare key, which is why a section may not take a root key's name.
            let section = current.unwrap_or(ROOT);
            let Some((key, value)) = line.split_once('=') else {
                return parse_error(line_number, 1, "expected key=value entry");
            };
            let key = key.trim();
            if key.is_empty() || key.contains(['[', ']']) {
                return parse_error(line_number, 1, "key must be non-empty");
            }
            if value.trim().len() > MAX_INI_VALUE_BYTES {
                return parse_error(
                    line_number,
                    line.find('=').unwrap_or(0) + 2,
                    "value exceeds 1 MiB",
                );
            }
            if entries
                .iter()
                .any(|entry: &IniEntry<'_>| entry.section == section && entry.key == key)
            {
                return parse_error(
                    line_number,
                    line.find(key).unwrap_or(0) + 1,
                    "duplicate key",
                );
            }
            entries.push(IniEntry { section, key });
        }
        Ok(Self {
            source,
            entries,
            sections,
        })
    }

    fn has_entry(&self, section: &str, key: &str) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.section == section && entry.key == key)
    }

    fn has_section(&self, section: &str) -> bool {
        self.sections.contains_key(section)
    }

    fn to_value(&self) -> Value {
        let mut root = BTreeMap::<String, Value>::new();
        let mut current: Option<String> = None;
        for raw in self.source.lines() {
            let line = raw.trim_suffix('\r');
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
                continue;
            }
            if let Some(name) = trimmed.strip_circumfix('[', ']') {
                let name = name.trim().to_string();
                root.insert(name.clone(), Value::Object(BTreeMap::new()));
                current = Some(name);
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim().to_string();
            let value = Value::String(value.trim().to_string());
            match current.as_ref() {
                // Inside a section, the entry is a member of that object.
                Some(section) => {
                    if let Some(Value::Object(entries)) = root.get_mut(section) {
                        entries.insert(key, value);
                    }
                }
                // Before any header, the entry *is* a top-level member.
                None => {
                    root.insert(key, value);
                }
            }
        }
        Value::Object(root)
    }
}

pub fn load(content: &str) -> DocumentResult<Value> {
    Ok(IniDocument::parse(content)?.to_value())
}

pub fn save(value: &Value) -> DocumentResult<String> {
    let Value::Object(sections) = value else {
        return Err(DocumentError::UnsupportedOperation {
            format: "INI".to_string(),
            operation: "save".to_string(),
            detail: "INI requires a section object".to_string(),
        });
    };
    let mut output = String::new();
    // Root entries first, and not by preference: a `key=value` written after a
    // header belongs to that section, so emitting them later would silently
    // move them.
    for (key, value) in sections {
        let Value::String(value) = value else {
            continue;
        };
        output.push_str(key);
        output.push('=');
        output.push_str(value);
        output.push('\n');
    }
    for (section, value) in sections {
        let Value::Object(entries) = value else {
            // Already emitted above as a root entry; anything else has no INI
            // spelling at all.
            if matches!(value, Value::String(_)) {
                continue;
            }
            return Err(DocumentError::UnsupportedOperation {
                format: "INI".to_string(),
                operation: "save".to_string(),
                detail: format!("`{section}` must be a section object or a root string"),
            });
        };
        output.push('[');
        output.push_str(section);
        output.push_str("]\n");
        for (key, value) in entries {
            let Value::String(value) = value else {
                return Err(DocumentError::UnsupportedOperation {
                    format: "INI".to_string(),
                    operation: "save".to_string(),
                    detail: format!("entry `{section}.{key}` must remain a string"),
                });
            };
            output.push_str(key);
            output.push('=');
            output.push_str(value);
            output.push('\n');
        }
    }
    validate_round_trip(&output, value, "save")?;
    Ok(output)
}

/// Set an INI scalar without reordering sections or entries: an existing entry is
/// rewritten in place, and a missing one is added to its section (created when
/// absent).
pub(crate) fn set_preserving(content: &str, path: &str, value: &Value) -> DocumentResult<String> {
    let Value::String(text) = value else {
        return Err(unsupported("set", "INI values are strings"));
    };
    let mut expected = load(content)?;
    crate::document::set_path(
        &mut expected,
        path,
        value,
        crate::document::Addressing::INDEX_ONLY,
    )?;
    let output = keep_bom(content, |body| edit_entry(body, path, Some(text)))?;
    validate_round_trip(&output, &expected, "set")?;
    Ok(output)
}

/// INI has no quoting or escaping for structural delimiters or edge spaces.
/// Refuse values the writer cannot express instead of silently changing their
/// meaning, dropping a key, or introducing an additional entry.
fn validate_round_trip(output: &str, expected: &Value, operation: &str) -> DocumentResult<()> {
    if load(output).is_ok_and(|parsed| &parsed == expected) {
        return Ok(());
    }
    Err(unsupported(
        operation,
        "INI names and values must round-trip without changing structure or whitespace",
    ))
}

/// Remove an existing INI entry, or a whole section named by one segment,
/// without rewriting the rest of the document.
pub(crate) fn unset_preserving(content: &str, path: &str) -> DocumentResult<String> {
    keep_bom(content, |body| unset_body(body, path))
}

fn unset_body(content: &str, path: &str) -> DocumentResult<String> {
    if let [name] = crate::document::parse_path(path)?.as_slice() {
        let document = IniDocument::parse(content).map_err(|error| with_path(error, path))?;
        // A read of `name` returns the section, so unset must remove it
        // rather than report a path that reads as present not found.
        if !document.has_entry(ROOT, name) && document.has_section(name) {
            return Ok(remove_section(content, name));
        }
    }
    edit_entry(content, path, None)
}

/// Delete the section and its leading comments, preserving the file header.
fn remove_section(content: &str, name: &str) -> String {
    let lines: Vec<_> = content.split_inclusive('\n').collect();
    let mut start = None;
    for (index, line) in lines.iter().enumerate() {
        if let Some(header) = section_header(line) {
            if let Some(start) = start {
                return lines[..start]
                    .iter()
                    .chain(&lines[section_lead(&lines, index)..])
                    .copied()
                    .collect();
            }
            if header == name {
                start = Some(section_lead(&lines, index));
            }
        }
    }
    lines[..start.unwrap_or(lines.len())].concat()
}

fn section_lead(lines: &[&str], header: usize) -> usize {
    let after_content = lines[..header].iter().rposition(|line| {
        let text = line.trim();
        !text.is_empty() && !text.starts_with([';', '#'])
    });
    match after_content {
        Some(index) => index + 1,
        // Only comments and blank lines precede the section, so the first of
        // them opens the file. Those after the last blank line are about this
        // section; those before it are the file's own header.
        None => lines[..header]
            .iter()
            .rposition(|line| line.trim().is_empty())
            .map_or(0, |index| index + 1),
    }
}

/// The section name a line declares, or `None` when it is not a header.
fn section_header(line: &str) -> Option<String> {
    let trimmed = line.trim_end_matches(['\n', '\r']).trim();
    (trimmed.starts_with('[') && trimmed.ends_with(']'))
        .then(|| trimmed[1..trimmed.len() - 1].trim().to_string())
}

/// End `output` with a line terminator so the next line starts on its own.
fn ensure_terminated(output: &mut String, newline: &str) {
    if !output.is_empty() && !output.ends_with('\n') {
        output.push_str(newline);
    }
}

fn edit_entry(content: &str, path: &str, replacement: Option<&str>) -> DocumentResult<String> {
    let segments = crate::document::parse_path(path)?;
    // One segment is a root entry, two are `section.key`. Deeper has no INI
    // spelling: a section cannot nest.
    let (section, key) = match segments.as_slice() {
        [key] => (ROOT.to_string(), key.clone()),
        [section, key] => (section.clone(), key.clone()),
        _ => return Err(unsupported("edit", "INI paths must be key or section.key")),
    };
    let document = IniDocument::parse(content).map_err(|error| with_path(error, path))?;
    let section = &section;
    let key = &key;
    let found = document.has_entry(section, key);
    let newline = if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let lines: Vec<&str> = content.split_inclusive('\n').collect();

    if found {
        let mut current = ROOT.to_string();
        let mut output = String::with_capacity(content.len());
        for line in &lines {
            if let Some(name) = section_header(line) {
                current = name;
            }
            let body = line.trim_suffix('\n');
            let bare = body.trim_suffix('\r');
            let matches = current == section.as_str()
                && bare
                    .trim()
                    .split_once('=')
                    .filter(|(name, _)| !name.starts_with(['#', ';']))
                    .is_some_and(|(name, _)| name.trim() == key);
            if !matches {
                output.push_str(line);
                continue;
            }
            // `unset` drops the line entirely; `set` rewrites only the value,
            // keeping the key's own spacing.
            let Some(value) = replacement else { continue };
            let eq = bare.find('=').unwrap_or(bare.len());
            output.push_str(&bare[..eq + 1]);
            output.push_str(
                &bare[eq + 1..]
                    .chars()
                    .take_while(|character| character.is_whitespace())
                    .collect::<String>(),
            );
            output.push_str(value);
            if body.ends_with('\r') {
                output.push('\r');
            }
            if line.ends_with('\n') {
                output.push('\n');
            }
        }
        return Ok(output);
    }

    let Some(value) = replacement else {
        return Err(DocumentError::PathNotFound {
            path: path.to_string(),
        });
    };
    if section == ROOT && document.has_section(key) {
        return Err(unsupported(
            "edit",
            "an INI root key cannot replace a section of the same name",
        ));
    }
    if section != ROOT && document.has_entry(ROOT, section) {
        return Err(unsupported(
            "edit",
            "an INI section cannot replace a root key of the same name",
        ));
    }

    // A new key belongs at the end of its own section's block. Appending it at
    // end of file instead re-opens a section that already closed, and the
    // duplicate header leaves the document unparseable by the same parser that
    // just wrote it — a successful `set` that destroys the file.
    let mut section_seen = false;
    let mut next_header = None;
    for (index, line) in lines.iter().enumerate() {
        let Some(name) = section_header(line) else {
            continue;
        };
        if section_seen {
            next_header = Some(index);
            break;
        }
        if name == *section {
            section_seen = true;
        }
    }

    let entry = format!("{key}={value}{newline}");
    let mut output = String::with_capacity(content.len() + entry.len());

    // A new root entry goes before the first header. At end of file it would
    // land inside whatever section closes the document — the same silent move
    // `save` avoids, and here it would be a `set` that writes to the wrong key.
    if section == ROOT {
        let first_header = lines
            .iter()
            .position(|line| section_header(line).is_some())
            .unwrap_or(lines.len());
        let first_header = section_lead(&lines, first_header);
        for line in &lines[..first_header] {
            output.push_str(line);
        }
        ensure_terminated(&mut output, newline);
        output.push_str(&entry);
        for line in &lines[first_header..] {
            output.push_str(line);
        }
        return Ok(output);
    }

    match (section_seen, next_header) {
        (true, Some(header)) => {
            let at = section_lead(&lines, header);
            for line in &lines[..at] {
                output.push_str(line);
            }
            ensure_terminated(&mut output, newline);
            output.push_str(&entry);
            for line in &lines[at..] {
                output.push_str(line);
            }
        }
        (true, None) => {
            output.push_str(content);
            ensure_terminated(&mut output, newline);
            output.push_str(&entry);
        }
        (false, _) => {
            output.push_str(content);
            if !output.is_empty() {
                ensure_terminated(&mut output, newline);
                output.push_str(newline);
            }
            output.push_str(&format!("[{section}]{newline}"));
            output.push_str(&entry);
        }
    }
    Ok(output)
}

fn unsupported(operation: &str, detail: &str) -> DocumentError {
    DocumentError::UnsupportedOperation {
        format: "INI".to_string(),
        operation: operation.to_string(),
        detail: detail.to_string(),
    }
}

fn parse_error<T>(line: usize, column: usize, detail: &str) -> DocumentResult<T> {
    Err(DocumentError::ParseError {
        format: "INI Core v1".to_string(),
        detail: format!("line {line}, column {column}: {detail}"),
    })
}

fn with_path(error: DocumentError, path: &str) -> DocumentError {
    match error {
        DocumentError::ParseError { format, detail } => DocumentError::ParseError {
            format,
            detail: format!("path `{path}`: {detail}"),
        },
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{Document, Format};

    #[test]
    fn unrepresentable_edits_leave_the_document_unchanged() {
        let source = "; keep\r\n[section]\r\nkey = old\r\n";
        for (path, value) in [
            ("section.key", "new\nextra=injected"),
            ("section.key", " padded "),
            ("section.new=key", "value"),
            ("section.#hidden", "value"),
            ("section. leading", "value"),
            ("new[section.key", "value"),
        ] {
            let mut document = Document::parse(source, Format::Ini).unwrap();
            let original = document.value().clone();
            assert!(
                document.set(path, Value::String(value.into())).is_err(),
                "{path}"
            );
            assert_eq!(document.source(), source);
            assert_eq!(document.value(), &original);
        }
    }

    #[test]
    fn unset_removes_a_whole_section_and_keeps_the_rest() {
        let source = "top = 1\n[a]\nk = 1\n\n[b]\nk = 2\n";
        let mut document = Document::parse(source, Format::Ini).unwrap();
        assert!(document.unset("/a").unwrap());
        assert_eq!(document.source(), "top = 1\n\n[b]\nk = 2\n");
        assert!(document.value().as_object().unwrap().get("a").is_none());
    }

    #[test]
    fn save_refuses_names_and_values_that_change_when_reparsed() {
        for source in [
            r##"{"key":"value\nextra=injected"}"##,
            r##"{"key":" padded "}"##,
            r##"{"#hidden":"value"}"##,
            r##"{"section":{"key=other":"value"}}"##,
            r##"{"bad]section":{"key":"value"}}"##,
        ] {
            let value = Format::Json.load(source).unwrap();
            assert!(save(&value).is_err());
        }
    }

    #[test]
    fn literal_delimiters_inside_values_still_round_trip() {
        let value = Value::String("new=literal # ; value".into());
        let source = "; keep\r\n[section]\r\nkey = old\r\n";
        let edited = set_preserving(source, "/section/key", &value).unwrap();
        assert_eq!(
            edited,
            "; keep\r\n[section]\r\nkey = new=literal # ; value\r\n"
        );
        let parsed = load(&edited).unwrap();
        assert_eq!(load(&save(&parsed).unwrap()).unwrap(), parsed);
    }
}
