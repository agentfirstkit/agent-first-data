use super::error::{
    InvocationReadError, InvocationReadProblem, duplicate_error, invalid_value, missing_value,
};
use super::help::{argument_key, combination_usage};
use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Validated registry used for resolution and help generation.
#[derive(Clone, Debug)]
pub struct BuiltCliSpec {
    pub(super) spec: CliSpec,
    pub(super) hidden_help_defaults: BTreeMap<Vec<String>, BTreeSet<String>>,
    pub(super) value_contract: Option<ValueContract>,
}

/// Two registries are equal when they declare the same thing. The value
/// contract is how a host reads a declaration, not part of one.
impl PartialEq for BuiltCliSpec {
    fn eq(&self, other: &Self) -> bool {
        self.spec == other.spec && self.hidden_help_defaults == other.hidden_help_defaults
    }
}

impl BuiltCliSpec {
    /// Hold every value to `contract`: those argv supplies, and those the
    /// registry itself declares, which are checked now.
    pub(crate) fn hold_values_to(&mut self, contract: ValueContract) -> Result<(), CliSpecError> {
        for argument in self.spec.commands.iter().flat_map(|c| &c.arguments) {
            let declared = match &argument.value_type {
                ArgValueType::Enum { values } => {
                    values.iter().cloned().map(CliValue::String).collect()
                }
                ArgValueType::Integer { range: Some(range) } => range.map(CliValue::Integer).into(),
                ArgValueType::Number { range: Some(range) } => range.map(CliValue::Number).into(),
                _ => Vec::new(),
            };
            for value in argument.default.iter().cloned().chain(declared) {
                if let Some(requirement) = (contract.unmet)(argument, &value) {
                    return Err(CliSpecError::new(
                        "value_contradicts_name",
                        format!(
                            "a value declared for `{}` {requirement}",
                            argument.argument_id
                        ),
                    ));
                }
            }
        }
        self.value_contract = Some(contract);
        Ok(())
    }

    fn synthetic_value(&self, argument: &ArgSpec) -> String {
        self.value_contract
            .and_then(|contract| (contract.example)(argument))
            .unwrap_or_else(|| synthetic_value(argument))
    }

    pub(crate) fn hide_help_defaults(&mut self, hide: impl Fn(&ArgSpec) -> bool) {
        self.hidden_help_defaults = self
            .spec
            .commands
            .iter()
            .filter_map(|command| {
                let hidden: BTreeSet<_> = command
                    .arguments
                    .iter()
                    .filter(|argument| argument.default.is_some() && hide(argument))
                    .map(|argument| argument.argument_id.clone())
                    .collect();
                (!hidden.is_empty()).then(|| (command.command_path.clone(), hidden))
            })
            .collect();
    }

    pub fn spec(&self) -> &CliSpec {
        &self.spec
    }

