//! JSON format backend (via serde_json).

use crate::document::{DocumentError, DocumentResult, Value};

/// Lossless JSON source document. The parsed node tree stores byte spans for
/// every value/member, so editors can replace only the requested span while
/// retaining untouched ordering, whitespace, escapes, and number spelling.
#[derive(Debug)]
pub struct JsonDocument<'a> {
    source: &'a str,
    root: Node,
}

impl<'a> JsonDocument<'a> {
    pub fn parse(source: &'a str) -> DocumentResult<Self> {
        if source.starts_with('\u{feff}') {
            return Err(DocumentError::SourceRefused {
                format: "JSON".to_string(),
                detail: "line 1, column 1: unexpected UTF-8 byte-order mark (BOM)".to_string(),
            });
        }
        let mut parser = Parser::new(source)?;
        let root = parser.parse_value(0)?;
        if parser.skip_ws(root.end) != source.len() {
            return Err(DocumentError::ParseError {
                format: "JSON".to_string(),
                detail: "trailing bytes after root value".to_string(),
            });
        }
        Ok(Self { source, root })
    }

    #[must_use]
    pub fn source(&self) -> &'a str {
        self.source
    }

    #[must_use]
    pub(crate) fn root(&self) -> &Node {
        &self.root
    }
}

/// Set a JSON value at `path` while retaining every byte outside the edited
/// region. JSON has no comments, but this still preserves key order,
/// whitespace, line endings, escapes, and untouched number spellings.
///
/// Matches the in-memory [`crate::document::set_path`] capability:
/// - an existing value (scalar *or* collection) is replaced in place;
/// - a missing leaf, and any missing intermediate parent objects, are created
///   under the deepest existing ancestor object.
pub(crate) fn set_preserving(content: &str, path: &str, value: &Value) -> DocumentResult<String> {
    let segments = crate::document::parse_path(path)?;
    let document = JsonDocument::parse(content)?;
    let root = document.root();
    let mut output = content.to_string();
    if segments.last().is_some_and(|segment| segment == "-")
        && let Some(parent) = resolve(root, &segments[..segments.len() - 1], 0)
        && matches!(parent.kind, NodeKind::Array(_))
    {
        return append_array_item_preserving(
            content,
            &crate::document::join_path(&segments[..segments.len() - 1]),
            value,
        );
    }
    match resolve(root, &segments, 0) {
        Some(target) => {
            // Replace the whole existing node span — scalar or collection. A
            // replaced collection is re-rendered compactly; everything outside
            // its span (and key order) is untouched.
            let replacement = compact_json(value)?;
            output.replace_range(target.start..target.end, &replacement);
        }
        None => {
            // The full path is absent. Find the deepest existing ancestor
            // object, then splice one new member holding the remaining path
            // chain wrapped around the leaf value — creating every missing
            // intermediate object along the way.
            let (insert_at, tail) = deepest_existing_object(root, &segments).ok_or_else(|| {
                DocumentError::UnsupportedOperation {
                    format: "JSON".to_string(),
                    operation: "set".to_string(),
                    detail: "cannot insert a new key into a non-object JSON value".to_string(),
                }
            })?;
            let NodeKind::Object(entries) = &insert_at.kind else {
                unreachable!("deepest_existing_object only returns object nodes");
            };
            let (member_key, rest) = tail.split_first().ok_or(DocumentError::EmptyPath)?;
            let new_key =
                serde_json::to_string(member_key).map_err(|error| serialization_failed(&error))?;
            let layout = Layout::of(content);
            let (position, fragment) = match entries.last() {
                Some((_, last_node)) => {
                    let anchor = last_node.member_start.unwrap_or(last_node.start);
                    let (indent, multiline) = member_indent(content.as_bytes(), anchor);
                    let member_value =
                        nested_member_value(rest, value, multiline, &indent, &layout)?;
                    let fragment = if multiline {
                        format!(",{}{indent}{new_key}: {member_value}", layout.newline)
                    } else {
                        let colon_layout = &content[anchor..last_node.start];
                        let after_key = colon_layout.rfind(':').map_or(":", |colon| {
                            let before = colon_layout[..colon].trim_end().len();
                            &colon_layout[before..]
                        });
                        let separator = if let Some((_, previous)) = entries.iter().rev().nth(1) {
                            &content[previous.end..anchor]
                        } else if after_key.len() > 1 || anchor > insert_at.start + 1 {
                            ", "
                        } else {
                            ","
                        };
                        format!("{separator}{new_key}{after_key}{member_value}")
                    };
                    (last_node.end, fragment)
                }
                None => {
                    let (indent, multiline) = layout.first_member(content, insert_at);
                    let member_value =
                        nested_member_value(rest, value, multiline, &indent, &layout)?;
                    let prefix = if multiline { layout.newline } else { "" };
                    (
                        insert_at.start + 1,
                        format!("{prefix}{indent}{new_key}: {member_value}"),
                    )
                }
            };
            output.insert_str(position, &fragment);
        }
    }
    serde_json::from_str::<serde_json::Value>(&output).map_err(|error| {
        DocumentError::ParseError {
            format: "JSON".to_string(),
            detail: error.to_string(),
        }
    })?;
    Ok(output)
}

