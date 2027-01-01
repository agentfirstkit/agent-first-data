//! YAML format backend. Reads via the noyalib `Value` view; mutates via the
//! lossless `cst::Document` editor so comments, ordering, styles, and untouched
//! source bytes are preserved.

use crate::document::{Addressing, DocumentError, DocumentResult, ParseError, Value};
use noyalib::{
    DuplicateKeyPolicy, Mapping as YamlMapping, ParserConfig, Value as YamlValue,
    cst::{GreenChild, GreenNode, SyntaxKind, parse_document},
    from_str_with_config, to_string,
};

pub fn load(content: &str) -> DocumentResult<Value> {
    let (protected, literals) = protect_exact_numbers(content)?;
    let parser_config = ParserConfig::new()
        .duplicate_key_policy(DuplicateKeyPolicy::Error)
        .lossless_u64_integers(true);
    from_str_with_config::<YamlValue>(&protected, &parser_config)
        .map(|value| value_to_our_value(value, &literals))
        .map_err(rejected)
}

/// The YAML parser's rejection of a source.
fn rejected(error: noyalib::Error) -> DocumentError {
    ParseError::from_parser("YAML", &error).into()
}

/// Replace one value in a YAML source document while retaining all unrelated
/// source bytes. The document layer resolves keyed-list routes to indices before
/// editing.
///
/// Scalars go through the CST's own `set_value`, which matches the site's
/// quoting. Collections cannot: noyalib's `set_value` refuses to grow a scalar
/// site into a sequence or mapping under any circumstances, nor to write a scalar
/// where a collection is, so either is
/// emitted as a block fragment and spliced over the value's span — see
/// `replace_node_in_place`, which also documents what that costs.
pub(crate) fn set_preserving(content: &str, path: &str, value: &Value) -> DocumentResult<String> {
    let segments = crate::document::parse_path(path)?;
    if is_blank_document(content) {
        return set_in_blank_document(content, &segments, value);
    }
    let mut expected = load(content)?;
    let route = Route::through(&expected, &segments)?;
    let yaml_path = route.editor_path(segments.len());
    let mut document = parse_document(content).map_err(rejected)?;
    // The leaf itself may be an alias site: a scalar written there replaces the
    // `*name` reference, which is the key the caller named.
    refuse_shared_nodes(
        &document,
        content,
        &route,
        segments.len().saturating_sub(1),
        "set",
        true,
    )?;
    // Existing leaf: replace in place (preserves the scalar's style). Missing
    // leaf under an existing mapping: add an entry to it.
    // A key the mapping only inherits through a `<<` merge reads as present but
    // has no entry in the source: writing it adds one, which overrides the merge.
    let exists = route.present == segments.len()
        && (route.ends_in_index() || document.key_span(&yaml_path).is_some());
    // Float and small unsigned inputs canonicalize to the reader's numeric
    // variants. Compare that representation while retaining exact literals.
    let canonical = load(&save(value)?)?;
    let is_collection = |value: &Value| matches!(value, Value::Array(_) | Value::Object(_));
    let was_collection = exists
        && is_collection(crate::document::get_path_ref(
            &expected,
            path,
            Addressing::INDEX_ONLY,
        )?);
    crate::document::set_path(&mut expected, path, &canonical, Addressing::INDEX_ONLY)?;
    if !exists {
        return set_new_key(content, &route, path, value, &expected);
    }
    let is_alias = reached_through_alias(&document, &route, segments.len() - 1);
    if is_alias && is_collection(value) {
        // The editor knows how to write a scalar over `*name`.
        document
            .set(&yaml_path, "null")
            .map_err(|error| edit_refused("set", &error))?;
        return replace_null(document.to_string(), path, value, &expected);
    }
    if !is_alias && (was_collection || is_collection(value)) {
        replace_node_in_place(&mut document, content, &route, value)?;
    } else {
        let result = if let Value::Number(text) = value {
            document.set(&yaml_path, text)
        } else if let Value::String(text) = value
            && needs_quotes(text)
        {
            document.set(&yaml_path, &quoted_yaml_string(text))
        } else {
            document.set_value(&yaml_path, &to_noyalib_value(value)?)
        };
        result.map_err(|error| edit_refused("set", &error))?;
    }
    reading_back_as(document.to_string(), &expected, "set")
}

/// Set a key its mapping has no entry for: add the entry with a null, then
/// replace that null as any other value.
fn set_new_key(
    content: &str,
    route: &Route,
    path: &str,
    value: &Value,
    expected: &Value,
) -> DocumentResult<String> {
    let (key, parents) = route
        .segments
        .split_last()
        .ok_or(DocumentError::EmptyPath)?;
    // Missing parents are written together with the value, as one entry of the
    // deepest mapping that exists.
    if route.present < parents.len() {
        let mut nested = value.clone();
        for key in route.segments[route.present + 1..].iter().rev() {
            nested = Value::Object([(key.clone(), nested)].into_iter().collect());
        }
        let prefix = crate::document::join_path(&route.segments[..=route.present]);
        return set_preserving(content, &prefix, &nested);
    }
    let with_entry = insert_null_entry(content, &route.editor_path(parents.len()), key)?;
    replace_null(with_entry, path, value, expected)
}

/// Set `path` in `source`, which is the requested document but for a null there.
fn replace_null(
    source: String,
    path: &str,
    value: &Value,
    expected: &Value,
) -> DocumentResult<String> {
    let mut with_null = expected.clone();
    crate::document::set_path(&mut with_null, path, &Value::Null, Addressing::INDEX_ONLY)?;
    let source = reading_back_as(source, &with_null, "set")?;
    set_preserving(&source, path, value)
}

/// Add `key: null` to the mapping at `parent_path`.
fn insert_null_entry(content: &str, parent_path: &str, key: &str) -> DocumentResult<String> {
    let mut document = parse_document(content).map_err(rejected)?;
    let flow = document
        .span_at(parent_path)
        .and_then(|(start, _)| Flow::starting_at(&document, start));
    if let Some(flow) = flow {
        let entry = Value::Object([(key.to_string(), Value::Null)].into_iter().collect());
        append_in_flow(&mut document, content, &flow, &entry, "set")?;
        return Ok(document.to_string());
    }
    let inserted = document
        .insert_entry(parent_path, key, "null")
        .or_else(|_| document.insert_entry_value(parent_path, key, &YamlValue::Null));
    if let Err(error) = inserted {
        // noyalib finds no anchor in a mapping whose only own entry is
        // a `<<` merge, nor in a sequence item's mapping that holds a
        // single key (`- name: web`, which is exactly what `add` leaves
        // behind); lay the entry out beside the merge key or under the
        // dash itself.
        // Upstream: https://github.com/sebastienrousseau/noyalib/issues/499
        if !insert_beside_merge_key(&mut document, content, parent_path, key, &Value::Null)?
            && !append_to_sequence_item_mapping(
                &mut document,
                content,
                parent_path,
                key,
                &Value::Null,
            )?
        {
            return Err(edit_refused("set", &error));
        }
    }
    // The editor writes a key such as `y` or `on` plain, which YAML 1.1 readers
    // take for a boolean.
    let mut output = document.to_string();
    let entry = Route {
        segments: &[key.to_string()],
        is_index: vec![false],
        present: 1,
    };
    let entry_path = format!("{parent_path}{}", entry.editor_path(1));
    if let Some((start, end)) = document.key_span(&entry_path)
        && yaml_needs_legacy_quotes(&output[start..end])
    {
        output.replace_range(start..end, &quoted_yaml_string(key));
    }
    Ok(output)
}

/// True when `content` holds no YAML node at all: only blank lines, comments,
/// and at most an opening `---`. Such a document reads as null — a blank
/// frontmatter template, a fresh config file — and a `set` starts its mapping.
pub(crate) fn is_blank_document(content: &str) -> bool {
    let mut markers = 0;
    content.lines().all(|line| {
        let line = line.trim();
        if line == "---" {
            markers += 1;
            return markers == 1;
        }
        line.is_empty() || line.starts_with('#')
    })
}

