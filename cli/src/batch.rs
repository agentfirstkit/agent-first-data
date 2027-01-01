//! Batch and protocol consumers share an input budget, projection and count checks.
mod stream;
mod summary;
use crate::document::condition::{Condition, check_type, where_arg};
mod transaction;
use crate::{
    arguments::expected,
    command::Command,
    document::{
        self, CommandError as Error,
        read::{Access, query},
    },
    file::list::{self, Directory},
    input::{named_input, read_document},
    item::Budget,
    output::Publication,
    registry::max_input_bytes_arg,
};
use agent_first_data::{
    Redactor,
    cli::{
        ArgGroup, ArgSpec, CliStop, Combination, CommandSpec, OutputSpec, ProcessEmitter,
        ResolvedInvocation,
    },
    document::{Addressing, Format, TableFormat, Value},
    file, json_result,
};
use serde_json::json;
use std::path::{Path, PathBuf};

type ResultOf<T> = Result<T, Error>;

fn invalid(message: impl Into<String>) -> Error {
    Error::runtime("batch_failed", message)
}

fn failure(error: impl std::fmt::Display) -> Error {
    invalid(error.to_string())
}

pub(crate) fn count_arg(what: &str) -> ArgSpec {
    ArgSpec::option("--require-count", "N")
        .integer_in(0..=ArgSpec::MAX_INTEGER)
        .about(format!("Exact {what} [any]"))
}

pub(crate) fn min_count_arg(what: &str) -> ArgSpec {
    ArgSpec::option("--min-count", "N")
        .integer_in(0..=ArgSpec::MAX_INTEGER)
        .about(format!("Minimum {what} [0]"))
}

pub(crate) fn count(expected: Option<usize>, actual: usize) -> ResultOf<()> {
    if let Some(n) = expected
        && actual != n
    {
        return Err(Error::runtime(
            "count_mismatch",
            format!("Expected {n} matches, found {actual}"),
        )
        .field("expected_count", n)
        .field("matched_count", actual));
    }
    Ok(())
}

pub(crate) fn min_count(minimum: Option<usize>, actual: usize) -> ResultOf<()> {
    if let Some(n) = minimum
        && actual < n
    {
        return Err(Error::runtime(
            "count_mismatch",
            format!("Expected at least {n} matches, found {actual}"),
        )
        .field("min_count", n)
        .field("matched_count", actual));
    }
    Ok(())
}

/// Document consumers accept exactly one source. Directory-only options cannot
/// be applied to a manifest and are excluded from its help shape.
fn with_sources(
    cmd: CommandSpec,
    action: &str,
    output: &OutputSpec,
    build: impl Fn(Combination) -> Combination,
) -> CommandSpec {
    let command = list::with_filters(cmd)
        .arg(
            ArgSpec::option("--directory", "DIR")
                .nonempty()
                .about("Scan regular files, including hidden names"),
        )
        .arg(
            ArgSpec::option("--files", "FILE")
                .nonempty()
                .about("JSON array of paths relative to --root. - for stdin"),
        )
        .arg(
            ArgSpec::option("--root", "DIR")
                .nonempty()
                .about("Base directory for manifest entries"),
        )
        .arg(ArgSpec::flag("--leaf-only").about("Reject directory components in manifest names"))
        .arg(count_arg(match action {
            "file_copy_many" => "matched files",
            "plan_apply" | "plan_check" => "matched files or plan operations",
            _ => "final items",
        }))
        .arg(max_input_bytes_arg());
    let shape = |id: &str, description: &str| {
        build(
            Combination::new(format!("{action}-{id}"))
                .action(action)
                .about(description)
                .required([id])
                .optional(["require_count", "max_input_bytes"])
                .output(output.clone()),
        )
    };
    command
        .combination(shape("directory", "Scan a directory").optional(list::FILTERS))
        .combination(
            shape("files", "Read a JSON manifest")
                .required(["root"])
                .optional(["leaf_only"]),
        )
}