    pub fn resolve_from<I, S>(&self, args: I) -> Result<CliOutcome, CliError>
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        let raw: Vec<OsString> = args.into_iter().map(Into::into).collect();
        self.resolve_os(&raw)
    }

    /// Generate type-correct argv for every combination and every fixed
    /// `one_of` member. These fixtures exercise the same normalized shapes
    /// used by help rendering without pretending help placeholders are argv.
    pub fn synthetic_invocations(&self) -> Vec<SyntheticInvocation> {
        let mut fixtures = Vec::new();
        for command in &self.spec.commands {
            // A descriptor is read once, so each option that takes one gets its
            // own, counted from the lowest it allows.
            let descriptors: Vec<&str> = command
                .arguments
                .iter()
                .filter(|argument| {
                    argument
                        .source
                        .as_ref()
                        .is_some_and(|binding| binding.channel == SourceChannel::Fd)
                })
                .map(|argument| argument.argument_id.as_str())
                .collect();
            let example = |argument: &ArgSpec| {
                let position = descriptors
                    .iter()
                    .position(|id| *id == argument.argument_id);
                match (position, &argument.value_type) {
                    (Some(position), ArgValueType::Integer { range }) => {
                        let [lowest, _] = range.unwrap_or([3, 0]);
                        (lowest + position as i64).to_string()
                    }
                    _ => self.synthetic_value(argument),
                }
            };
            for combination in &command.combinations {
                let mut variants = vec![vec![self.spec.name.clone()]];
                for part in &command.command_path {
                    for argv in &mut variants {
                        argv.push(part.clone());
                    }
                }
                for argument in &command.arguments {
                    let values: Vec<String> =
                        if let Some(fixed) = combination.fixed.get(&argument.argument_id) {
                            fixed.values().to_vec()
                        } else if combination
                            .required
                            .iter()
                            .any(|id| id == &argument.argument_id)
                        {
                            vec![example(argument)]
                        } else {
                            continue;
                        };
                    let mut expanded = Vec::new();
                    for argv in variants {
                        for value in &values {
                            let mut candidate = argv.clone();
                            append_synthetic_argument(&mut candidate, argument, value);
                            expanded.push(candidate);
                        }
                    }
                    variants = expanded;
                }
                for group in combination.groups.iter().filter(|group| group.required) {
                    for argument in group
                        .keys
                        .first()
                        .into_iter()
                        .chain(group.members.first())
                        .chain(
                            group
                                .members
                                .first()
                                .and_then(|id| group.companions.get(id)),
                        )
                        .filter_map(|id| {
                            command.arguments.iter().find(|arg| arg.argument_id == *id)
                        })
                    {
                        for argv in &mut variants {
                            let value = example(argument);
                            append_synthetic_argument(argv, argument, &value);
                        }
                    }
                }
                fixtures.extend(variants.into_iter().map(|argv| SyntheticInvocation {
                    command_path: command.command_path.clone(),
                    combination_id: combination.combination_id.clone(),
                    argv,
                }));
            }
        }
        fixtures
    }

    /// The help model for one command.
    ///
    /// The same model `--help` returns, reachable in-process. Build-time
    /// tooling — an offline reference renderer, for example — needs the whole
    /// registry, and this is how it consumes it without a full-spec dump on
    /// the agent's discovery path.
    pub fn help(&self, command_path: &[String]) -> Option<CliHelp> {
        let command = self
            .spec
            .commands
            .iter()
            .find(|candidate| candidate.command_path == command_path)?;
        Some(self.help_model(command, true))
    }

    /// Check exact action coverage and return an executable binding.
    pub fn bind_actions<R, I, S>(&self, handlers: I) -> Result<BoundCliSpec<R>, CliSpecError>
    where
        I: IntoIterator<Item = (S, fn(&ResolvedInvocation) -> R)>,
        S: Into<String>,
    {
        let expected: BTreeSet<&str> = self
            .spec
            .commands
            .iter()
            .flat_map(|command| command.combinations.iter())
            .map(|combination| combination.action_id.as_str())
            .collect();
        let mut actual = BTreeMap::new();
        for (action_id, handler) in handlers {
            let action_id = action_id.into();
            if actual.insert(action_id.clone(), handler).is_some() {
                return Err(CliSpecError::new(
                    "duplicate_action_handler",
                    format!("action `{action_id}` has more than one handler"),
                ));
            }
        }
        let actual_ids: BTreeSet<&str> = actual.keys().map(String::as_str).collect();
        if expected != actual_ids {
            let missing: Vec<&str> = expected.difference(&actual_ids).copied().collect();
            let extra: Vec<&str> = actual_ids.difference(&expected).copied().collect();
            return Err(CliSpecError::new(
                "action_handler_coverage",
                format!("handler coverage mismatch; missing={missing:?}, extra={extra:?}"),
            ));
        }
        Ok(BoundCliSpec {
            cli: self.clone(),
            handlers: actual,
        })
    }

    fn resolve_os(&self, raw: &[OsString]) -> Result<CliOutcome, CliError> {
        let mut utf8 = Vec::with_capacity(raw.len());
        for (index, token) in raw.iter().enumerate() {
            let Some(token) = token.to_str() else {
                let error = CliError::new(
                    CliErrorRule::InvalidUtf8,
                    self.spec.name.clone(),
                    "argv contains a token that is not valid UTF-8",
                );
                // The program name is no argument.
                return Err(match index.checked_sub(1) {
                    Some(index) => error.at(index),
                    None => error,
                });
            };
            utf8.push(token.to_string());
        }
        let argv = if utf8.is_empty() { &[][..] } else { &utf8[1..] };
        let (command, consumed) = self.select_command(argv)?;
        let command_path = self.display_command_path(command);
        let mut index = 0;
        let parsed = tokenize(
            command,
            &argv[consumed..],
            &mut index,
            &command_path,
            &self.spec.commands,
            self.value_contract,
        )
        .map_err(|error| error.at(consumed + index))?;

        if parsed.control_count() > 0 {
            if parsed.control_count() != 1 || !parsed.application_values.is_empty() {
                let control = if parsed.help {
                    "--help"
                } else if parsed.version {
                    "--version"
                } else {
                    "--docs"
                };
                return Err(CliError::unregistered(
                    command_path,
                    format!("{control} cannot be combined with other arguments"),
                ));
            }
            // `--docs` renders the whole registry, which is raw bytes, not
            // protocol events. It therefore gets its own contract instead of
            // `lifecycle_output`, and must be settled before the shared
            // protocol plan below would wrongly accept `--output`.
            if parsed.docs {
                // Root-only, like `--version` below: past the command path the
                // spelling belongs to the application, and where it declared
                // one, `tokenize` bound the token to that argument and never
                // set this flag at all.
                if !command.command_path.is_empty() {
                    return Err(root_only(command_path, "--docs"));
                }
                let contract = OutputSpec::raw()
                    .file_sinks(self.spec.lifecycle_output.file_sinks_ref().to_vec());
                let output = resolve_output(&contract, &parsed.output, &command_path)?;
                return Ok(CliOutcome::Docs(ResolvedDocs {
                    output,
                    registry: self.clone(),
                }));
            }
            let output =
                resolve_output(&self.spec.lifecycle_output, &parsed.output, &command_path)?;
            if parsed.help {
                return Ok(CliOutcome::Help(ResolvedHelp {
                    model: self.help_model(command, true),
                    output,
                }));
            }
            if parsed.version {
                let Some(version) = self.spec.version.clone() else {
                    return Err(CliError::new(
                        CliErrorRule::UnknownArgument,
                        command_path,
                        "this program declares no version",
                    ));
                };
                if !command.command_path.is_empty() {
                    return Err(root_only(command_path, "--version"));
                }
                return Ok(CliOutcome::Version(ResolvedVersion {
                    name: self.spec.name.clone(),
                    version,
                    display_name: self.spec.display_name.clone(),
                    build: self.spec.build.clone(),
                    output,
                }));
            }
        }

        if command.combinations.is_empty() {
            return Err(CliError::subcommand_required(command_path));
        }
        let matching: Vec<&Combination> = command
            .combinations
            .iter()
            .filter(|combination| combination_matches(command, combination, &parsed, &command_path))
            .collect();
        let Some(combination) = matching.first().copied() else {
            // Arguments that fit a shape but break one of its groups deserve to
            // be told which rule, not only that no shape matched.
            let broken = command.combinations.iter().find_map(|combination| {
                arguments_match(command, combination, &parsed)
                    .then(|| group_violation(command, combination, &parsed, &command_path))
                    .flatten()
            });
            return Err(broken.unwrap_or_else(|| {
                CliError::unregistered(command_path, mismatch(command, &parsed))
            }));
        };
        if matching.len() != 1 {
            return Err(CliError::new(
                CliErrorRule::UnregisteredCombination,
                command_path,
                "arguments match more than one registered CLI combination",
            ));
        }
        refuse_shared_stream(command, &parsed, &command_path)?;
        let output = resolve_output(&combination.output, &parsed.output, &command_path)?;
        let projected = project_values(command, combination, &parsed);
        Ok(CliOutcome::Run(ResolvedInvocation {
            command_path: command.command_path.clone(),
            action_id: combination.action_id.clone(),
            combination_id: combination.combination_id.clone(),
            values: projected.values,
            declared: projected.declared,
            argument_order: parsed.argument_order,
            explicit_argument_ids: parsed.explicit_application_ids,
            output,
            strict_reads: false,
        }))
    }

    fn select_command<'a>(&'a self, argv: &[String]) -> Result<(&'a CommandSpec, usize), CliError> {
        let mut commands: Vec<&CommandSpec> = self.spec.commands.iter().collect();
        commands.sort_by_key(|command| std::cmp::Reverse(command.command_path.len()));
        if let Some(command) = commands.iter().copied().find(|command| {
            command.command_path.len() <= argv.len()
                && command
                    .command_path
                    .iter()
                    .zip(argv)
                    .all(|(expected, actual)| expected == actual)
        }) {
            let remaining = &argv[command.command_path.len()..];
            let has_children = self.spec.commands.iter().any(|candidate| {
                candidate.command_path.len() > command.command_path.len()
                    && candidate.command_path.starts_with(&command.command_path)
            });
            if remaining
                .first()
                .is_some_and(|token| !token.starts_with('-'))
                && has_children
            {
                return Err(CliError::new(
                    CliErrorRule::UnknownCommand,
                    self.display_command_path(command),
                    "unknown command",
                )
                .at(command.command_path.len()));
            }
            return Ok((command, command.command_path.len()));
        }
        let error = CliError::new(
            CliErrorRule::UnknownCommand,
            self.spec.name.clone(),
            "unknown command",
        );
        Err(if argv.is_empty() { error } else { error.at(0) })
    }

    fn display_command_path(&self, command: &CommandSpec) -> String {
        std::iter::once(self.spec.name.as_str())
            .chain(command.command_path.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn child_help_commands(&self, command: &CommandSpec) -> Vec<String> {
        let mut children: Vec<Vec<String>> = self
            .spec
            .commands
            .iter()
            .filter(|candidate| {
                candidate.command_path.len() == command.command_path.len() + 1
                    && candidate.command_path.starts_with(&command.command_path)
            })
            .map(|candidate| candidate.command_path.clone())
            .collect();
        children.sort();
        children
            .into_iter()
            .map(|path| format!("{} {} --help", self.spec.name, path.join(" ")))
            .collect()
    }

    pub(crate) fn help_model(&self, command: &CommandSpec, for_cli_help: bool) -> CliHelp {
        let command_path = self.display_command_path(command);
        let mut usages = Vec::new();
        let mut shapes = Vec::new();
        let mut notes = BTreeMap::new();
        let hidden_defaults = self.hidden_help_defaults.get(&command.command_path);
        for combination in &command.combinations {
            let (usage, defaults) = combination_usage(
                command,
                combination,
                &command_path,
                hidden_defaults,
                for_cli_help,
                &mut notes,
            );
            usages.push(usage);
            shapes.push(CliShape {
                id: combination.combination_id.clone(),
                // With one shape there is nothing to tell apart, so the
                // command's own description already covers it.
                about: if command.combinations.len() == 1 {
                    None
                } else {
                    combination.about.clone()
                },
                usage: String::new(),
                defaults,
            });
        }
        let options = super::help::Usage::shared(&usages);
        // What every shape says is said once, for the command.
        let mut defaults = shapes
            .first()
            .map(|shape: &CliShape| shape.defaults.clone())
            .unwrap_or_default();
        defaults.retain(|name, value| {
            shapes
                .iter()
                .all(|shape| shape.defaults.get(name) == Some(&*value))
        });
        for (shape, usage) in shapes.iter_mut().zip(usages) {
            shape.usage = usage.render(&options);
            shape
                .defaults
                .retain(|name, _| !defaults.contains_key(name));
        }
        CliHelp {
            schema: CLI_HELP_SCHEMA.to_string(),
            command_path,
            // The root command has no description of its own — the registry's
            // does double duty, and without this fallback an agent's first
            // discovery call learns every subcommand but never what the tool is.
            about: command.about.clone().or_else(|| {
                command
                    .command_path
                    .is_empty()
                    .then(|| self.spec.about.clone())
                    .flatten()
            }),
            shapes,
            options,
            subcommands: self.child_help_commands(command),
            notes,
            defaults,
        }
    }
}

/// Type-correct argv generated from a registered shape.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntheticInvocation {
    pub command_path: Vec<String>,
    pub combination_id: String,
    pub argv: Vec<String>,
}

/// A built registry with exactly one handler per action.
pub struct BoundCliSpec<R> {
    cli: BuiltCliSpec,
    handlers: BTreeMap<String, fn(&ResolvedInvocation) -> R>,
}

impl<R> BoundCliSpec<R> {
    /// Resolve argv against this registry, binding the run branch to its
    /// handler as it goes.
    ///
    /// The handler is attached here, where `bind_actions` has already proved
    /// one exists for every action, which is what makes
    /// [`BoundInvocation::run`] infallible. Resolving through the registry that
    /// owns the handlers also removes the possibility of dispatching an
    /// invocation from a *different* registry: there is no longer a step that
    /// takes one.
    pub fn resolve_from<I, S>(&self, args: I) -> Result<BoundOutcome<R>, CliError>
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        Ok(match self.cli.resolve_from(args)? {
            CliOutcome::Run(invocation) => BoundOutcome::Run(self.bind(invocation)),
            CliOutcome::Help(help) => BoundOutcome::Help(help),
            CliOutcome::Version(version) => BoundOutcome::Version(version),
            CliOutcome::Docs(docs) => BoundOutcome::Docs(docs),
        })
    }

    /// Call every declared combination's handler with strict argument reads,
    /// returning each combination id with what its handler produced.
    ///
    /// **This runs your handlers.** Every one of them, on synthetic argv, in
    /// whatever order the registry declares them. Use it only where a handler
    /// is a pure projection of argv into a command value. Where the handler
    /// *is* the command, this will do whatever the command does — bind a port
    /// and never return, open a terminal, write files, or uninstall something.
    /// The name of this method is not a promise that it is safe to call; the
    /// shape of your handlers is.
    ///
    /// Where it does fit, it is the other half of the typed reads on
    /// [`ResolvedInvocation`]. A handler that reads an argument id its
    /// combination does not declare, or reads one as the wrong type, gets an
    /// [`InvocationReadError`] in production — reported as a program defect,
    /// and exactly the class of typo no compiler catches. Here the read itself
    /// panics naming the combination and the id, driven by the same
    /// synthetic invocations [`BuiltCliSpec::synthetic_invocations`] generates
    /// for help and docs. Production code carries no branch for a case it
    /// cannot reach, and the case is still caught before it ships.
    ///
    /// If your handlers are not callable here, that is worth reading as a
    /// design signal rather than a limitation of this method: separating "parse
    /// argv into a typed command" from "carry the command out" makes the check
    /// available and is the better shape independently.
    ///
    /// The results are returned rather than discarded because a handler that
    /// returns a `Result` has a second thing worth checking — that every
    /// combination actually *builds* — and a caller that had to write its own
    /// loop for that would be back to hand-rolling the half this replaces.
    /// Ignore the return when the handler's output says nothing useful.
    // This method exists to fail loudly from a test; diverging is the whole
    // point, and the doc above says so. The allow records that rather than
    // reshaping a deliberate abort into a value nobody can act on.
    #[allow(clippy::panic)]
    pub fn call_every_combination(&self) -> Vec<(String, R)> {
        let mut results = Vec::new();
        for fixture in self.cli.synthetic_invocations() {
            // A fixture that does not resolve to a run is a registry defect, and
            // skipping it would let this method report success while covering
            // nothing — the one failure a check like this must not have.
            let outcome = self.cli.resolve_from(fixture.argv.clone());
            let Ok(CliOutcome::Run(mut invocation)) = outcome else {
                panic!(
                    "combination `{}` generated argv {:?}, which does not resolve to a run",
                    fixture.combination_id, fixture.argv
                );
            };
            invocation.strict_reads = true;
            let combination = invocation.combination_id.clone();
            results.push((combination, self.bind(invocation).run()));
        }
        assert!(
            !results.is_empty(),
            "no combination was called; a registry with no runnable combination cannot be verified"
        );
        results
    }

    fn bind(&self, invocation: ResolvedInvocation) -> BoundInvocation<R> {
        // `bind_actions` rejected any registry whose action ids and handler ids
        // differ, and `action_id` can only come from a combination in that same
        // registry. The allow records that proof once, here, instead of making
        // every caller carry a branch for it.
        #[allow(clippy::expect_used)]
        let handler = *self
            .handlers
            .get(invocation.action_id())
            .expect("bind_actions guarantees one handler per action id");
        BoundInvocation {
            invocation,
            handler,
        }
    }
}