/// Append the mapping `path = value` after whatever comments `content` has.
fn set_in_blank_document(
    content: &str,
    segments: &[String],
    value: &Value,
) -> DocumentResult<String> {
    let mut nested = value.clone();
    for segment in segments.iter().rev() {
        nested = Value::Object([(segment.clone(), nested)].into_iter().collect());
    }
    let rendered = save(&nested)?;
    let body = rendered.strip_prefix("---\n").unwrap_or(&rendered);
    let newline = newline_of(content);
    let mut output = content.to_string();
    if !output.is_empty() && !output.ends_with('\n') {
        output.push_str(newline);
    }
    for line in body.trim_end_matches('\n').split('\n') {
        output.push_str(line);
        output.push_str(newline);
    }
    reading_back_as(output, &load(&save(&nested)?)?, "set")
}

/// Splice a value over the span of an existing one, where either is a
/// collection.
///
/// noyalib's typed `set_value` refuses both, so the
/// only route is a fragment written over the value's byte span. Three details
/// make that safe rather than approximate:
///
/// * The start widens back over the whitespace between the `:` and the old
///   value, because a block collection has to begin on its own line — spliced
///   at the raw span start it would either sit at column 0 or leave the source's
///   own newline behind as a blank line.
/// * The end widens over a trailing `#` comment. The span the CST reports stops
///   before it, so leaving it would re-attach a comment written about the *old*
///   last element to whatever the new one happens to be. Silently moving a
///   comment onto a different value is worse than dropping it with the value it
///   described.
/// * A value that stays on the line of its key or dash goes in front of a comment
///   that is there, which would otherwise swallow it.
///
/// The cost, which has no workaround in this version: comments and blank lines
/// *inside* the replaced collection are dropped, because no API models them as
/// movable. Everything outside the span — surrounding keys, their comments,
/// key order, quote styles, the trailing newline — is preserved byte for byte.
fn replace_node_in_place(
    document: &mut noyalib::cst::Document,
    content: &str,
    route: &Route,
    value: &Value,
) -> DocumentResult<()> {
    let yaml_path = &route.editor_path(route.segments.len());
    let (value_start, value_end) = document.span_at(yaml_path).ok_or_else(|| {
        DocumentError::unsupported("yaml", "set", "the value has no text of its own to replace")
    })?;
    let key_span = document.key_span(yaml_path);
    if is_inside_flow(document, value_start) {
        return document
            .replace_span(value_start, value_end, &flow_fragment(value, "set")?)
            .map_err(|error| edit_refused("set", &error));
    }

    // The indicator the value belongs to, and the column its lines are indented to.
    let (indicator, indent) = match key_span {
        Some((key_start, _)) => (
            SyntaxKind::ColonIndicator,
            line_column_of(content, key_start) + document.indent_unit(),
        ),
        None => (
            SyntaxKind::DashIndicator,
            block_sequence_dash_column(document, content, route, "set")? + 2,
        ),
    };
    let lead_end = tokens(document)
        .into_iter()
        .take_while(|token| token.start < value_start)
        .filter(|token| token.kind == indicator)
        .last()
        // The token can take in the blanks after the indicator, which is one byte.
        .map_or(value_start, |token| token.start + 1);
    let end = end_of_trailing_inline_comment(content, value_end);
    let start = content[..value_start]
        .trim_end_matches([' ', '\t', '\n', '\r'])
        .len();

    let fragment = if matches!(value, Value::Array(_) | Value::Object(_)) {
        block_fragment(value, document.indent_unit(), indent, newline_of(content))?
    } else {
        format!(" {}", flow_fragment(value, "set")?)
    };
    let fragment = match (key_span, fragment.trim_start()) {
        // The first entry of a collection in a sequence starts next to the dash.
        (None, first) => format!(" {first}"),
        _ => fragment,
    };
    let lead = &content[lead_end..start];
    let (start, fragment) = if fragment.starts_with(' ') && lead.trim_start().starts_with('#') {
        (lead_end, format!("{fragment}{lead}"))
    } else {
        (start, fragment)
    };
    document
        .replace_span(start, end, &fragment)
        .map_err(|error| edit_refused("set", &error))
}

/// Append `key: value` to the block mapping at `parent_path` when that mapping
/// is a sequence element. Returns `false` when it is not one, leaving the
/// caller's own error to report.
fn append_to_sequence_item_mapping(
    document: &mut noyalib::cst::Document,
    content: &str,
    parent_path: &str,
    key: &str,
    value: &Value,
) -> DocumentResult<bool> {
    let Some((start, end)) = document.span_at(parent_path) else {
        return Ok(false);
    };
    let Some(dash_column) = preceding_sequence_dash_column(content, start) else {
        return Ok(false);
    };
    if content[start..end].trim_start().starts_with('{') {
        return Ok(false);
    }
    let newline = newline_of(content);
    let entry = Value::Object([(key.to_string(), value.clone())].into_iter().collect());
    let fragment = block_fragment(&entry, document.indent_unit(), dash_column + 2, newline)?;
    let at = end_of_trailing_inline_comment(content, end);
    document
        .replace_span(at, at, &fragment)
        .map_err(|error| edit_refused("set", &error))?;
    Ok(true)
}

/// Add `key: value` as an own entry of the block mapping at `parent_path`,
/// laid out on the line after its `<<` merge key. Returns `false` when the
/// mapping has no such key or its layout is not one this can place an entry in,
/// leaving the caller's own error to report.
///
/// An own entry wins over a merged one, so this is also how a merged key is
/// overridden.
fn insert_beside_merge_key(
    document: &mut noyalib::cst::Document,
    content: &str,
    parent_path: &str,
    key: &str,
    value: &Value,
) -> DocumentResult<bool> {
    // The CST has no key span for `<<`, but a mapping whose only own entry is the
    // merge begins with it.
    // The span of a block mapping includes its first line's indentation.
    let Some(key_start) = document.span_at(parent_path).and_then(|(start, end)| {
        let text = &content[start..end];
        let key_start = start + (text.len() - text.trim_start_matches(' ').len());
        content[key_start..].starts_with("<<").then_some(key_start)
    }) else {
        return Ok(false);
    };
    let line_start = content[..key_start]
        .rfind('\n')
        .map_or(0, |index| index + 1);
    if !content[line_start..key_start]
        .bytes()
        .all(|byte| byte == b' ')
    {
        return Ok(false);
    }
    let column = key_start - line_start;
    let mut at = content[key_start..]
        .find('\n')
        .map_or(content.len(), |offset| key_start + offset);
    // A merge value spread over several lines would put the new entry inside it.
    let next_line = content[at..].trim_start_matches(['\r', '\n']);
    let continues = next_line.lines().next().is_some_and(|line| {
        !line.trim().is_empty() && line.len() - line.trim_start().len() > column
    });
    if continues {
        return Ok(false);
    }
    if at > key_start && content.as_bytes()[at - 1] == b'\r' {
        at -= 1;
    }
    let newline = newline_of(content);
    let entry = Value::Object([(key.to_string(), value.clone())].into_iter().collect());
    let fragment = block_fragment(&entry, document.indent_unit(), column, newline)?;
    document
        .replace_span(at, at, &fragment)
        .map_err(|error| edit_refused("set", &error))?;
    Ok(true)
}

/// Render `value` as the bytes that go after a mapping key.
///
/// An empty collection stays inline (` []`), because a bare `key:` parses as
/// null rather than as an empty sequence — the space is load-bearing. Anything
/// else becomes a block, preceded by a newline and indented under its key.
fn block_fragment(
    value: &Value,
    indent_unit: usize,
    indent: usize,
    newline: &str,
) -> DocumentResult<String> {
    match value {
        Value::Array(items) if items.is_empty() => return Ok(" []".to_string()),
        Value::Object(entries) if entries.is_empty() => return Ok(" {}".to_string()),
        _ => {}
    }
    let config = noyalib::SerializerConfig::new()
        .indent(indent_unit)
        .flow_style(noyalib::FlowStyle::Block);
    // Emitted by noyalib rather than by hand: element quoting has to survive
    // values like `true`, `123`, `a: b` and `#c`, which are only scalars
    // because they are quoted.
    let rendered = render(value, Some(&config))?;
    let pad = " ".repeat(indent);
    let mut fragment = String::new();
    for line in rendered.trim_end_matches(['\r', '\n']).lines() {
        fragment.push_str(newline);
        if line.is_empty() {
            continue;
        }
        fragment.push_str(&pad);
        fragment.push_str(line);
    }
    Ok(fragment)
}

/// Column of `offset` within its line, counting bytes from the line start.
fn line_column_of(content: &str, offset: usize) -> usize {
    let line_start = content[..offset].rfind('\n').map_or(0, |index| index + 1);
    offset - line_start
}

