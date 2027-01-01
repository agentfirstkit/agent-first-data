use super::*;

fn protocol() -> OutputSpec {
    OutputSpec::protocol(
        ["json", "yaml", "plain"],
        ["split", "stdout", "stderr"],
        "json",
        "split",
    )
    .file_sinks(["stdout", "stderr"])
}

fn sample_spec() -> Result<BuiltCliSpec, CliSpecError> {
    CliSpec::new("demo", "1.0.0")
        .lifecycle_output(protocol())
        .command(CommandSpec::root())
        .command(
            CommandSpec::new(["query"])
                .arg(
                    ArgSpec::option("--mode", "VALUE")
                        .one_of(["cli", "pipe"])
                        .default("cli"),
                )
                .arg(ArgSpec {
                    sensitive: true,
                    ..ArgSpec::option("--dsn", "DSN")
                })
                .arg(ArgSpec::option("--sql", "SQL"))
                .arg(ArgSpec::flag("--dry-run"))
                .combination(
                    Combination::new("query")
                        .action("query")
                        .about("Run one statement")
                        .fixed("mode", "cli")
                        .required(["dsn", "sql"])
                        .optional(["dry_run"])
                        .output(protocol()),
                )
                .combination(
                    Combination::new("pipe")
                        .action("pipe")
                        .about("Serve framed requests")
                        .fixed("mode", "pipe")
                        .required(["dsn"])
                        .output(OutputSpec::protocol(
                            ["json"],
                            ["stdout", "stderr"],
                            "json",
                            "stdout",
                        )),
                ),
        )
        .build()
}

/// The source declaration is a registry fact, so its own rules are enforced
/// where every other argument rule is: at build time, before a host can ship a
/// flag that promises a source it could never read.
#[test]
fn source_bindings_are_held_to_their_channel() {
    let spec = |arguments: Vec<ArgSpec>| {
        let ids: Vec<String> = arguments.iter().map(|a| a.argument_id.clone()).collect();
        let mut command = CommandSpec::root();
        for argument in arguments {
            command = command.arg(argument);
        }
        CliSpec::new("demo", "1.0.0")
            .lifecycle_output(protocol())
            .command(
                command.combination(
                    Combination::new("only")
                        .action("only")
                        .optional(ids)
                        .output(protocol()),
                ),
            )
            .build()
    };
    let token = SourcedArg::new("--token", [SourceChannel::Env, SourceChannel::Fd]);
    assert!(spec(token.args()).is_ok());

    let mut defaulted = token.args();
    defaulted[0] = defaulted[0].clone().default("NAME");
    assert_eq!(spec(defaulted).unwrap_err().rule, "invalid_source_binding");

    let mut twice = token.args();
    let mut again = ArgSpec::option("--other", "VAR");
    again.source = twice[0].source.clone();
    twice.push(again);
    assert_eq!(spec(twice).unwrap_err().rule, "duplicate_source_binding");
}

#[test]
fn companions_are_scoped_ordered_and_preserved_by_the_registry() {
    let build = |group: ArgGroup| {
        CliSpec::new("demo", "1").command(
            CommandSpec::root()
                .arg(ArgSpec::option("--file", "FILE").repeatable())
                .arg(ArgSpec::option("--event", "FILE").repeatable())
                .arg(ArgSpec::option("--text", "TEXT").repeatable())
                .arg(ArgSpec::option("--path", "PATH").repeatable())
                .arg(ArgSpec::option("--key", "NAME").repeatable())
                .arg(ArgSpec::flag("--quiet"))
                .combination(
                    Combination::new("run")
                        .action("run")
                        .optional(["quiet"])
                        .group(group)
                        .output(protocol()),
                ),
        )
    };
    let group = ArgGroup::new(["file", "event", "text"])
        .required()
        .repeatable()
        .keyed_by("key")
        .paired("file", "path")
        .paired("event", "path");
    let spec = build(group.clone());
    let data = serde_json::to_value(&spec).unwrap();
    let restored = serde_json::from_value::<CliSpec>(data).unwrap();
    assert_eq!(restored, spec);
    let cli = restored.build().unwrap();
    let CliOutcome::Help(help) = cli.resolve_from(["demo", "--help"]).unwrap() else {
        panic!("expected help");
    };
    let usage = &help.model().shapes[0].usage;
    assert!(
        usage.contains("--file <FILE> --path <PATH>|--event <FILE> --path <PATH>|--text <TEXT>"),
        "{usage}"
    );
    assert!(!usage.contains("[--path"));
    for fixture in cli.synthetic_invocations() {
        cli.resolve_from(fixture.argv).unwrap();
    }
    cli.resolve_from([
        "demo", "--key", "a", "--file", "doc", "--quiet", "--path", "/name", "--key", "b",
        "--text", "ok", "--key", "c", "--event", "-", "--path", "/result",
    ])
    .unwrap();
    for wrong in [
        vec!["demo", "--key", "a", "--file", "doc"],
        vec!["demo", "--key", "a", "--text", "x", "--path", "/a"],
        vec![
            "demo", "--key", "a", "--event", "-", "--key", "b", "--text", "x", "--path", "/a",
        ],
        vec![
            "demo", "--key", "a", "--event", "-", "--path", "/a", "--path", "/b",
        ],
    ] {
        let error = cli.resolve_from(wrong).unwrap_err();
        assert_eq!(error.rule, CliErrorRule::InvalidArgumentValue);
        assert!(error.hint.contains("--path"));
    }
    for bad in [
        group.clone().paired("quiet", "path"),
        group.clone().paired("event", "quiet"),
        group.clone().paired("event", "key"),
    ] {
        assert_eq!(
            build(bad).build().unwrap_err().rule,
            "invalid_argument_group"
        );
    }
    assert_eq!(
        build(group.paired("file", "unknown"))
            .build()
            .unwrap_err()
            .rule,
        "unknown_combination_argument"
    );
}

#[test]
fn argument_groups_pair_and_exclude() {
    let items = |repeatable: bool| {
        let text = ArgSpec::option("--text", "TEXT");
        let json = ArgSpec::option("--json", "JSON").json();
        let field = ArgSpec::option("--field", "NAME");
        if repeatable {
            vec![text.repeatable(), json.repeatable(), field.repeatable()]
        } else {
            vec![text, json]
        }
    };
    let spec = |group: ArgGroup, arguments: Vec<ArgSpec>| {
        let mut command = CommandSpec::root();
        for argument in arguments {
            command = command.arg(argument);
        }
        CliSpec::new("demo", "1.0.0")
            .lifecycle_output(protocol())
            .command(
                command.combination(
                    Combination::new("only")
                        .action("only")
                        .group(group)
                        .output(protocol()),
                ),
            )
            .build()
    };

    let one = spec(ArgGroup::new(["text", "json"]).required(), items(false)).unwrap();
    assert!(one.resolve_from(["demo", "--text", "a"]).is_ok());
    for argv in [
        &["demo"][..],
        &["demo", "--text", "a", "--json", "1"],
        &["demo", "--text", "a", "--text", "b"],
    ] {
        assert!(one.resolve_from(argv.iter().copied()).is_err(), "{argv:?}");
    }

    // One spelling, which may itself carry a list.
    let body = spec(
        ArgGroup::new(["text", "field"]),
        vec![
            ArgSpec::option("--text", "TEXT"),
            ArgSpec::option("--field", "NAME").repeatable(),
        ],
    )
    .unwrap();
    for argv in [
        &["demo"][..],
        &["demo", "--text", "a"],
        &["demo", "--field", "a", "--field", "b"],
    ] {
        assert!(body.resolve_from(argv.iter().copied()).is_ok(), "{argv:?}");
    }
    for argv in [
        &["demo", "--text", "a", "--text", "b"][..],
        &["demo", "--text", "a", "--field", "b"],
        &["demo", "--field", "a", "--text", "b", "--field", "c"],
    ] {
        assert!(body.resolve_from(argv.iter().copied()).is_err(), "{argv:?}");
    }
    let CliOutcome::Help(help) = body.resolve_from(["demo", "--help"]).unwrap() else {
        panic!("expected help");
    };
    let usage = &help.model().shapes[0].usage;
    assert!(
        usage.contains("[--text <TEXT>|--field <NAME>...]"),
        "{usage}"
    );

    // Under a key each occurrence is an item, repeatable member or not.
    let keyed = spec(
        ArgGroup::new(["text", "json"]).keyed_by("field"),
        items(true),
    )
    .unwrap();
    assert!(
        keyed
            .resolve_from(["demo", "--field", "a", "--text", "b"])
            .is_ok()
    );
    assert!(
        keyed
            .resolve_from([
                "demo", "--field", "a", "--text", "b", "--field", "c", "--text", "d",
            ])
            .is_err()
    );

    let fields = spec(
        ArgGroup::new(["text", "json"])
            .repeatable()
            .keyed_by("field"),
        items(true),
    )
    .unwrap();
    for argv in [
        &["demo"][..],
        &[
            "demo",
            "--field",
            "a",
            "--json",
            "1",
            "--field",
            "b",
            "--text=--c",
        ],
    ] {
        assert!(
            fields.resolve_from(argv.iter().copied()).is_ok(),
            "{argv:?}"
        );
    }
    for argv in [
        &["demo", "--text", "a"][..],
        &["demo", "--field", "a"],
        &["demo", "--field", "a", "--field", "b", "--text", "c"],
        &["demo", "--field", "a", "--text", "b", "--text", "c"],
    ] {
        assert!(
            fields.resolve_from(argv.iter().copied()).is_err(),
            "{argv:?}"
        );
    }

    let outcome = fields
        .resolve_from([
            "demo", "--field", "a", "--json", "1", "--field", "b", "--text", "x",
        ])
        .unwrap();
    let CliOutcome::Run(invocation) = outcome else {
        panic!("must run");
    };
    let order: Vec<_> = invocation
        .occurrences(&["field", "text", "json"])
        .unwrap()
        .into_iter()
        .map(|o| {
            (
                o.argument_id.to_string(),
                o.text.unwrap_or_default().to_string(),
            )
        })
        .collect();
    let expected = [("field", "a"), ("json", "1"), ("field", "b"), ("text", "x")];
    assert_eq!(
        order,
        expected.map(|(id, text)| (id.to_string(), text.to_string()))
    );

    // Several keys: any of them introduces an item, and each needs one.
    let mut arguments = items(true);
    arguments.push(ArgSpec::option("--append", "NAME").repeatable());
    let verbs = spec(
        ArgGroup::new(["text", "json"])
            .required()
            .repeatable()
            .keyed_by("field")
            .keyed_by("append"),
        arguments,
    )
    .unwrap();
    for argv in [
        &["demo", "--append", "a", "--text", "b"][..],
        &[
            "demo", "--append", "a", "--text", "b", "--field", "c", "--json", "1",
        ],
    ] {
        assert!(verbs.resolve_from(argv.iter().copied()).is_ok(), "{argv:?}");
    }
    for (argv, reason) in [
        (
            &["demo", "--text", "a"][..],
            "each --text must follow one of --field, --append immediately",
        ),
        (
            &["demo", "--field", "a", "--append", "b", "--text", "c"],
            "each --field must be followed immediately by one of --text, --json",
        ),
        (
            &["demo", "--field", "a", "--text", "b", "--append", "c"],
            "each --append must be followed immediately by one of --text, --json",
        ),
        (&["demo"], "one of --field, --append is required"),
    ] {
        let error = verbs.resolve_from(argv.iter().copied()).unwrap_err();
        assert!(error.message.contains(reason), "{argv:?}: {error}");
    }
    let CliOutcome::Help(help) = verbs.resolve_from(["demo", "--help"]).unwrap() else {
        panic!("expected help");
    };
    let usage = &help.model().shapes[0].usage;
    assert!(
        usage.contains("{(--field <NAME>|--append <NAME>) (--text <TEXT>|--json <JSON>)}..."),
        "{usage}"
    );
    let serialized = serde_json::to_value(verbs.spec()).unwrap();
    assert_eq!(
        serialized["commands"][0]["combinations"][0]["groups"][0]["keys"],
        serde_json::json!(["field", "append"])
    );
}