/// Compact one-line JSON rendering of a document value.
fn compact_json(value: &Value) -> DocumentResult<String> {
    let json_value = serde_json::Value::try_from(value)?;
    serde_json::to_string(&json_value).map_err(|error| DocumentError::UnsupportedOperation {
        format: "JSON".to_string(),
        operation: "set".to_string(),
        detail: error.to_string(),
    })
}

/// The deepest node reachable along `segments` that is an object, paired with
/// the still-missing tail below it. Returns `None` if that deepest existing
/// node is not an object (so a child key cannot be created under it).
fn deepest_existing_object<'a>(
    root: &'a Node,
    segments: &'a [String],
) -> Option<(&'a Node, &'a [String])> {
    // `segments` itself does not resolve (checked by the caller), so start one
    // level up and walk toward the root; the root (empty prefix) always exists.
    for split in (0..segments.len()).rev() {
        if let Some(node) = resolve(root, &segments[..split], 0) {
            return match node.kind {
                NodeKind::Object(_) => Some((node, &segments[split..])),
                _ => None,
            };
        }
    }
    None
}

/// Render the value for a spliced member: the leaf `value` wrapped in an object
/// for each remaining `tail` segment (`["a","b"] , v` → `{"a":{"b":v}}`).
/// Multiline output is re-indented to sit at `base_indent`.
fn nested_member_value(
    tail: &[String],
    value: &Value,
    multiline: bool,
    base_indent: &str,
    layout: &Layout,
) -> DocumentResult<String> {
    use serde::Serialize as _;
    let mut nested = serde_json::Value::try_from(value)?;
    for segment in tail.iter().rev() {
        let mut object = serde_json::Map::new();
        object.insert(segment.clone(), nested);
        nested = serde_json::Value::Object(object);
    }
    if multiline {
        let mut buffer = Vec::new();
        let formatter = serde_json::ser::PrettyFormatter::with_indent(layout.unit.as_bytes());
        let mut serializer = serde_json::Serializer::with_formatter(&mut buffer, formatter);
        nested
            .serialize(&mut serializer)
            .map_err(|error| serialization_failed(&error))?;
        let pretty = String::from_utf8(buffer).map_err(|error| serialization_failed(&error))?;
        Ok(pretty.replace('\n', &format!("{}{base_indent}", layout.newline)))
    } else {
        serde_json::to_string(&nested).map_err(|error| serialization_failed(&error))
    }
}

/// How a JSON source lays itself out, so spliced text matches it: its line
/// ending and the indentation of one nesting level.
struct Layout {
    newline: &'static str,
    unit: String,
}