/// End of the `#` comment trailing the value that ends at `value_end`, or
/// `value_end` when the rest of the line holds anything else.
fn end_of_trailing_inline_comment(content: &str, value_end: usize) -> usize {
    let bytes = content.as_bytes();
    let mut index = value_end;
    while index < bytes.len() && matches!(bytes[index], b' ' | b'\t') {
        index += 1;
    }
    if index >= bytes.len() || bytes[index] != b'#' {
        return value_end;
    }
    while index < bytes.len() && bytes[index] != b'\n' {
        index += 1;
    }
    if index > 0 && bytes[index - 1] == b'\r' {
        index -= 1;
    }
    index
}

/// Remove an existing YAML entry through the lossless CST editor.
pub(crate) fn unset_preserving(content: &str, path: &str) -> DocumentResult<String> {
    let segments = crate::document::parse_path(path)?;
    let (leaf, parents) = segments.split_last().ok_or(DocumentError::EmptyPath)?;
    let parent_path = crate::document::join_path(parents);
    let root = load(content)?;
    let parent = if parents.is_empty() {
        &root
    } else {
        crate::document::get_path_ref(&root, &parent_path, Addressing::INDEX_ONLY)?
    };
    let route = Route::through(&root, &segments)?;
    if let (Value::Array(_), Ok(index)) = (parent, leaf.parse::<usize>()) {
        return remove_array_item(content, &route, &parent_path, index);
    }
    route.require_present()?;
    let mut document = parse_document(content).map_err(rejected)?;
    refuse_shared_nodes(
        &document,
        content,
        &route,
        segments.len() - 1,
        "unset",
        false,
    )?;
    document
        .remove(&route.editor_path(segments.len()))
        .map_err(|error| edit_refused("unset", &error))?;
    let mut expected = root;
    crate::document::unset_path(&mut expected, path, Addressing::INDEX_ONLY)?;
    reading_back_as(document.to_string(), &expected, "unset")
}

/// Append an item to an existing YAML sequence, in the block or flow style it
/// already has.
pub(crate) fn append_array_item_preserving(
    content: &str,
    path: &str,
    item: &Value,
) -> DocumentResult<String> {
    let segments = crate::document::parse_path(path)?;
    let loaded = load(content)?;
    let route = Route::through(&loaded, &segments)?;
    let yaml_path = route.editor_path(segments.len());
    let mut document = parse_document(content).map_err(rejected)?;
    refuse_shared_nodes(&document, content, &route, segments.len(), "add", false)?;
    let previous_len = array_at_path(&loaded, path, "add")?.len();
    // An empty sequence has no layout to keep. Under a key it grows into a block;
    // an element, like the root, is filled where it is.
    if previous_len == 0 && !segments.is_empty() && !route.ends_in_index() {
        return set_preserving(content, path, &Value::Array(vec![item.clone()]));
    }
    let mut expected = loaded.clone();
    expected
        .get_path_mut(path)?
        .as_array_mut()
        .ok_or(DocumentError::EmptyPath)?
        .push(load(&save(item)?)?);
    let flow = document
        .span_at(&yaml_path)
        .and_then(|(start, _)| Flow::starting_at(&document, start));
    if let Some(flow) = flow {
        let element = Value::Array(vec![item.clone()]);
        append_in_flow(&mut document, content, &flow, &element, "add")?;
    } else {
        let last = [segments.as_slice(), &[(previous_len - 1).to_string()]].concat();
        let last = Route::through(&loaded, &last)?;
        let dash_column = block_sequence_dash_column(&document, content, &last, "add")?;
        let fragment = yaml_fragment(item, "add")?;
        let fragment = indent_continuation_lines(fragment.trim_end(), dash_column + 2);
        if let Err(error) = document.push_back(&yaml_path, fragment.trim_end()) {
            // The editor finds the last dash only on the line of its value. Its
            // column is known, so lay the item out on the line after the sequence.
            let (_, end) = document
                .span_at(&yaml_path)
                .ok_or_else(|| edit_refused("add", &error))?;
            let end = content[..end].trim_end().len();
            let at = end_of_trailing_inline_comment(content, end);
            let newline = newline_of(content);
            let pad = " ".repeat(dash_column);
            let line = format!("{newline}{pad}- {}", fragment.trim_end());
            document
                .replace_span(at, at, &line)
                .map_err(|_| edit_refused("add", &error))?;
        }
    }
    reading_back_as(document.to_string(), &expected, "add")
}

fn remove_array_item(
    content: &str,
    item: &Route,
    path: &str,
    index: usize,
) -> DocumentResult<String> {
    let operation = "unset";
    item.require_present()?;
    let parents = item.segments.len() - 1;
    let loaded = load(content)?;
    let len = array_at_path(&loaded, path, operation)?.len();
    let mut document = parse_document(content).map_err(rejected)?;
    refuse_shared_nodes(&document, content, item, parents, operation, false)?;
    if len == 1 && index == 0 {
        if parents > 0 {
            return set_preserving(content, path, &Value::Array(Vec::new()));
        }
        let (start, end) = root_value_span(document.syntax(), 0)
            .ok_or_else(|| DocumentError::PathNotFound { path: path.into() })?;
        let end = start + content[start..end].trim_end().len();
        document
            .replace_span(start, end, "[]")
            .map_err(|error| edit_refused(operation, &error))?;
        return reading_back_as(document.to_string(), &Value::Array(Vec::new()), operation);
    }
    if let Err(error) = document.remove(&item.editor_path(parents + 1)) {
        // As for a push, the editor misses a dash that is not on its value's line.
        let (start, end) = block_item_lines(&document, content, item, index)
            .ok_or_else(|| edit_refused(operation, &error))?;
        document
            .replace_span(start, end, "")
            .map_err(|_| edit_refused(operation, &error))?;
    }
    let mut expected = loaded;
    if let Some(items) = expected.get_path_mut(path)?.as_array_mut() {
        items.remove(index);
    }
    reading_back_as(document.to_string(), &expected, operation)
}

/// The lines of element `index` of a block sequence, from its dash to the line of
/// the next one or the end of the sequence.
fn block_item_lines(
    document: &noyalib::cst::Document,
    content: &str,
    item: &Route,
    index: usize,
) -> Option<(usize, usize)> {
    let column = block_sequence_dash_column(document, content, item, "unset").ok()?;
    let (start, end) = document.span_at(&item.editor_path(item.segments.len() - 1))?;
    let end = end_of_trailing_inline_comment(content, end);
    let line_after = content[end..]
        .find('\n')
        .map_or(content.len(), |at| end + at + 1);
    let mut lines = tokens(document)
        .into_iter()
        .filter(|token| {
            token.kind == SyntaxKind::DashIndicator
                && token.start >= start
                && token.start < end
                && line_column_of(content, token.start) == column
        })
        .map(|dash| dash.start - column)
        .chain([line_after]);
    let first = lines.nth(index)?;
    Some((first, lines.next()?))
}

// The root sequence span can include comments and document framing. Its
// significant CST tokens delimit the value while leaving that trivia in place.
fn root_value_span(node: &GreenNode, mut offset: usize) -> Option<(usize, usize)> {
    let mut span: Option<(usize, usize)> = None;
    for child in node.children() {
        let end = offset + child.text_len();
        let child_span = match child {
            GreenChild::Node(inner) => root_value_span(inner, offset),
            GreenChild::Token {
                kind:
                    SyntaxKind::Whitespace
                    | SyntaxKind::Newline
                    | SyntaxKind::Comment
                    | SyntaxKind::Bom
                    | SyntaxKind::Directive
                    | SyntaxKind::DocStart
                    | SyntaxKind::DocEnd,
                ..
            } => None,
            GreenChild::Token { .. } => Some((offset, end)),
        };
        if let Some((first, last)) = child_span {
            span = Some((span.map_or(first, |(start, _)| start), last));
        }
        offset = end;
    }
    span
}

fn array_at_path<'a>(
    value: &'a Value,
    path: &str,
    operation: &str,
) -> DocumentResult<&'a Vec<Value>> {
    let target = crate::document::get_path_ref(value, path, Addressing::INDEX_ONLY)?;
    target
        .as_array()
        .ok_or_else(|| DocumentError::unsupported("yaml", operation, "target is not an array"))
}