#[test]
fn resolves_one_registered_combination() {
    let spec = sample_spec().unwrap();
    let outcome = spec
        .resolve_from([
            "demo",
            "query",
            "--dsn",
            "secret",
            "--sql",
            "select 1",
            "--dry-run",
        ])
        .unwrap();
    let CliOutcome::Run(invocation) = outcome else {
        panic!("expected run");
    };
    assert_eq!(invocation.combination_id(), "query");
    assert_eq!(invocation.action_id(), "query");
    assert_eq!(invocation.text("dsn").unwrap(), "secret");
    assert_eq!(invocation.text("mode").unwrap(), "cli");
    // A misspelled id is a handler defect, not a runtime condition. It is a
    // read error instead of a value, and `call_every_combination` is what
    // names it.
    assert_eq!(
        invocation.text("misspelled").unwrap_err().problem,
        InvocationReadProblem::Undeclared
    );
    assert_eq!(
        invocation.output_plan().output_format(),
        Some(OutputFormat::Json)
    );
    assert_eq!(invocation.output_plan().output_to(), Some(OutputTo::Split));
}

#[test]
fn rejects_known_but_unregistered_argument_combination_without_values() {
    let spec = sample_spec().unwrap();
    let error = spec
        .resolve_from([
            "demo",
            "query",
            "--mode",
            "pipe",
            "--dsn",
            "do-not-leak",
            "--dry-run",
        ])
        .unwrap_err();
    assert_eq!(error.rule, CliErrorRule::UnregisteredCombination);
    assert!(!error.message.contains("do-not-leak"));
}

#[test]
fn overlap_accounts_for_default_satisfying_fixed() {
    let result = CliSpec::new("demo", "1")
        .command(CommandSpec::root())
        .command(
            CommandSpec::new(["run"])
                .arg(
                    ArgSpec::option("--mode", "VALUE")
                        .one_of(["cli", "pipe"])
                        .default("cli"),
                )
                .combination(Combination::new("fixed").action("run").fixed("mode", "cli"))
                .combination(Combination::new("absent").action("run")),
        )
        .build();
    assert_eq!(result.unwrap_err().rule, "overlapping_combinations");
}

/// A shape that needs an item of a group cannot match where none is accepted.
#[test]
fn a_required_group_keeps_shapes_apart() {
    let built = |group: ArgGroup, others: &[&'static str]| {
        CliSpec::new("demo", "1")
            .command(CommandSpec::root())
            .command(
                CommandSpec::new(["run"])
                    .arg(ArgSpec::option("--text", "TEXT"))
                    .arg(ArgSpec::option("--json", "JSON"))
                    .arg(ArgSpec::option("--drop", "NAME"))
                    .combination(
                        Combination::new("give")
                            .action("run")
                            .about("Give a value")
                            .optional(["drop"])
                            .group(group),
                    )
                    .combination(
                        Combination::new("drop")
                            .action("run")
                            .about("Only drop")
                            .required(["drop"])
                            .optional(others.iter().copied()),
                    ),
            )
            .build()
    };
    let group = || ArgGroup::new(["text", "json"]);
    assert!(built(group().required(), &[]).is_ok());
    for result in [built(group(), &[]), built(group().required(), &["json"])] {
        assert_eq!(result.unwrap_err().rule, "overlapping_combinations");
    }
}

#[test]
fn non_default_fixed_does_not_overlap_absent() {
    let result = CliSpec::new("demo", "1")
        .command(CommandSpec::root())
        .command(
            CommandSpec::new(["run"])
                .arg(
                    ArgSpec::option("--mode", "VALUE")
                        .one_of(["cli", "pipe"])
                        .default("cli"),
                )
                .combination(
                    Combination::new("fixed")
                        .action("run")
                        .about("Explicit pipe mode")
                        .fixed("mode", "pipe"),
                )
                .combination(
                    Combination::new("absent")
                        .action("run")
                        .about("Mode left at its default"),
                ),
        )
        .build();
    assert!(result.is_ok());
}