/// What an argv resolved to, with the run branch already bound to its handler.
pub enum BoundOutcome<R> {
    Run(BoundInvocation<R>),
    Help(ResolvedHelp),
    Version(ResolvedVersion),
    Docs(ResolvedDocs),
}

impl<R> BoundOutcome<R> {
    /// The resolved sink plan, available before lifecycle handling or domain I/O.
    pub fn output_plan(&self) -> &OutputPlan {
        match self {
            Self::Run(invocation) => invocation.output_plan(),
            Self::Docs(docs) => docs.output_plan(),
            Self::Help(help) => help.output_plan(),
            Self::Version(version) => version.output_plan(),
        }
    }
}

impl<R> std::fmt::Debug for BoundOutcome<R> {
    /// Written by hand so it does not require `R: Debug`: `R` is whatever the
    /// application's handlers return, and demanding `Debug` of it would make
    /// this enum unusable in a test that wants to assert on the outcome.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Run(invocation) => formatter.debug_tuple("Run").field(invocation).finish(),
            Self::Help(help) => formatter.debug_tuple("Help").field(help).finish(),
            Self::Version(version) => formatter.debug_tuple("Version").field(version).finish(),
            Self::Docs(docs) => formatter.debug_tuple("Docs").field(docs).finish(),
        }
    }
}

/// A resolved invocation together with the handler that will run it.
///
/// Running cannot fail: the handler was looked up at resolution, by the
/// registry that owns it.
pub struct BoundInvocation<R> {
    invocation: ResolvedInvocation,
    handler: fn(&ResolvedInvocation) -> R,
}

impl<R> BoundInvocation<R> {
    /// The output contract, readable before the handler runs so a caller can
    /// install redirection first.
    pub fn output_plan(&self) -> &OutputPlan {
        self.invocation.output_plan()
    }

    /// The resolved invocation, for a caller that needs more than the plan.
    pub fn invocation(&self) -> &ResolvedInvocation {
        &self.invocation
    }

    /// Run the bound handler.
    pub fn run(self) -> R {
        (self.handler)(&self.invocation)
    }

    /// Run the bound handler and give the invocation back.
    ///
    /// For a caller that still needs the resolved values afterwards — a command
    /// path, or globals read once the handler has produced its command. Without
    /// this the only way to keep them past [`run`](Self::run) is to clone the
    /// value maps before calling it.
    pub fn run_with_invocation(self) -> (R, ResolvedInvocation) {
        let result = (self.handler)(&self.invocation);
        (result, self.invocation)
    }
}

impl<R> std::fmt::Debug for BoundInvocation<R> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BoundInvocation")
            .field("invocation", &self.invocation)
            .finish_non_exhaustive()
    }
}

/// What an argv resolved to.
#[derive(Clone, Debug, PartialEq)]
pub enum CliOutcome {
    Run(ResolvedInvocation),
    Help(ResolvedHelp),
    Version(ResolvedVersion),
    Docs(ResolvedDocs),
}

/// One legal invocation, projected onto the shape that matched it.
///
/// Read it through the typed accessors — [`text`](Self::text),
/// [`flag`](Self::flag), [`integer`](Self::integer), [`source`](Self::source)
/// and their optional and repeated forms. Each one checks the read against
/// what the matched combination declares, and a mismatch is an
/// [`InvocationReadError`]: a defect in the program, reported as
/// `cli_invocation_invalid` at exit 1. There is no untyped read, so no handler
/// can mistake "not declared" for a legitimate `false` or an empty string.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedInvocation {
    pub(super) command_path: Vec<String>,
    pub(super) action_id: String,
    pub(super) combination_id: String,
    pub(super) values: BTreeMap<String, InvocationValue>,
    pub(super) declared: BTreeMap<String, DeclaredArgument>,
    argument_order: Vec<(String, usize)>,
    pub(super) explicit_argument_ids: BTreeSet<String>,
    pub(super) output: OutputPlan,
    /// Set only by [`BoundCliSpec::call_every_combination`]. A read the
    /// registry refuses is a defect in the handler, and this is the mode that
    /// fails the test at the read that made it, naming combination and id.
    pub(super) strict_reads: bool,
}

/// One argument as it appeared on the command line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Occurrence<'a> {
    pub argument_id: &'a str,
    /// The value of a string, path, enum, or JSON argument.
    pub text: Option<&'a str>,
    /// The value of an integer argument.
    pub integer: Option<i64>,
}

/// What the matched combination declares about one argument id.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct DeclaredArgument {
    pub(super) value_type: ArgValueType,
    pub(super) repeatable: bool,
    pub(super) source: Option<SourceBinding>,
}

/// A parsed argument value, independent of registry default serialization.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum InvocationValue {
    Bool(bool),
    String(String),
    Integer(i64),
    Number(f64),
    Json(String),
    List(Vec<InvocationValue>),
}

impl InvocationValue {
    fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value),
            _ => None,
        }
    }

    fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Integer(value) => Some(*value),
            _ => None,
        }
    }

    fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(value) => Some(*value),
            // A default a registry spells without a fraction.
            Self::Integer(value) => Some(*value as f64),
            _ => None,
        }
    }

    /// The raw, still-unparsed JSON source text of a `json` argument.
    fn as_json_str(&self) -> Option<&str> {
        match self {
            Self::Json(value) => Some(value),
            _ => None,
        }
    }

    fn as_list(&self) -> Option<&[InvocationValue]> {
        match self {
            Self::List(values) => Some(values),
            _ => None,
        }
    }
}

impl From<CliValue> for InvocationValue {
    fn from(value: CliValue) -> Self {
        match value {
            CliValue::Bool(value) => Self::Bool(value),
            CliValue::String(value) => Self::String(value),
            CliValue::Integer(value) => Self::Integer(value),
            CliValue::Number(value) => Self::Number(value),
            CliValue::Json(value) => Self::Json(value),
            CliValue::List(items) => Self::List(items.into_iter().map(Self::from).collect()),
        }
    }
}

impl From<&InvocationValue> for CliValue {
    fn from(value: &InvocationValue) -> Self {
        match value {
            InvocationValue::Bool(value) => Self::Bool(*value),
            InvocationValue::String(value) => Self::String(value.clone()),
            InvocationValue::Integer(value) => Self::Integer(*value),
            InvocationValue::Number(value) => Self::Number(*value),
            InvocationValue::Json(value) => Self::Json(value.clone()),
            InvocationValue::List(items) => Self::List(items.iter().map(Self::from).collect()),
        }
    }
}

/// Whether a typed read accepts an argument's declared type.
type Accepts = fn(&ArgValueType) -> bool;

/// Every type whose value is a string.
const TEXT: Accepts = |ty| matches!(ty, ArgValueType::String { .. } | ArgValueType::Enum { .. });
const FLAG: Accepts = |ty| matches!(ty, ArgValueType::Flag);
const JSON: Accepts = |ty| matches!(ty, ArgValueType::Json);
const INTEGER: Accepts = |ty| matches!(ty, ArgValueType::Integer { .. });
const NUMBER: Accepts = |ty| matches!(ty, ArgValueType::Number { .. });

impl ResolvedInvocation {
    pub fn command_path(&self) -> &[String] {
        &self.command_path
    }

    /// Every value the matched combination supplies, defaults included, for
    /// handing the whole invocation to a program outside this process. A
    /// handler reads through the typed accessors instead. A
    /// [wide integer](ArgValueType::Integer) is a decimal string here.
    pub fn values(&self) -> BTreeMap<String, CliValue> {
        self.values
            .iter()
            .map(|(id, value)| (id.clone(), self.outside(id, value)))
            .collect()
    }

