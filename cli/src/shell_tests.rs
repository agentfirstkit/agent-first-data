#![allow(clippy::unwrap_used)]

use super::{Finding, check};

/// The lines refused, or none when the script could not be read.
fn lines(script: &str) -> Option<Vec<usize>> {
    check(script.as_bytes(), None)
        .into_iter()
        .map(|finding| match finding {
            Finding::Invocation { line, .. }
            | Finding::Command { line, .. }
            | Finding::Array { line, .. }
            | Finding::UnknownHelper { line, .. } => Some(line),
            Finding::Unterminated { .. } => None,
        })
        .collect()
}

fn refuses(script: &str) {
    assert_eq!(lines(script), Some(vec![1]), "{script}");
}

fn accepts(script: &str) {
    assert_eq!(lines(script), Some(vec![]), "{script}");
}

#[test]
fn a_whole_array_needs_its_guard() {
    for script in [
        r#"for f in "${files[@]}"; do :; done"#,
        r#"run ${files[@]}"#,
        r#"echo "all: ${files[*]}""#,
        r#"all+=("${files[@]}")"#,
        r#"x="$(run "${files[@]}")""#,
        r#"x=`run "${files[@]}"`"#,
        r#"[ "${#files[@]}" -gt 0 ] && run "${files[@]}""#,
        r#"run ${other[@]+"${files[@]}"}"#,
        r#"run "${1:-"${files[@]}"}""#,
        r#"files=(); run "${files[@]}""#,
        r#"case $x in a) run "${files[@]}" ;; esac"#,
        r#"(( n > 1 << 2 )); run "${files[@]}""#,
    ] {
        refuses(script);
    }
}

#[test]
fn forms_that_take_an_empty_array_pass() {
    for script in [
        r#"run ${files[@]+"${files[@]}"}"#,
        r#"run ${files[@]:+"${files[@]}"}"#,
        r#"run ${files+"${files[@]}"}"#,
        r#"echo "${#files[@]} ${!files[@]} ${files[0]} ${files[i+1]}""#,
        r#"echo "${files[@]:1} ${files[*]-} ${files[@]/a/b} ${files[@]#x}""#,
        r#"run "$@" "$*" "${@}" "${@:2}""#,
    ] {
        accepts(script);
    }
}

#[test]
fn text_that_bash_does_not_expand_is_not_read() {
    for script in [
        r#"# "${files[@]}""#,
        r#"echo '"${files[@]}"'"#,
        r#"echo "\${files[@]}""#,
        r#"echo $'it\'s ${files[@]}'"#,
        "cat <<'EOF'\n${files[@]}\nEOF",
        "cat <<-\\EOF\n\t${files[@]}\n\tEOF",
    ] {
        accepts(script);
    }
    assert_eq!(lines("cat <<EOF\n'${files[@]}'\nEOF"), Some(vec![2]));
}

#[test]
fn an_array_the_file_fills_passes() {
    for script in [
        r#"args=(--flag); run "${args[@]}""#,
        r#"args=("$x"); args+=(more); run "${args[@]}""#,
        r#"local args=(a b); args[2]=c; run "${args[@]}""#,
        "args=( # why\n  'one'\n); run \"${args[@]}\"",
    ] {
        accepts(script);
    }
    for script in [
        r#"args=($x); run "${args[@]}""#,
        r#"args=("$@"); run "${args[@]}""#,
        r#"args=(*.txt); run "${args[@]}""#,
        r#"args=($(ls)); run "${args[@]}""#,
        r#"args=(a); args=(); run "${args[@]}""#,
        r#"args=(a); read -ra args; run "${args[@]}""#,
        r#"args=(a); unset 'args[0]'; run "${args[@]}""#,
        r#"args=(a); f() { local args; run "${args[@]}"; }"#,
    ] {
        refuses(script);
    }
}