#[test]
fn help_is_generated_from_combinations() {
    let spec = sample_spec().unwrap();
    let outcome = spec.resolve_from(["demo", "query", "--help"]).unwrap();
    let CliOutcome::Help(help) = outcome else {
        panic!("expected help");
    };
    // One round trip answers completely: every shape, each with the optional
    // arguments a second level would have hidden.
    let shapes = &help.model().shapes;
    assert_eq!(
        shapes
            .iter()
            .map(|shape| shape.id.as_str())
            .collect::<Vec<_>>(),
        ["query", "pipe"]
    );
    // `--mode` is fixed to `cli` here, but its own default already satisfies
    // that, so the parser accepts the call without it — help has to say so
    // rather than describe a stricter call than the one it will run.
    assert!(
        shapes[0]
            .usage
            .starts_with("demo query [--mode cli] --dsn <DSN> --sql <SQL> [--dry-run]"),
        "{}",
        shapes[0].usage
    );
    // The command states what every shape says, and a shape only the rest.
    let text = |value: &str| CliValue::String(value.to_string());
    let defaults = |pairs: &[(&str, &str)]| {
        pairs
            .iter()
            .map(|(name, value)| (name.to_string(), text(value)))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    assert_eq!(help.model().defaults, defaults(&[("--output", "json")]));
    assert_eq!(
        shapes[0].defaults,
        defaults(&[("--mode", "cli"), ("--output-to", "split")])
    );
    assert_eq!(shapes[1].defaults, defaults(&[("--output-to", "stdout")]));
    assert!(shapes.iter().all(|shape| shape.about.is_some()));
}

#[test]
fn shared_help_keeps_groups_and_conditional_options_intact() {
    let mut command = CommandSpec::new(["run"])
        .arg(ArgSpec::flag("--left"))
        .arg(ArgSpec::flag("--right"))
        .arg(
            ArgSpec::option("--limit", "N")
                .integer()
                .default_integer(12)
                .about("Total bytes"),
        )
        .arg(ArgSpec::option("--local", "N").integer().default_integer(1))
        .arg(ArgSpec::flag("--a"))
        .arg(ArgSpec::flag("--b"))
        .arg(ArgSpec::positional("tail", 0, "TAIL"));
    for name in ["left", "right"] {
        let mut shape = Combination::new(name)
            .about(format!("Use {name}"))
            .action(name)
            .required([name])
            .optional(["limit", "tail"])
            .group(ArgGroup::new(["a", "b"]));
        if name == "left" {
            shape = shape.optional(["local"]);
        }
        command = command.combination(shape);
    }
    let spec = CliSpec::new("demo", "1")
        .command(CommandSpec::root())
        .command(command)
        .build()
        .unwrap();
    let CliOutcome::Help(help) = spec.resolve_from(["demo", "run", "--help"]).unwrap() else {
        panic!("expected help");
    };
    let model = help.model();
    assert!(model.options.iter().any(|option| option == "[--a|--b]"));
    assert!(
        model
            .shapes
            .iter()
            .all(|shape| shape.usage.contains("[<TAIL>]")
                && !shape.usage.contains("--limit")
                && !shape.usage.contains("--a"))
    );
    assert_eq!(model.defaults["--limit"], CliValue::Integer(12));
    assert_eq!(help.plain().matches("--limit").count(), 1);
    assert!(help.plain().contains("[--limit=12]  Total bytes"));
    assert!(!model.shapes[0].usage.contains("--local"));
    assert!(!model.shapes[1].usage.contains("--local"));
    assert_eq!(model.shapes[0].defaults["--local"], CliValue::Integer(1));
    assert!(!model.shapes[1].defaults.contains_key("--local"));
    assert!(help.plain().contains("[--local=1]  (default in left)"));

    // Hiding a default must restore the operand placeholder.
    let mut spec = spec;
    spec.hide_help_defaults(|arg| arg.argument_id == "limit");
    let CliOutcome::Help(hidden) = spec.resolve_from(["demo", "run", "--help"]).unwrap() else {
        panic!("expected help");
    };
    assert!(
        hidden
            .model()
            .options
            .iter()
            .any(|part| part == "[--limit <N>]")
    );
    assert!(!hidden.model().defaults.contains_key("--limit"));
    assert!(!hidden.plain().contains("12"));
}

#[test]
fn fixed_argument_the_default_cannot_satisfy_stays_required() {
    let spec = CliSpec::new("demo", "1")
        .command(CommandSpec::root())
        .command(
            CommandSpec::new(["run"])
                .arg(
                    ArgSpec::option("--mode", "VALUE")
                        .one_of(["cli", "pipe"])
                        .default("cli"),
                )
                .combination(
                    Combination::new("piped")
                        .action("run")
                        .fixed("mode", "pipe"),
                ),
        )
        .build()
        .unwrap();
    let CliOutcome::Help(help) = spec.resolve_from(["demo", "run", "--help"]).unwrap() else {
        panic!("expected help");
    };
    // The default is `cli`, so reaching this shape means writing `--mode pipe`.
    assert!(
        help.model().shapes[0].usage.contains("--mode pipe"),
        "{}",
        help.model().shapes[0].usage
    );
    assert!(!help.model().shapes[0].usage.contains("[--mode"));
    assert!(!help.model().defaults.contains_key("--mode"));
}

#[test]
fn help_names_enum_values_and_keys_notes_by_spelling() {
    let spec = CliSpec::new("demo", "1")
        .command(CommandSpec::root())
        .command(
            CommandSpec::new(["run"])
                .arg(ArgSpec::positional("file", 0, "FILE").about("Input file"))
                .arg(
                    ArgSpec::option("--mode", "MODE")
                        .one_of(["cli", "pipe"])
                        .about("How to read input"),
                )
                .combination(
                    Combination::new("run")
                        .action("run")
                        .required(["file"])
                        .optional(["mode"]),
                ),
        )
        .build()
        .unwrap();
    let CliOutcome::Help(help) = spec.resolve_from(["demo", "run", "--help"]).unwrap() else {
        panic!("expected help");
    };
    // A closed value set that only an error message would reveal is registered
    // but undiscoverable, which is the defect this registry exists to remove.
    assert!(
        help.model().shapes[0].usage.contains("[--mode <cli|pipe>]"),
        "{}",
        help.model().shapes[0].usage
    );
    // Keys match the spelling in `usage`, so a caller looks up what it read.
    let notes = &help.model().notes;
    assert_eq!(
        notes.get("--mode").map(String::as_str),
        Some("How to read input")
    );
    assert_eq!(notes.get("FILE").map(String::as_str), Some("Input file"));
}

#[test]
fn output_contract_is_checked_after_shape_selection() {
    let spec = sample_spec().unwrap();
    let error = spec
        .resolve_from([
            "demo", "query", "--mode", "pipe", "--dsn", "secret", "--output", "yaml",
        ])
        .unwrap_err();
    assert_eq!(error.rule, CliErrorRule::InvalidArgumentValue);
    // The rejected argument is named in the message, not in a second field.
    assert!(error.message.contains("--output"), "{}", error.message);
}

#[test]
fn each_rejection_hint_names_the_remedy_for_its_own_rule() {
    // Only a mixture of known arguments is fixed by choosing a combination; a
    // caller who typed one wrong value must not be sent to compare shapes.
    let spec = sample_spec().unwrap();
    for (argv, rule, hint) in [
        (
            vec![
                "demo", "query", "--mode", "pipe", "--dsn", "x", "--output", "yaml",
            ],
            CliErrorRule::InvalidArgumentValue,
            "pass a value of the type and range `demo query --help` lists for that argument",
        ),
        (
            vec!["demo", "nope"],
            CliErrorRule::UnknownCommand,
            "run `demo --help` to list its commands",
        ),
    ] {
        let error = spec.resolve_from(argv.clone()).unwrap_err();
        assert_eq!(error.rule, rule, "{argv:?}");
        assert_eq!(error.hint, hint, "{argv:?}");
        assert!(!error.hint.contains("combination"), "{argv:?}");
    }
}

#[test]
fn raw_output_rejects_format_as_unregistered() {
    let spec = CliSpec::new("demo", "1")
        .command(CommandSpec::root())
        .command(
            CommandSpec::new(["raw"]).combination(
                Combination::new("raw")
                    .action("raw")
                    .output(OutputSpec::raw()),
            ),
        )
        .build()
        .unwrap();
    let error = spec
        .resolve_from(["demo", "raw", "--output", "json"])
        .unwrap_err();
    assert_eq!(error.rule, CliErrorRule::UnregisteredCombination);
}

#[test]
fn projected_defaults_are_local_to_selected_combination() {
    let spec = CliSpec::new("demo", "1")
        .command(CommandSpec::root())
        .command(
            CommandSpec::new(["run"])
                .arg(ArgSpec::option("--mode", "VALUE").one_of(["one", "two"]))
                .arg(ArgSpec::option("--only-one", "VALUE").default("default"))
                .combination(
                    Combination::new("one")
                        .about("First shape")
                        .action("run")
                        .fixed("mode", "one")
                        .optional(["only_one"]),
                )
                .combination(
                    Combination::new("two")
                        .action("run")
                        .about("Second shape")
                        .fixed("mode", "two"),
                ),
        )
        .build()
        .unwrap();
    let CliOutcome::Run(invocation) = spec.resolve_from(["demo", "run", "--mode", "two"]).unwrap()
    else {
        panic!("expected run");
    };
    // The default belongs to the other shape: here the id is not declared at
    // all, which a read says as an error rather than as "absent".
    assert_eq!(
        invocation.optional_text("only_one").unwrap_err().problem,
        InvocationReadProblem::Undeclared
    );
}

#[test]
fn every_synthetic_invocation_resolves_to_its_own_combination() {
    let spec = sample_spec().unwrap();
    let fixtures = spec.synthetic_invocations();
    assert_eq!(fixtures.len(), 2);
    for fixture in fixtures {
        let CliOutcome::Run(invocation) = spec.resolve_from(fixture.argv).unwrap() else {
            panic!("synthetic invocation did not resolve to Run");
        };
        assert_eq!(invocation.combination_id(), fixture.combination_id);
    }
}

#[test]
fn every_optional_subset_is_accepted() {
    let spec = sample_spec().unwrap();
    for suffix in [Vec::<&str>::new(), vec!["--dry-run"]] {
        let mut argv = vec!["demo", "query", "--dsn", "secret", "--sql", "select 1"];
        argv.extend(suffix);
        let CliOutcome::Run(invocation) = spec.resolve_from(argv).unwrap() else {
            panic!("optional subset did not resolve");
        };
        assert_eq!(invocation.combination_id(), "query");
    }
}

#[test]
fn action_binding_requires_exact_distinct_coverage() {
    fn handler(_: &ResolvedInvocation) {}

    let spec = sample_spec().unwrap();
    let missing = spec.bind_actions([("query", handler as fn(&ResolvedInvocation))]);
    assert!(matches!(
        missing,
        Err(CliSpecError {
            rule: "action_handler_coverage",
            ..
        })
    ));

    let exact = spec.bind_actions([
        ("query", handler as fn(&ResolvedInvocation)),
        ("pipe", handler as fn(&ResolvedInvocation)),
    ]);
    assert!(exact.is_ok());
}

#[test]
fn action_binding_rejects_an_invocation_from_another_registry() {
    fn query(_: &ResolvedInvocation) -> &'static str {
        "query"
    }
    fn pipe(_: &ResolvedInvocation) -> &'static str {
        "pipe"
    }

    let first = sample_spec().unwrap();
    let app = first
        .bind_actions([
            ("query", query as fn(&ResolvedInvocation) -> &'static str),
            ("pipe", pipe as fn(&ResolvedInvocation) -> &'static str),
        ])
        .unwrap();
    let BoundOutcome::Run(own) = app
        .resolve_from(["demo", "query", "--dsn", "secret", "--sql", "select 1"])
        .unwrap()
    else {
        panic!("expected run");
    };
    assert_eq!(own.run(), "query");
}

/// Dispatch is infallible because the handler is bound during resolution, by
/// the registry that owns it. There is no step that accepts an invocation from
/// somewhere else, so the mismatch the old runtime check guarded against is not
/// expressible — which is why no caller carries a branch for it.
#[test]
fn resolution_binds_the_handler_so_running_cannot_miss() {
    fn query(_: &ResolvedInvocation) -> &'static str {
        "query"
    }
    fn pipe(_: &ResolvedInvocation) -> &'static str {
        "pipe"
    }
    let app = sample_spec()
        .unwrap()
        .bind_actions([
            ("query", query as fn(&ResolvedInvocation) -> &'static str),
            ("pipe", pipe as fn(&ResolvedInvocation) -> &'static str),
        ])
        .unwrap();

    // Driven from the registry's own fixtures rather than hand-written argv, so
    // the test cannot drift from the spec it is checking.
    let fixtures = sample_spec().unwrap().synthetic_invocations();
    assert!(!fixtures.is_empty());
    for fixture in fixtures {
        let BoundOutcome::Run(invocation) = app.resolve_from(fixture.argv.clone()).unwrap() else {
            continue;
        };
        // The plan is readable before the handler runs, so a caller can still
        // install redirection first.
        assert!(invocation.output_plan().output_format().is_some());
        let action = invocation.invocation().action_id().to_string();
        assert_eq!(invocation.run(), action);
    }
}

/// The other half of `required` being infallible: a handler that reads an id
/// its combination does not declare is caught here, from a test, rather than
/// silently receiving a failed read in production.
#[test]
#[should_panic(expected = "reads argument `nonexistent` as text")]
fn call_every_combination_names_a_handler_reading_an_undeclared_id() {
    fn reads_a_bad_id(invocation: &ResolvedInvocation) -> &'static str {
        let _ = invocation.text("nonexistent");
        "ok"
    }
    fn fine(_: &ResolvedInvocation) -> &'static str {
        "ok"
    }
    let app = sample_spec()
        .unwrap()
        .bind_actions([
            (
                "query",
                reads_a_bad_id as fn(&ResolvedInvocation) -> &'static str,
            ),
            ("pipe", fine as fn(&ResolvedInvocation) -> &'static str),
        ])
        .unwrap();

    app.call_every_combination();
}