    /// A value as a program outside this process reads it.
    fn outside(&self, argument_id: &str, value: &InvocationValue) -> CliValue {
        let value = CliValue::from(value);
        match self.declared.get(argument_id) {
            Some(declared) => declared.value_type.written(value),
            None => value,
        }
    }

    /// Each argument the caller typed, one entry per occurrence in command-line
    /// order. The companion of [`values`](Self::values): order and explicitness
    /// are what a map of values cannot say.
    pub fn given(&self) -> Vec<(&str, CliValue)> {
        self.argument_order
            .iter()
            .filter_map(|(id, position)| {
                let value = match self.values.get(id)? {
                    InvocationValue::List(items) => items.get(*position)?,
                    value => value,
                };
                Some((id.as_str(), self.outside(id, value)))
            })
            .collect()
    }

    pub fn action_id(&self) -> &str {
        &self.action_id
    }

    pub fn combination_id(&self) -> &str {
        &self.combination_id
    }

    pub fn output_plan(&self) -> &OutputPlan {
        &self.output
    }

    /// Whether the caller wrote this argument, as opposed to inheriting it
    /// from the shape's fixed value or the argument's default.
    pub fn was_explicit(&self, argument_id: &str) -> Result<bool, InvocationReadError> {
        self.declaration(argument_id, "explicit argument")?;
        Ok(self.explicit_argument_ids.contains(argument_id))
    }

    /// Whether the matched combination declares `argument_id` at all.
    ///
    /// For a handler bound to an action several combinations share, where only
    /// some of them accept an argument: ask, then read. Reading an undeclared id
    /// is still an [`InvocationReadError`].
    pub fn declares(&self, argument_id: &str) -> bool {
        self.declared.contains_key(argument_id)
    }

    /// A string or enum value the combination always supplies: required, fixed,
    /// or defaulted.
    pub fn text(&self, argument_id: &str) -> Result<&str, InvocationReadError> {
        let value = self.single(argument_id, TEXT, "text")?;
        self.required_value(argument_id, value, "text")?
            .as_str()
            .ok_or_else(|| self.refuse(argument_id, "text", InvocationReadProblem::WrongType))
    }

    /// A string or enum value the caller may omit.
    pub fn optional_text(&self, argument_id: &str) -> Result<Option<&str>, InvocationReadError> {
        Ok(self
            .single(argument_id, TEXT, "optional text")?
            .and_then(InvocationValue::as_str))
    }

    /// Every value of a repeatable string or enum argument, in argv order.
    pub fn texts(&self, argument_id: &str) -> Result<Vec<&str>, InvocationReadError> {
        Ok(self
            .list(argument_id, TEXT, "repeated text")?
            .iter()
            .filter_map(InvocationValue::as_str)
            .collect())
    }

    /// Explicit occurrences of the named arguments, in command-line order.
    ///
    /// The one view that keeps the interleaving of alternative spellings of one
    /// operand (see [`ArgGroup`](super::ArgGroup)). Defaults have no position
    /// on the command line and are excluded.
    pub fn occurrences(&self, ids: &[&str]) -> Result<Vec<Occurrence<'_>>, InvocationReadError> {
        for &id in ids {
            self.declaration(id, "occurrences")?;
        }
        Ok(self
            .argument_order
            .iter()
            .filter(|(id, _)| ids.contains(&id.as_str()))
            .map(|(id, index)| {
                let value = match self.values.get(id) {
                    Some(InvocationValue::List(values)) => values.get(*index),
                    value => value,
                };
                Occurrence {
                    argument_id: id,
                    text: value.and_then(|value| value.as_str().or_else(|| value.as_json_str())),
                    integer: value.and_then(InvocationValue::as_i64),
                }
            })
            .collect())
    }

    /// Whether a flag was given. An absent flag the combination declares is a
    /// legitimate `false`; an undeclared one is a read error, never `false`.
    pub fn flag(&self, argument_id: &str) -> Result<bool, InvocationReadError> {
        let value = self.single(argument_id, FLAG, "flag")?;
        Ok(value.and_then(InvocationValue::as_bool).unwrap_or(false))
    }

    /// The raw source text of a `json` argument the combination always supplies.
    pub fn json_text(&self, argument_id: &str) -> Result<&str, InvocationReadError> {
        let value = self.single(argument_id, JSON, "json text")?;
        self.required_value(argument_id, value, "json text")?
            .as_json_str()
            .ok_or_else(|| self.refuse(argument_id, "json text", InvocationReadProblem::WrongType))
    }

    /// The raw source text of a `json` argument the caller may omit.
    pub fn optional_json_text(
        &self,
        argument_id: &str,
    ) -> Result<Option<&str>, InvocationReadError> {
        Ok(self
            .single(argument_id, JSON, "optional json text")?
            .and_then(InvocationValue::as_json_str))
    }

    /// An `i64` argument converted to the integer type the handler works in.
    ///
    /// A value that does not fit `T` is a read error: the registry's
    /// [`ArgSpec::integer_in`] is where the bound belongs, so the caller gets a
    /// usage error at exit 1 instead of a handler-side check.
    pub fn integer<T: TryFrom<i64>>(&self, argument_id: &str) -> Result<T, InvocationReadError> {
        let expected = integer_read("integer", std::any::type_name::<T>());
        let value = self.single(argument_id, INTEGER, &expected)?;
        let number = self
            .required_value(argument_id, value, &expected)?
            .as_i64()
            .ok_or_else(|| self.refuse(argument_id, &expected, InvocationReadProblem::WrongType))?;
        T::try_from(number)
            .map_err(|_| self.refuse(argument_id, &expected, InvocationReadProblem::OutOfRange))
    }

    /// An integer argument the caller may omit, converted as [`integer`](Self::integer).
    pub fn optional_integer<T: TryFrom<i64>>(
        &self,
        argument_id: &str,
    ) -> Result<Option<T>, InvocationReadError> {
        let expected = integer_read("optional integer", std::any::type_name::<T>());
        let Some(number) = self
            .single(argument_id, INTEGER, &expected)?
            .and_then(InvocationValue::as_i64)
        else {
            return Ok(None);
        };
        T::try_from(number)
            .map(Some)
            .map_err(|_| self.refuse(argument_id, &expected, InvocationReadProblem::OutOfRange))
    }

    /// Every value of a repeatable integer argument, each converted as
    /// [`integer`](Self::integer).
    pub fn integers<T: TryFrom<i64>>(
        &self,
        argument_id: &str,
    ) -> Result<Vec<T>, InvocationReadError> {
        let expected = integer_read("repeated integers", std::any::type_name::<T>());
        self.list(argument_id, INTEGER, &expected)?
            .iter()
            .filter_map(InvocationValue::as_i64)
            .map(|number| {
                T::try_from(number).map_err(|_| {
                    self.refuse(argument_id, &expected, InvocationReadProblem::OutOfRange)
                })
            })
            .collect()
    }

    /// A number argument the combination always supplies.
    pub fn number(&self, argument_id: &str) -> Result<f64, InvocationReadError> {
        let value = self.single(argument_id, NUMBER, "number")?;
        self.required_value(argument_id, value, "number")?
            .as_f64()
            .ok_or_else(|| self.refuse(argument_id, "number", InvocationReadProblem::WrongType))
    }

    /// A number argument the caller may omit.
    pub fn optional_number(&self, argument_id: &str) -> Result<Option<f64>, InvocationReadError> {
        Ok(self
            .single(argument_id, NUMBER, "optional number")?
            .and_then(InvocationValue::as_f64))
    }

    /// Where a sourced operand's value is. Nothing has been read: call
    /// [`ValueSource::read`] with the operand's name, or
    /// `read_secret`, when the value is needed, so a variable or file that does
    /// not exist is a failure of the command that needed it, not of argv.
    ///
    /// `operand` is the logical id of a [`SourcedArg`](super::SourcedArg).
    pub fn source(&self, operand: &str) -> Result<ValueSource, InvocationReadError> {
        self.optional_source(operand)?
            .ok_or_else(|| self.refuse(operand, "source", InvocationReadProblem::Absent))
    }

    /// A sourced operand the caller may omit.
    pub fn optional_source(
        &self,
        operand: &str,
    ) -> Result<Option<ValueSource>, InvocationReadError> {
        let mut sources = self.sourced(operand)?;
        if sources.len() > 1 {
            return Err(self.refuse(operand, "optional source", InvocationReadProblem::WrongType));
        }
        Ok(sources.pop())
    }

    /// Every source of a repeatable operand, in command-line order.
    pub fn sources(&self, operand: &str) -> Result<Vec<ValueSource>, InvocationReadError> {
        self.sourced(operand)
    }

    fn sourced(&self, operand: &str) -> Result<Vec<ValueSource>, InvocationReadError> {
        let channel_of = |id: &str| {
            self.declared
                .get(id)
                .and_then(|declared| declared.source.as_ref())
                .filter(|binding| binding.operand == operand)
                .map(|binding| binding.channel)
        };
        if !self.declared.keys().any(|id| channel_of(id).is_some()) {
            return Err(self.refuse(operand, "source", InvocationReadProblem::Undeclared));
        }
        self.argument_order
            .iter()
            .filter_map(|(id, index)| {
                let channel = channel_of(id)?;
                let value = match self.values.get(id) {
                    Some(InvocationValue::List(values)) => values.get(*index),
                    value => value,
                };
                Some(
                    named_source(channel, value).map_err(|_| {
                        self.refuse(operand, "source", InvocationReadProblem::WrongType)
                    }),
                )
            })
            .collect()
    }

    fn declaration(
        &self,
        argument_id: &str,
        expected: &str,
    ) -> Result<&DeclaredArgument, InvocationReadError> {
        self.declared
            .get(argument_id)
            .ok_or_else(|| self.refuse(argument_id, expected, InvocationReadProblem::Undeclared))
    }

    /// The value of a non-repeatable, non-sourced argument of a type `accepts`
    /// takes.
    fn single(
        &self,
        argument_id: &str,
        accepts: Accepts,
        expected: &str,
    ) -> Result<Option<&InvocationValue>, InvocationReadError> {
        let declared = self.declaration(argument_id, expected)?;
        if declared.repeatable || !accepts(&declared.value_type) {
            return Err(self.refuse(argument_id, expected, InvocationReadProblem::WrongType));
        }
        Ok(self.values.get(argument_id))
    }

    /// The values of a repeatable, non-sourced argument of a type `accepts`
    /// takes.
    fn list(
        &self,
        argument_id: &str,
        accepts: Accepts,
        expected: &str,
    ) -> Result<&[InvocationValue], InvocationReadError> {
        let declared = self.declaration(argument_id, expected)?;
        if !declared.repeatable || !accepts(&declared.value_type) {
            return Err(self.refuse(argument_id, expected, InvocationReadProblem::WrongType));
        }
        Ok(self
            .values
            .get(argument_id)
            .and_then(InvocationValue::as_list)
            .unwrap_or(&[]))
    }

    fn required_value<'a>(
        &self,
        argument_id: &str,
        value: Option<&'a InvocationValue>,
        expected: &str,
    ) -> Result<&'a InvocationValue, InvocationReadError> {
        value.ok_or_else(|| self.refuse(argument_id, expected, InvocationReadProblem::Absent))
    }

    // Diverging here is the point of strict mode: the test fails at the read
    // that is wrong, naming the combination and the id.
    #[allow(clippy::panic)]
    fn refuse(
        &self,
        argument_id: &str,
        expected: &str,
        problem: InvocationReadProblem,
    ) -> InvocationReadError {
        let error = InvocationReadError {
            combination_id: self.combination_id.clone(),
            argument_id: argument_id.to_string(),
            expected: expected.to_string(),
            problem,
        };
        if self.strict_reads {
            panic!("{error}");
        }
        error
    }
}