/// The column of the dashes of the block sequence that holds the element `route`
/// ends in. Every element of one sequence has the same.
fn block_sequence_dash_column(
    document: &noyalib::cst::Document,
    content: &str,
    route: &Route,
    operation: &str,
) -> DocumentResult<usize> {
    let sequence = route.editor_path(route.segments.len() - 1);
    document
        .span_at(&sequence)
        .and_then(|(start, _)| first_token_of_value(document, start))
        .filter(|token| token.kind == SyntaxKind::DashIndicator)
        .map(|dash| line_column_of(content, dash.start))
        .ok_or_else(|| {
            DocumentError::unsupported(
                "yaml",
                operation,
                "the sequence has no dash to take the indentation from",
            )
        })
}

fn preceding_sequence_dash_column(content: &str, value_start: usize) -> Option<usize> {
    let before = content[..value_start].trim_end_matches([' ', '\t']);
    let dash = before.strip_suffix('-')?.len();
    Some(line_column_of(content, dash))
}

/// One leaf of the syntax tree and where it is in the source.
#[derive(Clone, Copy)]
struct Token {
    kind: SyntaxKind,
    start: usize,
    end: usize,
}

impl Token {
    /// Whether this is layout or a comment rather than part of a value.
    fn is_trivia(self) -> bool {
        matches!(
            self.kind,
            SyntaxKind::Whitespace | SyntaxKind::Newline | SyntaxKind::Comment
        )
    }
}

fn tokens(document: &noyalib::cst::Document) -> Vec<Token> {
    fn collect(node: &GreenNode, mut start: usize, into: &mut Vec<Token>) {
        for child in node.children() {
            let end = start + child.text_len();
            match child {
                GreenChild::Node(inner) => collect(inner, start, into),
                GreenChild::Token { kind, .. } => into.push(Token {
                    kind: *kind,
                    start,
                    end,
                }),
            }
            start = end;
        }
    }
    let mut all = Vec::new();
    collect(document.syntax(), 0, &mut all);
    all
}

/// The first token of the value whose span begins at `start`, past its anchor
/// and tag.
fn first_token_of_value(document: &noyalib::cst::Document, start: usize) -> Option<Token> {
    tokens(document).into_iter().find(|token| {
        token.start >= start
            && !token.is_trivia()
            && !matches!(token.kind, SyntaxKind::AnchorMark | SyntaxKind::TagMark)
    })
}

/// How a token changes the depth of flow nesting.
fn flow_step(kind: SyntaxKind) -> isize {
    match kind {
        SyntaxKind::OpenBracket | SyntaxKind::OpenBrace => 1,
        SyntaxKind::CloseBracket | SyntaxKind::CloseBrace => -1,
        _ => 0,
    }
}

/// Whether `offset` lies between the brackets of a flow collection, where a
/// block collection cannot be written.
fn is_inside_flow(document: &noyalib::cst::Document, offset: usize) -> bool {
    tokens(document)
        .into_iter()
        .take_while(|token| token.start < offset)
        .map(|token| flow_step(token.kind))
        .sum::<isize>()
        > 0
}

/// A flow collection, `[ … ]` or `{ … }`, as far as appending to it needs.
struct Flow {
    /// Where its opening bracket is.
    open: usize,
    /// The end of the opening bracket.
    open_end: usize,
    /// Where its last entry starts and ends, and whether a comma follows it.
    last_entry: Option<(usize, usize, bool)>,
}

impl Flow {
    /// The flow collection that is the value whose span begins at `start`.
    fn starting_at(document: &noyalib::cst::Document, start: usize) -> Option<Self> {
        let open = first_token_of_value(document, start)?;
        if flow_step(open.kind) != 1 {
            return None;
        }
        let mut flow = Self {
            open: open.start,
            open_end: open.end,
            last_entry: None,
        };
        let mut depth = 1;
        for token in tokens(document)
            .into_iter()
            .filter(|token| token.start >= open.end && !token.is_trivia())
        {
            depth += flow_step(token.kind);
            if depth == 0 {
                return Some(flow);
            }
            flow.last_entry = match flow.last_entry {
                Some((start, end, _)) if depth == 1 && token.kind == SyntaxKind::Comma => {
                    Some((start, end, true))
                }
                Some((start, _, false)) => Some((start, token.end, false)),
                _ => Some((token.start, token.end, false)),
            };
        }
        None
    }
}

/// Append the one entry of the collection `entry` to `flow`, on a line of its
/// own when the last entry has one, and followed by a comma when that one is.
fn append_in_flow(
    document: &mut noyalib::cst::Document,
    content: &str,
    flow: &Flow,
    entry: &Value,
    operation: &str,
) -> DocumentResult<()> {
    let fragment = flow_fragment(entry, operation)?;
    let entry = fragment
        .strip_prefix(['[', '{'])
        .and_then(|rest| rest.strip_suffix([']', '}']))
        .unwrap_or(&fragment)
        .trim();
    let (start, end, replacement) = match flow.last_entry {
        None => (flow.open_end, flow.open_end, entry.to_string()),
        Some((entry_start, entry_end, comma)) => {
            // A plain scalar's token can run on into the layout after it.
            let entry_end = entry_start + content[entry_start..entry_end].trim_end().len();
            let line_start = content[..entry_start].rfind('\n').map_or(0, |at| at + 1);
            let indent = &content[line_start..entry_start];
            let after_comma = if comma {
                entry_end + content[entry_end..].find(',').map_or(0, |at| at + 1)
            } else {
                entry_end
            };
            let trailing_comma = if comma { "," } else { "" };
            if line_start > flow.open && indent.trim().is_empty() {
                let line_end = end_of_trailing_inline_comment(content, after_comma);
                let comment = &content[after_comma..line_end];
                let newline = newline_of(content);
                (
                    entry_end,
                    line_end,
                    format!(",{comment}{newline}{indent}{entry}{trailing_comma}"),
                )
            } else {
                (entry_end, after_comma, format!(", {entry}{trailing_comma}"))
            }
        }
    };
    document
        .replace_span(start, end, &replacement)
        .map_err(|error| edit_refused(operation, &error))
}

fn newline_of(content: &str) -> &'static str {
    if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

/// `output`, when it reads back as `expected`. An edit that would leave anything
/// else behind is refused, and so is one whose result does not parse: the source
/// did, so the fault is not in the file.
fn reading_back_as(output: String, expected: &Value, operation: &str) -> DocumentResult<String> {
    if load(&output).is_ok_and(|value| value == *expected) {
        return Ok(output);
    }
    Err(DocumentError::unsupported(
        "yaml",
        operation,
        "the edited source would not hold the requested value",
    ))
}

fn indent_continuation_lines(fragment: &str, indent: usize) -> String {
    if !fragment.contains('\n') {
        return fragment.to_string();
    }
    let padding = " ".repeat(indent);
    let mut output = String::with_capacity(fragment.len() + indent * 4);
    for (index, line) in fragment.split('\n').enumerate() {
        if index > 0 {
            output.push('\n');
            if !line.is_empty() {
                output.push_str(&padding);
            }
        }
        output.push_str(line);
    }
    output
}

/// A JSON Pointer laid over the document it addresses. The text of a segment does
/// not say whether it is a key or an index (`/0` can be either); the container it
/// is applied to does.
struct Route<'a> {
    segments: &'a [String],
    /// For each segment, whether it indexes a sequence.
    is_index: Vec<bool>,
    /// How many leading segments the document holds. The rest are keys to create.
    present: usize,
}

impl<'a> Route<'a> {
    fn through(root: &Value, segments: &'a [String]) -> DocumentResult<Self> {
        let mut route = Self {
            segments,
            is_index: Vec::with_capacity(segments.len()),
            present: 0,
        };
        let mut current = root;
        for (at, segment) in segments.iter().enumerate() {
            let next = match current {
                Value::Object(object) => {
                    route.is_index.push(false);
                    object.get(segment)
                }
                Value::Array(items) => {
                    route.is_index.push(true);
                    let index =
                        segment
                            .parse::<usize>()
                            .map_err(|_| DocumentError::UnregisteredArray {
                                path: crate::document::join_path(&segments[..at]),
                            })?;
                    Some(
                        items
                            .get(index)
                            .ok_or_else(|| DocumentError::IndexOutOfBounds {
                                path: crate::document::join_path(&segments[..=at]),
                                len: items.len(),
                            })?,
                    )
                }
                value => {
                    return Err(DocumentError::NotTraversable {
                        path: crate::document::join_path(&segments[..at]),
                        got: value.kind_name().to_string(),
                    });
                }
            };
            let Some(next) = next else {
                route.is_index.resize(segments.len(), false);
                break;
            };
            current = next;
            route.present += 1;
        }
        Ok(route)
    }

