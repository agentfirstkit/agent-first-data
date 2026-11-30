//! Visit data fields and schema declarations according to the input's declared role.

use serde_json::{Number, Value};

pub(crate) trait Visitor {
    fn number(&mut self, _value: &Number, _pointer: &str) {}
    fn string(&mut self, _key: Option<&str>, _value: &str, _pointer: &str) {}
    fn field(&mut self, key: &str, value: &Value, pointer: &str);
    fn literal(&mut self, key: &str, value: &Value, pointer: &str) {
        self.field(key, value, pointer);
    }
    fn property(&mut self, _key: &str, _schema: &Value, _pointer: &str) {}
}

pub(crate) fn join_pointer(base: &str, token: &str) -> String {
    let escaped = token.replace('~', "~0").replace('/', "~1");
    format!("{base}/{escaped}")
}

pub(crate) fn walk(
    visitor: &mut impl Visitor,
    value: &Value,
    key: Option<&str>,
    pointer: &str,
    schema: bool,
) {
    match (schema, key) {
        (true, Some(name)) => schema_member(visitor, None, name, value, pointer),
        (true, None) => declaration(visitor, None, value, pointer),
        (false, Some(name)) => field(visitor, name, value, pointer),
        (false, None) => data(visitor, None, value, pointer),
    }
}

fn field(visitor: &mut impl Visitor, key: &str, value: &Value, pointer: &str) {
    visitor.field(key, value, pointer);
    data(visitor, Some(key), value, pointer);
}

fn data(visitor: &mut impl Visitor, key: Option<&str>, value: &Value, pointer: &str) {
    match value {
        Value::Number(number) => visitor.number(number, pointer),
        Value::String(text) => visitor.string(key, text, pointer),
        Value::Object(fields) => {
            for (name, child) in fields {
                field(visitor, name, child, &join_pointer(pointer, name));
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                data(visitor, key, item, &format!("{pointer}/{index}"));
            }
        }
        _ => {}
    }
}

fn declaration(
    visitor: &mut impl Visitor,
    property_name: Option<&str>,
    value: &Value,
    pointer: &str,
) {
    match value {
        Value::Object(members) => {
            for (keyword, child) in members {
                schema_member(
                    visitor,
                    property_name,
                    keyword,
                    child,
                    &join_pointer(pointer, keyword),
                );
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                declaration(visitor, property_name, item, &format!("{pointer}/{index}"));
            }
        }
        Value::Number(number) => visitor.number(number, pointer),
        _ => {}
    }
}

fn schema_member(
    visitor: &mut impl Visitor,
    property_name: Option<&str>,
    keyword: &str,
    value: &Value,
    pointer: &str,
) {
    match (keyword, value) {
        ("properties", Value::Object(properties)) => {
            for (name, entry) in properties {
                let at = join_pointer(pointer, name);
                if entry.is_object() || entry.is_boolean() {
                    visitor.property(name, entry, &at);
                    declaration(visitor, Some(name), entry, &at);
                } else {
                    field(visitor, name, entry, &at);
                }
            }
        }
        ("examples" | "enum", Value::Array(items)) => {
            for (index, item) in items.iter().enumerate() {
                literal(visitor, property_name, item, &format!("{pointer}/{index}"));
            }
        }
        ("default" | "example" | "const", _) => {
            literal(visitor, property_name, value, pointer);
        }
        // The keys of these maps are user-defined names, even when spelled
        // like a schema keyword. Only the entries have declaration semantics.
        (
            "$defs" | "definitions" | "dependentSchemas" | "patternProperties" | "schemas"
            | "paths" | "responses" | "content",
            Value::Object(entries),
        ) => {
            for (name, entry) in entries {
                declaration(visitor, None, entry, &join_pointer(pointer, name));
            }
        }
        ("anyOf" | "oneOf" | "allOf" | "not" | "if" | "then" | "else", _) => {
            declaration(visitor, property_name, value, pointer)
        }
        _ => declaration(visitor, None, value, pointer),
    }
}

fn literal(visitor: &mut impl Visitor, key: Option<&str>, value: &Value, pointer: &str) {
    if let Some(key) = key {
        visitor.literal(key, value, pointer);
        // A secret marks the entire literal, including any nested member names.
        if crate::suffix::has_suffix_ci(key, "_secret") {
            return;
        }
    }
    data(visitor, key, value, pointer);
}

pub(crate) fn parse_json_number_text(text: &str) -> Option<Value> {
    serde_json::from_str::<serde_json::Number>(text)
        .ok()
        .map(Value::Number)
}