fn integer_read(read: &str, type_name: &str) -> String {
    format!(
        "{read} as {}",
        type_name.rsplit("::").next().unwrap_or(type_name)
    )
}

/// Where a resolved call's output goes, and in what form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutputPlan {
    Raw {
        stdout_file: Option<PathBuf>,
        stderr_file: Option<PathBuf>,
    },
    Protocol {
        format: OutputFormat,
        destination: OutputTo,
        stdout_file: Option<PathBuf>,
        stderr_file: Option<PathBuf>,
    },
}

impl OutputPlan {
    /// Structured output format, or `None` for a raw-byte command.
    pub const fn output_format(&self) -> Option<OutputFormat> {
        match self {
            Self::Raw { .. } => None,
            Self::Protocol { format, .. } => Some(*format),
        }
    }

    /// Structured output routing, or `None` for a raw-byte command.
    pub const fn output_to(&self) -> Option<OutputTo> {
        match self {
            Self::Raw { .. } => None,
            Self::Protocol { destination, .. } => Some(*destination),
        }
    }

    pub fn stdout_file(&self) -> Option<&Path> {
        match self {
            Self::Raw { stdout_file, .. } | Self::Protocol { stdout_file, .. } => {
                stdout_file.as_deref()
            }
        }
    }

    pub fn stderr_file(&self) -> Option<&Path> {
        match self {
            Self::Raw { stderr_file, .. } | Self::Protocol { stderr_file, .. } => {
                stderr_file.as_deref()
            }
        }
    }
}

#[derive(Default)]
struct ParsedArgs {
    argument_order: Vec<(String, usize)>,
    application_values: BTreeMap<String, Vec<InvocationValue>>,
    explicit_application_ids: BTreeSet<String>,
    output: ParsedOutput,
    help: bool,
    version: bool,
    docs: bool,
}

impl ParsedArgs {
    fn control_count(&self) -> usize {
        usize::from(self.help) + usize::from(self.version) + usize::from(self.docs)
    }
}

#[derive(Default)]
struct ParsedOutput {
    format: Option<String>,
    destination: Option<String>,
    stdout_file: Option<PathBuf>,
    stderr_file: Option<PathBuf>,
}

/// `index` is the word being read, and on a refusal the one at fault.
fn tokenize(
    command: &CommandSpec,
    tokens: &[String],
    index: &mut usize,
    command_path: &str,
    all_commands: &[CommandSpec],
    contract: Option<ValueContract>,
) -> Result<ParsedArgs, CliError> {
    let longs: BTreeMap<&str, &ArgSpec> = command
        .arguments
        .iter()
        .filter_map(|argument| match &argument.syntax {
            ArgSyntax::Long { name } => Some((name.as_str(), argument)),
            ArgSyntax::Positional { .. } => None,
        })
        .collect();
    let mut positionals: Vec<&ArgSpec> = command
        .arguments
        .iter()
        .filter(|argument| matches!(argument.syntax, ArgSyntax::Positional { .. }))
        .collect();
    positionals.sort_by_key(|argument| match argument.syntax {
        ArgSyntax::Positional { index } => index,
        ArgSyntax::Long { .. } => usize::MAX,
    });

    let mut parsed = ParsedArgs::default();
    let mut positional_index = 0;
    let mut options_done = false;
    while *index < tokens.len() {
        let token = &tokens[*index];
        if !options_done && token == "--" {
            options_done = true;
            *index += 1;
            continue;
        }
        if !options_done && token.starts_with("--") {
            let (name, inline_value) = token
                .split_once('=')
                .map_or((token.as_str(), None), |(name, value)| (name, Some(value)));
            if let Some(argument) = longs.get(name).copied() {
                let display = name.to_string();
                let raw_value = if argument.value_type == ArgValueType::Flag {
                    if inline_value.is_some() {
                        return Err(invalid_value(
                            command_path,
                            display,
                            "flags do not accept values",
                        ));
                    }
                    None
                } else {
                    Some(take_value(
                        tokens,
                        index,
                        inline_value,
                        Some(argument),
                        &longs,
                        name,
                        command_path,
                    )?)
                };
                let value = match raw_value {
                    Some(value) => parse_value(argument, value).map_err(|message| {
                        invalid_value(command_path, display.clone(), &message)
                    })?,
                    None => InvocationValue::Bool(true),
                };
                insert_application(
                    &mut parsed,
                    argument,
                    value,
                    display,
                    command_path,
                    contract,
                )?;
                *index += 1;
                continue;
            }
            match name {
                "--help" => {
                    reject_inline_value(inline_value, name, command_path)?;
                    set_once(&mut parsed.help, name, command_path)?;
                }
                "--version" => {
                    reject_inline_value(inline_value, name, command_path)?;
                    set_once(&mut parsed.version, name, command_path)?;
                }
                "--docs" => {
                    reject_inline_value(inline_value, name, command_path)?;
                    set_once(&mut parsed.docs, name, command_path)?;
                }
                "--output" => {
                    parsed.output.format = Some(set_output_value(
                        parsed.output.format.as_ref(),
                        take_value(
                            tokens,
                            index,
                            inline_value,
                            None,
                            &longs,
                            name,
                            command_path,
                        )?,
                        name,
                        command_path,
                    )?);
                }
                "--output-to" => {
                    parsed.output.destination = Some(set_output_value(
                        parsed.output.destination.as_ref(),
                        take_value(
                            tokens,
                            index,
                            inline_value,
                            None,
                            &longs,
                            name,
                            command_path,
                        )?,
                        name,
                        command_path,
                    )?);
                }
                "--stdout-file" => {
                    parsed.output.stdout_file = Some(PathBuf::from(set_output_value(
                        parsed.output.stdout_file.as_ref(),
                        take_value(
                            tokens,
                            index,
                            inline_value,
                            None,
                            &longs,
                            name,
                            command_path,
                        )?,
                        name,
                        command_path,
                    )?));
                }
                "--stderr-file" => {
                    parsed.output.stderr_file = Some(PathBuf::from(set_output_value(
                        parsed.output.stderr_file.as_ref(),
                        take_value(
                            tokens,
                            index,
                            inline_value,
                            None,
                            &longs,
                            name,
                            command_path,
                        )?,
                        name,
                        command_path,
                    )?));
                }
                _ => {
                    let mut error = CliError::new(
                        CliErrorRule::UnknownArgument,
                        command_path.to_string(),
                        "unknown long argument",
                    );
                    error.hint = format!(
                        "run `{command_path} --help` for supported options, or pass `--` before a positional value that starts with `-`"
                    );
                    return Err(error);
                }
            }
            *index += 1;
            continue;
        }
        if !options_done && token.starts_with('-') && token != "-" {
            let positional_accepts_value = positionals
                .get(positional_index)
                .is_some_and(|argument| accepts_hyphen_prefixed_value(argument, token));
            if !positional_accepts_value {
                let mut error = CliError::new(
                    CliErrorRule::UnknownArgument,
                    command_path.to_string(),
                    "unknown short argument",
                );
                error.hint = format!(
                    "flags are long-only; pass `--` before a positional value that starts with `-`, or run `{command_path} --help`"
                );
                return Err(error);
            }
        }
        let Some(argument) = positionals.get(positional_index).copied() else {
            // A registered command name here is almost always a caller who put
            // the command after its arguments. Saying only "unexpected
            // positional argument" is true and useless: the fix is an ordering
            // one, and nothing else in the message would suggest it.
            let message = if is_registered_command_segment(token, all_commands) {
                "command name must come before its arguments"
            } else {
                "unexpected positional argument"
            };
            return Err(CliError::new(
                CliErrorRule::UnexpectedPositional,
                command_path.to_string(),
                message,
            ));
        };
        let value = parse_value(argument, token)
            .map_err(|message| invalid_value(command_path, argument_key(argument), &message))?;
        insert_application(
            &mut parsed,
            argument,
            value,
            argument_key(argument),
            command_path,
            contract,
        )?;
        if !argument.repeatable {
            positional_index += 1;
        }
        *index += 1;
    }
    Ok(parsed)
}