    fn ends_in_index(&self) -> bool {
        self.is_index.last() == Some(&true)
    }

    fn require_present(&self) -> DocumentResult<()> {
        if self.present == self.segments.len() {
            return Ok(());
        }
        Err(DocumentError::PathNotFound {
            path: crate::document::join_path(&self.segments[..=self.present]),
        })
    }

    /// The first `len` segments in the editor's own path grammar, every key in
    /// the quoted form, which can spell any key.
    fn editor_path(&self, len: usize) -> String {
        let mut path = String::new();
        for (segment, is_index) in self.segments.iter().zip(&self.is_index).take(len) {
            if *is_index {
                path.push_str(&format!("[{segment}]"));
            } else {
                let key = segment.replace('\\', "\\\\").replace('"', "\\\"");
                path.push_str(&format!("[\"{key}\"]"));
            }
        }
        path
    }
}

/// The editor's own reason an in-place edit was refused, with the name of the
/// internal routine that raised it and its own advice dropped. Merge keys need
/// no advice here: the edits a `<<` merge affects are recognized structurally
/// before the editor is asked.
fn edit_refused(operation: &str, error: &noyalib::Error) -> DocumentError {
    // `Parse` is how the editor states its own refusals, which name addresses.
    // The others come from reading the source again and can quote it.
    let reason = match error {
        noyalib::Error::Parse(message) => message.clone(),
        _ => "the result would not parse".to_string(),
    };
    let reason = match reason.split_once(": ") {
        Some((routine, rest))
            if !routine.is_empty()
                && routine.bytes().all(|b| b.is_ascii_lowercase() || b == b'_') =>
        {
            rest.to_string()
        }
        _ => reason,
    };
    // Past the first em dash the editor advises in terms of its own verbs,
    // which are not this command's; keep the diagnosis only.
    let diagnosis = reason.split(" \u{2014} ").next().unwrap_or(&reason);
    let detail = format!("cannot safely edit this YAML layout in place: {diagnosis}");
    DocumentError::unsupported("yaml", operation, detail)
}

/// The refusal for an edit whose target is reached through `*alias`.
///
/// Every CST write resolves an alias to its anchor's bytes, so the edit would
/// land in `&alias` and show up at every alias of it — a different key than
/// the caller named. One message for every verb that meets one.
fn through_alias_refused(
    target: &[String],
    site: &[String],
    alias: Option<&str>,
    operation: &str,
) -> DocumentError {
    let alias = alias.map_or_else(|| "a YAML alias".to_string(), |name| format!("`*{name}`"));
    let target = crate::document::join_path(target);
    let site = crate::document::join_path(site);
    let location = if site == target {
        String::new()
    } else {
        format!(" at `{site}`")
    };
    DocumentError::SharedNode {
        operation: operation.to_string(),
        path: target,
        detail: format!(
            "it is reached through the alias {alias}{location}, so the edit would land in the \
             anchored value and change every alias of it; write the alias site itself to give \
             it a value of its own"
        ),
    }
}

/// The refusal for an edit inside a value that `*alias` sites share: the write
/// would show up at every one of them, which is more keys than the one named.
fn shared_by_aliases_refused(
    target: &[String],
    anchored: &[String],
    anchor: &str,
    sites: usize,
    operation: &str,
) -> DocumentError {
    let anchored = crate::document::join_path(anchored);
    DocumentError::SharedNode {
        operation: operation.to_string(),
        path: crate::document::join_path(target),
        detail: format!(
            "`{anchored}` is anchored as `&{anchor}` and aliased at {sites} other site(s), so \
             the edit would change every one of them; write each alias site to give it a value \
             of its own first"
        ),
    }
}

/// The refusal for an edit of a key that a `<<` merge supplies: the mapping has
/// no entry of its own to write or remove, only the one it inherits.
fn inherited_by_merge_refused(target: &[String], operation: &str) -> DocumentError {
    DocumentError::SharedNode {
        operation: operation.to_string(),
        path: crate::document::join_path(target),
        detail: "the mapping inherits this key through a `<<` merge and has no entry of its \
                 own to change in place; `set` it to give the mapping an entry that \
                 overrides the merge"
            .to_string(),
    }
}

/// The anchor whose value begins at `value_start`: the closest one declared
/// before it, since an anchor mark sits directly in front of its value.
fn anchor_before(document: &noyalib::cst::Document, value_start: usize) -> Option<String> {
    document
        .anchors()
        .into_iter()
        .rev()
        .find(|anchor| anchor.mark_span.1 <= value_start)
        .map(|anchor| anchor.name)
}

/// Whether the node that segment `index` of `route` names is an alias.
///
/// `span_at` resolves an alias to its anchor's value, which always sits
/// earlier in the source than the alias site. So a node is reached through an
/// alias exactly when its value starts before something that must precede it:
/// its own key, the end of the previous sequence element, or its parent's
/// start. The value view cannot tell; only positions can.
fn reached_through_alias(document: &noyalib::cst::Document, route: &Route, index: usize) -> bool {
    let site = route.editor_path(index + 1);
    let Some((start, _)) = document.span_at(&site) else {
        return false;
    };
    let precedes = if !route.is_index[index] {
        document.key_span(&site).map(|(_, key_end)| key_end)
    } else {
        let parent = route.editor_path(index);
        match route.segments[index].parse::<usize>() {
            Ok(position) if position > 0 => document
                .span_at(&format!("{parent}[{}]", position - 1))
                .map(|(_, previous_end)| previous_end),
            _ if index > 0 => document
                .span_at(&parent)
                .map(|(parent_start, _)| parent_start),
            _ => None,
        }
    };
    precedes.is_some_and(|end| start < end)
}

/// Refuse an edit whose route runs through nodes it would change beyond the
/// key named. Three shapes, all of them bytes shared with another site:
///
/// * a node reached through an alias (`ref.k` where `ref: *b`), among the first
///   `walked` ones. A writer that replaces the node at `target` itself passes
///   one less than its length, since an alias site written over is the key the
///   caller named;
/// * a node anchored with live aliases (`base` in `base: &b`, `ref: *b`), at any
///   depth including the target: its text is every alias's text;
/// * a key the mapping only inherits through a `<<` merge, which has no entry of
///   its own to write or remove.
fn refuse_shared_nodes(
    document: &noyalib::cst::Document,
    content: &str,
    route: &Route,
    walked: usize,
    operation: &str,
    leaf_may_be_inherited: bool,
) -> DocumentResult<()> {
    let target = route.segments;
    let loaded = load(content)?;
    let mut current = Some(&loaded);
    for (index, segment) in target.iter().enumerate() {
        let prefix = &target[..=index];
        let yaml_prefix = route.editor_path(index + 1);
        current = match current {
            Some(Value::Object(object)) => object.get(segment),
            Some(Value::Array(items)) => segment
                .parse::<usize>()
                .ok()
                .and_then(|position| items.get(position)),
            _ => None,
        };
        let Some((start, _)) = document.span_at(&yaml_prefix) else {
            // A value the reader sees but the source holds no entry for: the
            // mapping inherits it through a merge. Otherwise it is missing, or
            // an implicit null, and nothing below it can be reached.
            if current.is_some()
                && !route.is_index[index]
                && document.key_span(&yaml_prefix).is_none()
                && !(leaf_may_be_inherited && index + 1 == target.len())
            {
                return Err(inherited_by_merge_refused(prefix, operation));
            }
            return Ok(());
        };
        let through_alias = reached_through_alias(document, route, index);
        if through_alias {
            if index >= walked {
                // The alias site itself is being replaced, not the resolved subtree.
                return Ok(());
            }
            return Err(through_alias_refused(
                target,
                prefix,
                anchor_before(document, start).as_deref(),
                operation,
            ));
        }
        if let Some((anchor, sites)) = anchor_with_sites(document, content, start) {
            return Err(shared_by_aliases_refused(
                target, prefix, &anchor, sites, operation,
            ));
        }
    }
    if operation != "add"
        && let Some((start, end)) = document.span_at(&route.editor_path(target.len()))
    {
        for anchor in document.anchors() {
            if anchor.mark_span.0 < start || anchor.mark_span.1 > end {
                continue;
            }
            let external = document
                .aliases_of(&anchor.name)
                .iter()
                .filter(|alias| alias.mark_span.0 < start || alias.mark_span.1 > end)
                .count();
            if external > 0 {
                return Err(shared_by_aliases_refused(
                    target,
                    target,
                    &anchor.name,
                    external,
                    operation,
                ));
            }
        }
    }
    Ok(())
}