pub(crate) fn preserve_arg() -> ArgSpec {
    ArgSpec::option("--preserve", "ATTRIBUTE")
        .one_of(["times", "owner", "acl"])
        .repeatable()
        .about("Preserve source metadata on new files")
}
pub(crate) fn stage_spec(cmd: CommandSpec, out: &OutputSpec) -> CommandSpec {
    let manifest_limit = ArgSpec::option("--max-input-bytes", "BYTES")
        .integer_in(1..=ArgSpec::MAX_INTEGER)
        .default_integer(agent_first_data::document::DEFAULT_MAX_BYTES as i64)
        .about(
            "Maximum manifest or line-list bytes (copied files are streamed without this limit)",
        );
    list::with_filters(cmd)
        .arg(preserve_arg())
        .arg(ArgSpec::flag("--replace").about("Permit replacing existing regular files"))
        .arg(
            ArgSpec::option("--destination", "DIR")
                .nonempty()
                .about("Existing directory for verified copies by basename"),
        )
        .arg(
            ArgSpec::option("--directory", "DIR")
                .nonempty()
                .about("Directory to scan"),
        )
        .arg(
            ArgSpec::option("--files", "FILE")
                .nonempty()
                .about("JSON array of paths relative to --root. - for stdin"),
        )
        .arg(
            ArgSpec::option("--root", "DIR")
                .nonempty()
                .about("Base directory for manifest entries"),
        )
        .arg(
            ArgSpec::option("--file", "FILE")
                .nonempty()
                .repeatable()
                .about(
                    "Source regular file to copy into --destination (repeat for multiple files)",
                ),
        )
        .arg(ArgSpec::flag("--leaf-only").about("Reject directory components in manifest names"))
        .arg(ArgSpec::flag("--preserve-tree").about("Create missing relative parent directories"))
        .arg(lines_arg())
        .arg(ArgSpec::flag("--skip-empty").about("Ignore empty lines, retaining whitespace"))
        .arg(count_arg("matched files"))
        .arg(min_count_arg("matched files"))
        .arg(manifest_limit)
        .combination(
            Combination::new("file_copy_many-directory")
                .action("file_copy_many")
                .about("Scan a directory")
                .required(["directory", "destination"])
                .optional(list::FILTERS)
                .optional([
                    "preserve_tree",
                    "preserve",
                    "under",
                    "under_tmp",
                    "replace",
                    "require_count",
                    "min_count",
                ])
                .output(out.clone()),
        )
        .combination(
            Combination::new("file_copy_many-files")
                .action("file_copy_many")
                .about("Read a JSON manifest")
                .required(["files", "root", "destination"])
                .optional([
                    "leaf_only",
                    "preserve_tree",
                    "preserve",
                    "under",
                    "under_tmp",
                    "replace",
                    "require_count",
                    "min_count",
                    "max_input_bytes",
                ])
                .output(out.clone()),
        )
        .combination(
            Combination::new("file-copy-lines")
                .action("file_copy_many")
                .about("Copy paths from UTF-8 lines")
                .required(["from_lines", "root", "destination"])
                .optional([
                    "preserve_tree",
                    "preserve",
                    "leaf_only",
                    "skip_empty",
                    "under",
                    "under_tmp",
                    "replace",
                    "require_count",
                    "min_count",
                    "max_input_bytes",
                ])
                .output(out.clone()),
        )
        .combination(
            Combination::new("file-copy-named")
                .action("file_copy_many")
                .about("Copy named files into --destination")
                .required(["file", "destination"])
                .optional([
                    "preserve",
                    "under",
                    "under_tmp",
                    "replace",
                    "require_count",
                    "min_count",
                ])
                .output(out.clone()),
        )
}

fn lines_arg() -> ArgSpec {
    ArgSpec::option("--from-lines", "FILE")
        .nonempty()
        .about("UTF-8, LF or CRLF. - for stdin")
}

fn strings(bytes: &[u8]) -> ResultOf<std::str::Lines<'_>> {
    std::str::from_utf8(bytes)
        .map(str::lines)
        .map_err(|_| invalid("Expected UTF-8 lines"))
}

fn filters(mut command: CommandSpec) -> CommandSpec {
    for id in crate::document::condition::EQUALITY
        .into_iter()
        .chain(crate::document::condition::ORDERED)
    {
        command = command.arg(crate::document::condition::argument(id).repeatable());
    }
    command
        .arg(where_arg().repeatable())
        .arg(
            ArgSpec::option("--where-has", "PATH")
                .repeatable()
                .about("Require a present path"),
        )
        .arg(
            ArgSpec::option("--where-missing", "PATH")
                .repeatable()
                .about("Require an absent path"),
        )
}
fn filter_group() -> ArgGroup {
    ArgGroup::new(
        crate::document::condition::EQUALITY
            .into_iter()
            .chain(crate::document::condition::ORDERED),
    )
    .keyed_by("where")
    .repeatable()
}
fn projection_args(command: CommandSpec) -> CommandSpec {
    let range = |name| ArgSpec::option(name, "N").integer_in(0..=ArgSpec::MAX_INTEGER);
    filters(command)
        .arg(
            ArgSpec::option("--to", "FORMAT")
                .one_of(["json", "jsonl", "csv", "tsv", "lines", "nul"])
                .default("json")
                .about("Export encoding for --raw or --output-file"),
        )
        .arg(ArgSpec::flag("--no-header").about("Omit exported table header"))
        .arg(
            ArgSpec::option("--sort-by", "PATH")
                .repeatable()
                .about("Stable lexicographic key"),
        )
        .arg(
            ArgSpec::option("--unique-by", "PATH")
                .repeatable()
                .about("Deduplicate by key, first wins"),
        )
        .arg(
            ArgSpec::option("--order", "ORDER")
                .one_of(["asc", "desc"])
                .about("Sort direction [asc]"),
        )
        .arg(ArgSpec::flag("--numeric").about("Parse decimal strings for sorting"))
        .arg(range("--offset").about("Skip records"))
        .arg(range("--limit").about("Maximum returned records"))
        .arg(range("--min-count").about("Minimum final count"))
        .arg(range("--max-count").about("Maximum final count"))
        .arg(crate::registry::require_type_arg("Final type"))
        .arg(ArgSpec::flag("--nonempty").about(
            "Require nonempty strings in final output (use --require PATH --type nonempty-string for fields)",
        ))
        .arg(
            ArgSpec::option("--require", "PATH")
                .repeatable()
                .about("Field check at this step"),
        )
        .arg(
            ArgSpec::option("--type", "TYPE")
                .one_of(
                    document::TYPE_REQUIREMENTS
                        .into_iter()
                        .chain(["nonempty-string"]),
                )
                .repeatable()
                .about("Required field type"),
        )
        .arg(
            ArgSpec::option("--field", "NAME")
                .nonempty()
                .repeatable()
                .about("Unique column. Excludes --select"),
        )
        .arg(
            ArgSpec::option("--at", "PATH")
                .repeatable()
                .about("Column source pointer"),
        )
        .arg(
            ArgSpec::option("--items", "PATH")
                .repeatable()
                .about("Expand array before --select or --field"),
        )
        .arg(ArgSpec::option("--select", "PATH").about("One value per row [root]"))
        .arg(ArgSpec::flag("--sort").about("Sort strings by Unicode scalar value"))
        .arg(ArgSpec::flag("--unique").about("Strings, first wins"))
        .arg(Publication::arg())
        .arg(Publication::replace())
}

