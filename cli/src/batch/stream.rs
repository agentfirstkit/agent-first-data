//! Protocol-v1 composition. A stage consumes one invocation before it can
//! publish anything. Raw values enter only by explicit request.

use super::{
    ArgSpec, Budget, CliStop, Combination, CommandSpec, Error, Format, OutputSpec, Path, PathBuf,
    ProcessEmitter, Publication, ResolvedInvocation, ResultOf, Source, TableFormat, Value, json,
    named_input, read_bytes, read_document, with_sources,
};
use crate::events::{Selection, consume_streaming};
use agent_first_data::cli::ArgGroup;

pub(super) fn to_arg() -> ArgSpec {
    ArgSpec::option("--to", "FORMAT")
        .one_of(["json", "jsonl", "csv", "tsv"])
        .default("json")
        .about("CSV/TSV need objects, same keys, non-null scalars. Header included")
}

pub(super) fn inputs(
    command: CommandSpec,
    action: &str,
    out: &OutputSpec,
    shape: impl Fn(Combination) -> Combination,
) -> CommandSpec {
    let command = crate::names::with_naming(command);
    let shape = |s: Combination| shape(s).optional(crate::names::NAMING);
    let input = |id: &str, about: &str| {
        shape(
            Combination::new(format!("{action}-{id}"))
                .action(action)
                .about(about)
                .optional(["require_count", "max_input_bytes"])
                .output(out.clone()),
        )
    };
    with_sources(command, action, out, shape)
        .arg(
            ArgSpec::positional("file", 0, "FILE")
                .nonempty()
                .about("Document, table or - for stdin"),
        )
        .arg(crate::registry::input_format_arg(
            crate::registry::read_only_formats(),
        ))
        .arg(ArgSpec::option("--within", "PATH").about("Array in the input document"))
        .arg(
            ArgSpec::option("--require-column", "NAME")
                .nonempty()
                .repeatable()
                .about("Required table column"),
        )
        .arg(ArgSpec::flag("--no-input-header").about("Read all table rows as arrays"))
        .arg(
            ArgSpec::option("--from-events", "FILE")
                .nonempty()
                .about("Finite counted collection or - for stdin"),
        )
        .arg(ArgSpec::flag("--result").about("Read one terminal payload without data"))
        .arg(
            ArgSpec::flag("--uncounted-events")
                .about("Allow external success receipts. Cannot detect lost records"),
        )
        .combination(
            input("document", "Read an array or table")
                .required(["file"])
                .optional(["within", "input_format"])
                .group(ArgGroup::new(["require_column", "no_input_header"])),
        )
        .combination(
            input(
                "events",
                "Read protocol payloads after checking terminal and EOF",
            )
            .required(["from_events"])
            .group(ArgGroup::new(["result", "uncounted_events"])),
        )
}

pub(super) struct Input {
    source: Origin,
}

enum Origin {
    Documents(Source),

    Headerless(PathBuf, TableFormat),
    Raw(
        PathBuf,
        Option<Format>,
        Vec<String>,
        String,
        agent_first_data::Redactor,
    ),
    Events {
        path: PathBuf,
        selection: Selection,
    },
}

impl Input {
    pub(super) fn bind(a: &ResolvedInvocation) -> Result<Self, CliStop> {
        let source = if a.declares("directory") || a.declares("files") {
            Origin::Documents(Source::bind(a)?)
        } else if a.declares("file") {
            let path = PathBuf::from(a.text("file")?);
            let format = crate::input::read_input_format(a)?;
            let within = crate::document::checked_path(
                "--within",
                a.optional_text("within")?.unwrap_or(""),
            )?;
            if a.flag("no_input_header")? {
                let Some(Format::Table(t)) = format.or_else(|| Format::for_path(&path).ok()) else {
                    return Err(CliStop::invalid_argument(
                        "Missing table format",
                        "Use CSV or TSV",
                    ));
                };
                if !within.is_empty() {
                    return Err(CliStop::invalid_argument(
                        "Headerless rows are already an array",
                        "Omit --within",
                    ));
                }
                Origin::Headerless(path, t)
            } else {
                Origin::Raw(
                    path,
                    format,
                    crate::arguments::repeated_strings(a, "require_column")?,
                    within,
                    crate::names::Names::from_invocation(a)?.redactor(),
                )
            }
        } else {
            Origin::Events {
                path: a.optional_text("from_events")?.unwrap_or("-").into(),
                selection: if a.flag("result")? {
                    Selection::ResultPayload
                } else {
                    Selection::Data {
                        counted: !a.flag("uncounted_events")?,
                    }
                },
            }
        };
        Ok(Self { source })
    }

