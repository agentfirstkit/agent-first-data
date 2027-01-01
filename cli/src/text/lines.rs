use super::*;
use crate::output::Publication;
use agent_first_data::cli::ArgGroup;

pub(crate) fn spec(out: &OutputSpec) -> CommandSpec {
    let count = |name| {
        ArgSpec::option(name, "N")
            .integer_in(0..=MAX_COUNT)
            .about("Context lines [0]")
    };
    CommandSpec::new(["text", "lines"])
        .about("Select UTF-8 lines in a closed, one-based range. Coalesce overlapping context")
        .arg(
            ArgSpec::positional("file", 0, "FILE")
                .nonempty()
                .about("File or - for stdin"),
        )
        .arg(
            ArgSpec::option("--from-line", "N")
                .integer_in(1..=MAX_COUNT)
                .about("First line [1]"),
        )
        .arg(
            ArgSpec::option("--through-line", "N")
                .integer_in(1..=MAX_COUNT)
                .about("Last line [EOF]"),
        )
        .arg(
            ArgSpec::option("--contains", "TEXT")
                .nonempty()
                .about("Literal substring"),
        )
        .arg(
            ArgSpec::option("--matches", "REGEX")
                .nonempty()
                .about("Rust regular expression"),
        )
        .arg(count("--before"))
        .arg(count("--after"))
        .arg(ArgSpec::flag("--not").about("Invert match before adding context"))
        .arg(ArgSpec::flag("--number").about("Include original line numbers"))
        .arg(
            ArgSpec::option("--to", "FORMAT")
                .one_of(["lines", "json", "jsonl"])
                .default("lines")
                .about("Export encoding"),
        )
        .arg(crate::registry::max_input_bytes_arg())
        .combination(
            Combination::new("text-lines")
                .action("text_lines")
                .required(["file"])
                .optional([
                    "from_line",
                    "through_line",
                    "before",
                    "after",
                    "not",
                    "number",
                    "max_input_bytes",
                    "to",
                ])
                .group(ArgGroup::new(["contains", "matches"]))
                .output(out.clone()),
        )
}

pub(crate) struct Lines {
    file: PathBuf,
    region: search::Lines,
    max: u64,
    pattern: Option<regex::Regex>,
    before: usize,
    after: usize,
    negate: bool,
    number: bool,
    format: String,
    output: Publication,
}

pub(crate) fn bind(a: &ResolvedInvocation) -> Result<Command, CliStop> {
    let pattern = if let Some(t) = a.optional_text("contains")? {
        Some(compile(&regex::escape(t))?)
    } else {
        a.optional_text("matches")?.map(compile).transpose()?
    };
    if pattern.is_none()
        && (a.flag("not")? || a.was_explicit("before")? || a.was_explicit("after")?)
    {
        return Err(CliStop::invalid_argument(
            "Context and inversion require a match",
            "Use --contains or --matches",
        ));
    }
    Ok(Command::Lines(Lines {
        file: file_argument(a)?,
        region: search::Lines::bind(a)?,
        max: read_max_bytes(a)?,
        pattern,
        before: a.optional_integer("before")?.unwrap_or(0),
        after: a.optional_integer("after")?.unwrap_or(0),
        negate: a.flag("not")?,
        number: a.flag("number")?,
        format: a.text("to")?.into(),
        output: Publication::bind(a)?,
    }))
}

impl Lines {
    pub(crate) fn run(self, emitter: &mut ProcessEmitter) -> u8 {
        let input = named_input(&self.file);
        #[cfg(feature = "file")]
        if !is_stdin(&self.file)
            && let Err(e) = self.output.protect_inputs(std::slice::from_ref(&self.file))
        {
            return e.finish(None, emitter);
        }
        let content = match read("file", &input, &mut Budget::new(self.max)) {
            Ok(s) => s,
            Err(e) => return emitter.finish(build_error_event(e.describe(&input)), 1),
        };
        let region = self.region.select(&content);
        let lines: Vec<_> = content[region.range].lines().collect();
        let mut next = 0;
        let mut bytes = Vec::new();
        let mut values = Vec::new();
        for (i, line) in lines.iter().enumerate() {
            if self
                .pattern
                .as_ref()
                .is_some_and(|re| re.is_match(line) == self.negate)
            {
                continue;
            }
            let end = lines
                .len()
                .min(i.saturating_add(self.after).saturating_add(1));
            let start = next.max(i.saturating_sub(self.before));
            for (j, text) in lines[start..end].iter().enumerate() {
                let n = self.region.skip + start + j + 1;
                if self.format == "lines" && !matches!(self.output, Publication::Event) {
                    if self.number {
                        bytes.extend(format!("{n}\t").as_bytes());
                    }
                    bytes.extend(text.as_bytes());
                    bytes.push(b'\n');
                } else {
                    let value = if self.number {
                        json!({"line":n,"text":text})
                    } else {
                        json!(text)
                    };
                    if self.format == "jsonl" {
                        if let Err(e) = crate::document::write_json_line(&mut bytes, &value) {
                            return e.finish(None, emitter);
                        }
                    } else {
                        values.push(value);
                    }
                }
            }
            next = end;
        }
        if matches!(self.output, Publication::Event) {
            return emitter.finish_result(json!({"value":values}));
        }
        if self.format == "json"
            && let Err(e) = crate::document::write_json_line(&mut bytes, &values)
        {
            return e.finish(None, emitter);
        }
        self.output.publish(emitter, &bytes)
    }
}
