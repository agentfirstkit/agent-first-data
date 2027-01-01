use crate::input::{read_input_format, read_max_bytes};
use crate::names::Names;
use crate::output::write_raw;
#[cfg(feature = "skill")]
use crate::skill;
use crate::validate::Against;
use crate::{document, emit, lint, render, validate};
use agent_first_data::cli::{
    CliHandler, CliStop, ProcessEmitter, ResolvedInvocation, cli_invocation_invalid_event,
};
use agent_first_data::document::Format as DocumentFormat;
use std::path::PathBuf;

/// Every action the registry declares, each with the projection that reads its
/// invocation into a [`Command`].
pub(super) fn action_handlers() -> Vec<(&'static str, CliHandler<Command>)> {
    #[allow(unused_mut)]
    let mut handlers: Vec<(&'static str, CliHandler<Command>)> = vec![
        ("lint", bind_lint),
        ("validate", bind_validate),
        ("render", bind_render),
        ("emit_log", |invocation| {
            emit::bind_log(invocation).map(Command::Emit)
        }),
        ("emit_data", |invocation| {
            emit::bind_data(invocation).map(Command::Emit)
        }),
        ("emit_result", |invocation| {
            emit::bind_result(invocation).map(Command::Emit)
        }),
        ("emit_error", |invocation| {
            emit::bind_error(invocation).map(Command::Emit)
        }),
        ("emit_progress", |invocation| {
            emit::bind_progress(invocation).map(Command::Emit)
        }),
        ("cli_resolve", crate::resolve::bind),
        ("shell_bash", |_| Ok(Command::ShellBash)),
        ("shell_zsh", |_| Ok(Command::ShellBash)),
        ("shell_powershell", |_| {
            Ok(Command::Raw(
                include_bytes!("../../shell/afdata.ps1").to_vec(),
            ))
        }),
        ("run", crate::process::bind),
        #[cfg(feature = "file")]
        ("query", crate::batch::bind),
        #[cfg(feature = "file")]
        ("summarize", crate::batch::bind),
        #[cfg(feature = "file")]
        ("plan_check", crate::batch::bind),
        #[cfg(feature = "file")]
        ("plan_apply", crate::batch::bind),
        #[cfg(feature = "file")]
        ("file_copy_many", crate::batch::bind),
        ("shell_step", crate::step::bind),
        ("shell_check", crate::shell::bind),
        ("shell_run", crate::shell::bind),
        ("path", |invocation| {
            document::construct::bind_path(invocation).map(Command::Raw)
        }),
        ("object", bind_construct),
        ("array", bind_construct),
        ("get", bind_read),
        ("read", bind_read),
        ("type", bind_read),
        ("count", bind_read),
        ("paths", bind_read),
        ("keys", bind_read),
        ("set", bind_edit),
        ("add", bind_edit),
        ("unset", bind_edit),
        ("edit", bind_edit),
    ];
    handlers.extend(crate::text::handlers());
    #[cfg(feature = "file")]
    handlers.extend(["merge"].map(|s| (s, crate::document::merge::bind as CliHandler<Command>)));
    handlers.extend(crate::predicate::handlers());
    #[cfg(feature = "file")]
    handlers.extend(crate::file::handlers());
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
        output: crate::output::Publication,
        input: String,
        config: agent_first_data::slug::SlugConfig,
    },
    #[cfg(feature = "slug")]
    SlugValidate {
        value: String,
        policy: agent_first_data::slug::SlugValidationPolicy,
    },
    Lint {
        input: PathBuf,
        input_format: Option<DocumentFormat>,
        options: agent_first_data::lint::LintOptions,
        max_bytes: u64,
    },
    Validate {
        input: PathBuf,
        input_format: Option<DocumentFormat>,
        against: Against,
        max_bytes: u64,
    },
    Render {
        input: PathBuf,
        input_format: Option<DocumentFormat>,
        max_bytes: u64,
        names: Names,
    },
    Emit(emit::Emit),
    /// `cli resolve`: argv judged against a serialized registry.
    Resolve(crate::resolve::Resolve),
    Run(crate::process::Run),
    #[cfg(feature = "file")]
    Batch(Box<crate::batch::Batch>),
    Step(crate::step::Step),
    ShellBash,
    ShellCheck(crate::shell::ShellCheck),
    #[cfg(feature = "skill")]
    SkillValidate {
        input: PathBuf,
        max_bytes: u64,
    },
    #[cfg(feature = "skill-admin")]
    SkillAdmin(agent_first_data::skill::SkillCliRequest),
    /// `path`/`object`/`array`: bytes computed from argv alone.
    Raw(Vec<u8>),
    #[cfg(feature = "file")]
    ListFiles(crate::file::list::Listing),
    #[cfg(feature = "file")]
    HashFile(crate::file::hash::HashCommand),
    #[cfg(feature = "file")]
    File(crate::file::FileCommand),
    Lines(crate::text::lines::Lines),
    Text(crate::text::TextCommand),
    #[cfg(feature = "file")]
    Transform(Box<crate::document::merge::Transform>),
    Predicate(crate::predicate::PredicateCommand),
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
        Command::SlugGenerate {
            input,
            config,
            output,
        } => crate::slug::generate(&input, &config, output, emitter),
        #[cfg(feature = "slug")]
        Command::SlugValidate { value, policy } => crate::slug::validate(&value, policy, emitter),
        Command::Lint {
            input,
            input_format,
            options,
            max_bytes,
        } => lint::run(&input, input_format, options, max_bytes, emitter),
        Command::Validate {
            input,
            input_format,
            against,
            max_bytes,
        } => validate::run(&input, input_format, &against, max_bytes, emitter),
        Command::Render {
            input,
            input_format,
            names,
            max_bytes,
        } => render::run(&input, input_format, &names, max_bytes, emitter),
        Command::Emit(command) => command.run(emitter),
        Command::Construct(command) => command.run(emitter),
        Command::Resolve(resolve) => return resolve.run(emitter),
        Command::Step(step) => step.run(emitter),
        Command::ShellBash => {
            const BASH_SOURCE: &str = include_str!("../../shell/afdata.sh");
            write_raw(emitter, BASH_SOURCE.as_bytes())
        }
        Command::Run(command) => command.run(emitter),
        #[cfg(feature = "file")]
        Command::Batch(command) => command.run(emitter),
        Command::ShellCheck(check) => check.run(emitter),
        #[cfg(feature = "skill")]
        Command::SkillValidate { input, max_bytes } => {
            skill::run_skill_validate(&input, max_bytes, emitter)
        }
        #[cfg(feature = "skill-admin")]
        Command::SkillAdmin(request) => request.run(&skill::BUNDLED_SKILL, emitter),
        Command::Raw(bytes)
            if _invocation.action_id() == "path" && !_invocation.declares("raw") =>
        {
            emitter.finish_result(serde_json::json!({"value":String::from_utf8_lossy(&bytes)}))
        }
        Command::Raw(bytes) => write_raw(emitter, &bytes),
        #[cfg(feature = "file")]
        Command::ListFiles(command) => command.run(emitter),
        #[cfg(feature = "file")]
        Command::HashFile(command) => command.run(emitter),
        #[cfg(feature = "file")]
        Command::File(command) => command.run(emitter),
        Command::Lines(command) => command.run(emitter),
        Command::Text(command) => command.run(emitter),
        #[cfg(feature = "file")]
        Command::Transform(command) => command.run(emitter),
        Command::Predicate(command) => command.run(emitter),
        Command::Read(command) => command.run(emitter),
        Command::Edit(command) => command.run(emitter),
    })
}