    pub(super) fn visit(
        self,
        output: &Publication,
        budget: &mut Budget,
        mut visit: impl FnMut(&Value) -> ResultOf<()>,
    ) -> ResultOf<Option<Vec<String>>> {
        match self.source {
            Origin::Documents(source) => {
                match &source {
                    Source::Manifest { path, .. } => protect(output, path)?,
                    Source::Directory(dir) => dir.protect(output)?,
                    Source::Named(_) => (),
                }
                let paths = source.paths(budget)?;
                output.protect_inputs(&paths)?;
                for path in paths {
                    let at_file = |error: Error| match error {
                        Error::Document(error) => Error::Value {
                            source: named_input(&path),
                            error: Box::new(error),
                        },
                        other => other.field("file", path.display().to_string()),
                    };
                    let doc = read_document(&named_input(&path), None, budget).map_err(at_file)?;
                    visit(doc.value()).map_err(at_file)?;
                }
            }
            Origin::Headerless(path, format) => {
                protect(output, &path)?;
                let bytes = read_bytes(&path, budget)?;
                let text = std::str::from_utf8(&bytes)
                    .map_err(|_| Error::runtime("stream_invalid_utf8", "Expected a UTF-8 table"))?;
                let rows = format.read_rows(text).map_err(|error| Error::Value {
                    source: named_input(&path),
                    error: Box::new(error),
                })?;
                for (index, row) in rows.into_iter().enumerate() {
                    visit(&row).map_err(|e| e.field("item_index", index))?;
                }
            }
            Origin::Raw(path, format, required, within, redactor) => {
                protect(output, &path)?;
                let resolved_format = format.or_else(|| {
                    if path == Path::new("-") {
                        Some(Format::Json)
                    } else {
                        Format::for_path(&path).ok()
                    }
                });
                if resolved_format == Some(Format::JsonLines)
                    && within.is_empty()
                    && required.is_empty()
                {
                    let source = named_input(&path);
                    let mut route = vec![agent_first_data::document::PathStep::Element];
                    let mut index = 0usize;
                    crate::input::for_each_line_capped(
                        &source,
                        budget.remaining(),
                        |line_no, line| {
                            if line.trim_ascii().is_empty() {
                                return Ok(());
                            }
                            let item = Format::Json.load(line).map_err(|error| {
                                let error = match error {
                                    agent_first_data::document::DocumentError::Parse(parse) => {
                                        agent_first_data::document::DocumentError::Parse(
                                            agent_first_data::document::ParseError {
                                                format: "JSON Lines",
                                                line: Some(line_no),
                                                ..parse
                                            },
                                        )
                                    }
                                    other => other,
                                };
                                Error::Value {
                                    source: source.clone(),
                                    error: Box::new(error),
                                }
                            })?;
                            if matches!(item, agent_first_data::document::Value::String(_))
                                && crate::document::holds_protected(&redactor, &mut route, &item)
                            {
                                return Err(Error::runtime(
                                    "document_secret_redacted",
                                    "Array element contains protected data",
                                )
                                .field("item_index", index));
                            }
                            let current = index;
                            index += 1;
                            visit(&item).map_err(|e| e.field("item_index", current))
                        },
                    )?;
                    return Ok(None);
                }
                let doc = read_document(&named_input(&path), format, budget)?;
                let columns = doc.table_columns().unwrap_or_default();
                for name in required {
                    if !columns.contains(&name) {
                        return Err(Error::runtime(
                            "table_missing_column",
                            "Required column is absent",
                        )
                        .field("column", name));
                    }
                }
                let (mut route, selected) = crate::document::read::query(
                    doc.value(),
                    &within,
                    agent_first_data::document::Addressing::identified(&[]),
                    &redactor,
                    crate::document::read::Access::Value,
                )?;
                // A scalar element inherits the field name of its enclosing array.
                route.push(agent_first_data::document::PathStep::Element);
                for (index, item) in array(selected?)?.iter().enumerate() {
                    if matches!(item, agent_first_data::document::Value::String(_))
                        && crate::document::holds_protected(&redactor, &mut route, item)
                    {
                        return Err(Error::runtime(
                            "document_secret_redacted",
                            "Array element contains protected data",
                        )
                        .field("item_index", index));
                    }
                    visit(item).map_err(|e| e.field("item_index", index))?;
                }
                return Ok(doc.table_columns().map(<[String]>::to_vec));
            }
            Origin::Events { path, selection } => {
                protect(output, &path)?;
                consume_streaming(&named_input(&path), budget.remaining(), selection, visit)?;
            }
        }
        Ok(None)
    }
}

fn protect(output: &Publication, path: &PathBuf) -> ResultOf<()> {
    if path != Path::new("-") {
        output.protect_inputs(std::slice::from_ref(path))?;
    }
    Ok(())
}

fn array(value: &Value) -> ResultOf<&[Value]> {
    value.as_array().map(Vec::as_slice).ok_or_else(|| {
        Error::runtime("stream_expected_array", "Expected an array of items")
            .hint("Point --items at an array, or use --within PATH for a single object")
    })
}

pub(super) fn emit(values: Vec<Value>, emitter: &mut ProcessEmitter) -> u8 {
    let count = values.len();
    for value in values {
        let payload = match serde_json::Value::try_from(value) {
            Ok(value) => value,
            Err(e) => return Error::from(e).finish(None, emitter),
        };
        if emitter.emit_data(payload).is_err() {
            return emitter.exit_code(1);
        }
    }
    emitter.finish_result(json!({"code":"collection", "item_count":count}))
}