fn take_value<'a>(
    tokens: &'a [String],
    index: &mut usize,
    inline_value: Option<&'a str>,
    argument: Option<&ArgSpec>,
    longs: &BTreeMap<&str, &ArgSpec>,
    name: &str,
    command_path: &str,
) -> Result<&'a str, CliError> {
    if let Some(value) = inline_value {
        if value.is_empty() && argument.is_none() {
            return Err(missing_value(command_path, name));
        }
        return Ok(value);
    }
    let Some(value) = tokens.get(*index + 1) else {
        return Err(missing_value(command_path, name));
    };
    if value.starts_with('-')
        && value != "-"
        && !argument.is_some_and(|argument| accepts_hyphen_prefixed_value(argument, value))
    {
        let mut error = missing_value(command_path, name);
        // A registered flag next is a value left out, not a value that happens
        // to start with `-`; the `=` spelling would only pass the flag's name
        // off as the value.
        if !names_registered_flag(longs, value) {
            error.hint = format!("write `{name}=VALUE` for a value that starts with `-`");
        }
        return Err(error);
    }
    *index += 1;
    Ok(value)
}

/// Whether `token` (with or without an inline `=VALUE`) names one of the
/// command's own long flags or a control flag every command accepts.
fn names_registered_flag(longs: &BTreeMap<&str, &ArgSpec>, token: &str) -> bool {
    let name = token.split_once('=').map_or(token, |(name, _)| name);
    longs.contains_key(name)
        || matches!(
            name,
            "--help"
                | "--version"
                | "--docs"
                | "--output"
                | "--output-to"
                | "--stdout-file"
                | "--stderr-file"
        )
}

/// Whether a `-`-prefixed token is this argument's value rather than a flag.
///
/// Deliberately a *syntax* question, not a validity one. Asking `parse_value`
/// would fold semantic constraints in, so `--limit -1` against a `1..=1000`
/// range would be read as "no value supplied" — reporting a missing argument
/// for a value the caller plainly typed. Range and enum membership are checked
/// after the token is claimed, where they can say what is actually wrong.
///
/// A free-form string takes a negative number too: flags are long-only, so
/// `-5` can only ever be a value, and a config value or default is routinely
/// one (`set n -5`, `--default -1`).
fn accepts_hyphen_prefixed_value(argument: &ArgSpec, value: &str) -> bool {
    match argument.value_type {
        ArgValueType::Integer { .. } => value.parse::<i64>().is_ok(),
        ArgValueType::Number { .. } => value.parse::<f64>().is_ok_and(f64::is_finite),
        ArgValueType::String { .. } => {
            value.parse::<i64>().is_ok() || value.parse::<f64>().is_ok_and(f64::is_finite)
        }
        ArgValueType::Json => serde_json::from_str::<serde::de::IgnoredAny>(value).is_ok(),
        _ => false,
    }
}

fn reject_inline_value(
    inline_value: Option<&str>,
    name: &str,
    command_path: &str,
) -> Result<(), CliError> {
    if inline_value.is_some() {
        return Err(invalid_value(
            command_path,
            name.to_string(),
            "control flags do not accept values",
        ));
    }
    Ok(())
}

fn set_once(value: &mut bool, name: &str, command_path: &str) -> Result<(), CliError> {
    if *value {
        return Err(duplicate_error(command_path, name));
    }
    *value = true;
    Ok(())
}

fn set_output_value<T>(
    existing: Option<&T>,
    value: &str,
    name: &str,
    command_path: &str,
) -> Result<String, CliError> {
    if existing.is_some() {
        return Err(duplicate_error(command_path, name));
    }
    if value.is_empty() && matches!(name, "--stdout-file" | "--stderr-file") {
        return Err(invalid_value(
            command_path,
            name.to_string(),
            "expected a nonempty file path",
        ));
    }
    Ok(value.to_string())
}

fn insert_application(
    parsed: &mut ParsedArgs,
    argument: &ArgSpec,
    value: InvocationValue,
    display: String,
    command_path: &str,
    contract: Option<ValueContract>,
) -> Result<(), CliError> {
    if let Some(requirement) =
        contract.and_then(|contract| (contract.unmet)(argument, &CliValue::from(&value)))
    {
        return Err(invalid_value(command_path, display, &requirement));
    }
    let values = parsed
        .application_values
        .entry(argument.argument_id.clone())
        .or_default();
    if !argument.repeatable && !values.is_empty() {
        return Err(duplicate_error(command_path, &display));
    }
    if let Some(binding) = &argument.source {
        // Judge the source's spelling once, from argv, without reading it.
        named_source(binding.channel, Some(&value))
            .map_err(|requirement| invalid_value(command_path, display.clone(), requirement))?;
    }
    parsed
        .argument_order
        .push((argument.argument_id.clone(), values.len()));
    values.push(value);
    parsed
        .explicit_application_ids
        .insert(argument.argument_id.clone());
    Ok(())
}

/// The source a channel option names with `value`.
fn named_source(
    channel: SourceChannel,
    value: Option<&InvocationValue>,
) -> Result<ValueSource, &'static str> {
    let number = value
        .and_then(InvocationValue::as_i64)
        .map(|number| number.to_string());
    let text = value.and_then(InvocationValue::as_str);
    ValueSource::from_channel(channel, text.or(number.as_deref()))
}

/// Refuse a command line that reads one stream for two values. The first read
/// empties it, so the second would silently get nothing.
fn refuse_shared_stream(
    command: &CommandSpec,
    parsed: &ParsedArgs,
    command_path: &str,
) -> Result<(), CliError> {
    let mut streams: Vec<(ValueSource, &ArgSpec)> = Vec::new();
    for (id, index) in &parsed.argument_order {
        let Some(argument) = command
            .arguments
            .iter()
            .find(|argument| argument.argument_id == *id)
        else {
            continue;
        };
        let value = parsed
            .application_values
            .get(id)
            .and_then(|values| values.get(*index));
        let source = argument
            .source
            .as_ref()
            .and_then(|binding| named_source(binding.channel, value).ok());
        let Some(source @ (ValueSource::Stdin | ValueSource::Fd(_))) = source else {
            continue;
        };
        if let Some((_, first)) = streams.iter().find(|(taken, _)| *taken == source) {
            let (first, second) = (argument_key(first), argument_key(argument));
            let stream = source.describe();
            return Err(CliError {
                rule: CliErrorRule::InvalidArgumentValue,
                message: if first == second {
                    format!("`{first}` cannot read {stream} twice")
                } else {
                    format!("`{first}` and `{second}` cannot both read {stream}")
                },
                hint: format!(
                    "read one of the values from somewhere else; `{command_path} --help` lists \
                     the ways each can be given"
                ),
                position: None,
            });
        }
        streams.push((source, argument));
    }
    Ok(())
}

fn parse_value(argument: &ArgSpec, raw: &str) -> Result<InvocationValue, String> {
    match &argument.value_type {
        ArgValueType::Flag => Ok(InvocationValue::Bool(true)),
        ArgValueType::String { nonempty: true } if raw.is_empty() => {
            Err("expected text that is not empty".to_string())
        }
        ArgValueType::String { .. } => Ok(InvocationValue::String(raw.to_string())),
        ArgValueType::Enum { values } => {
            if !values.iter().any(|value| value == raw) {
                return Err(format!("expected one of {}", values.join(", ")));
            }
            Ok(InvocationValue::String(raw.to_string()))
        }
        ArgValueType::Integer { range } => {
            let [minimum, maximum] = range.unwrap_or(ArgValueType::PORTABLE_INTEGERS);
            match raw.parse::<i64>() {
                Ok(value) if (minimum..=maximum).contains(&value) => {
                    Ok(InvocationValue::Integer(value))
                }
                Ok(_) => Err(format!("expected an integer in {minimum}..={maximum}")),
                Err(_) => Err("expected an integer".to_string()),
            }
        }
        ArgValueType::Number { range } => {
            let value = raw
                .parse::<f64>()
                .ok()
                .filter(|value| value.is_finite())
                .ok_or_else(|| "expected a finite number".to_string())?;
            match range {
                Some([minimum, maximum]) if !(*minimum..=*maximum).contains(&value) => {
                    Err(format!("expected a number in {minimum}..={maximum}"))
                }
                _ => Ok(InvocationValue::Number(value)),
            }
        }
        // Validate that `raw` is exactly one JSON value, then keep the source
        // text. `IgnoredAny` checks the grammar without building a
        // `serde_json::Value`, so the core never commits to a number
        // representation on the caller's behalf.
        ArgValueType::Json => serde_json::from_str::<serde::de::IgnoredAny>(raw)
            .map(|_| InvocationValue::Json(raw.to_string()))
            .map_err(|_| "expected one valid JSON value".to_string()),
    }
}

