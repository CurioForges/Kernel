use std::process::{Command, Output};

use serde_json::Value;

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_atelier-kernel"))
        .args(args)
        .output()
        .expect("run installed CLI")
}

fn stdout(output: &Output) -> &str {
    assert!(output.status.success(), "{:?}", output);
    assert!(output.stderr.is_empty(), "{:?}", output);
    std::str::from_utf8(&output.stdout).unwrap()
}

#[test]
fn opt_in_help_renders_all_and_only_the_structured_content() {
    let json_output = run(&["handlers", "--runtime-trust", "--json"]);
    let json: Value = serde_json::from_str(stdout(&json_output)).unwrap();
    assert_eq!(json["id"], Value::Null);
    assert_eq!(json["ok"], true);
    let data = &json["data"];
    assert_eq!(data["kernel_version"], env!("CARGO_PKG_VERSION"));
    let mut expected = format!(
        "{} (kernel {})\n",
        data["title"].as_str().unwrap(),
        data["kernel_version"].as_str().unwrap()
    );
    let sections = [
        "guarantees",
        "preconditions",
        "caller_responsibilities",
        "authoritative_results",
        "failure_semantics",
        "diagnostic_path",
    ];
    assert_eq!(data.as_object().unwrap().len(), sections.len() + 2);
    for key in sections {
        let section = &data[key];
        expected.push_str(&format!("\n{}\n", section["title"].as_str().unwrap()));
        let items = section["items"].as_array().unwrap();
        assert!(!items.is_empty());
        for item in items {
            expected.push_str(&format!("  - {}\n", item.as_str().unwrap()));
        }
    }
    assert_eq!(stdout(&run(&["handlers", "--runtime-trust"])), expected);
}

#[test]
fn ordinary_discovery_json_is_unchanged_and_conflicting_modes_are_rejected() {
    let list = run(&["handlers", "--builtin", "--json"]);
    let reply: Value = serde_json::from_str(stdout(&list)).unwrap();
    assert_eq!(reply["ok"], true);
    assert!(reply["data"]["count"].as_u64().unwrap() > 0);
    assert!(reply["data"]["handlers"].is_array());
    assert!(reply["data"].get("guarantees").is_none());
    let invalid = run(&["handlers", "--runtime-trust", "--target", "kernel.storage"]);
    assert!(!invalid.status.success());
    assert!(invalid.stdout.is_empty());
    assert!(stdout(&run(&["--help"])).contains("handlers --runtime-trust"));
    assert!(stdout(&run(&["control", "handlers", "--help"])).contains("handlers --runtime-trust"));
}

#[test]
fn help_states_producer_authority_and_keeps_unknown_outcomes_distinct() {
    let output = run(&["handlers", "--runtime-trust", "--json"]);
    let help: Value = serde_json::from_str(stdout(&output)).unwrap();
    let data = &help["data"];
    let items = |section: &str| {
        data[section]["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item.as_str().unwrap())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let authority = items("authoritative_results");
    assert!(authority.contains("Completed receipt is the authoritative success result"));
    assert!(authority.contains("Use its data directly"));
    assert!(authority.contains("submission defined by its contract"));
    assert!(authority.contains("later job outcome is a separate fact from its owner"));
    assert!(authority.contains("Sent, Received and Started are nonterminal"));
    let guarantees = items("guarantees");
    assert!(guarantees.contains("persisted: false and execution_outcome: unknown"));
    let failures = items("failure_semantics");
    assert!(failures.contains("response_contract_invalid"));
    assert!(failures.contains("is not a kernel terminal receipt"));
}