impl Layout {
    fn of(content: &str) -> Self {
        let newline = if content.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        // The first indented line is a child of the root container, so its
        // indentation is one level, in whatever characters the file uses.
        let unit = content
            .lines()
            .skip(1)
            .find_map(|line| {
                let indent = &line[..line.len() - line.trim_start_matches([' ', '\t']).len()];
                (!indent.is_empty() && !line.trim().is_empty()).then(|| indent.to_string())
            })
            .unwrap_or_else(|| "  ".to_string());
        Self { newline, unit }
    }

    /// Use the closing delimiter's indent when the empty container spans lines.
    fn first_member(&self, content: &str, container: &Node) -> (String, bool) {
        let close = container.end - 1;
        let (mut indent, multiline) = member_indent(content.as_bytes(), close);
        if multiline && content[container.start..close].contains('\n') {
            indent.push_str(&self.unit);
            (indent, true)
        } else {
            (String::new(), false)
        }
    }
}

/// serde_json could not render a value that is already in hand. Nothing was
/// parsed, so this is not a parse failure.
fn serialization_failed(error: &dyn std::fmt::Display) -> DocumentError {
    DocumentError::UnsupportedOperation {
        format: "JSON".to_string(),
        operation: "set".to_string(),
        detail: format!("value is not representable as JSON: {error}"),
    }
}

/// Indentation of the member whose key begins at `anchor`, and whether that
/// member sits on its own line (so a spliced sibling should too).
fn member_indent(bytes: &[u8], anchor: usize) -> (String, bool) {
    match bytes[..anchor].iter().rposition(|byte| *byte == b'\n') {
        Some(newline)
            if bytes[newline + 1..anchor]
                .iter()
                .all(|byte| matches!(byte, b' ' | b'\t')) =>
        {
            let indent = bytes[newline + 1..anchor]
                .iter()
                .take_while(|byte| matches!(byte, b' ' | b'\t'))
                .map(|byte| *byte as char)
                .collect();
            (indent, true)
        }
        _ => (String::new(), false),
    }
}

/// Remove one existing JSON member or array item while preserving the rest of
/// the source layout. Removing the root value is intentionally unsupported.
pub(crate) fn unset_preserving(content: &str, path: &str) -> DocumentResult<String> {
    let segments = crate::document::parse_path(path)?;
    let document = JsonDocument::parse(content)?;
    let (last, parents) = segments.split_last().ok_or(DocumentError::EmptyPath)?;
    let missing = || DocumentError::PathNotFound {
        path: path.to_string(),
    };
    let parent = resolve(document.root(), parents, 0).ok_or_else(missing)?;
    match &parent.kind {
        NodeKind::Object(entries) => {
            let index = entries
                .iter()
                .rposition(|(key, _)| key == last)
                .ok_or_else(missing)?;
            remove_child(
                content,
                parent,
                index,
                entries.iter().map(|(_, child)| child),
            )
        }
        NodeKind::Array(items) => {
            let index = last
                .parse::<usize>()
                .ok()
                .filter(|&index| index < items.len())
                .ok_or_else(missing)?;
            remove_child(content, parent, index, items.iter())
        }
        NodeKind::Scalar => Err(missing()),
    }
}

