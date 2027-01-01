//! CLI argument translation only; the Control Pipe owns all lifecycle behavior.
use std::io;

use atelier_kernel::frontend::control::client;
use atelier_kernel::supervisor::config::{
    default_auto_restart, default_max_restarts, default_restart_delay_ms, default_windows_job,
};
use serde_json::{Value, json};

use crate::discovery_cli;

const TOKEN_ENV: &str = "ATELIER_CONTROL_TOKEN";

struct Command {
    op: &'static str,
    operands: &'static str,
    summary: &'static str,
    detail: &'static str,
}

const COMMANDS: &[Command] = &[
    Command {
        op: "hello",
        operands: "",
        summary: "Identify and authenticate to the kernel.",
        detail: "Returns protocol, kernel_version, pid, started_at and uptime_ms.",
    },
    Command {
        op: "ping",
        operands: "",
        summary: "Check control-channel liveness.",
        detail: "Returns pong and uptime_ms. This is not a business health check.",
    },
    Command {
        op: "attach",
        operands: " [--spec <FILE>] [--domain-id <ID>] [--command <PROGRAM>] [PROCESS OPTIONS]",
        summary: "Start a domain from explicit parameters or a JSON process spec.",
        detail: "Use --spec <FILE> or supply --domain-id and --command directly.\nExplicit CLI fields override the matching JSON fields; other fields use the JSON or existing defaults.\nThe file is an optional, one-time submission input, not a persistent runtime configuration.\nUse absolute entry paths. The kernel sets the domain C4 working directory. Returns\ndomain, pid and operation_id after process attachment. Assembly is pending\nuntil registration, startup and SQLite commit. After commit the instance database owns the spec;\nrestart and update without a spec do not read the original file. Use update to replace a running domain.\nFailures can include diagnostics. Use operation_id with kernel.logger QueryLogs.",
    },
    Command {
        op: "detach",
        operands: " <DOMAIN>",
        summary: "Stop and unload a managed domain.",
        detail: "Stops and reaps the domain, releases managed ports and removes the saved spec. Does not\ndelete business data. Returns domain, was_running and operation_id. Failures can include diagnostics.",
    },
    Command {
        op: "update",
        operands: " <DOMAIN> [--spec <FILE>] [--timeout-ms <MS>]",
        summary: "Roll a managed domain to a new process generation.",
        detail: "--spec <FILE> replaces the saved process spec; omit it to reuse the saved spec. Use absolute paths in the spec.\n--timeout-ms <MS> sets the candidate readiness deadline (default: 5000).\nThe old generation serves until the candidate registers and reports startup\ncomplete. Startup error, exit or timeout retains the old generation. Public\nport bindings cannot change. Success waits for durable assembly. A domain with\nno managed process returns status started after readiness and commit. Success includes domain, status, new_pid, old_pid,\ninstance_id and operation_id. Failures can include diagnostics.",
    },
    Command {
        op: "list",
        operands: "",
        summary: "List managed domains.",
        detail: "Returns domains with domain_id, pid, status and restarts.",
    },
    Command {
        op: "snapshot",
        operands: " [DOMAIN]",
        summary: "Read the runtime snapshot.",
        detail: "Returns managed domains and their routes, active routes, uptime_ms and\nobserver emitted/dropped counts (not business task counts).\nSupply DOMAIN to read that domain and its current process operation_id.",
    },
    Command {
        op: "handlers",
        operands: " [FILTERS] [--scope business|builtin|all] [--include-inactive]",
        summary: "Discover handler contracts through the local control pipe.",
        detail: discovery_cli::DEFAULTS,
    },
];

pub fn is_help(arg: &str) -> bool {
    matches!(arg, "--help" | "-h" | "-help")
}