/// The anchor attached to the node whose value starts at `value_start` when
/// aliases refer to it, and how many. An anchor mark sits directly in front of
/// the value it names, with nothing but whitespace between.
fn anchor_with_sites(
    document: &noyalib::cst::Document,
    content: &str,
    value_start: usize,
) -> Option<(String, usize)> {
    document.anchors().into_iter().find_map(|anchor| {
        // The reported value span may begin at the mark itself or just after it.
        let attached = anchor.mark_span.0 == value_start
            || content
                .get(anchor.mark_span.1..value_start)
                .is_some_and(|between| between.trim().is_empty());
        if !attached {
            return None;
        }
        let sites = document.aliases_of(&anchor.name).len();
        (sites > 0).then_some((anchor.name, sites))
    })
}

fn to_noyalib_value(value: &Value) -> DocumentResult<YamlValue> {
    match value {
        Value::Null => Ok(YamlValue::Null),
        Value::Bool(value) => Ok(YamlValue::Bool(*value)),
        Value::Integer(value) => Ok(YamlValue::from(*value)),
        Value::Unsigned(value) => Ok(YamlValue::from(*value)),
        Value::Float(value) if value.is_finite() => Ok(YamlValue::from(*value)),
        Value::Float(_) => Err(DocumentError::unsupported(
            "yaml",
            "set",
            "non-finite YAML float is not representable",
        )),
        // See the identical fallback in `format::toml::toml_item`: a
        // float-shaped `Value::Number` literal parses to `f64` cleanly (YAML
        // floats are canonically `f64` at the format level too); an
        // integer-shaped one only exists because it overflows `u64`, so it
        // can never be written through noyalib's numeric `Value`.
        Value::Number(text) if value.is_float() => text
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())
            .map(YamlValue::from)
            .ok_or_else(|| {
                DocumentError::unsupported(
                    "yaml",
                    "set",
                    "float literal is not representable in YAML",
                )
            }),
        Value::Number(_) => Err(DocumentError::unsupported(
            "yaml",
            "set",
            "integer literal exceeds YAML's 64-bit integer range",
        )),
        Value::String(value) => Ok(YamlValue::String(value.clone())),
        Value::Array(values) => Ok(YamlValue::Sequence(
            values
                .iter()
                .map(to_noyalib_value)
                .collect::<DocumentResult<Vec<_>>>()?,
        )),
        Value::Object(values) => {
            let mut mapping = YamlMapping::new();
            for (key, value) in values {
                mapping.insert(key.clone(), to_noyalib_value(value)?);
            }
            Ok(YamlValue::Mapping(mapping))
        }
    }
}

pub fn save(value: &Value) -> DocumentResult<String> {
    render(value, None)
}

/// `value` as one line of flow YAML (`["a\x7Fb"]`), for writing inside a flow
/// collection or in place of an empty one. Emitted by noyalib like every other fragment, so
/// a scalar YAML forbids raw (DEL, C1 controls) is escaped rather than written
/// into source the reader would then reject, and exact numbers keep their
/// spelling.
fn flow_fragment(value: &Value, operation: &str) -> DocumentResult<String> {
    let config = noyalib::SerializerConfig::new().flow_style(noyalib::FlowStyle::Flow);
    let rendered = render(value, Some(&config))?;
    let line = rendered.trim_end_matches(['\r', '\n']);
    if line.contains('\n') {
        return Err(DocumentError::unsupported(
            "yaml",
            operation,
            "the value has no single-line flow spelling",
        ));
    }
    Ok(line.to_string())
}

fn render(value: &Value, config: Option<&noyalib::SerializerConfig>) -> DocumentResult<String> {
    // A line break inside a flow collection is only possible within quotes.
    let one_line = config.is_some_and(|config| config.flow_style == noyalib::FlowStyle::Flow);
    let mut prefix = "__AFDATA_EXACT_NUMBER_".to_string();
    while value_contains_text(value, &prefix) {
        prefix.push('_');
    }
    let mut literals = Vec::new();
    let yaml_val = our_value_to_yaml_value(value, &prefix, one_line, &mut literals)?;
    let rendered = match config {
        Some(config) => noyalib::to_string_value_with_config(&yaml_val, config),
        None => to_string(&yaml_val),
    };
    let mut output = rendered.map_err(|_| super::unrepresentable("YAML", "save"))?;
    for (sentinel, literal) in literals {
        output = output.replace(&sentinel, &literal);
    }
    Ok(output)
}

fn value_to_our_value(v: YamlValue, literals: &std::collections::HashMap<String, String>) -> Value {
    match v {
        YamlValue::Null => Value::Null,
        YamlValue::Bool(b) => Value::Bool(b),
        YamlValue::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::Integer(i)
            } else if let Some(u) = n.as_u64() {
                Value::Unsigned(u)
            } else {
                Value::Float(n.as_f64())
            }
        }
        YamlValue::String(s) => literals
            .get(&s)
            .cloned()
            .map(Value::Number)
            .unwrap_or(Value::String(s)),
        YamlValue::Sequence(seq) => Value::Array(
            seq.into_iter()
                .map(|value| value_to_our_value(value, literals))
                .collect(),
        ),
        YamlValue::Mapping(map) => {
            let mut obj = std::collections::BTreeMap::new();
            for (key, value) in map {
                let key = literals.get(&key).cloned().unwrap_or(key);
                obj.insert(key, value_to_our_value(value, literals));
            }
            Value::Object(obj)
        }
        YamlValue::Tagged(t) => {
            // Tagged values: recurse on inner value
            let (_, value) = t.into_parts();
            value_to_our_value(value, literals)
        }
    }
}

fn our_value_to_yaml_value(
    v: &Value,
    prefix: &str,
    one_line: bool,
    literals: &mut Vec<(String, String)>,
) -> DocumentResult<YamlValue> {
    match v {
        Value::Null => Ok(YamlValue::Null),
        Value::Bool(b) => Ok(YamlValue::Bool(*b)),
        Value::Integer(i) => Ok(YamlValue::Number((*i).into())),
        Value::Unsigned(i) => Ok(YamlValue::Number((*i).into())),
        Value::Float(f) if f.is_finite() => Ok(YamlValue::Number((*f).into())),
        Value::Float(_) => Err(DocumentError::unsupported(
            "yaml",
            "save",
            "non-finite float is not representable in YAML",
        )),
        Value::Number(text) => {
            if !is_json_number(text) {
                return Err(DocumentError::unsupported(
                    "yaml",
                    "save",
                    "invalid number literal",
                ));
            }
            let sentinel = format!("{prefix}{}__", literals.len());
            literals.push((sentinel.clone(), text.clone()));
            Ok(YamlValue::String(sentinel))
        }
        Value::String(s) => Ok(YamlValue::String(protect_yaml_string(
            s, prefix, one_line, literals,
        ))),
        Value::Array(a) => {
            let seq = a
                .iter()
                .map(|value| our_value_to_yaml_value(value, prefix, one_line, literals))
                .collect::<DocumentResult<Vec<_>>>()?;
            Ok(YamlValue::Sequence(seq))
        }
        Value::Object(o) => {
            let mut mapping = YamlMapping::new();
            for (k, v) in o {
                mapping.insert(
                    protect_yaml_string(k, prefix, one_line, literals),
                    our_value_to_yaml_value(v, prefix, one_line, literals)?,
                );
            }
            Ok(YamlValue::Mapping(mapping))
        }
    }
}

fn quoted_yaml_string(text: &str) -> String {
    format!("\"{}\"", crate::formatting::escape_yaml_str(text))
}