fn projection_shape(shape: Combination) -> Combination {
    shape
        .optional([
            "items",
            "where_has",
            "where_missing",
            "select",
            "order",
            "numeric",
            "offset",
            "limit",
            "min_count",
            "max_count",
            "no_header",
            "require_type",
            "nonempty",
            "output_file",
            "replace",
            "to",
        ])
        .group(filter_group())
        .group(ArgGroup::new(["unique", "unique_by"]))
        .group(ArgGroup::new(["sort", "sort_by"]))
        .group(ArgGroup::new(["type"]).repeatable().keyed_by("require"))
        .group(ArgGroup::new(["at"]).repeatable().keyed_by("field"))
}

pub(crate) fn commands(raw: &OutputSpec, out: &OutputSpec) -> Vec<CommandSpec> {
    let collect=CommandSpec::new(["query"]).about("Expand arrays, check and filter in order, project, deduplicate, sort and slice rows")
      .reference_note("Pointers start at the row or event payload. Place --require before --where to validate all rows, after it to check survivors. --no-header omits output headers. --no-input-header reads arrays.");
    let collect = stream::inputs(projection_args(collect), "query", raw, projection_shape);
    let mut cmds = vec![
        collect,
        summary::spec(raw),
        CommandSpec::new(["plan"]).about("Preflight or apply a group of file changes"),
    ];

    for (verb, id, about) in [
        (
            "check",
            "plan_check",
            "Preflight all operations without writing",
        ),
        (
            "apply",
            "plan_apply",
            "Preflight, apply and verify with rollback on failure",
        ),
    ] {
        let mut cmd = CommandSpec::new(["plan", verb]);
        let (group, presence) = crate::registry::guard_arguments(&mut cmd);
        cmds.push(
            with_sources(cmd
                .about(about)
                .arg(ArgSpec::option("--under","DIR").nonempty().about("Constrain every plan operand below DIR"))
                .arg(ArgSpec::positional("plan", 0, "PLAN").nonempty().about(
                    "JSON plan, or - for stdin. Paths start at the plan directory (cwd for stdin). \
                     Example: {\"operations\":[{\"operation\":\"set\",\"file\":\"app.json\",\"path\":\"/port\",\"value\":80}]}. \
                     For copy or rename, supply source and destination.",
                ))
                .arg(ArgSpec::option("--file", "FILE").nonempty().repeatable().about("Relative file under cwd. Repeat to update several files together"))
                .arg(ArgSpec::option("--set", "PATH").about("Set this JSON Pointer in every named file"))
                .arg(ArgSpec::option("--text", "TEXT").about("New string"))
                .arg(ArgSpec::option("--json", "JSON").json().about("New JSON value"))
                .arg(crate::registry::require_type_arg("Required current type in every file"))
                .arg(ArgSpec::flag("--require-existing").about("Require the path in every file"))
                ,id,out, |shape| shape.group(group.clone()).optional(presence).required(["set"]).group(ArgGroup::new(["text","json"]).required()).optional(["require_type","require_existing"]))
                .combination(
                    Combination::new(format!("plan-{verb}-set"))
                        .action(id)
                        .about("One guarded edit across all named files")
                        .group(group.clone()).optional(presence).required(["file", "set"])
                        .group(ArgGroup::new(["text", "json"]).required())
                        .optional(["require_existing", "require_type", "require_count", "max_input_bytes"])
                        .output(out.clone()),
                )
                .combination(
                    Combination::new(format!("plan-{verb}"))
                        .about("Read operations from a JSON plan")
                        .action(id)
                        .required(["plan"])
                        .optional(["under","root","require_count", "max_input_bytes"])
                        .output(out.clone()),
                ),
        );
    }
    cmds
}

pub(crate) struct Batch {
    required: Option<usize>,
    min_required: Option<usize>,
    limit: u64,
    operation: Operation,
}

enum Operation {
    Summarize(Box<summary::Summary>),
    SetFiles {
        files: Source,
        guards: Box<document::edit::Guards>,
        path: String,
        value: Value,
        require_type: Option<String>,
        require_existing: bool,
        apply: bool,
    },
    Plan {
        root: Option<PathBuf>,
        under: Option<PathBuf>,
        path: PathBuf,
        apply: bool,
    },
    Copy {
        source: Source,
        options: file::CopyOptions,
        destination: PathBuf,
        guard: file::Guard,
        replace: bool,
        preserve_tree: bool,
    },
    Collect {
        source: stream::Input,
        separator: Option<u8>,
        format: Format,
        projection: Box<Projection>,
        output: Publication,
    },
}

enum Source {
    Named(Vec<PathBuf>),
    Directory(Directory),
    Manifest {
        path: PathBuf,
        root: PathBuf,
        leaf: bool,
        lines: bool,
        skip: bool,
    },
}