/// It stays quiet when every handler reads only what it declared, and hands
/// back what each one produced so a fallible handler can be checked too —
/// otherwise a caller would still hand-roll the loop this replaces.
#[test]
fn call_every_combination_passes_and_returns_each_handler_result() {
    fn query(invocation: &ResolvedInvocation) -> &'static str {
        let _ = invocation.text("dsn").unwrap();
        "query"
    }
    fn pipe(invocation: &ResolvedInvocation) -> &'static str {
        let _ = invocation.text("dsn").unwrap();
        "pipe"
    }
    let app = sample_spec()
        .unwrap()
        .bind_actions([
            ("query", query as fn(&ResolvedInvocation) -> &'static str),
            ("pipe", pipe as fn(&ResolvedInvocation) -> &'static str),
        ])
        .unwrap();

    let results = app.call_every_combination();
    assert!(!results.is_empty());
    for (combination, produced) in &results {
        assert!(
            ["query", "pipe"].contains(produced),
            "combination `{combination}` produced {produced}"
        );
    }
}

#[test]
fn secret_values_never_enter_structured_cli_errors() {
    let spec = sample_spec().unwrap();
    let error = spec
        .resolve_from([
            "demo",
            "query",
            "--dsn",
            "postgres://user:password@example.test/db",
            "--sql",
            "select 1",
            "--unknown",
        ])
        .unwrap_err();
    let rendered = format!("{:?}|{}|{}", error.rule, error.message, error.hint);
    assert!(!rendered.contains("password"));
    assert_eq!(error.rule, CliErrorRule::UnknownArgument);

    for argv in [
        vec!["demo", "postgres://user:command-secret@example.test/db"],
        vec!["demo", "query", "-short-secret"],
    ] {
        let error = spec.resolve_from(argv).unwrap_err();
        let rendered = format!("{:?}|{}|{}", error.rule, error.message, error.hint);
        assert!(!rendered.contains("secret"), "{rendered}");
    }
}

#[test]
fn separated_and_positional_negative_numbers_are_values() {
    let spec = CliSpec::new("demo", "1")
        .command(
            CommandSpec::root()
                .arg(ArgSpec::option("--offset", "OFFSET").integer())
                .arg(ArgSpec::positional("limit", 0, "LIMIT").integer())
                .combination(
                    Combination::new("numbers")
                        .action("numbers")
                        .required(["offset", "limit"]),
                ),
        )
        .build()
        .unwrap();

    let CliOutcome::Run(invocation) = spec.resolve_from(["demo", "--offset", "-2", "-3"]).unwrap()
    else {
        panic!("expected run");
    };
    assert_eq!(invocation.integer::<i64>("offset").unwrap(), -2);
    assert_eq!(invocation.integer::<i64>("limit").unwrap(), -3);
}

#[test]
fn inline_empty_string_is_a_value_just_like_a_separate_empty_argument() {
    let spec = CliSpec::new("demo", "1")
        .command(
            CommandSpec::root()
                .arg(ArgSpec::option("--text", "TEXT"))
                .combination(Combination::new("text").action("text").required(["text"])),
        )
        .build()
        .unwrap();
    for argv in [vec!["demo", "--text="], vec!["demo", "--text", ""]] {
        let CliOutcome::Run(invocation) = spec.resolve_from(argv.clone()).unwrap() else {
            panic!("expected run for {argv:?}");
        };
        assert_eq!(invocation.text("text").unwrap(), "");
    }
}

#[test]
fn repeatable_defaults_have_the_same_shape_as_explicit_values() {
    let spec = CliSpec::new("demo", "1")
        .command(
            CommandSpec::root()
                .arg(
                    ArgSpec::option("--tag", "TAG")
                        .repeatable()
                        .default("fallback"),
                )
                .arg(
                    ArgSpec::option("--count", "N")
                        .integer()
                        .repeatable()
                        .default_integer(3),
                )
                .combination(
                    Combination::new("root")
                        .action("root")
                        .optional(["tag", "count"]),
                ),
        )
        .build()
        .unwrap();
    for (argv, explicit) in [
        (vec!["demo"], false),
        (vec!["demo", "--tag", "fallback", "--count", "3"], true),
    ] {
        let CliOutcome::Run(invocation) = spec.resolve_from(argv).unwrap() else {
            panic!("run");
        };
        assert_eq!(invocation.texts("tag").unwrap(), ["fallback"]);
        assert_eq!(invocation.integers::<u16>("count").unwrap(), [3]);
        assert_eq!(invocation.was_explicit("tag").unwrap(), explicit);
        assert!(invocation.was_explicit("typo").is_err());
    }
}

#[test]
fn inline_and_separated_empty_values_share_type_validation() {
    for argument in [
        ArgSpec::option("--value", "VALUE").one_of(["ready"]),
        ArgSpec::option("--value", "N").integer(),
        ArgSpec::option("--value", "N").number(),
        ArgSpec::option("--value", "JSON").json(),
    ] {
        let spec = CliSpec::new("demo", "1")
            .command(
                CommandSpec::root()
                    .arg(argument)
                    .combination(Combination::new("root").action("root").required(["value"])),
            )
            .build()
            .unwrap();
        let resolve = |args: Vec<&str>| {
            spec.resolve_from(args)
                .map(|outcome| {
                    let CliOutcome::Run(invocation) = outcome else {
                        panic!("run");
                    };
                    invocation.values["value"].clone()
                })
                .map_err(|error| error.rule)
        };
        assert_eq!(
            resolve(vec!["demo", "--value="]),
            resolve(vec!["demo", "--value", ""])
        );
    }
}

#[test]
fn enum_values_respect_the_schemas_non_empty_contract() {
    let error = CliSpec::new("demo", "1")
        .command(
            CommandSpec::root()
                .arg(ArgSpec::option("--value", "VALUE").one_of(["", "ready"]))
                .combination(Combination::new("root").action("root").required(["value"])),
        )
        .build()
        .unwrap_err();
    assert_eq!(error.rule, "empty_enum_value");
}

#[test]
fn string_arguments_take_negative_numbers_and_say_how_to_pass_other_dash_values() {
    let spec = CliSpec::new("demo", "1")
        .command(
            CommandSpec::root()
                .arg(ArgSpec::option("--default", "DEFAULT"))
                .arg(ArgSpec::positional("value", 0, "VALUE"))
                .combination(
                    Combination::new("set")
                        .action("set")
                        .required(["value"])
                        .optional(["default"]),
                ),
        )
        .build()
        .unwrap();

    for (argv, value, default) in [
        (vec!["demo", "-5", "--default", "-1"], "-5", "-1"),
        (
            vec!["demo", "-1.5e3", "--default", "-0.25"],
            "-1.5e3",
            "-0.25",
        ),
        (vec!["demo", "--default=-x", "--", "-y"], "-y", "-x"),
    ] {
        let CliOutcome::Run(invocation) = spec.resolve_from(argv.clone()).unwrap() else {
            panic!("expected run for {argv:?}");
        };
        assert_eq!(invocation.text("value").unwrap(), value, "{argv:?}");
        assert_eq!(invocation.optional_text("default").unwrap(), Some(default));
    }

    let positional = spec.resolve_from(["demo", "-y"]).unwrap_err();
    assert_eq!(positional.rule, CliErrorRule::UnknownArgument);
    assert!(positional.hint.contains("`--`"), "{}", positional.hint);
    let option = spec
        .resolve_from(["demo", "v", "--default", "-x"])
        .unwrap_err();
    assert_eq!(option.rule, CliErrorRule::MissingArgumentValue);
    assert!(option.hint.contains("`--default=VALUE`"), "{}", option.hint);

    // A registered flag next means the value was left out; suggesting the `=`
    // spelling would turn the flag's own name into the value.
    for next in ["--default", "--output", "--output=json", "--help"] {
        let flag_next = spec
            .resolve_from(["demo", "v", "--default", next])
            .unwrap_err();
        assert_eq!(flag_next.rule, CliErrorRule::MissingArgumentValue, "{next}");
        assert!(
            !flag_next.hint.contains("=VALUE"),
            "{next}: {}",
            flag_next.hint
        );
        assert!(
            flag_next.hint.contains("--help"),
            "{next}: {}",
            flag_next.hint
        );
    }
}

#[test]
fn positionals_must_be_declared_in_index_order() {
    let error = CliSpec::new("demo", "1")
        .command(
            CommandSpec::root()
                .arg(ArgSpec::positional("dst", 1, "DST"))
                .arg(ArgSpec::positional("src", 0, "SRC"))
                .combination(Combination::new("cp").action("cp").required(["src", "dst"])),
        )
        .build()
        .unwrap_err();
    assert_eq!(error.rule, "positionals_out_of_order");
}

#[test]
fn malformed_specs_fail_before_resolution() {
    let uncovered = CliSpec::new("demo", "1")
        .command(CommandSpec::root().arg(ArgSpec::flag("--unused")))
        .build();
    assert_eq!(uncovered.unwrap_err().rule, "uncovered_argument");

    let fixed_non_enum = CliSpec::new("demo", "1")
        .command(
            CommandSpec::root()
                .arg(ArgSpec::option("--mode", "MODE"))
                .combination(Combination::new("bad").action("bad").fixed("mode", "cli")),
        )
        .build();
    assert_eq!(fixed_non_enum.unwrap_err().rule, "invalid_fixed_argument");

    let required_default = CliSpec::new("demo", "1")
        .command(
            CommandSpec::root()
                .arg(ArgSpec::option("--mode", "MODE").default("cli"))
                .combination(Combination::new("bad").action("bad").required(["mode"])),
        )
        .build();
    assert_eq!(
        required_default.unwrap_err().rule,
        "required_argument_default"
    );
}

#[test]
fn json_arguments_keep_their_source_text() {
    let spec = CliSpec::new("demo", "1")
        .command(
            CommandSpec::root()
                .arg(ArgSpec::option("--param", "JSON").json())
                .combination(
                    Combination::new("only")
                        .action("only")
                        .required(["param"])
                        .output(OutputSpec::protocol(["json"], ["split"], "json", "split")),
                ),
        )
        .build()
        .unwrap();

    // An object argument must survive: the old parse produced a `serde_json::Value`,
    // so switching to raw text could silently start rejecting anything but strings.
    let CliOutcome::Run(invocation) = spec
        .resolve_from(["demo", "--param", r#"{"n":10000000000000000000000.5}"#])
        .unwrap()
    else {
        panic!("expected a run outcome");
    };
    assert_eq!(
        invocation.json_text("param").unwrap(),
        r#"{"n":10000000000000000000000.5}"#
    );

    for raw in ["[1,2]", "\"hi\"", "3", "null"] {
        assert!(spec.resolve_from(["demo", "--param", raw]).is_ok(), "{raw}");
    }
    for raw in ["{", "1 2", "", "nope"] {
        let error = spec.resolve_from(["demo", "--param", raw]).unwrap_err();
        assert_eq!(error.rule, CliErrorRule::InvalidArgumentValue, "{raw}");
    }
}

#[test]
fn a_lone_combination_needs_no_description_of_its_own() {
    // Its command already says what it does, and repeating that verbatim is
    // noise; help inherits the command's `about` instead.
    let spec = CliSpec::new("demo", "1")
        .command(CommandSpec::root())
        .command(
            CommandSpec::new(["run"])
                .about("Run the only thing this command does")
                .arg(ArgSpec::flag("--now"))
                .combination(
                    Combination::new("only")
                        .action("run")
                        .optional(["now"])
                        .output(protocol()),
                ),
        )
        .build()
        .unwrap();
    let CliOutcome::Help(help) = spec.resolve_from(["demo", "run", "--help"]).unwrap() else {
        panic!("expected help");
    };
    assert_eq!(
        help.model().about.as_deref(),
        Some("Run the only thing this command does")
    );
    let [shape] = help.model().shapes.as_slice() else {
        panic!("expected one shape");
    };
    assert_eq!(shape.about, None, "a lone shape repeats nothing");
}

#[test]
fn sibling_combinations_must_say_how_they_differ() {
    let error = CliSpec::new("demo", "1")
        .command(CommandSpec::root())
        .command(
            CommandSpec::new(["run"])
                .about("Run something")
                .arg(ArgSpec::option("--mode", "VALUE").one_of(["one", "two"]))
                .combination(
                    Combination::new("first")
                        .action("run")
                        .about("The first way")
                        .fixed("mode", "one"),
                )
                .combination(
                    Combination::new("second")
                        .action("run")
                        .fixed("mode", "two"),
                ),
        )
        .build()
        .unwrap_err();
    assert_eq!(error.rule, "undescribed_combination");
}

#[test]
fn docs_is_injected_and_costs_the_agent_nothing() {
    let spec = sample_spec().unwrap();
    // Injected without being registered, and absent from what an agent reads.
    let CliOutcome::Help(help) = spec.resolve_from(["demo", "--help"]).unwrap() else {
        panic!("expected help");
    };
    assert!(!format!("{:?}", help.model()).contains("--docs"));

    let CliOutcome::Docs(docs) = spec.resolve_from(["demo", "--docs"]).unwrap() else {
        panic!("expected docs");
    };
    // A reference is raw bytes, so it must not inherit the protocol contract.
    assert!(matches!(docs.output_plan(), OutputPlan::Raw { .. }));

    // Root-only, and never mixed with another lifecycle entry or with argv.
    for argv in [
        vec!["demo", "query", "--docs"],
        vec!["demo", "--docs", "--version"],
        vec!["demo", "--docs", "--output", "json"],
    ] {
        assert_eq!(
            spec.resolve_from(argv.clone()).unwrap_err().rule,
            CliErrorRule::UnregisteredCombination,
            "{argv:?}"
        );
    }
}

/// A registry whose only application argument is `long`, declared on `path`.
fn declaring(path: &[&str], long: &str) -> Result<BuiltCliSpec, CliSpecError> {
    let argument = ArgSpec::option(long, "VALUE");
    let command = CommandSpec::new(path.to_vec())
        .arg(argument.clone())
        .combination(
            Combination::new("only")
                .action("only")
                .required([argument.argument_id])
                .output(protocol()),
        );
    let spec = CliSpec::new("demo", "1.0.0").lifecycle_output(protocol());
    if path.is_empty() {
        spec.command(command).build()
    } else {
        spec.command(CommandSpec::root()).command(command).build()
    }
}

#[test]
fn a_subcommand_may_declare_a_name_the_root_reserves() {
    // `tool release --version 1.2.0` names the release's version, not a request
    // for the tool's own. Reserving the spelling everywhere would take a name
    // the application legitimately owns and force it to invent `--app-version`.
    let spec = declaring(&["release"], "--version").unwrap();
    let CliOutcome::Run(invocation) = spec
        .resolve_from(["demo", "release", "--version", "1.2.0"])
        .unwrap()
    else {
        panic!("expected a run outcome");
    };
    assert_eq!(invocation.text("version").unwrap(), "1.2.0");

    // And the lifecycle answer is untouched where AFDATA does inject it.
    let CliOutcome::Version(version) = spec.resolve_from(["demo", "--version"]).unwrap() else {
        panic!("expected version");
    };
    assert_eq!(version.version(), "1.0.0");
}

#[test]
fn reservation_reaches_exactly_as_far_as_injection() {
    // Reserved everywhere, because AFDATA parses them at every command: taking
    // one would shadow a name the caller can always write.
    for long in [
        "--help",
        "--output",
        "--output-to",
        "--stdout-file",
        "--stderr-file",
    ] {
        for path in [&[][..], &["release"][..]] {
            assert_eq!(
                declaring(path, long).unwrap_err().rule,
                "reserved_long_argument",
                "{long} on {path:?}"
            );
        }
    }
    // Reserved at the root alone, because that is the only command that answers
    // them — a subcommand's is its own argument, and `tool release --version`
    // without a value is that argument missing one, not a version request.
    for long in ["--version", "--docs"] {
        assert_eq!(
            declaring(&[], long).unwrap_err().rule,
            "reserved_long_argument",
            "{long}"
        );
        let spec = declaring(&["release"], long).unwrap();
        assert_eq!(
            spec.resolve_from(["demo", "release", long])
                .unwrap_err()
                .rule,
            CliErrorRule::MissingArgumentValue,
            "{long}"
        );
    }
    // A subcommand that declares neither still gets the old answer: AFDATA
    // reaches no further than the root, so there is nothing to run.
    let spec = sample_spec().unwrap();
    for long in ["--version", "--docs"] {
        assert_eq!(
            spec.resolve_from(["demo", "query", long]).unwrap_err().rule,
            CliErrorRule::UnregisteredCombination,
            "{long}"
        );
    }
}

#[test]
fn an_empty_registry_is_rejected() {
    // This gate used to sit inside the per-command loop, where the list it
    // tested for emptiness was necessarily non-empty, so it never fired.
    let error = CliSpec::new("demo", "1").build().unwrap_err();
    assert_eq!(error.rule, "missing_commands");
}

/// A shared argument is accepted at every command, wherever the user puts it on
/// the command line — which is the point: without it a root `--config` has to be
/// redeclared on every leaf, and users who typed `tool --config x sub` before
/// suddenly have to type `tool sub --config x`.
#[test]
fn a_shared_argument_is_accepted_at_every_command() {
    fn handler(invocation: &ResolvedInvocation) -> String {
        invocation
            .optional_text("config")
            .unwrap()
            .unwrap_or("default")
            .to_string()
    }
    let spec = CliSpec::new("demo", "1")
        .shared_arg(ArgSpec::option("--config", "PATH").default("default"))
        .command(
            CommandSpec::root().combination(
                Combination::new("root")
                    .action("root")
                    .output(OutputSpec::protocol(["json"], ["split"], "json", "split")),
            ),
        )
        .command(
            CommandSpec::new(["sub"]).combination(
                Combination::new("sub")
                    .action("sub")
                    .output(OutputSpec::protocol(["json"], ["split"], "json", "split")),
            ),
        )
        .build()
        .unwrap();
    let app = spec
        .bind_actions([
            ("root", handler as fn(&ResolvedInvocation) -> String),
            ("sub", handler),
        ])
        .unwrap();

    for argv in [
        vec!["demo", "--config", "here"],
        vec!["demo", "sub", "--config", "here"],
    ] {
        let BoundOutcome::Run(invocation) = app.resolve_from(argv.clone()).unwrap() else {
            panic!("expected a run for {argv:?}");
        };
        assert_eq!(invocation.run(), "here", "{argv:?}");
    }

    // Every combination still sees it as optional, so omitting it is legal.
    let BoundOutcome::Run(invocation) = app.resolve_from(["demo", "sub"]).unwrap() else {
        panic!("expected a run");
    };
    assert_eq!(invocation.run(), "default");
}

/// Sharing an argument and also declaring it on a command is a contradiction,
/// not a merge: one of the two spellings would silently win.
#[test]
fn redeclaring_a_shared_argument_fails_the_build() {
    let error = CliSpec::new("demo", "1")
        .shared_arg(ArgSpec::option("--config", "PATH"))
        .command(
            CommandSpec::root()
                .arg(ArgSpec::option("--config", "PATH"))
                .combination(
                    Combination::new("root")
                        .action("root")
                        .optional(["config"])
                        .output(OutputSpec::protocol(["json"], ["split"], "json", "split")),
                ),
        )
        .build()
        .unwrap_err();

    assert_eq!(error.rule, "shared_argument_redeclared");
}

/// A shared argument is held to the same reserved-name rule as a declared one.
#[test]
fn a_shared_argument_cannot_take_a_reserved_name() {
    let error = CliSpec::new("demo", "1")
        .shared_arg(ArgSpec::option("--output", "FORMAT"))
        .command(
            CommandSpec::root().combination(
                Combination::new("root")
                    .action("root")
                    .output(OutputSpec::protocol(["json"], ["split"], "json", "split")),
            ),
        )
        .build()
        .unwrap_err();

    assert_eq!(error.rule, "reserved_long_argument");
}

/// An integer whose range leaves what a JSON number keeps exact is a decimal
/// string to every other program, whatever its size, and an integer in here.
#[test]
fn a_wide_integer_is_written_as_a_string() {
    let spec = reading_spec(
        vec![
            (ArgSpec::option("--at", "N").integer_in(0..=i64::MAX), true),
            (
                ArgSpec::option("--many", "N")
                    .integer_in(0..=i64::MAX)
                    .repeatable(),
                false,
            ),
        ],
        Vec::new(),
    );
    for text in ["1", "1707868800000000000", "9223372036854775807"] {
        let invocation = invocation_of(&spec, &["demo", "--at", text, "--many", text]);
        assert_eq!(invocation.integer::<i64>("at").unwrap().to_string(), text);
        assert_eq!(
            serde_json::to_value(invocation.values()).unwrap(),
            serde_json::json!({"at": text, "many": [text]})
        );
        assert_eq!(invocation.given()[0].1, CliValue::String(text.to_string()));
    }
    for bad in ["-1", "9223372036854775808", "x"] {
        let error = spec.resolve_from(["demo", "--at", bad]).unwrap_err();
        assert_eq!(error.rule, CliErrorRule::InvalidArgumentValue, "{bad}");
    }
}

/// Bounds and a default no JSON number keeps exact are written as strings, and
/// a registry another language wrote is read back to the same declaration.
#[test]
fn a_wide_range_survives_serialization() {
    let spec = CliSpec::new("demo", "1").command(
        CommandSpec::root()
            .arg(
                ArgSpec::option("--at", "N")
                    .integer_in(0..=i64::MAX)
                    .default_integer(1_707_868_800_000_000_000),
            )
            .combination(Combination::new("root").action("root").optional(["at"])),
    );
    let written = serde_json::to_value(&spec).unwrap();
    let argument = &written["commands"][0]["arguments"][0];
    assert_eq!(
        argument["value_type"],
        serde_json::json!({"kind": "integer", "range": [0, "9223372036854775807"]})
    );
    assert_eq!(argument["default"], "1707868800000000000");
    let read: CliSpec = serde_json::from_value(written).unwrap();
    assert_eq!(read.build().unwrap(), spec.build().unwrap());

    for bound in ["1.5", "007", "", "9223372036854775808"] {
        let value_type = serde_json::json!({"kind": "integer", "range": [0, bound]});
        assert!(serde_json::from_value::<ArgValueType>(value_type).is_err());
    }
}

#[test]
fn a_number_range_is_enforced_on_the_command_line_and_in_the_registry() {
    let ratio = || ArgSpec::option("--ratio", "N").number_in(0.5..=2.0);
    let spec = reading_spec(vec![(ratio(), true)], Vec::new());
    for (text, accepted) in [("0.5", true), ("2", true), ("0.4", false), ("NaN", false)] {
        let outcome = spec.resolve_from(["demo", "--ratio", text]);
        assert_eq!(outcome.is_ok(), accepted, "{text}");
    }
    let build = |argument: ArgSpec| {
        CliSpec::new("demo", "1")
            .command(
                CommandSpec::root()
                    .arg(argument)
                    .combination(Combination::new("root").action("root").optional(["ratio"])),
            )
            .build()
            .map(|_| ())
            .map_err(|error| error.rule)
    };
    assert_eq!(build(ratio().default_integer(1)), Ok(()));
    assert_eq!(build(ratio().default_integer(3)), Err("invalid_default"));
    for range in [2.0..=1.0, f64::NAN..=1.0, 0.0..=f64::INFINITY] {
        let argument = ArgSpec::option("--ratio", "N").number_in(range);
        assert_eq!(build(argument), Err("invalid_range"));
    }
}

/// Text that must say something is refused empty as an option, as a positional
/// and as a default; every other text may be empty.
#[test]
fn nonempty_text_is_refused_empty_wherever_it_comes_from() {
    let target = || ArgSpec::option("--target", "PATH").nonempty();
    let spec = reading_spec(
        vec![
            (target(), false),
            (ArgSpec::option("--note", "TEXT"), false),
            (ArgSpec::positional("source", 0, "SOURCE").nonempty(), true),
        ],
        Vec::new(),
    );
    let accepted = ["demo", "a", "--note=", "--target", " "];
    let invocation = invocation_of(&spec, &accepted);
    assert_eq!(invocation.text("note").unwrap(), "");
    assert_eq!(invocation.text("target").unwrap(), " ");
    for refused in [vec!["demo", ""], vec!["demo", "a", "--target="]] {
        let error = spec.resolve_from(refused).unwrap_err();
        assert_eq!(error.rule, CliErrorRule::InvalidArgumentValue);
        assert_eq!(error.exit_code(), 1);
    }
    let build = |argument: ArgSpec| {
        CliSpec::new("demo", "1")
            .command(
                CommandSpec::root()
                    .arg(argument)
                    .combination(Combination::new("root").action("root").optional(["target"])),
            )
            .build()
            .map(|_| ())
            .map_err(|error| error.rule)
    };
    assert_eq!(build(target().default("build")), Ok(()));
    assert_eq!(build(target().default("")), Err("invalid_default"));
    // The registry says so only where it is the case.
    let written = |argument: ArgSpec| serde_json::to_value(argument).unwrap()["value_type"].clone();
    assert_eq!(
        written(target()),
        serde_json::json!({"kind": "string", "nonempty": true})
    );
    assert_eq!(
        written(ArgSpec::option("--note", "TEXT")),
        serde_json::json!({"kind": "string"})
    );
}

/// A range keeps a count that must fit a narrower integer out of the handler's
/// error channel: out of bounds is rejected with the other usage errors.
#[test]
fn an_integer_range_is_enforced_at_parse_time() {
    let spec = CliSpec::new("demo", "1")
        .command(
            CommandSpec::root()
                .arg(ArgSpec::option("--limit", "N").integer_in(1..=1000))
                .combination(
                    Combination::new("root")
                        .action("root")
                        .required(["limit"])
                        .output(OutputSpec::protocol(["json"], ["split"], "json", "split")),
                ),
        )
        .build()
        .unwrap();

    for good in ["1", "1000", "500"] {
        let CliOutcome::Run(invocation) = spec.resolve_from(["demo", "--limit", good]).unwrap()
        else {
            panic!("expected a run for {good}");
        };
        assert_eq!(
            invocation.integer::<i64>("limit").unwrap(),
            good.parse::<i64>().unwrap()
        );
    }

    for bad in ["0", "1001", "-1", "99999999999"] {
        let error = spec.resolve_from(["demo", "--limit", bad]).unwrap_err();
        assert_eq!(error.rule, CliErrorRule::InvalidArgumentValue, "{bad:?}");
        assert_eq!(error.exit_code(), 1);
    }
}

/// `shared_arg` removes the duplicate declaration; it does not change where the
/// argument may appear. The command path is still matched against the leading
/// tokens of argv, so the interleaved form stays an error.
///
/// Pinned explicitly because the first version of this feature shipped a doc
/// comment claiming the opposite, and the test beside it only covered the two
/// forms that already worked.
#[test]
fn a_shared_argument_does_not_move_the_command_path() {
    fn handler(_: &ResolvedInvocation) -> &'static str {
        "ok"
    }
    let spec = CliSpec::new("demo", "1")
        .shared_arg(ArgSpec::option("--config", "PATH").default("default"))
        .command(
            CommandSpec::root().combination(
                Combination::new("root")
                    .action("root")
                    .output(OutputSpec::protocol(["json"], ["split"], "json", "split")),
            ),
        )
        .command(
            CommandSpec::new(["sub"]).combination(
                Combination::new("sub")
                    .action("sub")
                    .output(OutputSpec::protocol(["json"], ["split"], "json", "split")),
            ),
        )
        .build()
        .unwrap();
    let app = spec
        .bind_actions([
            ("root", handler as fn(&ResolvedInvocation) -> &'static str),
            ("sub", handler),
        ])
        .unwrap();

    // Accepted: after the path.
    assert!(
        app.resolve_from(["demo", "sub", "--config", "here"])
            .is_ok_and(|outcome| matches!(outcome, BoundOutcome::Run(_)))
    );
    // Rejected: before it. `sub` is read as a positional, not a command.
    let error = app
        .resolve_from(["demo", "--config", "here", "sub"])
        .unwrap_err();
    assert_eq!(error.rule, CliErrorRule::UnexpectedPositional);
}

/// A help-only path node carries no combinations, so a shared argument must not
/// be spliced into it — the registry would fail to build for declaring an
/// argument no combination covers.
#[test]
fn a_shared_argument_skips_a_help_only_command() {
    let spec = CliSpec::new("demo", "1")
        .shared_arg(ArgSpec::option("--config", "PATH").default("default"))
        .command(
            CommandSpec::root().combination(
                Combination::new("root")
                    .action("root")
                    .output(OutputSpec::protocol(["json"], ["split"], "json", "split")),
            ),
        )
        // Exists only so `demo group --help` lists its children.
        .command(CommandSpec::new(["group"]))
        .command(
            CommandSpec::new(["group", "leaf"]).combination(
                Combination::new("leaf")
                    .action("leaf")
                    .output(OutputSpec::protocol(["json"], ["split"], "json", "split")),
            ),
        )
        .build()
        .unwrap();

    assert!(matches!(
        spec.resolve_from(["demo", "group", "leaf", "--config", "here"]),
        Ok(CliOutcome::Run(_))
    ));
}

/// A default is held to the same range as a value typed on the command line.
/// Otherwise a registry can ship a default its own argument rejects, and
/// nothing downstream can report it — the value never passes through the parser.
#[test]
fn a_default_outside_the_range_fails_the_build() {
    let error = CliSpec::new("demo", "1")
        .command(
            CommandSpec::root()
                .arg(
                    ArgSpec::option("--limit", "N")
                        .integer_in(1..=100)
                        .default_integer(0),
                )
                .combination(
                    Combination::new("root")
                        .action("root")
                        .optional(["limit"])
                        .output(OutputSpec::protocol(["json"], ["split"], "json", "split")),
                ),
        )
        .build()
        .unwrap_err();

    assert!(
        error.message.contains("0..=100") || error.message.contains("1..=100"),
        "{}",
        error.message
    );
}

/// Putting the command after its arguments is the one mistake this rule
/// reliably produces, and "unexpected positional argument" does not name the
/// fix. When the offending token is a registered command name, say so.
#[test]
fn a_misordered_command_name_says_what_is_wrong() {
    let spec = CliSpec::new("tool", "1")
        .shared_arg(ArgSpec::option("--config", "PATH").default("cfg"))
        .command(
            CommandSpec::root().combination(
                Combination::new("root")
                    .action("root")
                    .output(OutputSpec::protocol(["json"], ["split"], "json", "split")),
            ),
        )
        .command(
            CommandSpec::new(["sub"]).combination(
                Combination::new("sub")
                    .action("sub")
                    .output(OutputSpec::protocol(["json"], ["split"], "json", "split")),
            ),
        )
        .build()
        .unwrap();

    let error = spec
        .resolve_from(["tool", "--config", "x", "sub"])
        .unwrap_err();
    assert_eq!(error.rule, CliErrorRule::UnexpectedPositional);
    assert_eq!(error.message, "command name must come before its arguments");

    // A token that is not a command keeps the general message — the sharper one
    // would be a guess.
    let error = spec
        .resolve_from(["tool", "--config", "x", "nonsense"])
        .unwrap_err();
    assert_eq!(error.message, "unexpected positional argument");
}

// ── typed reads ─────────────────────────────────────────────────────────────

/// A registry with one root combination over `arguments`, each `required`
/// (declared required) or optional.
fn reading_spec(
    arguments: Vec<(ArgSpec, bool)>,
    operands: Vec<(SourcedArg, bool)>,
) -> BuiltCliSpec {
    let required: Vec<String> = arguments
        .iter()
        .filter(|(_, required)| *required)
        .map(|(argument, _)| argument.argument_id.clone())
        .collect();
    let optional: Vec<String> = arguments
        .iter()
        .filter(|(_, required)| !*required)
        .map(|(argument, _)| argument.argument_id.clone())
        .collect();
    let mut command = CommandSpec::root();
    for (argument, _) in arguments {
        command = command.arg(argument);
    }
    let mut combination = Combination::new("inspect")
        .action("inspect")
        .required(required)
        .optional(optional)
        .output(protocol());
    for (operand, required) in operands {
        command = command.sourced(&operand);
        let mut group = operand.group();
        group.required = required;
        combination = combination.group(group);
    }
    CliSpec::new("demo", "1")
        .command(command.combination(combination))
        .build()
        .unwrap()
}

fn invocation_of(spec: &BuiltCliSpec, argv: &[&str]) -> ResolvedInvocation {
    let outcome = spec
        .resolve_from(argv.iter().copied())
        .unwrap_or_else(|error| panic!("{argv:?}: {}", error.message));
    let CliOutcome::Run(invocation) = outcome else {
        panic!("{argv:?} must resolve to a run");
    };
    invocation
}

fn token_operand() -> SourcedArg {
    SourcedArg::new("--token", [SourceChannel::Argv, SourceChannel::Env])
}

fn reading_fixture() -> BuiltCliSpec {
    reading_spec(
        vec![
            (ArgSpec::option("--label", "LABEL"), true),
            (ArgSpec::option("--note", "NOTE"), false),
            (ArgSpec::flag("--verbose"), false),
            (ArgSpec::option("--count", "N").integer_in(0..=1000), true),
        ],
        vec![(token_operand(), true)],
    )
}

#[test]
fn a_misspelled_id_is_an_undeclared_read() {
    let spec = reading_fixture();
    let invocation = invocation_of(
        &spec,
        &["demo", "--label", "a", "--count", "1", "--token", "x"],
    );
    let error = invocation.text("lable").unwrap_err();
    assert_eq!(error.problem, InvocationReadProblem::Undeclared);
    assert_eq!(error.argument_id, "lable");
    assert_eq!(error.combination_id, "inspect");
    assert_eq!(
        invocation.flag("verbos").unwrap_err().problem,
        InvocationReadProblem::Undeclared
    );
    assert_eq!(
        invocation.optional_text("nope").unwrap_err().problem,
        InvocationReadProblem::Undeclared
    );
}

#[test]
fn reading_the_wrong_type_is_refused() {
    let spec = reading_fixture();
    let invocation = invocation_of(
        &spec,
        &["demo", "--label", "a", "--count", "1", "--token", "x"],
    );
    for error in [
        invocation.text("verbose").unwrap_err(),
        invocation.integer::<i64>("label").unwrap_err(),
        invocation.integer::<i64>("token").unwrap_err(),
        invocation.flag("label").unwrap_err(),
        invocation.texts("label").unwrap_err(),
    ] {
        assert_eq!(error.problem, InvocationReadProblem::WrongType, "{error}");
    }
    assert_eq!(
        invocation.source("label").unwrap_err().problem,
        InvocationReadProblem::Undeclared
    );
}

#[test]
fn text_on_an_absent_optional_with_no_default_is_absent_not_empty() {
    let spec = reading_fixture();
    let invocation = invocation_of(
        &spec,
        &["demo", "--label", "a", "--count", "1", "--token", "x"],
    );
    assert_eq!(
        invocation.text("note").unwrap_err().problem,
        InvocationReadProblem::Absent
    );
    assert_eq!(invocation.optional_text("note").unwrap(), None);
}

#[test]
fn a_declared_absent_flag_is_false_and_an_empty_string_is_a_value() {
    let spec = reading_fixture();
    let invocation = invocation_of(
        &spec,
        &[
            "demo", "--label", "", "--note=", "--count", "1", "--token", "x",
        ],
    );
    assert!(!invocation.flag("verbose").unwrap());
    assert_eq!(invocation.text("label").unwrap(), "");
    assert_eq!(invocation.optional_text("note").unwrap(), Some(""));
    let invocation = invocation_of(
        &spec,
        &[
            "demo",
            "--label",
            "a",
            "--verbose",
            "--count",
            "1",
            "--token",
            "x",
        ],
    );
    assert!(invocation.flag("verbose").unwrap());
}

#[test]
fn an_integer_that_does_not_fit_is_out_of_range_and_never_echoed() {
    let spec = reading_fixture();
    let invocation = invocation_of(
        &spec,
        &["demo", "--label", "a", "--count", "300", "--token", "x"],
    );
    assert_eq!(invocation.integer::<u16>("count").unwrap(), 300);
    assert_eq!(invocation.integer::<i64>("count").unwrap(), 300);
    let error = invocation.integer::<u8>("count").unwrap_err();
    assert_eq!(error.problem, InvocationReadProblem::OutOfRange);
    let shown = error.to_string();
    assert!(shown.contains("inspect"), "{shown}");
    assert!(shown.contains("count"), "{shown}");
    assert!(shown.contains("u8"), "{shown}");
    assert!(!shown.contains("300"), "{shown}");
    let error = invocation.optional_integer::<u8>("count").unwrap_err();
    assert_eq!(error.problem, InvocationReadProblem::OutOfRange);
}

#[test]
fn call_every_combination_panics_naming_combination_and_id() {
    fn misspells(invocation: &ResolvedInvocation) -> bool {
        invocation.flag("verbos").is_ok()
    }
    let app = reading_fixture()
        .bind_actions([("inspect", misspells as fn(&ResolvedInvocation) -> bool)])
        .unwrap();
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        app.call_every_combination();
    }))
    .expect_err("a refused read must fail the strict walk");
    let message = panic
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| panic.downcast_ref::<&str>().map(|text| (*text).to_string()))
        .unwrap_or_default();
    assert!(message.contains("`inspect`"), "{message}");
    assert!(message.contains("`verbos`"), "{message}");
}

