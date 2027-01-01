//! Values built from arguments alone: a path, an object, an array.

use super::{
    CommandError, DocumentOptions, PUBLIC_FIELDS_HINT, encode, holds_protected, output_format,
    refuse_misfit, refuse_open_prompt, refuse_secret_on_argv, unrepresentable,
};
use crate::arguments::repeated_strings;
use crate::item::{self, Channels, Input};
use agent_first_data::cli::{CliStop, ProcessEmitter, ResolvedInvocation};
use agent_first_data::document::{Format as DocumentFormat, PathStep, Value, join_path};

pub(crate) fn bind_path(invocation: &ResolvedInvocation) -> Result<Vec<u8>, CliStop> {
    Ok(join_path(&repeated_strings(invocation, "segment")?).into_bytes())
}

pub(crate) struct Construct {
    output: crate::output::Publication,
    items: Vec<(Option<String>, Input)>,
    object: bool,
    to: DocumentFormat,
    options: DocumentOptions,
}

pub(crate) fn bind_construct(invocation: &ResolvedInvocation) -> Result<Construct, CliStop> {
    let object = invocation.action_id() == "object";
    Ok(Construct {
        output: crate::output::Publication::bind(invocation)?,
        items: item::bind(
            invocation,
            // An array's elements have no names, so none is a secret to ask for.
            if object {
                Channels::Named
            } else {
                Channels::Open
            },
        )?,
        object,
        to: output_format(invocation)?,
        options: DocumentOptions::from_invocation(invocation)?,
    })
}

impl Construct {
    pub(crate) fn run(self, emitter: &mut ProcessEmitter) -> u8 {
        let Construct {
            output,
            items,
            object,
            to,
            options,
        } = self;
        match build(items, object, to, &options) {
            Ok(bytes) => output.publish(emitter, &bytes),
            Err(e) => e.finish(None, emitter),
        }
    }
}

/// Output here is raw, so a protected value is refused, never masked. From
/// outside argv `--reveal-secret` delivers it; from argv nothing does, because
/// the command line has already shown it to every reader of the process list.
fn build(
    items: Vec<(Option<String>, Input)>,
    object: bool,
    to: DocumentFormat,
    options: &DocumentOptions,
) -> Result<Vec<u8>, CommandError> {
    // Known from the arguments, so refused before any source is read.
    if !object && to.requires_object_root() {
        return Err(unrepresentable(to, "only an object can be at its root"));
    }
    if object && matches!(to, DocumentFormat::Table(_)) {
        return Err(unrepresentable(
            to,
            "tables require an array of string-valued objects",
        ));
    }
    let redactor = options.redactor();
    let lint = options.lint_options(to);
    let mut budget = options.budget();
    let mut values = Vec::with_capacity(items.len());
    for (name, input) in items {
        let place = match &name {
            Some(name) => join_path(&[name]),
            None => join_path(&[values.len().to_string()]),
        };
        let refused = || {
            CommandError::runtime(
                "document_secret_redacted",
                format!("`{place}` would hold protected data"),
            )
            .field("path", place.as_str())
            .hint(PUBLIC_FIELDS_HINT)
        };
        let literal = input.is_literal();
        let text = input.is_text();
        let step = name.clone().map_or(PathStep::Element, PathStep::Field);
        let mut route = vec![step];
        refuse_open_prompt(&input, &place, redactor.is_secret_path(&route))?;
        // Nobody is asked for a secret that would then be refused.
        if input.is_prompt() && !options.reveal_secret {
            return Err(refused());
        }
        let value = input.read(&mut budget)?;
        if literal {
            refuse_secret_on_argv(&redactor, &mut route, &value, &place)?;
        } else if !options.reveal_secret && holds_protected(&redactor, &mut route, &value) {
            return Err(refused());
        }
        refuse_misfit(&lint, &route, 0, &value, text, &place)?;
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
    encode(&value, to, "")
}