/// Append one JSON array item while retaining the existing array's trailing
/// whitespace and all bytes outside the insertion point.
pub(crate) fn append_array_item_preserving(
    content: &str,
    path: &str,
    item: &Value,
) -> DocumentResult<String> {
    let segments = array_path_segments(path)?;
    let mut parser = Parser::new(content)?;
    let root = parser.parse_value(0)?;
    let target = resolve(&root, &segments, 0).ok_or_else(|| DocumentError::PathNotFound {
        path: path.to_string(),
    })?;
    let NodeKind::Array(items) = &target.kind else {
        return Err(DocumentError::UnsupportedOperation {
            format: "JSON".to_string(),
            operation: "add".to_string(),
            detail: "target is not an array".to_string(),
        });
    };
    let layout = Layout::of(content);
    let (position, indent, multiline) = if let Some(last) = items.last() {
        let (indent, multiline) = member_indent(content.as_bytes(), last.start);
        (last.end, indent, multiline)
    } else {
        let (indent, multiline) = layout.first_member(content, target);
        (target.start + 1, indent, multiline)
    };
    let fragment = nested_member_value(&[], item, multiline, &indent, &layout).map_err(
        |error| match error {
            DocumentError::UnsupportedOperation { format, detail, .. } => {
                DocumentError::UnsupportedOperation {
                    format,
                    detail,
                    operation: "add".into(),
                }
            }
            other => other,
        },
    )?;
    let insertion = if items.is_empty() {
        let prefix = if multiline { layout.newline } else { "" };
        format!("{prefix}{indent}{fragment}")
    } else if multiline {
        format!(",{}{indent}{fragment}", layout.newline)
    } else {
        let last = &items[items.len() - 1];
        let gap = if let Some(previous) = items.iter().rev().nth(1) {
            let after_comma = skip_ws_bytes(content.as_bytes(), previous.end) + 1;
            &content[after_comma..last.start]
        } else {
            &content[target.start + 1..last.start]
        };
        format!(",{gap}{fragment}")
    };
    let mut output = content.to_string();
    output.insert_str(position, &insertion);
    Ok(output)
}

/// Remove one item from a JSON array by numeric index without rebuilding the
/// document.
pub(crate) fn remove_array_item_preserving(
    content: &str,
    path: &str,
    index: usize,
) -> DocumentResult<String> {
    let segments = array_path_segments(path)?;
    let mut parser = Parser::new(content)?;
    let root = parser.parse_value(0)?;
    let target = resolve(&root, &segments, 0).ok_or_else(|| DocumentError::PathNotFound {
        path: path.to_string(),
    })?;
    let NodeKind::Array(items) = &target.kind else {
        return Err(DocumentError::UnsupportedOperation {
            format: "JSON".to_string(),
            operation: "remove".to_string(),
            detail: "target is not an array".to_string(),
        });
    };
    if index >= items.len() {
        return Err(DocumentError::IndexOutOfBounds {
            path: path.to_string(),
            index,
            len: items.len(),
        });
    }
    remove_child(content, target, index, items.iter())
}

fn remove_child<'a>(
    content: &str,
    parent: &Node,
    index: usize,
    mut children: impl ExactSizeIterator<Item = &'a Node>,
) -> DocumentResult<String> {
    let count = children.len();
    let start_of = |node: &Node| node.member_start.unwrap_or(node.start);
    let range = if count == 1 {
        parent.start + 1..parent.end - 1
    } else if index == 0 {
        let first = children.next().ok_or(DocumentError::EmptyPath)?;
        let next = children.next().ok_or(DocumentError::EmptyPath)?;
        start_of(first)..start_of(next)
    } else {
        let previous = children.nth(index - 1).ok_or(DocumentError::EmptyPath)?;
        let node = children.next().ok_or(DocumentError::EmptyPath)?;
        if let Some(next) = children.next() {
            start_of(node)..start_of(next)
        } else {
            previous.end..node.end
        }
    };
    let mut output = content.to_string();
    output.replace_range(range, "");
    Ok(output)
}

/// An empty keyed-list prefix names a root array. Other document operations
/// continue to reject an empty dot-path because they require an addressed
/// child.
fn array_path_segments(path: &str) -> DocumentResult<Vec<String>> {
    if path.is_empty() {
        Ok(Vec::new())
    } else {
        crate::document::parse_path(path)
    }
}

fn skip_ws_bytes(source: &[u8], mut position: usize) -> usize {
    while source
        .get(position)
        .is_some_and(|byte| matches!(byte, b' ' | b'\n' | b'\r' | b'\t'))
    {
        position += 1;
    }
    position
}