pub(super) fn validate_value_type(argument: &ArgSpec, value: &CliValue) -> Result<(), String> {
    match (&argument.value_type, value) {
        (ArgValueType::String { nonempty: true }, CliValue::String(text)) if text.is_empty() => {
            Err("value is empty, which the argument refuses".to_string())
        }
        (ArgValueType::Flag, CliValue::Bool(_))
        | (ArgValueType::String { .. }, CliValue::String(_))
        | (ArgValueType::Json, CliValue::Json(_)) => Ok(()),
        // A default or fixed value is held to the same range as one typed on
        // the command line. Checking only the type would let a registry ship a
        // default its own argument rejects — a contradiction nothing downstream
        // could report, because the value never passes through the parser.
        (ArgValueType::Integer { range }, CliValue::Integer(number)) => {
            let [minimum, maximum] = range.unwrap_or(ArgValueType::PORTABLE_INTEGERS);
            if (minimum..=maximum).contains(number) {
                Ok(())
            } else {
                Err(format!(
                    "value {number} is outside the argument's {minimum}..={maximum} range"
                ))
            }
        }
        (ArgValueType::Number { range }, CliValue::Number(_) | CliValue::Integer(_)) => {
            let number = value.as_f64().filter(|number| number.is_finite());
            let [minimum, maximum] = range.unwrap_or([f64::MIN, f64::MAX]);
            match number {
                Some(number) if (minimum..=maximum).contains(&number) => Ok(()),
                Some(number) => Err(format!(
                    "value {number} is outside the argument's {minimum}..={maximum} range"
                )),
                None => Err("value is not a finite number".to_string()),
            }
        }
        (ArgValueType::Enum { values }, CliValue::String(value)) if values.contains(value) => {
            Ok(())
        }
        _ => Err("value type does not match the argument".to_string()),
    }
}

fn combination_matches(
    command: &CommandSpec,
    combination: &Combination,
    parsed: &ParsedArgs,
    command_path: &str,
) -> bool {
    arguments_match(command, combination, parsed)
        && !combination
            .groups
            .iter()
            .any(|group| group.required && !group_given(group, parsed))
        && group_violation(command, combination, parsed, command_path).is_none()
}

fn group_given(group: &ArgGroup, parsed: &ParsedArgs) -> bool {
    group
        .members
        .iter()
        .any(|id| parsed.explicit_application_ids.contains(id))
}

/// The first rule argv breaks with a group's arguments that are there, worded
/// with the spellings the caller typed. That none is there, where one must be,
/// is for [`mismatch`], since another shape may ask for something else.
fn group_violation(
    command: &CommandSpec,
    combination: &Combination,
    parsed: &ParsedArgs,
    command_path: &str,
) -> Option<CliError> {
    let conflict = |why| Some(CliError::unregistered(command_path.to_owned(), why));
    let spell = |id: &str| {
        command
            .arguments
            .iter()
            .find(|argument| argument.argument_id == id)
            .map_or_else(|| id.to_string(), argument_key)
    };
    let order: Vec<&str> = parsed
        .argument_order
        .iter()
        .map(|(id, _)| id.as_str())
        .collect();
    for group in &combination.groups {
        let member = |id: &str| group.members.iter().any(|member| member == id);
        let key = |id: &str| group.keys.iter().any(|key| key == id);
        let list = |ids: &[String]| {
            ids.iter()
                .map(|id| spell(id))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let alternatives = || list(&group.members);
        if !group.companions.is_empty() {
            let companion = |id: &str| group.companions.values().any(|name| name == id);
            let mut tokens = order
                .iter()
                .copied()
                .filter(|id| member(id) || key(id) || companion(id));
            while let Some(id) = tokens.next() {
                let hint = if let Some(next) = group.companions.get(id) {
                    if tokens.next() == Some(next.as_str()) {
                        continue;
                    }
                    format!("follow each {} with {}", spell(id), spell(next))
                } else if companion(id) {
                    let sources = group
                        .companions
                        .iter()
                        .filter(|(_, value)| *value == id)
                        .map(|(source, _)| spell(source))
                        .collect::<Vec<_>>();
                    format!("place {} after {}", spell(id), sources.join(" or "))
                } else {
                    continue;
                };
                let mut error = invalid_value(command_path, spell(id), "incomplete argument pair");
                error.hint = hint;
                return Some(error);
            }
        }
        let items = order.iter().filter(|id| member(id)).count();
        if !group.keys.is_empty() {
            let mut introduced = false;
            for id in &order {
                if introduced && !member(id) {
                    break;
                }
                if member(id) && !introduced {
                    let one_of = if group.keys.len() > 1 { "one of " } else { "" };
                    return conflict(format!(
                        "each {} must follow {one_of}{} immediately",
                        spell(id),
                        list(&group.keys)
                    ));
                }
                introduced = key(id);
            }
            let dangling = order.iter().enumerate().find(|(position, id)| {
                key(id) && !order.get(position + 1).is_some_and(|next| member(next))
            });
            if let Some((_, id)) = dangling {
                return conflict(format!(
                    "each {} must be followed immediately by one of {}",
                    spell(id),
                    alternatives()
                ));
            }
        }
        // A repeatable member gives one item a list of values, so only a second
        // spelling is a second item. Under a key every occurrence is an item.
        let given = if !group.keys.is_empty() {
            items
        } else {
            let spellings: BTreeSet<&str> = order.iter().copied().filter(|id| member(id)).collect();
            spellings.len()
        };
        if !group.repeatable && given > 1 {
            return conflict(format!("give only one of {}", alternatives()));
        }
    }
    None
}

fn arguments_match(command: &CommandSpec, combination: &Combination, parsed: &ParsedArgs) -> bool {
    let allowed: BTreeSet<&str> = combination
        .fixed
        .keys()
        .map(String::as_str)
        .chain(combination.required.iter().map(String::as_str))
        .chain(combination.optional.iter().map(String::as_str))
        .collect();
    if parsed
        .explicit_application_ids
        .iter()
        .any(|id| !allowed.contains(id.as_str()))
        || combination
            .required
            .iter()
            .any(|id| !parsed.explicit_application_ids.contains(id))
    {
        return false;
    }
    combination
        .fixed
        .iter()
        .all(|(id, fixed)| fixed_value_holds(command, id, fixed, parsed))
}

/// Whether the given or default value of a fixed argument is one it is fixed to.
fn fixed_value_holds(
    command: &CommandSpec,
    id: &str,
    fixed: &FixedValue,
    parsed: &ParsedArgs,
) -> bool {
    let effective = parsed
        .application_values
        .get(id)
        .and_then(|values| values.first())
        .and_then(InvocationValue::as_str)
        .or_else(|| {
            command
                .arguments
                .iter()
                .find(|argument| argument.argument_id == id)
                .and_then(|argument| argument.default.as_ref())
                .and_then(CliValue::as_str)
        });
    effective.is_some_and(|value| fixed.values().iter().any(|fixed| fixed == value))
}

/// What the matched combination supplies, split by how a handler reads it.
struct Projected {
    values: BTreeMap<String, InvocationValue>,
    declared: BTreeMap<String, DeclaredArgument>,
}

fn project_values(
    command: &CommandSpec,
    combination: &Combination,
    parsed: &ParsedArgs,
) -> Projected {
    let allowed: BTreeSet<&str> = combination
        .fixed
        .keys()
        .map(String::as_str)
        .chain(combination.required.iter().map(String::as_str))
        .chain(combination.optional.iter().map(String::as_str))
        .collect();
    let mut projected = Projected {
        values: BTreeMap::new(),
        declared: BTreeMap::new(),
    };
    for argument in command
        .arguments
        .iter()
        .filter(|argument| allowed.contains(argument.argument_id.as_str()))
    {
        let id = argument.argument_id.clone();
        projected.declared.insert(
            id.clone(),
            DeclaredArgument {
                value_type: argument.value_type.clone(),
                repeatable: argument.repeatable,
                source: argument.source.clone(),
            },
        );
        let value = parsed
            .application_values
            .get(&id)
            .map(|values| {
                if argument.repeatable {
                    InvocationValue::List(values.clone())
                } else {
                    values[0].clone()
                }
            })
            .or_else(|| {
                argument
                    .default
                    .clone()
                    .map(InvocationValue::from)
                    .map(|default| {
                        if argument.repeatable {
                            InvocationValue::List(vec![default])
                        } else {
                            default
                        }
                    })
            })
            .or_else(|| {
                (argument.value_type == ArgValueType::Flag).then_some(InvocationValue::Bool(false))
            });
        if let Some(value) = value {
            projected.values.insert(id, value);
        }
    }
    projected
}

fn resolve_output(
    spec: &OutputSpec,
    parsed: &ParsedOutput,
    command_path: &str,
) -> Result<OutputPlan, CliError> {
    match spec {
        OutputSpec::Raw { file_sinks } => {
            if parsed.format.is_some() || parsed.destination.is_some() {
                let name = if parsed.format.is_some() {
                    "--output"
                } else {
                    "--output-to"
                };
                return Err(CliError::unregistered(
                    command_path.to_string(),
                    format!("{name} is not accepted: success output is raw bytes"),
                ));
            }
            ensure_sinks(file_sinks, parsed, command_path)?;
            Ok(OutputPlan::Raw {
                stdout_file: parsed.stdout_file.clone(),
                stderr_file: parsed.stderr_file.clone(),
            })
        }
        OutputSpec::Protocol {
            formats,
            destinations,
            default_format,
            default_destination,
            file_sinks,
        } => {
            ensure_sinks(file_sinks, parsed, command_path)?;
            let format = parsed.format.as_ref().unwrap_or(default_format);
            if !formats.contains(format) {
                return Err(invalid_value(
                    command_path,
                    "--output".to_string(),
                    &format!("expected one of {}", formats.join(", ")),
                ));
            }
            let destination = parsed.destination.as_ref().unwrap_or(default_destination);
            if !destinations.contains(destination) {
                return Err(invalid_value(
                    command_path,
                    "--output-to".to_string(),
                    &format!("expected one of {}", destinations.join(", ")),
                ));
            }
            let output_format = format.parse::<OutputFormat>().map_err(|_| {
                invalid_value(
                    command_path,
                    "--output".to_string(),
                    "expected one of json, yaml, plain",
                )
            })?;
            let output_to = destination.parse::<OutputTo>().map_err(|_| {
                invalid_value(
                    command_path,
                    "--output-to".to_string(),
                    "expected one of split, stdout, stderr",
                )
            })?;
            // Every protocol event is routed to stderr, so nothing is ever
            // written to stdout: a file sink for it would be created and stay
            // empty. Refuse the contradiction instead of leaving the file behind.
            // (The reverse is not one: stderr also carries what the emitter does
            // not, such as a panic, so a stderr file has a use under stdout.)
            if !stdout_file_allowed(destination) && parsed.stdout_file.is_some() {
                let mut error = CliError::new(
                    CliErrorRule::UnregisteredCombination,
                    command_path.to_string(),
                    "--stdout-file cannot be combined with --output-to stderr",
                );
                let alternatives: Vec<_> = destinations
                    .iter()
                    .filter(|destination| stdout_file_allowed(destination))
                    .map(String::as_str)
                    .collect();
                error.hint = if alternatives.is_empty() {
                    "drop --stdout-file".into()
                } else {
                    format!(
                        "drop --stdout-file or choose --output-to {}",
                        alternatives.join(" or ")
                    )
                };
                return Err(error);
            }
            Ok(OutputPlan::Protocol {
                format: output_format,
                destination: output_to,
                stdout_file: parsed.stdout_file.clone(),
                stderr_file: parsed.stderr_file.clone(),
            })
        }
    }
}

fn ensure_sinks(
    allowed: &[String],
    parsed: &ParsedOutput,
    command_path: &str,
) -> Result<(), CliError> {
    for (given, sink, name) in [
        (parsed.stdout_file.is_some(), "stdout", "--stdout-file"),
        (parsed.stderr_file.is_some(), "stderr", "--stderr-file"),
    ] {
        if given && !allowed.iter().any(|allowed| allowed == sink) {
            return Err(CliError::unregistered(
                command_path.to_string(),
                format!("{name} is not accepted here"),
            ));
        }
    }
    Ok(())
}

fn root_only(command_path: String, name: &str) -> CliError {
    CliError::unregistered(
        command_path,
        format!("{name} is answered by the root command only"),
    )
}

/// What a shape still needs: arguments, and groups by the arguments any one of
/// which would do.
struct Missing<'a> {
    ids: Vec<&'a str>,
    groups: Vec<&'a [String]>,
}

