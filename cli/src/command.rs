use crate::arguments::{nonempty_text, optional_string, repeated_strings};
use crate::document::DocumentOptions;
use crate::input::{read_input_format, read_max_bytes};
use crate::item::{self, Channels, Input};
use crate::output::{build_error_event, write_raw};
#[cfg(feature = "skill")]
use crate::skill;
use crate::{document, guard, lint, render, validate};
use agent_first_data::document::Format as DocumentFormat;
use agent_first_data::{
    CliHandler, CliStop, Event, ProcessEmitter, ResolvedInvocation, cli_invocation_invalid_event,
    json_error, json_log, json_result,
};
use serde_json::{Value, json};
use std::path::PathBuf;

/// Every action the registry declares, each with the projection that reads its
/// invocation into a [`Command`].
pub(super) fn action_handlers() -> Vec<(&'static str, CliHandler<Command>)> {
    #[allow(unused_mut)]
    let mut handlers: Vec<(&'static str, CliHandler<Command>)> = vec![
        ("lint", bind_lint),
        ("validate", bind_validate),
        ("render", bind_render),
        ("emit_log", bind_emit_log),
        ("emit_result", bind_emit_result),
        ("emit_error", bind_emit_error),
        ("shell_bash", |_| Ok(Command::ShellBash)),
        ("guard", bind_guard),
        ("path", |invocation| {
            document::construct::bind_path(invocation).map(Command::Raw)
        }),
        ("object", bind_construct),
        ("array", bind_construct),
        ("get", bind_read),
        ("read", bind_read),
        ("value", bind_read),
        ("values", bind_read),
        ("has", bind_read),
        ("type", bind_read),
        ("count", bind_read),
        ("paths", bind_read),
        ("keys", bind_read),
        ("set", bind_edit),
        ("add", bind_edit),
        ("unset", bind_edit),
    ];
    #[cfg(feature = "skill")]
    handlers.push(("skill_validate", |invocation| {
        Ok(Command::SkillValidate {
            input: PathBuf::from(invocation.text("input")?),
            max_bytes: read_max_bytes(invocation)?,
        })
    }));
    #[cfg(feature = "skill-admin")]
    handlers.extend(
        agent_first_data::skill::SKILL_CLI_ACTIONS
            .map(|action| (action, bind_skill_admin as CliHandler<Command>)),
    );
    #[cfg(feature = "slug")]
    handlers.extend([
        (
            "slug_generate",
            crate::slug::bind_generate as CliHandler<Command>,
        ),
        ("slug_validate", crate::slug::bind_validate),
    ]);
    handlers
}

/// What one resolved call asks afdata to do.
///
/// A projection reads the invocation into this before any output sink opens,
/// so an argument the registry's types cannot judge — an empty message, a
/// repeated field — is refused without leaving a redirect file behind.
pub(super) enum Command {
    #[cfg(feature = "slug")]
    SlugGenerate {
        input: String,
        config: agent_first_data::SlugConfig,
    },
    #[cfg(feature = "slug")]
    SlugValidate {
        value: String,
        policy: agent_first_data::SlugValidationPolicy,
    },
    Lint {
        input: PathBuf,
        input_format: Option<DocumentFormat>,
        schema_document: bool,
        violations_only: bool,
        max_bytes: u64,
    },
    Validate {
        input: PathBuf,
        schema: Option<PathBuf>,
        contract: Option<String>,
        max_bytes: u64,
        strict: bool,
        per_event: bool,
    },
    Render {
        input: PathBuf,
        max_bytes: u64,
        secret_names: Vec<String>,
    },
    /// `emit`: the event is the whole command.
    Emit {
        event: Event,
        exit_code: u8,
    },
    EmitResult {
        input: Input,
        options: DocumentOptions,
    },
    ShellBash,
    #[cfg(feature = "skill")]
    SkillValidate {
        input: PathBuf,
        max_bytes: u64,
    },
    #[cfg(feature = "skill-admin")]
    SkillAdmin(agent_first_data::skill::SkillCliRequest),
    /// `path`/`object`/`array`: bytes computed from argv alone.
    Raw(Vec<u8>),
    Guard {
        guard_type: guard::GuardType,
        value: String,
        under: Option<String>,
    },
    Construct(document::construct::Construct),
    Read(document::read::ReadCommand),
    Edit(document::edit::EditCommand),
}

pub(super) fn execute(
    command: Command,
    _invocation: &ResolvedInvocation,
    emitter: &mut ProcessEmitter,
) -> Result<u8, CliStop> {
    Ok(match command {
        #[cfg(feature = "slug")]
        Command::SlugGenerate { input, config } => crate::slug::generate(&input, &config, emitter),
        #[cfg(feature = "slug")]
        Command::SlugValidate { value, policy } => crate::slug::validate(&value, policy, emitter),
        Command::Lint {
            input,
            input_format,
            schema_document,
            violations_only,
            max_bytes,
        } => lint::run(
            &input,
            input_format,
            schema_document,
            violations_only,
            max_bytes,
            emitter,
        ),
        Command::Validate {
            input,
            schema,
            contract,
            strict,
            per_event,
            max_bytes,
        } => validate::run(
            &input,
            schema.as_deref(),
            contract.as_deref(),
            strict,
            per_event,
            max_bytes,
            emitter,
        ),
        Command::Render {
            input,
            secret_names,
            max_bytes,
        } => render::run(&input, &secret_names, max_bytes, emitter),
        Command::Emit { event, exit_code } => emitter.finish(event, exit_code),
        Command::EmitResult { input, options } => emit_result(input, &options, emitter),
        Command::Construct(command) => command.run(emitter),
        Command::ShellBash => {
            const BASH_SOURCE: &str = include_str!("../../bash/afdata.sh");
            write_raw(emitter, BASH_SOURCE.as_bytes())
        }
        #[cfg(feature = "skill")]
        Command::SkillValidate { input, max_bytes } => {
            skill::run_skill_validate(&input, max_bytes, emitter)
        }
        #[cfg(feature = "skill-admin")]
        Command::SkillAdmin(request) => request.run(&skill::BUNDLED_SKILL, emitter),
        Command::Raw(bytes) => write_raw(emitter, &bytes),
        Command::Guard {
            guard_type,
            value,
            under,
        } => finish_guard(
            guard::guard_from_environment(guard_type, &value, under.as_deref()),
            emitter,
        ),
        Command::Read(command) => command.run(emitter),
        Command::Edit(command) => command.run(emitter),
    })
}