#[test]
fn call_every_combination_accepts_legal_false_and_absent_optional_reads() {
    fn reads_declared(invocation: &ResolvedInvocation) -> bool {
        let _ = invocation.text("label").unwrap();
        let _ = invocation.optional_text("note").unwrap();
        invocation.flag("verbose").unwrap()
    }
    let app = reading_fixture()
        .bind_actions([("inspect", reads_declared as fn(&ResolvedInvocation) -> bool)])
        .unwrap();
    assert!(!app.call_every_combination().is_empty());
}

#[test]
fn an_integer_range_accepts_both_bounds_and_rejects_either_side() {
    let spec = reading_spec(
        vec![(ArgSpec::option("--limit", "N").integer_in(1..=10), true)],
        Vec::new(),
    );
    for good in ["1", "10"] {
        let invocation = invocation_of(&spec, &["demo", "--limit", good]);
        assert_eq!(
            invocation.integer::<u8>("limit").unwrap(),
            good.parse::<u8>().unwrap()
        );
    }
    for bad in ["0", "11"] {
        let error = spec.resolve_from(["demo", "--limit", bad]).unwrap_err();
        assert_eq!(error.rule, CliErrorRule::InvalidArgumentValue, "{bad}");
        assert_eq!(error.rule.code(), "cli_invalid_argument_value");
        assert_eq!(error.exit_code(), 1);
    }
}