#[derive(Debug, Clone)]
pub(crate) struct Node {
    start: usize,
    end: usize,
    member_start: Option<usize>,
    kind: NodeKind,
}

#[derive(Debug, Clone)]
enum NodeKind {
    Scalar,
    Object(Vec<(String, Node)>),
    Array(Vec<Node>),
}

fn resolve<'a>(node: &'a Node, segments: &[String], index: usize) -> Option<&'a Node> {
    if index == segments.len() {
        return Some(node);
    }
    match &node.kind {
        NodeKind::Object(entries) => entries
            .iter()
            .rev()
            .find(|(key, _)| key == &segments[index])
            .and_then(|(_, child)| resolve(child, segments, index + 1)),
        NodeKind::Array(items) => segments[index]
            .parse::<usize>()
            .ok()
            .and_then(|item| items.get(item))
            .and_then(|child| resolve(child, segments, index + 1)),
        NodeKind::Scalar => None,
    }
}

struct Parser<'a> {
    source: &'a [u8],
}

impl<'a> Parser<'a> {
    fn new(source: &'a str) -> DocumentResult<Self> {
        // Validate the complete grammar and recursion budget before scanning
        // spans. Otherwise an edit could repair malformed input silently, or
        // unbounded nesting could exhaust the stack before semantic loading.
        serde_json::from_str::<serde_json::Value>(source).map_err(|error| {
            DocumentError::ParseError {
                format: "JSON".to_string(),
                detail: error.to_string(),
            }
        })?;
        Ok(Self {
            source: source.as_bytes(),
        })
    }

    fn parse_value(&mut self, mut position: usize) -> DocumentResult<Node> {
        position = self.skip_ws(position);
        let start = position;
        let Some(byte) = self.source.get(position).copied() else {
            return self.error(position, "expected JSON value");
        };
        let kind = match byte {
            b'{' => self.parse_object(&mut position)?,
            b'[' => self.parse_array(&mut position)?,
            b'"' => {
                position = self.parse_string(position)?;
                NodeKind::Scalar
            }
            _ => {
                position = self.parse_scalar(position)?;
                NodeKind::Scalar
            }
        };
        Ok(Node {
            start,
            end: position,
            member_start: None,
            kind,
        })
    }

    fn parse_object(&mut self, position: &mut usize) -> DocumentResult<NodeKind> {
        *position += 1;
        let mut entries = Vec::new();
        let mut keys = std::collections::HashSet::new();
        loop {
            *position = self.skip_ws(*position);
            if self.source.get(*position) == Some(&b'}') {
                *position += 1;
                return Ok(NodeKind::Object(entries));
            }
            let key_start = *position;
            let key_end = self.parse_string(*position)?;
            let key = serde_json::from_slice::<String>(&self.source[key_start..key_end]).map_err(
                |error| DocumentError::ParseError {
                    format: "JSON".to_string(),
                    detail: error.to_string(),
                },
            )?;
            if !keys.insert(key.clone()) {
                return self.error(key_start, "duplicate object key");
            }
            *position = self.skip_ws(key_end);
            if self.source.get(*position) != Some(&b':') {
                return self.error(*position, "expected `:` after object key");
            }
            *position += 1;
            let child = self.parse_value(*position)?;
            *position = child.end;
            let mut child = child;
            child.member_start = Some(key_start);
            entries.push((key, child));
            *position = self.skip_ws(*position);
            match self.source.get(*position) {
                Some(b',') => *position += 1,
                Some(b'}') => {
                    *position += 1;
                    return Ok(NodeKind::Object(entries));
                }
                _ => return self.error(*position, "expected `,` or `}` in object"),
            }
        }
    }