fn bind_lint(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    Ok(Command::Lint {
        input: PathBuf::from(invocation.text("input")?),
        input_format: read_input_format(invocation)?,
        schema_document: invocation.flag("schema_document")?,
        violations_only: invocation.flag("violations_only")?,
        max_bytes: read_max_bytes(invocation)?,
    })
}

fn bind_validate(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    if invocation.declares("schema")
        && invocation.optional_text("schema")? == Some("-")
        && invocation.text("input")? == "-"
    {
        return Err(CliStop::invalid_argument(
            "stdin may only be named once",
            "pass INPUT or --schema as a file",
        ));
    }
    Ok(Command::Validate {
        schema: if invocation.declares("schema") {
            invocation.optional_text("schema")?.map(PathBuf::from)
        } else {
            None
        },
        contract: if invocation.declares("contract") {
            optional_string(invocation, "contract")?
        } else {
            None
        },
        input: PathBuf::from(invocation.text("input")?),
        max_bytes: read_max_bytes(invocation)?,
        strict: invocation.declares("strict") && invocation.flag("strict")?,
        per_event: invocation.declares("per_event") && invocation.flag("per_event")?,
    })
}

fn bind_render(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    Ok(Command::Render {
        input: PathBuf::from(invocation.text("input")?),
        max_bytes: read_max_bytes(invocation)?,
        secret_names: repeated_strings(invocation, "secret_name")?,
    })
}

fn bind_emit_log(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    let message = nonempty_text(
        invocation,
        "message",
        "log MESSAGE must not be empty",
        "pass a nonempty MESSAGE; `afdata emit log --help` shows the shape",
    )?;
    Ok(Command::Emit {
        event: json_log(json!({
            "level": invocation.text("level")?,
            "message": message,
        }))
        .build(),
        exit_code: 0,
    })
}

fn bind_emit_result(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    let input = item::bind(invocation, Channels::Open)?
        .pop()
        .map(|(_, input)| input)
        .ok_or_else(|| document::usage_stop("one value is required"))?;
    Ok(Command::EmitResult {
        input,
        options: DocumentOptions::from_invocation(invocation)?,
    })
}

/// The value is the result, whatever its type; redaction is the event's.
fn emit_result(input: Input, options: &DocumentOptions, emitter: &mut ProcessEmitter) -> u8 {
    emitter.set_options(options.output_options());
    let result = input
        .read(&mut options.budget())
        .and_then(|value| Value::try_from(value).map_err(document::CommandError::from));
    match result {
        Ok(value) => emitter.finish(json_result(value).build(), 0),
        Err(error) => error.finish(emitter),
    }
}

fn bind_construct(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    document::construct::bind_construct(invocation).map(Command::Construct)
}

fn bind_read(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    document::read::bind(invocation).map(Command::Read)
}

fn bind_edit(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    document::edit::bind(invocation).map(Command::Edit)
}

fn bind_emit_error(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    let (code, message) = (invocation.text("code")?, invocation.text("message")?);
    if code.is_empty() || message.is_empty() {
        return Err(CliStop::invalid_argument(
            "error CODE and MESSAGE must not be empty",
            "pass a nonempty CODE and MESSAGE; `afdata emit error --help` shows the shape",
        ));
    }
    let hint = invocation.optional_text("hint")?;
    if hint == Some("") {
        return Err(CliStop::invalid_argument(
            "--hint must not be empty",
            "pass a nonempty hint or omit --hint. Run afdata emit error --help for usage.",
        ));
    }
    Ok(Command::Emit {
        event: build_error_event(
            json_error(code, message)
                .hint_if_some(hint)
                .retryable_if(invocation.flag("retryable")?),
        ),
        exit_code: 1,
    })
}

#[cfg(feature = "skill-admin")]
fn bind_skill_admin(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    agent_first_data::skill::SkillCliRequest::from_invocation(invocation).map(Command::SkillAdmin)
}
/// `guard`: the registry already restricts `type` to exactly the three
/// registered spellings and `value` to exactly one positional, so the only
/// failures possible later are the value-validation ones `guard::evaluate`
/// itself reports.
fn bind_guard(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    let guard_type = guard::GuardType::parse(invocation.text("type")?).ok_or_else(|| {
        CliStop::new(
            cli_invocation_invalid_event("resolved invocation has an unregistered guard TYPE"),
            1,
        )
    })?;
    Ok(Command::Guard {
        guard_type,
        value: invocation.text("value")?.to_string(),
        under: optional_string(invocation, "under")?,
    })
}
/// Finish a `guard` invocation: like document raw output, success writes the
/// normalized path as raw bytes with no envelope and failure writes a
/// structured event to stderr, leaving stdout empty.
fn finish_guard(result: Result<PathBuf, guard::GuardError>, emitter: &mut ProcessEmitter) -> u8 {
    match result {
        Ok(path) => write_raw(emitter, path.as_os_str().as_encoded_bytes()),
        Err(err) => emitter.finish(
            build_error_event(json_error(err.code(), &err.to_string())),
            1,
        ),
    }
}