fn protect_yaml_string(
    text: &str,
    prefix: &str,
    one_line: bool,
    literals: &mut Vec<(String, String)>,
) -> String {
    if needs_quotes(text) || (one_line && text.contains('\n')) {
        let placeholder = format!("{prefix}{}__", literals.len());
        literals.push((placeholder.clone(), quoted_yaml_string(text)));
        placeholder
    } else {
        text.to_owned()
    }
}

/// Strings written quoted wherever they go. A block scalar that ends in several
/// line breaks takes the blank lines after it for its own, so what it holds would
/// depend on what follows.
fn needs_quotes(text: &str) -> bool {
    yaml_needs_legacy_quotes(text) || text == "\n" || text.ends_with("\n\n")
}

/// Strings whose plain spelling can resolve to a non-string under YAML 1.1.
fn yaml_needs_legacy_quotes(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "" | "y" | "n" | "yes" | "no" | "on" | "off" | "true" | "false" | "null" | "~"
    ) {
        return true;
    }
    let unsigned = lower.strip_prefix(['+', '-']).unwrap_or(&lower);
    if matches!(unsigned, ".inf" | ".nan") {
        return true;
    }
    let number = unsigned.replace('_', "");
    if number.starts_with(|c: char| c.is_ascii_digit() || c == '.')
        && (number.parse::<f64>().is_ok()
            || ["0b", "0o", "0x"]
                .into_iter()
                .zip([2, 8, 16])
                .any(|(prefix, radix)| {
                    number.strip_prefix(prefix).is_some_and(|digits| {
                        !digits.is_empty() && digits.chars().all(|c| c.is_digit(radix))
                    })
                })
            || number.split_once(':').is_some_and(|(first, rest)| {
                !first.is_empty()
                    && first.bytes().all(|c| c.is_ascii_digit())
                    && rest.split(':').all(|part| part.parse::<f64>().is_ok())
            }))
    {
        return true;
    }
    text.as_bytes().get(4) == Some(&b'-')
        && text.as_bytes()[..4].iter().all(u8::is_ascii_digit)
        && text[5..].split_once('-').is_some_and(|(month, day)| {
            (1..=2).contains(&month.len())
                && month.bytes().all(|c| c.is_ascii_digit())
                && day.starts_with(|c: char| c.is_ascii_digit())
        })
}

fn yaml_fragment(value: &Value, operation: &str) -> DocumentResult<String> {
    if let Value::String(text) = value
        && needs_quotes(text)
    {
        return Ok(quoted_yaml_string(text));
    }
    if let Value::Number(text) = value
        && is_json_number(text)
    {
        return Ok(text.clone());
    }
    if matches!(value, Value::Array(_) | Value::Object(_)) {
        return save(value);
    }
    to_string(&to_noyalib_value(value)?).map_err(|_| super::unrepresentable("YAML", operation))
}

fn protect_exact_numbers(
    content: &str,
) -> DocumentResult<(String, std::collections::HashMap<String, String>)> {
    let document = parse_document(content).map_err(|error| match error {
        noyalib::Error::MoreThanOneDocument => {
            let first_end = noyalib::cst::parse_stream(content).ok()
                .and_then(|documents| documents.first().map(|document| document.source().len()));
            let line = first_end.map(|end| content[..end].lines().count() + 1);
            DocumentError::SourceRefused {
                format: "YAML".to_string(),
                detail: match line {
                    Some(line) => format!("multiple documents are not supported (second document starts near line {line})"),
                    None => "multiple documents are not supported".to_string(),
                },
            }
        }
        other => rejected(other),
    })?;
    let mut spans = Vec::new();
    collect_exact_number_spans(document.syntax(), content, 0, &mut spans);
    let mut prefix = "__AFDATA_EXACT_NUMBER_".to_string();
    while content.contains(&prefix) {
        prefix.push('_');
    }
    let mut protected = content.to_string();
    let mut literals = std::collections::HashMap::new();
    for (index, (start, end)) in spans.into_iter().enumerate().rev() {
        let literal = content[start..end].to_string();
        let sentinel = format!("{prefix}{index}__");
        let quoted =
            serde_json::to_string(&sentinel).map_err(|_| super::unrepresentable("YAML", "read"))?;
        protected.replace_range(start..end, &quoted);
        literals.insert(sentinel, literal);
    }
    Ok((protected, literals))
}

fn collect_exact_number_spans(
    node: &GreenNode,
    source: &str,
    base: usize,
    spans: &mut Vec<(usize, usize)>,
) {
    let mut offset = base;
    for child in node.children() {
        match child {
            GreenChild::Node(node) => collect_exact_number_spans(node, source, offset, spans),
            GreenChild::Token {
                kind: SyntaxKind::PlainScalar,
                len,
            } => {
                let token_end = offset + *len as usize;
                let text = source[offset..token_end].trim_end_matches([' ', '\t', '\r', '\n']);
                let end = offset + text.len();
                if should_preserve_number(text) {
                    spans.push((offset, end));
                }
            }
            GreenChild::Token { .. } => {}
        }
        offset += child.text_len();
    }
}

fn should_preserve_number(text: &str) -> bool {
    if !is_json_number(text) {
        return false;
    }
    text.contains(['.', 'e', 'E']) || (text.parse::<i64>().is_err() && text.parse::<u64>().is_err())
}

fn is_json_number(text: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(text).is_ok_and(|value| value.is_number())
}