pub fn run(args: &[String]) -> Result<bool, Box<dyn std::error::Error>> {
    let Some(op) = args.first().filter(|arg| !is_help(arg)) else {
        print_help(None);
        return Ok(true);
    };
    let cmd = COMMANDS.iter().find(|cmd| cmd.op == op).ok_or_else(|| {
        invalid(format!(
            "unknown control operation {op:?}; see 'atelier-kernel control --help'"
        ))
    })?;
    let mut request = json!({"op": cmd.op});
    let (mut pipe, mut domain, mut spec, mut timeout) = (None, None, None, None);
    let mut attach_fields = serde_json::Map::new();
    let mut discovery = discovery_cli::Output::default();
    let mut args = args[1..].iter();
    while let Some(arg) = args.next() {
        // Match flags at argument boundaries only, not a consumed flag value.
        if is_help(arg) {
            print_help(Some(cmd));
            return Ok(true);
        }
        match arg.as_str() {
            "--pipe" if pipe.is_none() => pipe = Some(value(&mut args, arg)?),
            "--spec" if matches!(cmd.op, "attach" | "update") && spec.is_none() => {
                spec = Some(value(&mut args, arg)?);
            }
            "--timeout-ms" if cmd.op == "update" && timeout.is_none() => {
                timeout = Some(value(&mut args, arg)?);
            }
            _ if cmd.op == "attach" && attach_option(arg, &mut args, &mut attach_fields)? => {}
            _ if cmd.op == "handlers"
                && discovery.option(arg, &mut args, &mut request, false)? => {}
            _ if matches!(cmd.op, "detach" | "update" | "snapshot")
                && domain.is_none()
                && !arg.starts_with('-') =>
            {
                domain = Some(arg);
            }
            _ => {
                return Err(invalid(format!(
                    "unexpected argument {arg:?}; see '{} --help'",
                    format_args!("atelier-kernel control {}", cmd.op)
                ))
                .into());
            }
        }
    }
    let pipe = pipe.ok_or_else(|| invalid("--pipe <NAME> is required"))?;
    if matches!(cmd.op, "detach" | "update") {
        request["domain"] = json!(domain.ok_or_else(|| invalid("<DOMAIN> is required"))?);
    }
    if cmd.op == "snapshot" {
        if let Some(domain) = domain {
            request["domain"] = json!(domain);
        }
    }
    let mut submitted_spec = if let Some(file) = spec {
        let contents = std::fs::read(file)?;
        let value: Value = serde_json::from_slice(&contents)?;
        if !value.is_object() {
            return Err(invalid("--spec must contain a JSON object").into());
        }
        Some(value)
    } else {
        None
    };
    if cmd.op == "attach" {
        submitted_spec = Some(merge_attach_spec(submitted_spec, attach_fields)?);
    }
    if let Some(value) = submitted_spec {
        request["spec"] = value;
    }
    if let Some(timeout) = timeout {
        request["timeout_ms"] = json!(timeout.parse::<u64>()?);
    }
    let token = match std::env::var(TOKEN_ENV) {
        Ok(token) => Some(token),
        Err(std::env::VarError::NotPresent) => None,
        Err(err) => return Err(err.into()),
    };
    if cmd.op == "handlers" {
        discovery.set_default_view(&mut request);
        let reply = client::request(pipe, token.as_deref(), request)?;
        return Ok(discovery.print(reply)?);
    }
    let reply = client::request(pipe, token.as_deref(), request)?;
    println!("{}", serde_json::to_string(&reply)?);
    Ok(reply["ok"] == true)
}

// Translate process options into existing spec fields; the control server still
// validates every field and owns all lifecycle and persistence semantics.
fn attach_option(
    flag: &str,
    args: &mut std::slice::Iter<'_, String>,
    fields: &mut serde_json::Map<String, Value>,
) -> io::Result<bool> {
    let scalar = match flag {
        "--domain-id" => Some(("domain_id", json!(value(args, flag)?))),
        "--command" => Some(("command", json!(value(args, flag)?))),
        "--windows-job" | "--auto-restart" => {
            let field = if flag == "--windows-job" {
                "windows_job"
            } else {
                "auto_restart"
            };
            let enabled = value(args, flag)?
                .parse::<bool>()
                .map_err(|_| invalid(format!("{flag} requires true or false")))?;
            Some((field, json!(enabled)))
        }
        "--max-restarts" => {
            let raw = value(args, flag)?;
            let limit =
                if raw == "null" {
                    None
                } else {
                    Some(raw.parse::<u32>().map_err(|_| {
                        invalid("--max-restarts requires an unsigned integer or null")
                    })?)
                };
            Some(("max_restarts", json!(limit)))
        }
        "--restart-delay-ms" => {
            let delay = value(args, flag)?
                .parse::<u64>()
                .map_err(|_| invalid("--restart-delay-ms requires an unsigned integer"))?;
            Some(("restart_delay_ms", json!(delay)))
        }
        "--arg" => {
            // A process argument may itself be a flag (e.g. -u or --help).
            let arg = args
                .next()
                .ok_or_else(|| invalid("--arg requires a value"))?;
            fields
                .entry("args")
                .or_insert_with(|| json!([]))
                .as_array_mut()
                .expect("CLI args array")
                .push(json!(arg));
            None
        }
        "--env" => {
            let raw = value(args, flag)?;
            let (key, val) = raw
                .split_once('=')
                .ok_or_else(|| invalid("--env requires NAME=VALUE"))?;
            let env = fields
                .entry("env")
                .or_insert_with(|| json!({}))
                .as_object_mut()
                .expect("CLI env object");
            if env.insert(key.into(), json!(val)).is_some() {
                return Err(invalid("duplicate --env name"));
            }
            None
        }
        "--port" => {
            let raw = value(args, flag)?;
            let (name, listen) = raw
                .split_once('=')
                .ok_or_else(|| invalid("--port requires NAME=IP:PORT"))?;
            fields
                .entry("ports")
                .or_insert_with(|| json!([]))
                .as_array_mut()
                .expect("CLI ports array")
                .push(json!({"name": name, "listen": listen}));
            None
        }
        _ => return Ok(false),
    };
    if let Some((key, val)) = scalar {
        if fields.insert(key.into(), val).is_some() {
            return Err(invalid(format!("duplicate {flag}")));
        }
    }
    Ok(true)
}

