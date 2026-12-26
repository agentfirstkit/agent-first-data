#![allow(clippy::unwrap_used)]

use super::{Finding, check};

/// The lines refused, or none when the script could not be read.
fn lines(script: &str) -> Option<Vec<usize>> {
    check(script.as_bytes())
        .into_iter()
        .map(|finding| match finding {
            Finding::Array { line, .. } => Some(line),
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
    let joined = check(br#"[ "${files[*]}" = x ]"#);
    assert_eq!(joined[0].describe()["replacement"], "${files[*]-}");
    let found = check(br#"run "${files[@]}""#);
    let message = found[0].describe()["message"].as_str().unwrap().to_owned();
    assert!(
        message.contains(r#"write `${files[@]+"${files[@]}"}`"#),
        "{message}"
    );
}