fn value_contains_text(value: &Value, needle: &str) -> bool {
    match value {
        Value::Number(text) | Value::String(text) => text.contains(needle),
        Value::Array(values) => values
            .iter()
            .any(|value| value_contains_text(value, needle)),
        Value::Object(values) => values
            .iter()
            .any(|(key, value)| key.contains(needle) || value_contains_text(value, needle)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{load, save, set_preserving};
    use crate::document::Value;

    #[test]
    fn new_fields_in_flow_mappings_preserve_their_exact_value_and_source() {
        use crate::document::{Document, Format};
        for (source, path) in [
            ("{}\n", "/field"),
            ("{existing: before}\n", "/field"),
            ("outer: {}\n", "/outer/field"),
            ("# keep\r\n{}\r\n", "/field"),
        ] {
            for value in [
                Value::String("new".into()),
                Value::Bool(true),
                Value::Null,
                Value::Integer(7),
                Value::Unsigned(7),
                Value::Float(2.0),
                Value::Array(Vec::new()),
                Value::Object(Default::default()),
                Value::Number("123456789012345678901234567890".into()),
                Value::Number("0.10000000000000000000001".into()),
            ] {
                let mut document = Document::parse(source, Format::Yaml).unwrap();
                document
                    .set(path, value.clone())
                    .expect("insert into a flow mapping");
                assert_eq!(document.value_at(path).unwrap(), value);
                assert_eq!(
                    load(document.source()).unwrap(),
                    load(&save(document.value()).unwrap()).unwrap()
                );
                if source.starts_with("# keep") {
                    assert!(document.source().starts_with("# keep\r\n"));
                    assert!(document.source().ends_with("\r\n"));
                }
            }
        }
    }

    #[test]
    fn a_refused_key_cannot_fall_back_to_inserting_multiple_entries() {
        use crate::document::{Document, Format};
        let source = "attachments:\n";
        let mut document = Document::parse(source, Format::Yaml).unwrap();
        let original = document.value().clone();
        assert!(
            document
                .set("/one:\ntwo", Value::String("injected".into()))
                .is_err()
        );
        assert_eq!(document.source(), source);
        assert_eq!(document.value(), &original);
    }

    #[test]
    fn preserves_large_integer_and_high_precision_float_literals() {
        let source = concat!(
            "huge: 123456789012345678901234567890\n",
            "precise: 0.1000000000000000055511151231257827\n",
        );
        let value = load(source).expect("load");
        assert_eq!(
            value.get("huge"),
            Some(&Value::Number("123456789012345678901234567890".to_string()))
        );
        assert_eq!(
            value.get("precise"),
            Some(&Value::Number(
                "0.1000000000000000055511151231257827".to_string()
            ))
        );

        let rendered = save(&value).expect("save");
        assert!(rendered.contains("123456789012345678901234567890"));
        assert!(rendered.contains("0.1000000000000000055511151231257827"));
        assert_eq!(load(&rendered).expect("reload"), value);
    }

    #[test]
    fn exact_number_set_keeps_the_literal() {
        let edited = set_preserving(
            "price: 1.0\n",
            "/price",
            &Value::Number("12345678901234567890.123456789".to_string()),
        )
        .expect("set");
        assert_eq!(edited, "price: 12345678901234567890.123456789\n");
        assert_eq!(
            load(&edited).expect("reload").get("price"),
            Some(&Value::Number("12345678901234567890.123456789".to_string()))
        );
    }

    /// The shape that motivated the fragment editor: a frontmatter block a
    /// human has edited, where one collection field changes.
    fn contact_source() -> &'static str {
        "# a leading comment\ndisplay_name: Alice Example\nkind: contact\nemails:\n  - alice@example.com  # work\ntags: []\nrole: ''\n"
    }

    #[test]
    fn replacing_a_collection_keeps_every_other_byte() {
        let edited = set_preserving(
            contact_source(),
            "/tags",
            &Value::Array(vec![Value::String("vip".into())]),
        )
        .expect("an empty sequence can grow");
        assert_eq!(
            edited,
            "# a leading comment\ndisplay_name: Alice Example\nkind: contact\nemails:\n  - alice@example.com  # work\ntags:\n  - vip\nrole: ''\n"
        );

        // Back to empty, and the inline spelling returns rather than a bare key
        // (which would parse as null) or a two-line `tags:\n  []`.
        let cleared = set_preserving(&edited, "/tags", &Value::Array(Vec::new()))
            .expect("a sequence can shrink to empty");
        assert_eq!(cleared, contact_source());
    }

    #[test]
    fn replacing_a_collection_quotes_elements_that_need_it() {
        let edited = set_preserving(
            contact_source(),
            "/tags",
            &Value::Array(vec![
                Value::String("true".into()),
                Value::String("123".into()),
                Value::String("a: b".into()),
                Value::String("#c".into()),
                Value::String(String::new()),
            ]),
        )
        .expect("tricky scalars are the emitter's problem, not ours");
        // Round-trips as the strings that went in, not as bool/int/comment.
        let loaded = load(&edited).expect("the result parses");
        assert_eq!(
            crate::document::get_path(&loaded, "/tags", crate::document::Addressing::INDEX_ONLY)
                .expect("tags"),
            Value::Array(vec![
                Value::String("true".into()),
                Value::String("123".into()),
                Value::String("a: b".into()),
                Value::String("#c".into()),
                Value::String(String::new()),
            ])
        );
    }

    #[test]
    fn replacing_a_collection_takes_the_comment_that_described_it() {
        // The CST's span stops before a trailing comment, so leaving it in
        // place would re-point `# work` at whatever the new last element is.
        let edited = set_preserving(
            "emails:\n  - alice@example.com  # work\nrole: ''\n",
            "/emails",
            &Value::Array(vec![Value::String("bob@example.com".into())]),
        )
        .expect("replace");
        assert_eq!(edited, "emails:\n  - bob@example.com\nrole: ''\n");
        assert!(!edited.contains("# work"), "{edited}");
    }

    #[test]
    fn a_collection_written_over_an_alias_leaves_the_anchor_alone() {
        // `span_at` resolves through the alias to the anchor, so an unguarded
        // splice would rewrite `base` when asked for `other`.
        let own = Value::Array(vec![Value::String("own".into())]);
        for (source, path, expected) in [
            (
                "base: &b\n  - x\nother: *b\n",
                "/other",
                "base: &b\n  - x\nother:\n  - own\n",
            ),
            (
                "base: &b [x]\nlist:\n  - 1\n  - *b\n",
                "/list/1",
                "base: &b [x]\nlist:\n  - 1\n  - - own\n",
            ),
            (
                "base: &b [x]\nmap: {k: *b}\n",
                "/map/k",
                "base: &b [x]\nmap: {k: [own]}\n",
            ),
        ] {
            assert_eq!(set_preserving(source, path, &own).expect(path), expected);
        }
    }

    /// Any text can be a key, and whether a segment is one is up to the container.
    #[test]
    fn every_key_can_be_written_whatever_it_is_spelled_like() {
        use crate::document::{Document, Format, join_path};
        for key in [
            "0", "12", "1.5", "a.b", "[s]", "a[0]", "", "*", "\"q\"", "\\", "a/b", "a~b", "y",
            "# c",
        ] {
            let quoted = serde_json::to_string(key).expect("a JSON string");
            for source in [
                format!("{quoted}: old # c\nlast: [1, 2]\n"),
                format!("{{{quoted}: old, last: [1, 2]}}\n"),
            ] {
                let path = join_path(&[key.to_string()]);
                let mut document = Document::parse(&source, Format::Yaml).unwrap();
                document.set(&path, Value::String("new".into())).expect(key);
                assert_eq!(
                    document.value_at(&path).unwrap(),
                    Value::String("new".into())
                );
                assert!(document.unset(&path).expect(key));
                document
                    .set(&path, Value::Object(Default::default()))
                    .expect(key);
                document
                    .set(&format!("{path}{path}"), Value::Null)
                    .expect(key);
                document.add("/last", Value::Integer(3)).expect(key);
                let written = document.value().clone();
                assert_eq!(load(document.source()).unwrap(), written, "{key}");
            }
        }
    }

    #[test]
    fn a_flow_collection_grows_in_the_layout_it_has() {
        use crate::document::{Document, Format};
        for (source, path, expected) in [
            ("a: [x, y] # c\n", "/a", "a: [x, y, z] # c\n"),
            ("a: [x, y, ]\n", "/a", "a: [x, y, z, ]\n"),
            ("a: [[x], {k: v}]\n", "/a/0", "a: [[x, z], {k: v}]\n"),
            ("a: &n [x]\n", "/a", "a: &n [x, z]\n"),
            (
                "a: [\n  x, # one\n  y  # two\n]\n",
                "/a",
                "a: [\n  x, # one\n  y,  # two\n  z\n]\n",
            ),
            (
                "a: [\r\n  x,\r\n  y,\r\n]\r\n",
                "/a",
                "a: [\r\n  x,\r\n  y,\r\n  z,\r\n]\r\n",
            ),
        ] {
            let mut document = Document::parse(source, Format::Yaml).unwrap();
            document.add(path, Value::String("z".into())).expect(source);
            assert_eq!(document.source(), expected);
        }
    }

    #[test]
    fn a_value_that_takes_one_line_stays_in_front_of_a_comment() {
        use crate::document::{Document, Format};
        let mut document =
            Document::parse("a: # why\n  - x\nb: # how\n  k: v\n", Format::Yaml).unwrap();
        document.unset("/a/0").unwrap();
        document.set("/b", Value::Bool(true)).unwrap();
        assert_eq!(document.source(), "a: [] # why\nb: true # how\n");
    }

    #[test]
    fn a_new_key_can_be_created_with_a_collection_value() {
        let edited = set_preserving(
            "kind: contact\n",
            "/tags",
            &Value::Array(vec![Value::String("vip".into())]),
        )
        .expect("a missing key is inserted");
        assert_eq!(edited, "kind: contact\ntags:\n  - vip\n");

        let empty = set_preserving("kind: contact\n", "/tags", &Value::Array(Vec::new()))
            .expect("a missing key can be inserted empty");
        assert_eq!(empty, "kind: contact\ntags: []\n");
    }

    #[test]
    fn replacing_a_collection_keeps_the_source_newline_style() {
        let edited = set_preserving(
            "kind: contact\r\ntags: []\r\nrole: ''\r\n",
            "/tags",
            &Value::Array(vec![Value::String("vip".into())]),
        )
        .expect("CRLF source");
        assert_eq!(edited, "kind: contact\r\ntags:\r\n  - vip\r\nrole: ''\r\n");
        // No lone LF survives once every CRLF is accounted for.
        assert!(
            !edited.replace("\r\n", "").contains('\n'),
            "mixed endings: {edited:?}"
        );
    }

    #[test]
    fn a_new_key_lands_after_a_bare_null_last_entry() {
        // A mapping whose last entry has no value node (`attachments:` reads as
        // null) gives the CST nothing to anchor an insertion to.
        let source = "kind: draft\nattachments:\n";
        let edited = set_preserving(source, "/sync_intent", &Value::String("send".into()))
            .expect("a new key can follow a bare-null entry");
        assert_eq!(edited, "kind: draft\nattachments:\nsync_intent: send\n");
    }

    #[test]
    fn save_rejects_non_finite_float() {
        let error = save(&Value::Float(f64::NAN)).expect_err("NaN must fail");
        assert!(error.to_string().contains("non-finite"));
    }
}