fn merge_attach_spec(
    file: Option<Value>,
    fields: serde_json::Map<String, Value>,
) -> io::Result<Value> {
    let from_file = file.is_some();
    let mut spec = file.unwrap_or_else(|| json!({}));
    let object = spec
        .as_object_mut()
        .ok_or_else(|| invalid("--spec must contain a JSON object"))?;
    object.extend(fields);
    if !from_file && (!object.contains_key("domain_id") || !object.contains_key("command")) {
        return Err(invalid(
            "attach requires domain_id and command from --spec or --domain-id and --command",
        ));
    }
    Ok(spec)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_attach_options_merge_only_explicit_fields() {
        let argv: Vec<String> = [
            "--domain-id",
            "worker",
            "--command",
            "python3",
            "--arg",
            "-u",
            "--arg",
            "--help",
            "--arg",
            "",
            "--env",
            "KEY=A=B",
            "--port",
            "http=127.0.0.1:8080",
            "--windows-job",
            "false",
            "--auto-restart",
            "false",
            "--max-restarts",
            "null",
            "--restart-delay-ms",
            "0",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let mut fields = serde_json::Map::new();
        let mut args = argv.iter();
        while let Some(flag) = args.next() {
            assert!(attach_option(flag, &mut args, &mut fields).unwrap());
        }
        let direct = merge_attach_spec(None, fields.clone()).unwrap();
        let spec: atelier_kernel::DomainProcessSpec =
            serde_json::from_value(direct.clone()).unwrap();
        assert_eq!(spec.domain_id, "worker");
        assert_eq!(spec.command, "python3");
        assert_eq!(spec.args, ["-u", "--help", ""]);
        assert_eq!(spec.env["KEY"], "A=B");
        assert_eq!(spec.ports[0].listen, "127.0.0.1:8080".parse().unwrap());
        assert!(!spec.windows_job && !spec.auto_restart);
        assert_eq!(spec.max_restarts, None);
        assert_eq!(spec.restart_delay_ms, 0);
        let mixed = merge_attach_spec(Some(json!({"domain_id":"old","command":"old","args":["old"], "env":{"OLD":"1"},"ports":[],"unknown":true})), fields).unwrap();
        assert_eq!(mixed["args"], direct["args"]);
        assert_eq!(mixed["env"], direct["env"]);
        assert_eq!(mixed["ports"], direct["ports"]);
        // Unknown fields are still forwarded for the authoritative server to reject.
        assert_eq!(mixed["unknown"], true);
        let partial = serde_json::Map::from_iter([("command".into(), json!("python3"))]);
        let retained = merge_attach_spec(
            Some(json!({"domain_id":"worker","command":"old","auto_restart":false})),
            partial,
        )
        .unwrap();
        assert_eq!(
            retained,
            json!({"domain_id":"worker","command":"python3","auto_restart":false})
        );
        assert!(merge_attach_spec(None, serde_json::Map::new()).is_err());
        // Preserve invalid file-only specs for the existing server diagnostic.
        assert_eq!(
            merge_attach_spec(Some(json!({})), serde_json::Map::new()).unwrap(),
            json!({})
        );
    }
}

pub(crate) fn value<'a>(
    args: &mut std::slice::Iter<'a, String>,
    flag: &str,
) -> io::Result<&'a String> {
    args.next()
        .filter(|arg| !arg.starts_with('-'))
        .ok_or_else(|| invalid(format!("{flag} requires a value")))
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