impl Source {
    fn bind(a: &ResolvedInvocation) -> Result<Self, CliStop> {
        if a.declares("file") {
            Ok(Self::Named(
                a.texts("file")?.into_iter().map(PathBuf::from).collect(),
            ))
        } else if a.declares("directory") {
            Ok(Self::Directory(Directory::bind(a, "directory")?))
        } else {
            let lines = a.declares("from_lines");
            Ok(Self::Manifest {
                path: a.text(if lines { "from_lines" } else { "files" })?.into(),
                root: a.text("root")?.into(),
                leaf: a.flag("leaf_only")?,
                lines,
                skip: lines && a.flag("skip_empty")?,
            })
        }
    }

    fn paths(self, budget: &mut Budget) -> ResultOf<Vec<PathBuf>> {
        match self {
            Self::Named(files) => {
                let root = std::env::current_dir().map_err(failure)?;
                files
                    .iter()
                    .map(|file| {
                        transaction::relative(&root, file)
                            .map(|p| p.into_path_buf())
                            .map_err(|e| e.field("file", file.display().to_string()))
                    })
                    .collect()
            }
            Self::Directory(directory) => directory.scan().map_err(failure),
            Self::Manifest {
                path,
                root,
                leaf,
                lines,
                skip,
            } => {
                let bytes = read_bytes(&path, budget)?;
                let entries: Vec<PathBuf> = if lines {
                    strings(&bytes)?
                        .filter(|name| !skip || !name.is_empty())
                        .map(PathBuf::from)
                        .collect()
                } else {
                    // Like document input, JSON manifests allow one UTF-8 signature.
                    // Charge it first. In a line list the same bytes can name a file.
                    let json = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
                    serde_json::from_slice(json)
                        .map_err(|_| invalid("Expected a JSON array of paths"))?
                };
                let base = std::fs::symlink_metadata(&root)
                    .map_err(|e| failure(e).field("file", root.display().to_string()))?;
                if !base.is_dir() || list::is_link(&base) {
                    return Err(invalid("Expected a directory root without links")
                        .field("file", root.display().to_string()));
                }
                let mut paths = Vec::new();
                let mut seen = std::collections::BTreeSet::new();
                for (index, entry) in entries.into_iter().enumerate() {
                    let entry_label = entry.display().to_string();
                    let bad = |msg: &str| {
                        invalid(msg)
                            .field("item_index", index)
                            .field("file", entry_label.as_str())
                    };
                    if entry.as_os_str().is_empty() {
                        return Err(invalid("Manifest entry is empty").field("item_index", index));
                    }
                    if leaf && entry.file_name() != Some(entry.as_os_str()) {
                        return Err(bad(
                            "Manifest entry contains directory components (--leaf-only)",
                        ));
                    }
                    let mut full = root.clone();
                    for component in entry.components() {
                        let std::path::Component::Normal(name) = component else {
                            return Err(bad(
                                "Manifest entry must be a relative path without '..' or root components",
                            ));
                        };
                        full.push(name);
                        let meta = std::fs::symlink_metadata(&full).map_err(|e| {
                            let (msg, report_path) = if e.kind() == std::io::ErrorKind::NotFound {
                                ("Manifest file does not exist".to_owned(), root.join(&entry))
                            } else {
                                (e.to_string(), full.clone())
                            };
                            invalid(msg)
                                .field("item_index", index)
                                .field("file", report_path.display().to_string())
                        })?;
                        if list::is_link(&meta) {
                            return Err(invalid(
                                "Manifest path must not be or traverse a symbolic link",
                            )
                            .field("item_index", index)
                            .field("file", full.display().to_string()));
                        }
                    }
                    let final_meta = std::fs::symlink_metadata(&full).map_err(|e| {
                        invalid(e.to_string())
                            .field("item_index", index)
                            .field("file", full.display().to_string())
                    })?;
                    if !final_meta.is_file() {
                        return Err(invalid("Manifest path is not a regular file")
                            .field("item_index", index)
                            .field("file", full.display().to_string()));
                    }
                    let canonical = full.canonicalize().map_err(|e| {
                        invalid(e.to_string())
                            .field("item_index", index)
                            .field("file", full.display().to_string())
                    })?;
                    if !seen.insert(canonical) {
                        return Err(invalid("Manifest contains duplicate file path")
                            .field("item_index", index)
                            .field("file", full.display().to_string()));
                    }
                    paths.push(full)
                }
                Ok(paths)
            }
        }
    }
}

fn read_bytes(path: &Path, budget: &mut Budget) -> ResultOf<Vec<u8>> {
    let bytes = named_input(path).read_bytes_capped(budget.remaining())?;
    budget.charge(bytes.len());
    Ok(bytes)
}

enum Step {
    Expand(String),
    Check(String, String),
    Filter(Condition),
}
fn filter_steps(a: &ResolvedInvocation) -> Result<Vec<Step>, CliStop> {
    let ids: Vec<_> = ["where", "where_has", "where_missing"]
        .into_iter()
        .chain(document::condition::EQUALITY)
        .chain(document::condition::ORDERED)
        .collect();
    let mut key = "";
    let mut steps = Vec::new();
    for arg in a.occurrences(&ids)? {
        let text = arg.text.unwrap_or_default();
        match arg.argument_id {
            "where" => key = text,
            "where_has" | "where_missing" => steps.push(Step::Filter(Condition::presence(
                text,
                arg.argument_id == "where_has",
            )?)),
            id => steps.push(Step::Filter(Condition::new(key, id, text)?)),
        }
    }
    Ok(steps)
}