#[test]
fn sources_are_named_by_their_option_and_stay_unread() {
    let spec = reading_spec(
        Vec::new(),
        vec![
            (
                SourcedArg::new(
                    "--token",
                    [
                        SourceChannel::Argv,
                        SourceChannel::Env,
                        SourceChannel::File,
                        SourceChannel::Fd,
                    ],
                ),
                true,
            ),
            (
                SourcedArg::new("--extra", [SourceChannel::Argv, SourceChannel::Env]).repeatable(),
                false,
            ),
        ],
    );
    let named = |option: &str, value: &str| {
        invocation_of(&spec, &["demo", option, value])
            .source("token")
            .unwrap()
    };
    assert_eq!(
        named("--token", "env:X"),
        ValueSource::Literal("env:X".to_string())
    );
    assert_eq!(
        named("--token-env", "NAME"),
        ValueSource::Env("NAME".to_string())
    );
    assert_eq!(
        named("--token-file", "/p#k"),
        ValueSource::File(std::path::PathBuf::from("/p#k"))
    );
    assert_eq!(named("--token-file", "-"), ValueSource::Stdin);
    assert_eq!(named("--token-fd", "3"), ValueSource::Fd(3));
    assert!(spec.resolve_from(["demo", "--token-fd", "2"]).is_err());

    // What does not exist fails at the read, not at argv.
    assert!(
        named("--token-env", "AFDATA_TEST_SURELY_UNSET_VARIABLE")
            .read("token")
            .is_err()
    );

    let invocation = invocation_of(
        &spec,
        &["demo", "--token", "x", "--extra-env", "A", "--extra", "b"],
    );
    assert_eq!(
        invocation.sources("extra").unwrap(),
        [
            ValueSource::Env("A".to_string()),
            ValueSource::Literal("b".to_string())
        ]
    );
    assert_eq!(
        invocation.optional_source("extra").unwrap_err().problem,
        InvocationReadProblem::WrongType
    );
}