#[test]
fn quoting_is_followed_to_its_end() {
    for prefix in [
        r#"case "$x" in (a|b) y=")" ;; 'c d') : ;; esac; "#,
        r#"y="$(case x in a) echo ")";; esac)"; "#,
        r#"y="${x#'}'}"; z="${x:-it's}"; "#,
        r#"y=$((1 << 3)) z=$# w=${#x} v=${x##*/}; "#,
        r#"[[ $x =~ ^((a|b)#)?$ && (-n x) ]]; "#,
        r#"y=$((echo a) | cat); "#,
        r#"((echo a) | cat); "#,
        r#"y="${x//$'\''/ }"; "#,
        r#"case in in case) : ;; (if|@(a|b)) : ;& x) (:) ;;& *) case y in esac esac; "#,
        "cat <<A <<B; ",
    ] {
        let heredocs = if prefix.starts_with("cat") {
            "\n(\nA\n'\nB\n"
        } else {
            ""
        };
        refuses(&format!(r#"{prefix}run "${{files[@]}}"{heredocs}"#));
    }
}

#[test]
fn a_script_that_was_not_read_to_its_end_never_passes() {
    for script in [
        "echo \"a",
        "echo 'a",
        "x=$(ls",
        "echo ${x",
        "x=(a",
        "( ls",
        "cat <<E\na",
        "ls )",
        "((1",
    ] {
        assert_eq!(lines(script), None, "{script}");
    }
}

#[test]
fn the_message_gives_the_replacement() {
    let joined = check(br#"[ "${files[*]}" = x ]"#, None);
    assert_eq!(joined[0].describe()["replacement"], "${files[*]-}");
    let found = check(br#"run "${files[@]}""#, None);
    let message = found[0].describe()["message"].as_str().unwrap().to_owned();
    assert!(
        message.contains(r#"write `${files[@]+"${files[@]}"}`"#),
        "{message}"
    );
}

#[test]
fn static_calls_follow_command_positions() {
    refuses("mapfile -t lines");
    refuses("declare -A map");
    refuses("afdata set config.json /x --unknown 2");
    accepts("echo mapfile; echo afdata bogus");
    accepts("afdata set config.json /x --json 2");
    accepts("afdata $args");
}

#[test]
fn options_after_shell_values_must_be_impossible_to_reject_them() {
    for source in [
        r#"afdata file copy "$src/a" --to "$dst""#,
        r#"afdata_step file list "$dir" 2>errors --sort --output-file "$out""#,
        r#"afdata file list "$dir" --sort --relative"#,
        r#"afdata_test "$file" /state --type string"#,
        r#"afdata_cli file list "$dir" --sort --recursive 2>&1"#,
        r#"afdata bool "$predicate" /file --bad-argument /flag"#,
    ] {
        refuses(source);
    }
    for source in [
        r#"afdata file copy "$src" "$dst" --verify-content"#,
        r#"afdata file copy -- --to "$file""#,
        r#"afdata file copy "$maybe_separator" --to "$file""#,
        r#"afdata file copy "$@" --to "$file""#,
        r#"afdata file copy -- "$src" --to"#,
        r#"afdata file copy "$src" &>log "$dst""#,
        r#"afdata file copy 2>/dev/null "$src" >out "$dst""#,
        r#"afdata "$verb" "$file" --sort"#,
        r#"afdata_test "$predicate" "$file" /field --not"#,
        r#"afdata_test equals "$file" /flag --equals-json true"#,
        r#"afdata file list "$dir" --relative --output-file "$report""#,
        r#"afdata read --raw "$file" --to json"#,
        r#"afdata file stage --files - --root "$src" --leaf-only --destination "$dst" <<<'["x"]'"#,
    ] {
        accepts(source);
    }
}

#[test]
fn repair_details_use_only_registered_words() {
    let issues = check(br#"afdata file copy "$src/canary" --canary "$dst""#, None);
    let detail = issues[0].describe();
    assert_eq!(detail["argument_position"], 4);
    assert_eq!(detail["command_path"], "afdata file copy");
    assert_eq!(detail["code"], "cli_unknown_argument");
    assert!(detail["usage"].as_str().unwrap().contains("<SRC> <DST>"));
    assert!(!detail.to_string().contains("canary"));
    let issues = check(br#"afdata_test "$file" /flag --type boolean"#, None);
    assert!(
        issues[0].describe()["subcommands"]
            .to_string()
            .contains("equals")
    );
}

#[test]
fn powershell_uses_the_same_registry_after_expansions() {
    let bad = b"afdata file list $dir --sort --relative --output-file $file";
    let result = super::powershell(bad, false);
    if matches!(&result, Err(error) if error.kind() == std::io::ErrorKind::NotFound) {
        return;
    }
    let (issues, _) = result.unwrap();
    assert_eq!(issues.len(), 1, "{issues:?}");
    assert_eq!(issues[0]["code"], "cli_unknown_argument");
    assert!(issues[0]["argument_position"].is_null());
    for good in [
        "afdata file copy -- --to $name",
        "afdata file copy @args --to $name",
        "afdata file list $dir --relative --output-file $file",
        "Invoke-Afdata file copy $src $dst",
        "Invoke-AfdataStep file copy $src $dst",
        "Test-Afdata equals $file /flag --equals-json true",
    ] {
        let (issues, _) = super::powershell(good.as_bytes(), false).unwrap();
        assert!(issues.is_empty(), "{good}: {issues:?}");
    }
}

#[test]
fn zsh_checks_afdata_calls_and_readonly_status_without_bash32_array_errors() {
    // Empty array expansion is valid in Zsh, unlike Bash 3.2.
    let good = br#"files=(); afdata file list "${files[@]}" --relative"#;
    assert!(super::check_shell(good, true, None).is_empty());

    // Direct or local assignment to Zsh's read-only `status` variable is flagged.
    for bad in [
        &b"status=0\n"[..],
        &b"local answer=\"\" status=0\n"[..],
        &b"typeset status=1\n"[..],
    ] {
        let issues = super::check_shell(bad, true, None);
        assert_eq!(
            issues.len(),
            1,
            "{}: {issues:?}",
            String::from_utf8_lossy(bad)
        );
        assert_eq!(issues[0].describe()["rule_id"], "zsh_readonly_status");
    }

    // Invalid afdata options and boolean status misuse are still caught under Zsh.
    let bad_call = br#"afdata file list "$dir" --sort --relative"#;
    let issues = super::check_shell(bad_call, true, None);
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].describe()["code"], "cli_unknown_argument");
}

#[test]
fn shell_check_flags_unknown_afdata_helpers_without_blocking_script_defined_ones() {
    for bad in [
        "afdata_args_begin",
        "afdata_run --quiet -- cargo test",
        "afdata_reslove args --spec-file s.yaml -- \"$@\"",
    ] {
        let issues = super::check(bad.as_bytes(), None);
        assert_eq!(issues.len(), 1, "{bad}: {issues:?}");
        assert_eq!(issues[0].describe()["rule_id"], "unknown_afdata_helper");
    }

    // Current kit helpers are accepted.
    accepts(
        "afdata_log info hi\nafdata_result --json '{}'\nafdata_arg x \"$args\" k\nafdata_arg_lines arr \"$args\" k",
    );

    // Script-defined afdata_* functions are accepted.
    accepts("afdata_custom() {\n  afdata_log info ok\n}\nafdata_custom");
    accepts("function afdata_custom {\n  afdata_log info ok\n}\nafdata_custom");
}
