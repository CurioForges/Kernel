//! Argument and output formatting for the existing discovery commands.
use std::io;

use atelier_kernel::handler_discovery::{error_message, query_builtin_handlers};
use serde_json::{Value, json};

pub const OPTIONS: &str = "[--domain DOMAIN] [--target DOMAIN.HANDLER] [--handler HANDLER] \
[--message-type TYPE] [--view directory|full] [--json]";
pub const DEFAULTS: &str = "Defaults to a text directory, or full text with --target. \
Use --view to select the level of detail and --json for a JSON envelope.";

#[derive(Default)]
pub struct Output {
    json: bool,
}

impl Output {
    pub fn option(
        &mut self,
        flag: &str,
        args: &mut std::slice::Iter<'_, String>,
        params: &mut Value,
        offline: bool,
    ) -> io::Result<bool> {
        let field = match flag {
            "--domain" => "domain",
            "--target" => "target",
            "--handler" => "handler",
            "--message-type" => "message_type",
            "--view" => "view",
            "--scope" if !offline => "scope",
            "--include-inactive" if !offline => {
                params["include_inactive"] = json!(true);
                return Ok(true);
            }
            "--json" => {
                self.json = true;
                return Ok(true);
            }
            _ => return Ok(false),
        };
        params[field] = json!(super::control_cli::value(args, flag)?);
        Ok(true)
    }

    pub fn set_default_view(&self, params: &mut Value) {
        if params["view"].is_null() {
            params["view"] = json!(
                if params["target"].as_str().is_some_and(|v| !v.is_empty()) {
                    "full"
                } else {
                    "directory"
                }
            );
        }
    }

    pub fn print(&self, reply: &Value) -> Result<bool, serde_json::Error> {
        let ok = reply["ok"] == true;
        if self.json || !ok {
            println!("{}", serde_json::to_string(reply)?);
        } else {
            print_text(&reply["data"])?;
        }
        Ok(ok)
    }
}

pub fn run_offline(args: &[String]) -> Result<bool, Box<dyn std::error::Error>> {
    let mut output = Output::default();
    let mut params = json!({});
    let mut builtin = false;
    let mut args = args.iter();
    if args.len() == 0 {
        print_help();
        return Ok(true);
    }
    while let Some(arg) = args.next() {
        if super::control_cli::is_help(arg) {
            print_help();
            return Ok(true);
        }
        if arg == "--builtin" && !builtin {
            builtin = true;
        } else if !output.option(arg, &mut args, &mut params, true)? {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("unexpected argument {arg:?}; see 'atelier-kernel handlers --help'"),
            )
            .into());
        }
    }
    if !builtin {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected 'handlers --builtin'; see 'atelier-kernel handlers --help'",
        )
        .into());
    }
    output.set_default_view(&mut params);
    let reply = match query_builtin_handlers(&params) {
        Ok(data) => json!({"id":null,"ok":true,"data":data}),
        Err(code) => json!({"id":null,"ok":false,"error":code,"message":error_message(code)}),
    };
    Ok(output.print(&reply)?)
}

fn print_help() {
    println!(
        "Usage: atelier-kernel handlers --builtin {OPTIONS}\n\n\
        Read compiled-in domain protocols offline, without a kernel instance or token.\n\
        {DEFAULTS}\n\nExample: atelier-kernel handlers --builtin --target kernel.storage --json"
    );
}

fn print_text(data: &Value) -> Result<(), serde_json::Error> {
    let handlers = data["handlers"].as_array().unwrap();
    if handlers.is_empty() {
        println!("No matching handlers.");
    }
    for handler in handlers {
        let builtin = handler["kind"] == "builtin";
        let kind = if builtin { "builtin" } else { "business" };
        println!(
            "{} [{kind}]  {}",
            handler["target"].as_str().unwrap(),
            handler["description"].as_str().unwrap()
        );
        if !builtin {
            println!(
                "  Status {}  Instance {}",
                handler["status"], handler["instance_id"]
            );
        }
        if let Some(types) = handler["message_types"].as_array() {
            let types: Vec<_> = types.iter().filter_map(Value::as_str).collect();
            println!(
                "  Version {}  Message types {}",
                handler["version"],
                types.join(", ")
            );
        }
        if let Some(contract) = handler["contract"].as_object() {
            println!("  Version {}", contract["version"]);
            for message in contract["messages"].as_array().unwrap() {
                let name = message["message_type"]
                    .as_str()
                    .or(message["frame_type"].as_str())
                    .unwrap_or("Caller-defined message type");
                println!("\n  {name}");
                if let Some(purpose) = message["purpose"].as_str() {
                    println!("    {purpose}");
                }
                for (field, label) in [
                    ("params_schema", "Params"),
                    ("data_schema", "Data"),
                    ("result_schema", "Result"),
                ] {
                    if let Some(schema) = message.get(field) {
                        if schema.is_null() && message["reply"] == "none" {
                            println!("    {label}  No reply");
                        } else {
                            print_schema(label, schema)?;
                        }
                    }
                }
                if let Some(example) = message.get("example") {
                    print_json("    Example", example)?;
                }
                for (name, value) in message.as_object().unwrap() {
                    if !matches!(
                        name.as_str(),
                        "message_type"
                            | "frame_type"
                            | "purpose"
                            | "params_schema"
                            | "data_schema"
                            | "result_schema"
                            | "example"
                    ) {
                        print_json(&format!("    {name}"), value)?;
                    }
                }
            }
            for (name, value) in contract {
                if !matches!(name.as_str(), "name" | "purpose" | "version" | "messages") {
                    print_json(&format!("  {name}"), value)?;
                }
            }
        }
    }
    Ok(())
}

fn print_schema(label: &str, schema: &Value) -> Result<(), serde_json::Error> {
    if let Some(properties) = schema["properties"].as_object() {
        let required = schema["required"].as_array();
        let (required, others): (Vec<_>, Vec<_>) = properties.keys().partition(|name| {
            required.is_some_and(|list| list.iter().any(|item| item.as_str() == Some(name)))
        });
        let fields = |names: Vec<&String>| {
            names
                .into_iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        };
        if !required.is_empty() {
            println!("    {label} required fields  {}", fields(required));
        }
        if !others.is_empty() {
            println!(
                "    {label} other fields (see schema for conditional requirements)  {}",
                fields(others)
            );
        }
    }
    print_json(&format!("    {label} schema"), schema)
}

fn print_json(label: &str, value: &Value) -> Result<(), serde_json::Error> {
    println!("{label}");
    for line in serde_json::to_string_pretty(value)?.lines() {
        println!("      {line}");
    }
    Ok(())
}
