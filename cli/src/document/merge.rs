//! Raw transformations publish only after all inputs have been read and checked.
use crate::{
    command::Command,
    document::{self, CommandError as Error},
    input::{named_input, read_document, read_max_bytes},
    item::Budget,
    names,
    output::Publication,
    registry,
};
use agent_first_data::{
    Redactor,
    cli::{
        ArgSpec, CliStop, Combination, CommandSpec, OutputSpec, ProcessEmitter, ResolvedInvocation,
    },
    document::{Format, Value},
};
use std::path::{Path, PathBuf};

pub(crate) fn commands(raw: &OutputSpec) -> Vec<CommandSpec> {
    let base = |name: &str, about: &str| {
        CommandSpec::new([name])
            .about(about)
            .arg(
                ArgSpec::positional("file", 0, "FILE")
                    .nonempty()
                    .about("Input or - for stdin"),
            )
            .arg(registry::max_input_bytes_arg())
            .arg(Publication::arg())
            .arg(Publication::replace())
    };
    let shape = |name: &str| {
        Combination::new(name)
            .action(name)
            .required(["file"])
            .optional(["output_file", "replace", "max_input_bytes"])
            .output(raw.clone())
    };
    let more = || {
        ArgSpec::positional("more", 1, "NEXT")
            .nonempty()
            .repeatable()
            .about("Further inputs in order")
    };
    let merge = names::with_naming(
        base("merge", "Deep merge objects left to right. Later values win")
            .reference_note(
                "Reads by file extension, stdin as JSON. Nested objects merge recursively. Null is a value. \
                 Writes a new document without layout or comments. Protected data is refused even if an overlay would hide it.",
            )
            .arg(more())
            .arg(
                ArgSpec::option("--to", "FORMAT")
                    .one_of(registry::format_names(|f| f.can_encode() && !matches!(f, Format::Table(_))))
                    .default("json"),
            )
            .arg(ArgSpec::option("--arrays", "POLICY").one_of(["replace", "append"]).default("replace"))
            .arg(
                ArgSpec::option("--conflict", "POLICY")
                    .one_of(["replace", "error"])
                    .default("replace")
                    .about("On unequal values when no merge rule applies"),
            ),
    )
    .combination(
        shape("merge")
            .required(["more"])
            .optional(names::NAMING)
            .optional(["arrays", "conflict", "to"]),
    );
    vec![merge]
}

pub(crate) struct Transform {
    files: Vec<PathBuf>,
    operation: Operation,
    output: Publication,
    budget: Budget,
}

struct Operation {
    append: bool,
    strict: bool,
    format: Format,
    redactor: Redactor,
}

pub(crate) fn bind(a: &ResolvedInvocation) -> Result<Command, CliStop> {
    let mut files = vec![document::file_argument(a)?];
    if a.declares("more") {
        files.extend(a.texts("more")?.into_iter().map(PathBuf::from));
    }
    if files
        .iter()
        .filter(|f| f.as_path() == Path::new("-"))
        .count()
        > 1
    {
        return Err(CliStop::invalid_argument("Repeated stdin", "Name - once"));
    }
    let operation = Operation {
        append: a.text("arrays")? == "append",
        strict: a.text("conflict")? == "error",
        format: document::output_format(a)?,
        redactor: names::Names::from_invocation(a)?.redactor(),
    };
    Ok(Command::Transform(Box::new(Transform {
        files,
        operation,
        output: Publication::bind(a)?,
        budget: Budget::new(read_max_bytes(a)?),
    })))
}

impl Transform {
    pub(crate) fn run(mut self, emitter: &mut ProcessEmitter) -> u8 {
        match self.bytes() {
            Ok(bytes) => self.output.publish(emitter, &bytes),
            Err(error) => error.finish(None, emitter),
        }
    }

    fn bytes(&mut self) -> Result<Vec<u8>, Error> {
        for path in &self.files {
            if path != Path::new("-") {
                self.output.protect_inputs(std::slice::from_ref(path))?;
            }
        }
        let Operation {
            append,
            strict,
            format,
            redactor,
        } = &self.operation;
        let mut merged = Value::Object(Default::default());
        for path in &self.files {
            let doc = read_document(&named_input(path), None, &mut self.budget)?;
            let value = document::read::selected(doc.value(), "", redactor)?;
            document::condition::check_type(value, "", "object")?;
            merge(&mut merged, value, *append, *strict, &mut Vec::new())
                .map_err(|e| e.field("file", path.display().to_string()))?;
        }
        document::encode(&merged, *format, "")
    }
}

fn merge<'a>(
    base: &mut Value,
    incoming: &'a Value,
    append: bool,
    strict: bool,
    path: &mut Vec<&'a str>,
) -> Result<(), Error> {
    match (base, incoming) {
        (Value::Object(a), Value::Object(b)) => {
            for (key, value) in b {
                if let Some(existing) = a.get_mut(key) {
                    path.push(key);
                    merge(existing, value, append, strict, path)?;
                    path.pop();
                } else {
                    a.insert(key.clone(), value.clone());
                }
            }
        }
        (Value::Array(a), Value::Array(b)) if append => a.extend_from_slice(b),
        (old, new) if strict && !old.equivalent(new) => {
            return Err(
                Error::runtime("merge_conflict", "Unequal values at the same path")
                    .field("path", agent_first_data::document::join_path(path))
                    .hint("Allow replacement or resolve the conflict before merging"),
            );
        }
        (old, new) => *old = new.clone(),
    }
    Ok(())
}
