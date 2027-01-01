//! `afdata cli resolve` against `spec/fixtures/cli_resolve.json`, the answers
//! every implementation of the CLI contract gives.

#![cfg(feature = "cli")]
#![allow(clippy::unwrap_used, clippy::panic, clippy::expect_used)]

use serde_json::{Value, json};
use std::process::Command;

#[test]
fn every_case_has_its_answer() {
    let fixture: Value =
        serde_json::from_str(include_str!("../spec/fixtures/cli_resolve.json")).unwrap();
    let registry = fixture["registry"].to_string();
    for case in fixture["cases"].as_array().unwrap() {
        let name = &case["name"];
        let mut command = Command::new(env!("CARGO_BIN_EXE_afdata"));
        command.args([
            "cli",
            "resolve",
            "--read-sources",
            "--spec",
            &registry,
            "--",
        ]);
        command.args(
            case["argv"]
                .as_array()
                .unwrap()
                .iter()
                .map(|argument| argument.as_str().unwrap()),
        );
        for (variable, value) in case["env"].as_object().into_iter().flatten() {
            command.env(variable, value.as_str().unwrap());
        }
        let output = command.output().unwrap();
        if let Some(error) = case.get("error") {
            assert_eq!(
                output.status.code().map(i64::from),
                error["exit_code"].as_i64(),
                "{name}: {output:?}"
            );
            assert!(output.stdout.is_empty(), "{name}");
            let event: Value = serde_json::from_slice(&output.stderr).unwrap();
            assert_eq!(event["error"]["code"], error["code"], "{name}");
            // Null here is an event that does not say, and says so in the case.
            assert_eq!(
                event["error"]["argument_position"], error["argument_position"],
                "{name}: {event}"
            );
            continue;
        }
        assert!(output.status.success(), "{name}: {output:?}");
        let event: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(event["kind"], "result", "{name}: {event}");
        let answer = &event["result"];
        let plan = &answer["output"];
        if let Some(run) = case.get("run") {
            assert_eq!(answer["code"], "cli_resolved", "{name}");
            assert_eq!(answer["outcome"], "run", "{name}");
            let given = json!({
                "command_path": answer["command_path"],
                "action_id": answer["action_id"],
                "combination_id": answer["combination_id"],
                "values": answer["values"],
                "argument_order": answer["argument_order"],
                "output_format": plan["format"],
                "output_to": plan["destination"],
            });
            assert_eq!(&given, run, "{name}");
        } else {
            let text = &case["text"];
            assert_eq!(answer["code"], "cli_text", "{name}");
            assert_eq!(answer["outcome"], "text", "{name}");
            assert_eq!(plan["format"], text["output_format"], "{name}");
            assert_eq!(plan["destination"], text["output_to"], "{name}");
            let part = text["contains"].as_str().unwrap();
            assert!(answer["text"].as_str().unwrap().contains(part), "{name}");
        }
    }
}