impl Step {
    fn accepts(&self, root: &Value, base: &str, redactor: &Redactor) -> ResultOf<bool> {
        match self {
            Self::Filter(cond) => cond.evaluate(root, base, Addressing::identified(&[]), redactor),
            _ => Err(invalid("Expected a filter")),
        }
    }
}

struct Projection {
    require_type: Option<String>,
    select: String,
    stages: Vec<Step>,
    fields: Vec<(String, String)>,
    redactor: Redactor,
    nonempty: bool,
    sort: Vec<String>,
    unique: Vec<String>,
    numeric: bool,
    desc: bool,
    offset: usize,
    limit: usize,
    min: usize,
    max: usize,
    no_header: bool,
}

impl Projection {
    fn bind(a: &ResolvedInvocation, format: Format) -> Result<Self, CliStop> {
        let mut stages = Vec::new();
        let mut fields = Vec::new();
        let mut names = std::collections::BTreeSet::new();
        let mut key = "";
        let mut projected = false;
        let mut last_arg: Option<&str> = None;
        let bad = CliStop::invalid_argument;
        let mut ids: Vec<_> = [
            "items",
            "where",
            "where_has",
            "where_missing",
            "require",
            "type",
            "select",
            "field",
            "at",
        ]
        .into_iter()
        .chain(crate::document::condition::EQUALITY)
        .chain(crate::document::condition::ORDERED)
        .collect();
        if a.declares("nonempty") {
            ids.push("nonempty");
        }
        for arg in a.occurrences(&ids)? {
            let text = arg.text.unwrap_or_default();
            match arg.argument_id {
                "nonempty" => {
                    if last_arg == Some("type") {
                        return Err(bad(
                            "--nonempty checks the final selected value, not --require",
                            "Use --require PATH --type nonempty-string to check a field at that step, or place --nonempty after --select for the final value",
                        ));
                    }
                }
                "items" => {
                    if projected || !fields.is_empty() {
                        return Err(bad(
                            "Expansion follows projection",
                            "Move --items before --select or --field",
                        ));
                    }
                    stages.push(Step::Expand(document::checked_path("--items", text)?))
                }
                "where" | "require" | "field" => key = text,
                "where_has" | "where_missing" => stages.push(Step::Filter(Condition::presence(
                    text,
                    arg.argument_id == "where_has",
                )?)),
                "type" => stages.push(Step::Check(
                    document::checked_path("--require", key)?,
                    text.into(),
                )),

                "select" => {
                    projected = true;
                }
                "at" => {
                    if !names.insert(key) {
                        return Err(bad(
                            "Repeated field name",
                            "Give each --field a distinct output name",
                        ));
                    }
                    fields.push((key.to_owned(), document::checked_path("--at", text)?));
                }
                _ => stages.push(Step::Filter(Condition::new(key, arg.argument_id, text)?)),
            }
            last_arg = Some(arg.argument_id);
        }
        stages.sort_by_key(|s| !matches!(s, Step::Expand(_)));
        if stages.len() > 256 {
            return Err(bad(
                "Too many row operations",
                "Use at most 256 row operations, including early projection",
            ));
        }
        if !fields.is_empty() && projected {
            return Err(bad(
                "Two projection shapes",
                "Choose --select PATH or --field NAME --at PATH, never both",
            ));
        }
        let redactor = crate::names::Names::from_invocation(a)?.redactor();
        let nonempty = a.declares("nonempty") && a.flag("nonempty")?;
        let keys = |flag, id| -> Result<Vec<String>, CliStop> {
            if a.flag(flag)? {
                return Ok(vec![String::new()]);
            }
            a.texts(id)?
                .into_iter()
                .map(|s| document::checked_path("PATH", s))
                .collect()
        };
        let sort = keys("sort", "sort_by")?;
        let unique = keys("unique", "unique_by")?;
        let numeric = a.flag("numeric")?;
        let order = a.optional_text("order")?;
        if sort.is_empty() && (order.is_some() || numeric) {
            return Err(bad("Missing sort key", "Use --sort or --sort-by"));
        }
        if a.flag("no_header")? && !matches!(format, Format::Table(_)) {
            return Err(bad("No table header", "Use --to csv or tsv"));
        }
        let mut require_type = if a.declares("require_type") {
            crate::arguments::optional_string(a, "require_type")?
        } else {
            None
        };
        if nonempty {
            if require_type.as_deref().is_some_and(|kind| kind != "string") {
                return Err(CliStop::invalid_argument(
                    "Sorting, deduplication and nonempty checks require strings",
                    "Remove --sort, --unique and --nonempty or select strings",
                ));
            }
            require_type = Some("string".to_owned());
        }
        if matches!(format, Format::Table(_))
            && require_type.as_deref().is_some_and(|kind| kind != "object")
        {
            return Err(CliStop::invalid_argument(
                "CSV and TSV need object rows. The selected options require another type",
                "Use --field NAME --at PATH for columns. For sorted or unique strings use --to json or --to jsonl",
            ));
        }
        Ok(Self {
            require_type,
            select: document::checked_path(
                "--select",
                if a.declares("select") {
                    a.optional_text("select")?.unwrap_or_default()
                } else {
                    ""
                },
            )?,
            stages,
            fields,
            redactor,
            nonempty,
            sort,
            unique,
            numeric,
            desc: order == Some("desc"),
            offset: a.optional_integer("offset")?.unwrap_or(0),
            limit: a.optional_integer("limit")?.unwrap_or(usize::MAX),
            min: a.optional_integer("min_count")?.unwrap_or(0),
            max: a.optional_integer("max_count")?.unwrap_or(usize::MAX),
            no_header: a.flag("no_header")?,
        })
    }
}