fn print_spec_help() {
    let windows_job = default_windows_job();
    let auto_restart = default_auto_restart();
    let max_restarts = default_max_restarts().map_or_else(|| "null".into(), |max| max.to_string());
    let restart_delay_ms = default_restart_delay_ms();
    println!(
        r#"
Process spec (--spec <FILE>)
Save this single JSON object as worker.json:

{{
  "domain_id": "worker",
  "command": "python3",
  "args": ["-u", "worker.py"]
}}

Required:
  domain_id         Nonempty ASCII letters, digits, or underscores. For update,
                    use the target domain's ID.
  command           Nonempty executable name or path. On Windows, python3
                    is mapped to python; the interpreter must be installed.

Optional:
  args              Array of strings, default [].
  env               String-to-string overrides, default {{}}. Kernel-managed
                    ATELIER_IPC_*, ATELIER_PORT_BINDINGS and ATELIER_MANAGED_READY
                    are reserved (case-insensitive).
  working directory Fixed by kernel to the domain C4 root. Use absolute entry paths.
  ports             Array of public TCP bindings, default []. For example:
                    [{{"name":"http","listen":"127.0.0.1:8080"}}]
                    Names must be nonempty and unique; use a numeric IP address
                    and a nonzero port.
  windows_job       Use a Windows Job Object (default: {windows_job}). Set false for
                    best-effort process tree cleanup on stop. Ignored on Unix.
  auto_restart      Restart on unexpected exit (default: {auto_restart}).
  max_restarts      Consecutive restart limit (default: {max_restarts}; null
                    means no limit).
  restart_delay_ms  Delay before restart in milliseconds (default: {restart_delay_ms}).

Unknown fields are rejected."#
    );
}

fn print_help(command: Option<&Command>) {
    if let Some(cmd) = command {
        println!(
            "{}\n\nUsage: atelier-kernel control {}{} --pipe <NAME>\n\n{}",
            cmd.summary, cmd.op, cmd.operands, cmd.detail
        );
        if matches!(cmd.op, "attach" | "update") {
            print_spec_help();
        }
        if cmd.op == "attach" {
            println!(
                "\nDirect process options (repeat --arg, --env and --port as needed):\n  --domain-id <ID>             Domain identity\n  --command <PROGRAM>          Executable name or path\n  --arg <VALUE>                One process argument, including flags\n  --env <NAME=VALUE>           One environment override\n  --port <NAME=IP:PORT>        One managed port\n  --windows-job <true|false>   Windows process-tree management\n  --auto-restart <true|false>  Unexpected exit restart policy\n  --max-restarts <N|null>      Restart limit\n  --restart-delay-ms <MS>      Restart delay\nIf any repeated group is supplied, its complete CLI collection replaces that JSON field.\nExample (no file): atelier-kernel control attach --domain-id worker --command python3 --arg -u --arg /absolute/worker.py --pipe atelier-control-dev"
            );
        }
        if cmd.op == "handlers" {
            println!(
                "\nDiscovery options  {}\nLegacy JSON  --view full --json --scope business",
                discovery_cli::OPTIONS
            );
            println!(
                "Runtime guarantees and responsibilities: {}",
                discovery_cli::TRUST_HELP
            );
        }
        let example = match cmd.op {
            "attach" => " --spec ./worker.json",
            "detach" | "update" => " worker",
            _ => "",
        };
        println!(
            "\nExample: atelier-kernel control {}{} --pipe atelier-control-dev",
            cmd.op, example
        );
    } else {
        println!(
            "Send a command to the local kernel Control Pipe.\n\n\
            Usage: atelier-kernel control <OP> [ARGS] --pipe <NAME>\n\nOperations:"
        );
        for cmd in COMMANDS {
            println!("  {:<10} {}", cmd.op, cmd.summary);
        }
        println!("\nRun 'atelier-kernel control <OP> --help' for operation-specific help.");
    }
    println!(
        "\nOptions:\n\
        \x20 --pipe <NAME>  Bare local pipe name; the kernel must have started with --control-pipe.\n\
        \x20 -h, --help    Print this help without connecting.\n\n\
        Authentication: set {TOKEN_ENV} if the kernel was started with a control token.\n\
        The CLI performs hello before the operation on the same connection."
    );
    println!(
        r#"
Set the token for the current shell (replace the placeholder):
  Windows PowerShell: $env:ATELIER_CONTROL_TOKEN = '<your-control-token>'
  Linux shell:        export ATELIER_CONTROL_TOKEN='<your-control-token>'

JSON replies (all operations except successful handlers text output):
  Success (list with no managed domains):
    {{"id":2,"ok":true,"data":{{"domains":[]}}}}
  Failure (hello rejected the token; the operation was not sent):
    {{"id":1,"ok":false,"error":"unauthorized","message":"control token mismatch"}}

Check ok, not id: true means success (exit 0); false means a kernel error
(nonzero exit; read error and message). A local failure can also exit nonzero
without a JSON reply; check stderr in that case."#
    );
}