fn bind_lint(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    let options = Names::from_invocation(invocation)?
        .lint_options()
        .schema_properties(invocation.flag("schema_document")?);
    Ok(Command::Lint {
        input: PathBuf::from(invocation.text("input")?),
        input_format: read_input_format(invocation)?,
        options,
        max_bytes: read_max_bytes(invocation)?,
    })
}

fn bind_validate(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    let input = PathBuf::from(invocation.text("input")?);
    let against = if invocation.declares("schema") {
        let schema = invocation.text("schema")?;
        if schema == "-" && input.as_os_str() == "-" {
            return Err(CliStop::invalid_argument(
                "stdin may only be named once",
                "pass INPUT or --schema as a file",
            ));
        }
        Against::Schema(PathBuf::from(schema))
    } else {
        Against::contract(invocation.text("contract")?).ok_or_else(|| {
            CliStop::new(
                cli_invocation_invalid_event("resolved invocation has an unregistered contract"),
                1,
            )
        })?
    };
    Ok(Command::Validate {
        input,
        input_format: read_input_format(invocation)?,
        against,
        max_bytes: read_max_bytes(invocation)?,
    })
}

fn bind_render(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    Ok(Command::Render {
        input: PathBuf::from(invocation.text("input")?),
        input_format: read_input_format(invocation)?,
        max_bytes: read_max_bytes(invocation)?,
        names: Names::from_invocation(invocation)?,
    })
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

#[cfg(feature = "skill-admin")]
fn bind_skill_admin(invocation: &ResolvedInvocation) -> Result<Command, CliStop> {
    agent_first_data::skill::SkillCliRequest::from_invocation(invocation).map(Command::SkillAdmin)
}