pub(crate) fn bind(a: &ResolvedInvocation) -> Result<Command, CliStop> {
    let operation = match a.action_id() {
        "summarize" => Operation::Summarize(Box::new(summary::Summary::bind(a)?)),
        "query" => {
            let separator = match a.text("to")? {
                "lines" => Some(b'\n'),
                "nul" => Some(0),
                _ => None,
            };
            let format = if separator.is_some() {
                Format::Json
            } else {
                document::output_format(a)?
            };
            Operation::Collect {
                source: stream::Input::bind(a)?,
                separator,
                format,
                projection: Box::new(Projection::bind(a, format)?),
                output: Publication::bind(a)?,
            }
        }
        "file_copy_many" => Operation::Copy {
            source: Source::bind(a)?,
            options: crate::file::copy_options(a)?,
            guard: {
                let mut guard = file::Guard::new();
                if let Some(root) = a.optional_text("under")? {
                    guard = guard.under(root);
                }
                if a.flag("under_tmp")? {
                    guard = guard.under_tmp();
                }
                guard
            },
            replace: a.flag("replace")?,
            destination: a.text("destination")?.into(),
            preserve_tree: a.declares("preserve_tree") && a.flag("preserve_tree")?,
        },
        _ if a.declares("set") => Operation::SetFiles {
            guards: Box::new(document::edit::Guards::bind(a)?),
            files: if a.declares("file") {
                Source::Named(a.texts("file")?.into_iter().map(PathBuf::from).collect())
            } else {
                Source::bind(a)?
            },
            path: document::entry_path("--set", a.text("set")?)?,
            value: match expected(a, "json")? {
                Some(value) => value,
                None => Value::String(a.text("text")?.to_owned()),
            },
            require_type: crate::arguments::optional_string(a, "require_type")?,
            require_existing: a.flag("require_existing")?,
            apply: a.action_id() == "plan_apply",
        },
        _ => Operation::Plan {
            root: a.optional_text("root")?.map(PathBuf::from),
            under: a.optional_text("under")?.map(PathBuf::from),
            path: a.text("plan")?.into(),
            apply: a.action_id() == "plan_apply",
        },
    };
    Ok(Command::Batch(Box::new(Batch {
        operation,
        limit: if a.declares("max_input_bytes") {
            crate::input::read_max_bytes(a)?
        } else {
            agent_first_data::document::DEFAULT_MAX_BYTES
        },
        required: if a.declares("require_count") {
            a.optional_integer("require_count")?
        } else {
            None
        },
        min_required: if a.declares("min_count") {
            a.optional_integer("min_count")?
        } else {
            None
        },
    })))
}

enum Output {
    Events(Vec<Value>),
    Bytes(Publication, Vec<u8>),

    Report(serde_json::Value),
}

impl Batch {
    pub(crate) fn run(self, emitter: &mut ProcessEmitter) -> u8 {
        match self.execute() {
            Ok(Output::Events(values)) => stream::emit(values, emitter),
            Ok(Output::Bytes(output, data)) => output.publish(emitter, &data),
            Ok(Output::Report(report)) => emitter.finish(json_result(report).build(), 0),
            Err(e) => e.finish(None, emitter),
        }
    }