impl Missing<'_> {
    fn len(&self) -> usize {
        self.ids.len() + self.groups.len()
    }
}

/// Why these arguments select no combination, in registered spellings.
///
/// The nearest shape is one that accepts everything the caller gave: what it
/// lacks is what to add, and shapes that are equally near are alternatives the
/// caller chooses between. Only when every shape forbids something given are the
/// arguments themselves in conflict, and then the pair that never meets says so.
fn mismatch(command: &CommandSpec, parsed: &ParsedArgs) -> String {
    let find = |id: &str| {
        command
            .arguments
            .iter()
            .find(|argument| argument.argument_id == id)
    };
    let spell = |id: &str| find(id).map_or_else(|| id.to_string(), argument_key);
    let accepts = |combination: &Combination, id: &str| {
        combination.fixed.contains_key(id)
            || combination.required.iter().any(|member| member == id)
            || combination.optional.iter().any(|member| member == id)
    };
    let mut given: Vec<&str> = Vec::new();
    for (id, _) in &parsed.argument_order {
        if !given.contains(&id.as_str()) {
            given.push(id);
        }
    }

    let candidates: Vec<(&Combination, Missing)> = command
        .combinations
        .iter()
        .filter(|combination| given.iter().all(|id| accepts(combination, id)))
        .map(|combination| {
            let required = combination.required.iter().map(String::as_str);
            let fixed = combination
                .fixed
                .keys()
                .map(String::as_str)
                .filter(|id| find(id).is_none_or(|argument| argument.default.is_none()));
            let missing = Missing {
                ids: required
                    .chain(fixed)
                    .filter(|id| !given.contains(id))
                    .collect(),
                groups: combination
                    .groups
                    .iter()
                    .filter(|group| group.required && !group_given(group, parsed))
                    // A value comes after the key that introduces it.
                    .map(|group| {
                        if group.keys.is_empty() {
                            group.members.as_slice()
                        } else {
                            group.keys.as_slice()
                        }
                    })
                    .collect(),
            };
            (combination, missing)
        })
        .collect();
    let nearest = candidates.iter().map(|(_, missing)| missing.len()).min();
    if let Some((combination, missing)) = candidates
        .iter()
        .find(|(_, missing)| Some(missing.len()) == nearest)
    {
        if missing.len() > 0 {
            let nearest = || {
                candidates
                    .iter()
                    .map(|(_, missing)| missing)
                    .filter(|missing| Some(missing.len()) == nearest)
            };
            // Any one argument of the list is enough, whether a group offers it
            // or another shape needs just that one.
            if nearest().any(|missing| missing.ids.is_empty()) {
                let mut any: Vec<String> = Vec::new();
                for missing in nearest() {
                    let ids: Vec<&str> = match (missing.ids.as_slice(), missing.groups.first()) {
                        ([], Some(group)) => group.iter().map(String::as_str).collect(),
                        ([id], None) => vec![id],
                        _ => continue,
                    };
                    for name in ids.into_iter().map(spell) {
                        if !any.contains(&name) {
                            any.push(name);
                        }
                    }
                }
                return match any.as_slice() {
                    [only] => format!("missing required {only}"),
                    _ => format!("one of {} is required", any.join(", ")),
                };
            }
            let mut alternatives: Vec<Vec<String>> = Vec::new();
            for missing in nearest() {
                let names: Vec<String> = missing.ids.iter().copied().map(spell).collect();
                if !alternatives.contains(&names) {
                    alternatives.push(names);
                }
            }
            // A list within a list needs its own word to stay readable.
            let within = if alternatives.len() > 1 {
                " and "
            } else {
                ", "
            };
            let alternatives: Vec<String> = alternatives
                .iter()
                .map(|names| names.join(within))
                .collect();
            return format!("missing required {}", alternatives.join(" or "));
        }
        // Everything is present, so what is wrong is a fixed argument's value.
        let accepted: Vec<String> = combination
            .fixed
            .iter()
            .filter(|(id, fixed)| !fixed_value_holds(command, id, fixed, parsed))
            .map(|(id, fixed)| format!("{} {}", spell(id), fixed.values().join("|")))
            .collect();
        return format!("these arguments require {}", accepted.join(" "));
    }

    for (position, left) in given.iter().enumerate() {
        for right in &given[position + 1..] {
            if !command
                .combinations
                .iter()
                .any(|combination| accepts(combination, left) && accepts(combination, right))
            {
                return format!("{} cannot be used with {}", spell(right), spell(left));
            }
        }
    }
    let names: Vec<String> = given.into_iter().map(spell).collect();
    format!("no registered shape accepts all of {}", names.join(", "))
}

/// Whether `token` names a segment of some registered command path.
///
/// Used only to sharpen a diagnosis, so a plain containment test is enough: the
/// point is to recognise that the caller typed a command where a value was
/// expected, not to work out which command they meant.
fn is_registered_command_segment(token: &str, all_commands: &[CommandSpec]) -> bool {
    all_commands
        .iter()
        .any(|command| command.command_path.iter().any(|segment| segment == token))
}

fn synthetic_value(argument: &ArgSpec) -> String {
    match &argument.value_type {
        ArgValueType::Flag => String::new(),
        ArgValueType::String { .. } => {
            if argument.sensitive {
                "synthetic-sensitive".to_string()
            } else {
                "value".to_string()
            }
        }
        ArgValueType::Integer { range } => {
            range.map_or_else(|| "1".to_string(), |[minimum, _]| minimum.to_string())
        }
        ArgValueType::Number { range } => {
            range.map_or_else(|| "1.5".to_string(), |[minimum, _]| minimum.to_string())
        }
        ArgValueType::Enum { values } => values.first().cloned().unwrap_or_default(),
        ArgValueType::Json => "{}".to_string(),
    }
}

fn append_synthetic_argument(argv: &mut Vec<String>, argument: &ArgSpec, value: &str) {
    match &argument.syntax {
        ArgSyntax::Long { name } => {
            argv.push(name.clone());
            if argument.value_type != ArgValueType::Flag {
                argv.push(value.to_string());
            }
        }
        ArgSyntax::Positional { .. } => argv.push(value.to_string()),
    }
}
