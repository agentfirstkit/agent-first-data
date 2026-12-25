//! Visit data fields and schema declarations according to the input's declared role.
//!
//! Each function takes the foreign regions as seen from the value it visits.
//! Inside a region names are not read, so no name reaches the visitor; numbers
//! do, because what a JSON reader keeps exact does not depend on a name.
//! Schema keywords are syntax rather than names, and keep their meaning.

use crate::names::Regions;
use serde_json::{Number, Value};

pub(crate) trait Visitor {
    /// Whether `name` marks its value secret.
    fn is_secret(&self, name: &str) -> bool;
    fn number(&mut self, _value: &Number, _pointer: &str) {}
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
    regions: &Regions<'_>,
) {
    match (schema, key) {
        (true, Some(name)) => schema_member(visitor, None, name, value, pointer, regions),
        (true, None) => declaration(visitor, None, value, pointer, regions),
        (false, _) => field(visitor, key, value, pointer, regions),
    }
}

/// A member's name, unless `regions` says the object holding it is foreign.
fn readable<'n>(regions: &Regions<'_>, name: &'n str) -> Option<&'n str> {
    (!regions.inside()).then_some(name)
}

fn field(
    visitor: &mut impl Visitor,
    key: Option<&str>,
    value: &Value,
    pointer: &str,
    regions: &Regions<'_>,
) {
    if let Some(key) = key {
        visitor.field(key, value, pointer);
    }
    data(visitor, value, pointer, regions);
}

fn data(visitor: &mut impl Visitor, value: &Value, pointer: &str, regions: &Regions<'_>) {
    match value {
        Value::Number(number) => visitor.number(number, pointer),
        Value::Object(fields) => {
            for (name, child) in fields {
                field(
                    visitor,
                    readable(regions, name),
                    child,
                    &join_pointer(pointer, name),
                    &regions.enter(Some(name)),
                );
            }
        }
        Value::Array(items) => {
            let regions = regions.enter(None);
            for (index, item) in items.iter().enumerate() {
                data(visitor, item, &format!("{pointer}/{index}"), &regions);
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
    regions: &Regions<'_>,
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
                    &regions.enter(Some(keyword)),
                );
            }
        }
        Value::Array(items) => {
            let regions = regions.enter(None);
            for (index, item) in items.iter().enumerate() {
                let at = format!("{pointer}/{index}");
                declaration(visitor, property_name, item, &at, &regions);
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
    regions: &Regions<'_>,
) {
    match (keyword, value) {
        ("properties", Value::Object(properties)) => {
            for (name, entry) in properties {
                let at = join_pointer(pointer, name);
                let key = readable(regions, name);
                let regions = regions.enter(Some(name));
                if entry.is_object() || entry.is_boolean() {
                    if let Some(key) = key {
                        visitor.property(key, entry, &at);
                    }
                    declaration(visitor, key, entry, &at, &regions);
                } else {
                    field(visitor, key, entry, &at, &regions);
                }
            }
        }
        ("examples" | "enum", Value::Array(items)) => {
            let regions = regions.enter(None);
            for (index, item) in items.iter().enumerate() {
                let at = format!("{pointer}/{index}");
                literal(visitor, property_name, item, &at, &regions);
            }
        }
        ("default" | "example" | "const", _) => {
            literal(visitor, property_name, value, pointer, regions);
        }
        // The keys of these maps are user-defined names, even when spelled
        // like a schema keyword. Only the entries have declaration semantics.
        (
            "$defs" | "definitions" | "dependentSchemas" | "patternProperties" | "schemas"
            | "paths" | "responses" | "content",
            Value::Object(entries),
        ) => {
            for (name, entry) in entries {
                let at = join_pointer(pointer, name);
                declaration(visitor, None, entry, &at, &regions.enter(Some(name)));
            }
        }
        ("anyOf" | "oneOf" | "allOf" | "not" | "if" | "then" | "else", _) => {
            declaration(visitor, property_name, value, pointer, regions)
        }
        _ => declaration(visitor, None, value, pointer, regions),
    }
}

fn literal(
    visitor: &mut impl Visitor,
    key: Option<&str>,
    value: &Value,
    pointer: &str,
    regions: &Regions<'_>,
) {
    if let Some(key) = key {
        visitor.literal(key, value, pointer);
        // A secret marks the entire literal, including any nested member names.
        if visitor.is_secret(key) {
            return;
        }
    }
    data(visitor, value, pointer, regions);
}

pub(crate) fn parse_json_number_text(text: &str) -> Option<Value> {
    serde_json::from_str::<serde_json::Number>(text)
        .ok()
        .map(Value::Number)
}