    fn execute(self) -> ResultOf<Output> {
        let mut budget = Budget::new(self.limit);
        match self.operation {
            Operation::Summarize(summary) => summary.run(&mut budget, self.required),
            Operation::SetFiles {
                files,
                guards,
                path,
                value,
                require_type,
                require_existing,
                apply,
            } => {
                let files = files.paths(&mut budget)?;
                let mut stage = transaction::Staging::default();
                let redactor = Redactor::new();
                let test = |doc: &agent_first_data::document::DocumentFile, cond: &Condition| {
                    cond.evaluate(doc.value(), "", Addressing::identified(&[]), &redactor)
                        .map_err(|e| e.field("file", doc.path().display().to_string()))
                };
                for target in files {
                    let doc = stage.document(target, false, &mut budget)?;
                    for cond in &guards.when {
                        if !test(doc, cond)? {
                            let mut report = transaction::Staging::default().finish(false, 0)?;
                            report["skipped"] = serde_json::json!(true);
                            return Ok(Output::Report(report));
                        }
                    }
                }
                let mut selected = Vec::new();
                'files: for doc in stage.documents() {
                    for cond in &guards.filters {
                        if !test(doc, cond)? {
                            continue 'files;
                        }
                    }
                    selected.push(doc.path().to_owned());
                }
                let n = selected.len();
                count(self.required, n)?;
                stage.retain_documents(&selected);
                for target in selected {
                    let doc = stage.document(target, true, &mut budget)?;
                    for (_, cond) in &guards.expects {
                        if !test(doc, cond)? {
                            return Err(Error::runtime(
                                "expectation_failed",
                                "Document does not satisfy --expect",
                            )
                            .field("file", doc.path().display().to_string()));
                        }
                    }
                    document::edit::stage_set(
                        doc,
                        &path,
                        crate::item::Input::Json(value.clone()),
                        require_type.clone(),
                        require_existing,
                        None,
                        &mut budget,
                    )?;
                }
                stage.finish(apply, n).map(Output::Report)
            }
            Operation::Plan {
                path,
                apply,
                root,
                under,
            } => {
                let bytes = read_bytes(&path, &mut budget)?;
                transaction::plan(
                    &path,
                    &bytes,
                    apply,
                    self.required,
                    &mut budget,
                    root,
                    under,
                )
                .map(Output::Report)
            }
            Operation::Copy {
                source,
                options,
                destination,
                guard,
                replace,
                preserve_tree,
            } => {
                let root = match &source {
                    Source::Directory(dir) => Some(dir.root.clone()),
                    Source::Manifest { root, .. } => Some(root.clone()),
                    Source::Named(_) => None,
                };
                if let Source::Directory(dir) = &source {
                    dir.protect_destination(&destination)?;
                }
                let paths = match source {
                    Source::Named(files) => {
                        let mut resolved = Vec::with_capacity(files.len());
                        for file in files {
                            let meta = std::fs::symlink_metadata(&file).map_err(|e| {
                                let msg = if e.kind() == std::io::ErrorKind::NotFound {
                                    "Source file does not exist".to_owned()
                                } else {
                                    e.to_string()
                                };
                                invalid(msg).field("file", file.display().to_string())
                            })?;
                            if list::is_link(&meta) {
                                return Err(invalid("Source file must not be a symbolic link")
                                    .field("file", file.display().to_string()));
                            }
                            if !meta.is_file() {
                                return Err(invalid("Source path is not a regular file")
                                    .field("file", file.display().to_string()));
                            }
                            resolved.push(file);
                        }
                        resolved
                    }
                    other => other.paths(&mut budget)?,
                };
                transaction::copy(
                    paths,
                    destination,
                    options,
                    preserve_tree.then_some(root.as_deref()).flatten(),
                    (&guard, replace),
                    self.required,
                    self.min_required,
                )
                .map(Output::Report)
            }
            Operation::Collect {
                source,
                projection,
                output,
                separator,
                format,
            } => {
                let mut values = Vec::new();
                let headers = source.visit(&output, &mut budget, |row| {
                    projection.push(row, &mut values)
                })?;
                projection.finish(&mut values)?;
                count(self.required, values.len())?;
                if matches!(output, Publication::Event) {
                    return Ok(Output::Events(values));
                }
                if let Some(sep) = separator {
                    let mut data = Vec::new();
                    for v in &values {
                        let text = document::read::scalar_text(v, "")?;
                        if text.contains('\0') || (sep == b'\n' && text.contains(['\r', '\n'])) {
                            return Err(Error::runtime(
                                "invalid_line",
                                "Use --to nul for multiline values or jsonl for embedded NUL",
                            ));
                        }
                        data.extend(text.as_bytes());
                        data.push(sep);
                    }
                    return Ok(Output::Bytes(output, data));
                }
                let data = match format {
                    Format::Table(table) => projection.table(table, &values, headers)?,
                    Format::JsonLines => {
                        let mut bytes = Vec::new();
                        for value in values {
                            bytes.extend(document::encode(&value, Format::Json, "")?);
                        }
                        bytes
                    }
                    _ => document::encode(&Value::Array(values), format, "")?,
                };
                Ok(Output::Bytes(output, data))
            }
        }
    }
}

