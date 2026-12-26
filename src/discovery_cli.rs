//! Argument and output formatting for the existing discovery commands.
use std::io;

use atelier_kernel::handler_discovery::{error_message, query_builtin_handlers};
use serde_json::{Value, json};

pub const OPTIONS: &str = "[--domain DOMAIN] [--target DOMAIN.HANDLER] [--handler HANDLER] \
[--message-type TYPE] [--view directory|full] [--json]";
pub const DEFAULTS: &str = "Defaults to a text directory, or full text with --target. \
Use --view to select the level of detail and --json for a JSON envelope.";
pub const TRUST_HELP: &str = "atelier-kernel handlers --runtime-trust [--json]";
const TRUST_CONTRACT: &str = include_str!("../docs/current/protocol/runtime-trust.json");

#[derive(Default)]
pub struct Output {
    json: bool,
    message_type: Option<String>,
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
        let value = super::control_cli::value(args, flag)?;
        if field == "message_type" {
            self.message_type = (!value.is_empty()).then(|| value.clone());
        }
        params[field] = json!(value);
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

    pub fn print(&self, mut reply: Value) -> Result<bool, serde_json::Error> {
        let ok = reply["ok"] == true;
        if let Some(kind) = self.message_type.as_deref().filter(|_| ok) {
            for handler in reply["data"]["handlers"].as_array_mut().unwrap() {
                for field in ["message_types", "streaming_message_types", "session_message_types"] {
                    if let Some(values) = handler.get_mut(field).and_then(Value::as_array_mut) {
                        values.retain(|name| name == kind);
                    }
                }
                if let Some(messages) = handler
                    .get_mut("contract")
                    .and_then(|contract| contract["messages"].as_array_mut())
                {
                    // Native frames and caller-defined operations describe target capabilities.
                    messages.retain(|message| {
                        message["message_type"]
                            .as_str()
                            .is_none_or(|name| name == kind)
                    });
                }
            }
        }
        if self.json || !ok {
            println!("{}", serde_json::to_string(&reply)?);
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
    if args.as_slice().first().is_some_and(|arg| arg == "--runtime-trust") {
        return print_runtime_trust(&args.as_slice()[1..]);
    }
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
    Ok(output.print(reply)?)
}

fn print_help() {
    println!(
        "Usage: atelier-kernel handlers --builtin {OPTIONS}\n\n\
        Read compiled-in domain protocols offline, without a kernel instance or token.\n\
        {DEFAULTS}\n\nExample: atelier-kernel handlers --builtin --target kernel.storage --json\n\n\
        Runtime guarantees and responsibilities: {TRUST_HELP}"
    );
}

fn print_runtime_trust(args: &[String]) -> Result<bool, Box<dyn std::error::Error>> {
    let json_output = match args {
        [] => false,
        [arg] if arg == "--json" => true,
        [arg] if super::control_cli::is_help(arg) => {
            println!("Usage: {TRUST_HELP}\n\nShow the installed binary's Runtime Trust Contract offline.");
            return Ok(true);
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("expected '{TRUST_HELP}'"),
            ).into());
        }
    };
    let mut contract: Value = serde_json::from_str(TRUST_CONTRACT)?;
    let version = env!("CARGO_PKG_VERSION");
    if json_output {
        contract["kernel_version"] = json!(version);
        println!("{}", serde_json::to_string(&json!({"id":null,"ok":true,"data":contract}))?);
    } else {
        println!("{} (kernel {version})", contract["title"].as_str().unwrap());
        for key in ["guarantees", "preconditions", "caller_responsibilities", "authoritative_results",
                    "failure_semantics", "diagnostic_path"] {
            let section = &contract[key];
            println!("\n{}", section["title"].as_str().unwrap());
            for item in section["items"].as_array().unwrap() {
                println!("  - {}", item.as_str().unwrap());
            }
        }
    }
    Ok(true)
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
            if let Some(frames) = handler["frame_types"].as_array() {
                let frames: Vec<_> = frames.iter().filter_map(Value::as_str).collect();
                println!("  Frame types {}", frames.join(", "));
            }
            for (key, label) in [
                ("streaming_message_types", "Streaming message types"),
                ("session_message_types", "Session message types"),
            ] {
                if let Some(types) = handler[key].as_array() {
                    let types: Vec<_> = types.iter().filter_map(Value::as_str).collect();
                    if !types.is_empty() {
                        println!("  {label} {}", types.join(", "));
                    }
                }
            }
            if handler["caller_defined_message_types"] == true {
                println!("  Caller-defined message types");
            }
            if handler["accepts_other_message_types"] == true {
                println!("  Dispatcher fallback for other message types");
            }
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
                    ("chunk_schema", "Stream increment"),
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
                    if !builtin && message["interaction_mode"] != "session" {
                        print_invocation(
                            handler["target"].as_str().unwrap(), name, example,
                            message["result_mode"] == "stream",
                        )?;
                    }
                }
                for (name, value) in message.as_object().unwrap() {
                    if !matches!(
                        name.as_str(),
                        "message_type"
                            | "frame_type"
                            | "purpose"
                            | "params_schema"
                            | "data_schema"
                            | "chunk_schema"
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

fn print_invocation(
    target: &str,
    message_type: &str,
    example: &Value,
    streaming: bool,
) -> Result<(), serde_json::Error> {
    let envelope = serde_json::to_string(&json!({
        "message_type": message_type,
        "params": example["params"],
        "data": example["data"],
    }))?;
    let posix = |value: &str| format!("'{}'", value.replace('\'', "'\"'\"'"));
    let powershell = |value: &str| {
        let mut quoted = String::new();
        for c in value.chars() {
            if matches!(c, '\'' | '\u{2018}'..='\u{201b}') {
                quoted.push(c);
            }
            quoted.push(c);
        }
        format!("'{quoted}'")
    };
    println!("    CLI request envelope");
    println!("      {envelope}");
    println!(
        "    Replace KERNEL_DB with the running instance's ledger path, or use --config with its boot config."
    );
    let mode = if streaming { " --stream" } else { "" };
    println!("    POSIX shell");
    println!(
        "      atelier-kernel call {} {} --envelope{mode} --db 'KERNEL_DB'",
        posix(target),
        posix(&envelope)
    );
    println!("    PowerShell 7.3+ (Standard or Windows native argument passing)");
    println!(
        "      atelier-kernel call {} {} --envelope{mode} --db 'KERNEL_DB'",
        powershell(target),
        powershell(&envelope)
    );
    Ok(())
}

fn print_schema(label: &str, schema: &Value) -> Result<(), serde_json::Error> {
    if let Some(lines) = simple_object_lines(schema) {
        println!("    {label}  object");
        for line in lines {
            println!("      {line}");
        }
    } else if let Some(summary) = simple_value(schema) {
        println!("    {label}  {summary}");
    } else {
        print_json(&format!("    {label} schema"), schema)?;
    }
    Ok(())
}

// Render only the keywords represented below. Everything else is shown as JSON.
fn simple_object_lines(schema: &Value) -> Option<Vec<String>> {
    let fields = schema["properties"].as_object()?;
    let keywords = schema.as_object()?;
    if schema["type"] != "object"
        || keywords.keys().any(|key| {
            !matches!(
                key.as_str(),
                "type"
                    | "properties"
                    | "required"
                    | "additionalProperties"
                    | "minProperties"
                    | "maxProperties"
                    | "title"
                    | "description"
            )
        })
        || schema
            .get("additionalProperties")
            .is_some_and(|value| !value.is_boolean())
    {
        return None;
    }

    let required = schema["required"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if required
        .iter()
        .any(|key| !fields.contains_key(key.as_str().unwrap()))
    {
        return None;
    }
    let mut lines = Vec::new();
    for (key, value) in keywords {
        if !matches!(key.as_str(), "type" | "properties" | "required") {
            lines.push(format!("{key}={value}"));
        }
    }
    for (name, schema) in fields {
        let presence = if required.iter().any(|value| value == name) {
            "required"
        } else {
            "optional"
        };
        lines.push(format!(
            "{} [{presence}]  {}",
            json!(name),
            simple_value(schema)?
        ));
    }
    Some(lines)
}

fn simple_value(schema: &Value) -> Option<String> {
    if let Some(accepts) = schema.as_bool() {
        return Some(
            if accepts {
                "any JSON value"
            } else {
                "no JSON value"
            }
            .into(),
        );
    }

    let terms = schema
        .as_object()?
        .iter()
        .map(|(key, value)| match key.as_str() {
            "type" => Some(match value.as_str() {
                Some(name) => name.to_owned(),
                None => format!("type={value}"),
            }),
            "const" | "enum" | "title" | "description" | "default" | "format" | "minimum"
            | "maximum" | "exclusiveMinimum" | "exclusiveMaximum" | "multipleOf" | "minLength"
            | "maxLength" | "pattern" | "minItems" | "maxItems" | "uniqueItems" => {
                Some(format!("{key}={value}"))
            }
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    Some(if terms.is_empty() {
        "any JSON value".into()
    } else {
        terms.join(", ")
    })
}

fn print_json(label: &str, value: &Value) -> Result<(), serde_json::Error> {
    println!("{label}");
    for line in serde_json::to_string_pretty(value)?.lines() {
        println!("      {line}");
    }
    Ok(())
}