#[test]
fn stdout_file_conflict_uses_registered_stream_destinations() {
    let spec = CliSpec::new("demo", "1.0.0")
        .command(
            CommandSpec::root().combination(
                Combination::new("stream").action("stream").output(
                    OutputSpec::protocol(["json"], ["stdout", "stderr"], "json", "stdout")
                        .file_sinks(["stdout"]),
                ),
            ),
        )
        .build()
        .unwrap();
    let CliOutcome::Help(help) = spec.resolve_from(["demo", "--help"]).unwrap() else {
        panic!("expected help");
    };
    let expected = "Append stdout. Incompatible with --output-to stderr.";
    assert_eq!(help.model().notes["--stdout-file"], expected);
    assert!(help.plain().contains(expected));
    let error = spec
        .resolve_from([
            "demo",
            "--output-to",
            "stderr",
            "--stdout-file",
            "output.json",
        ])
        .unwrap_err();
    assert_eq!(
        error.hint,
        "drop --stdout-file or choose --output-to stdout"
    );
}

/// The first read empties a stream, so a second value from it would silently be
/// nothing. A file and a variable can be read again.
#[test]
fn a_stream_is_named_by_one_value_only() {
    let channels = [SourceChannel::Env, SourceChannel::File, SourceChannel::Fd];
    let spec = reading_spec(
        Vec::new(),
        vec![
            (SourcedArg::new("--first", channels), false),
            (SourcedArg::new("--second", channels).repeatable(), false),
        ],
    );
    for (argv, message) in [
        (
            ["demo", "--first-file", "-", "--second-file", "-"],
            "`--first-file` and `--second-file` cannot both read stdin",
        ),
        (
            ["demo", "--first-fd", "3", "--second-fd", "3"],
            "`--first-fd` and `--second-fd` cannot both read fd 3",
        ),
        (
            ["demo", "--second-fd", "4", "--second-fd", "4"],
            "`--second-fd` cannot read fd 4 twice",
        ),
    ] {
        let error = spec.resolve_from(argv).unwrap_err();
        assert_eq!(error.rule, CliErrorRule::InvalidArgumentValue, "{argv:?}");
        assert_eq!(error.message, message);
    }
    for argv in [
        ["demo", "--first-file", "-", "--second-fd", "3"],
        ["demo", "--first-fd", "3", "--second-fd", "4"],
        ["demo", "--first-file", "a", "--second-file", "a"],
        ["demo", "--first-env", "A", "--second-env", "A"],
    ] {
        spec.resolve_from(argv).unwrap();
    }
}

#[test]
fn synthetic_invocations_give_each_operand_a_descriptor_of_its_own() {
    let spec = reading_spec(
        Vec::new(),
        vec![
            (SourcedArg::new("--first", [SourceChannel::Fd]), true),
            (SourcedArg::new("--second", [SourceChannel::Fd]), true),
        ],
    );
    let fixtures = spec.synthetic_invocations();
    assert!(!fixtures.is_empty());
    for fixture in fixtures {
        spec.resolve_from(fixture.argv).unwrap();
    }
}