impl Projection {
    fn read<'a>(&self, root: &'a Value, path: &str, expose: bool) -> ResultOf<&'a Value> {
        let (mut route, v) = query(
            root,
            path,
            Addressing::identified(&[]),
            &self.redactor,
            Access::Value,
        )?;
        let v = v?;
        if expose && document::holds_protected(&self.redactor, &mut route, v) {
            return Err(
                Error::runtime("document_secret_redacted", "Select public fields only")
                    .field("path", path),
            );
        }
        Ok(v)
    }

    fn project(&self, root: &Value, base: &str) -> ResultOf<Value> {
        let value = if self.fields.is_empty() {
            self.read(root, &format!("{base}{}", self.select), true)?
                .clone()
        } else {
            let mut out = std::collections::BTreeMap::new();
            for (name, path) in &self.fields {
                out.insert(
                    name.clone(),
                    self.read(root, &format!("{base}{path}"), true)?.clone(),
                );
            }
            let object = Value::Object(out);
            self.read(&object, "", true)?;
            object
        };
        if let Some(kind) = &self.require_type {
            check_type(&value, &self.select, kind)?
        }
        if self.nonempty {
            check_type(&value, &self.select, "nonempty-string")?
        }
        Ok(value)
    }

    fn push(&self, root: &Value, values: &mut Vec<Value>) -> ResultOf<()> {
        self.walk(root, "", &self.stages, values)
    }
    fn walk(
        &self,
        root: &Value,
        base: &str,
        steps: &[Step],
        values: &mut Vec<Value>,
    ) -> ResultOf<()> {
        for (index, step) in steps.iter().enumerate() {
            match step {
                Step::Expand(path) => {
                    let path = format!("{base}{path}");
                    let array = self.read(root, &path, false)?.as_array().ok_or_else(|| {
                        Error::runtime("stream_expected_array", "Expected an array of items")
                            .field("path", path.as_str())
                            .hint("Point --items at an array, or use --within PATH for a single object")
                    })?;
                    for n in 0..array.len() {
                        self.walk(root, &format!("{path}/{n}"), &steps[index + 1..], values)?;
                    }
                    return Ok(());
                }
                Step::Check(path, kind) => {
                    let path = format!("{base}{path}");
                    check_type(self.read(root, &path, true)?, &path, kind)?
                }
                filter => {
                    if !filter.accepts(root, base, &self.redactor)? {
                        return Ok(());
                    }
                }
            }
        }
        values.push(self.project(root, base)?);
        Ok(())
    }

    fn table(
        &self,
        format: TableFormat,
        values: &[Value],
        headers: Option<Vec<String>>,
    ) -> ResultOf<Vec<u8>> {
        // Explicit projection defines the schema even with zero matches.
        // An unchanged input table retains the order its author chose.
        let columns: Vec<&str> = if !self.fields.is_empty() {
            self.fields.iter().map(|(name, _)| name.as_str()).collect()
        } else if let Some(names) = &headers
            && self.select.is_empty()
        {
            names.iter().map(String::as_str).collect()
        } else if let Some(first) = values.first().and_then(Value::as_object) {
            first.keys().map(String::as_str).collect()
        } else {
            Vec::new()
        };
        if columns.is_empty() || columns.contains(&"") {
            return Err(Error::runtime(
                "table_columns_required",
                "A table needs nonempty column names",
            )
            .hint("Select objects or specify columns with query --field NAME --at PATH"));
        }
        let mut bytes = Vec::new();
        if !self.no_header {
            format.write_record(&mut bytes, &columns)?;
        }
        for (index, value) in values.iter().enumerate() {
            let mismatch = || {
                Error::runtime(
                    "table_columns_mismatch",
                    "All rows must have the same named fields",
                )
                .field("item_index", index)
            };
            let row = value
                .as_object()
                .filter(|o| o.len() == columns.len())
                .ok_or_else(mismatch)?;
            let mut cells = Vec::with_capacity(columns.len());
            for (column, name) in columns.iter().enumerate() {
                let value = row.get(*name).ok_or_else(mismatch)?;
                if value.is_null() || value.is_array() || value.is_object() {
                    return Err(Error::runtime(
                        "table_invalid_cell",
                        "A cell must be a string, number or boolean",
                    )
                    .field("item_index", index)
                    .field("column_index", column)
                    .field("actual_kind", value.kind_name()));
                }
                cells.push(document::read::scalar_text(value, "")?);
            }
            format.write_record(&mut bytes, &cells)?;
        }
        Ok(bytes)
    }

    fn finish(&self, values: &mut Vec<Value>) -> ResultOf<()> {
        if !self.unique.is_empty() {
            let mut seen = std::collections::HashSet::new();
            let mut out = Vec::new();
            for row in values.drain(..) {
                let key = self
                    .unique
                    .iter()
                    .map(|path| Key::identity(self.read(&row, path, true)?))
                    .collect::<ResultOf<Vec<_>>>()?;
                if seen.insert(key) {
                    out.push(row);
                }
            }
            *values = out;
        }
        if !self.sort.is_empty() {
            let mut rows = Vec::new();
            let mut types = None;
            for row in values.drain(..) {
                let mut keys = Vec::new();
                for path in &self.sort {
                    let v = self.read(&row, path, true)?;
                    keys.push(match v {
                        Value::String(s) if !self.numeric => SortKey::Text(s.clone()),
                        _ => SortKey::Number(document::condition::decimal(v)?),
                    });
                }
                let kinds = keys.iter().map(std::mem::discriminant).collect::<Vec<_>>();
                if types.as_ref().is_some_and(|t| t != &kinds) {
                    return Err(Error::runtime(
                        "document_type_mismatch",
                        "Incompatible sort key types",
                    ));
                }
                types = Some(kinds);
                rows.push((keys, row));
            }
            rows.sort_by(|a, b| {
                if self.desc {
                    b.0.cmp(&a.0)
                } else {
                    a.0.cmp(&b.0)
                }
            });
            values.extend(rows.into_iter().map(|(_, v)| v));
        }
        values.drain(..self.offset.min(values.len()));
        values.truncate(self.limit);
        if !(self.min..=self.max).contains(&values.len()) {
            return Err(
                Error::runtime("count_mismatch", "Final count outside requested range")
                    .field("matched_count", values.len()),
            );
        }
        Ok(())
    }
}
#[derive(PartialEq, Eq, Ord, PartialOrd)]
enum SortKey {
    Text(String),
    Number(num_bigint::BigInt),
}
#[derive(Hash, PartialEq, Eq)]
enum Key {
    Scalar(summary::Key),
    Array(Vec<Key>),
    Object(Vec<(String, Key)>),
}
impl Key {
    fn identity(value: &Value) -> ResultOf<Self> {
        Ok(match value {
            Value::Array(rows) => {
                Self::Array(rows.iter().map(Self::identity).collect::<ResultOf<_>>()?)
            }
            Value::Object(fields) => Self::Object(
                fields
                    .iter()
                    .map(|(k, v)| Ok((k.clone(), Self::identity(v)?)))
                    .collect::<ResultOf<_>>()?,
            ),
            _ => Self::Scalar(summary::Key::of(value)?),
        })
    }
}