    fn parse_array(&mut self, position: &mut usize) -> DocumentResult<NodeKind> {
        *position += 1;
        let mut items = Vec::new();
        loop {
            *position = self.skip_ws(*position);
            if self.source.get(*position) == Some(&b']') {
                *position += 1;
                return Ok(NodeKind::Array(items));
            }
            let child = self.parse_value(*position)?;
            *position = child.end;
            items.push(child);
            *position = self.skip_ws(*position);
            match self.source.get(*position) {
                Some(b',') => *position += 1,
                Some(b']') => {
                    *position += 1;
                    return Ok(NodeKind::Array(items));
                }
                _ => return self.error(*position, "expected `,` or `]` in array"),
            }
        }
    }

    fn parse_string(&self, mut position: usize) -> DocumentResult<usize> {
        if self.source.get(position) != Some(&b'"') {
            return self.error(position, "expected JSON string");
        }
        position += 1;
        let mut escaped = false;
        while let Some(byte) = self.source.get(position).copied() {
            position += 1;
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                return Ok(position);
            }
        }
        self.error(position, "unterminated JSON string")
    }

    fn parse_scalar(&self, mut position: usize) -> DocumentResult<usize> {
        let start = position;
        while let Some(byte) = self.source.get(position).copied() {
            if matches!(byte, b',' | b']' | b'}' | b' ' | b'\n' | b'\r' | b'\t') {
                break;
            }
            position += 1;
        }
        if position == start {
            return self.error(position, "empty JSON scalar");
        }
        serde_json::from_slice::<serde_json::Value>(&self.source[start..position])
            .map_err(|error| DocumentError::ParseError {
                format: "JSON".to_string(),
                detail: error.to_string(),
            })
            .map(|_| position)
    }

    fn skip_ws(&self, mut position: usize) -> usize {
        while self
            .source
            .get(position)
            .is_some_and(|byte| matches!(byte, b' ' | b'\n' | b'\r' | b'\t'))
        {
            position += 1;
        }
        position
    }

    fn error<T>(&self, position: usize, detail: &str) -> DocumentResult<T> {
        Err(DocumentError::ParseError {
            format: "JSON".to_string(),
            detail: format!("at byte {position}: {detail}"),
        })
    }
}

pub fn load(content: &str) -> DocumentResult<Value> {
    JsonDocument::parse(content)?;
    serde_json::from_str::<serde_json::Value>(content)
        .map(Value::from)
        .map_err(|e| DocumentError::ParseError {
            format: "JSON".to_string(),
            detail: e.to_string(),
        })
}

pub fn save(value: &Value) -> DocumentResult<String> {
    let json_val = serde_json::Value::try_from(value)?;
    serde_json::to_string_pretty(&json_val).map_err(|e| DocumentError::ParseError {
        format: "JSON".to_string(),
        detail: e.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::{JsonDocument, load, save};
    use crate::document::Value;

    #[test]
    fn duplicate_keys_are_rejected_by_load_and_editor_parser() {
        let source = r#"{"same":1,"same":2}"#;
        assert!(load(source).is_err());
        assert!(JsonDocument::parse(source).is_err());
    }

    #[test]
    fn source_parser_rejects_invalid_strings_and_trailing_commas_before_editing() {
        for source in [r#"{"key":"\q"}"#, "[1,]", r#"{"key":1,}"#] {
            assert!(JsonDocument::parse(source).is_err(), "{source}");
        }
        assert!(
            super::set_preserving(
                r#"{"key":"\q"}"#,
                "key",
                &Value::String("replacement".into()),
            )
            .is_err()
        );
    }

    #[test]
    fn source_parser_bounds_nesting_before_scanning_spans() {
        for depth in [256, 10_000] {
            let source = format!("{}0{}", "[".repeat(depth), "]".repeat(depth));
            assert!(JsonDocument::parse(&source).is_err());
        }
    }

    #[test]
    fn save_rejects_non_finite_float() {
        let error = save(&Value::Float(f64::INFINITY)).expect_err("infinity must fail");
        assert!(error.to_string().contains("non-finite"));
    }
}
