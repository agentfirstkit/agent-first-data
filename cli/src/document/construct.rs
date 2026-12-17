//! Values built from arguments alone: a path, an object, an array.

use super::{CommandError, finish_raw};
use super::{DocumentOptions, encode, holds_protected, output_format};
use crate::arguments::repeated_strings;
use crate::item::{self, Channels, Input};
use agent_first_data::document::{Format as DocumentFormat, PathStep, Value, join_path};
use agent_first_data::{CliStop, ProcessEmitter, ResolvedInvocation};

pub(crate) fn bind_path(invocation: &ResolvedInvocation) -> Result<Vec<u8>, CliStop> {
    Ok(join_path(&repeated_strings(invocation, "segment")?).into_bytes())
}

pub(crate) struct Construct {
    items: Vec<(Option<String>, Input)>,
    object: bool,
    to: DocumentFormat,
    options: DocumentOptions,
}

pub(crate) fn bind_construct(invocation: &ResolvedInvocation) -> Result<Construct, CliStop> {
    Ok(Construct {
        items: item::bind(invocation, Channels::Open)?,
        object: invocation.action_id() == "object",
        to: output_format(invocation)?,
        options: DocumentOptions::from_invocation(invocation)?,
    })
}

impl Construct {
    pub(crate) fn run(self, emitter: &mut ProcessEmitter) -> u8 {
        let Construct {
            items,
            object,
            to,
            options,
        } = self;
        finish_raw(build(items, object, to, &options), &options, emitter)
    }
}

/// An explicit literal is taken as given; a value from outside argv is refused
/// when it, or the place it lands, is protected — never masked.
fn build(
    items: Vec<(Option<String>, Input)>,
    object: bool,
    to: DocumentFormat,
    options: &DocumentOptions,
) -> Result<Vec<u8>, CommandError> {
    // Known from the arguments, so refused before any source is read.
    if !object && to.requires_object_root() {
        return Err(CommandError::runtime(
            "document_unrepresentable",
            format!("{} holds only an object at its root", to.cli_name()),
        ));
    }
    let redactor = options.redactor();
    let mut budget = options.budget();
    let mut values = Vec::with_capacity(items.len());
    for (name, input) in items {
        let external = !input.is_literal();
        let value = input.read(&mut budget)?;
        let step = name.clone().map_or(PathStep::Element, PathStep::Field);
        if external && !options.reveal_secret && holds_protected(&redactor, &mut vec![step], &value)
        {
            return Err(CommandError::runtime(
                "document_secret_redacted",
                "a value read from outside argv is protected; pass --reveal-secret",
            ));
        }
        values.push((name, value));
    }
    let value = if object {
        Value::Object(
            values
                .into_iter()
                .filter_map(|(name, value)| Some((name?, value)))
                .collect(),
        )
    } else {
        Value::Array(values.into_iter().map(|(_, value)| value).collect())
    };
    encode(&value, to)
}
