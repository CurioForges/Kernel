//! CLI argument translation only; the Control Pipe owns all lifecycle behavior.
use std::io::{self, Read};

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
        operands: " --spec <FILE>",
        summary: "Start a domain from a JSON process spec.",
        detail: "--spec <FILE> is one domain object (domain_id, command, optional args, env,\nworking_dir, ports and restart policy), not an entire boot configuration.\nUse absolute paths for working_dir and file arguments in the spec. Returns\ndomain, pid and operation_id after process attachment. Readiness follows\nasynchronously. Use update to replace a running domain. Failures can include\ndiagnostics. Use operation_id to find evidence in control snapshot <DOMAIN>.",
    },
    Command {
        op: "detach",
        operands: " <DOMAIN>",
        summary: "Stop and unload a managed domain.",
        detail: "Removes the runtime spec and routes and releases managed ports. Does not\ndelete business data. Returns domain and was_running; failures can include diagnostics.",
    },
    Command {
        op: "update",
        operands: " <DOMAIN> [--spec <FILE>] [--timeout-ms <MS>]",
        summary: "Roll a managed domain to a new process generation.",
        detail: "--spec <FILE> replaces the saved process spec; omit it to reuse the current\nspec for a dynamically attached domain. Use absolute paths in the spec.\n--timeout-ms <MS> sets the candidate readiness deadline (default: 5000).\nThe old generation serves until the candidate registers and reports startup\ncomplete. Startup error, exit or timeout retains the old generation. Public\nport bindings cannot change. With no managed process, update attaches a process\nand returns status started. Success includes domain, status, new_pid, old_pid,\ninstance_id and operation_id. Failures can include diagnostics.",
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
        detail: "Returns managed domains and their routes, active routes, uptime_ms and\nobserver emitted/dropped counts (not business task counts).\nSupply DOMAIN to read that domain and its recent lifecycle diagnostics.",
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
    if cmd.op == "attach" && spec.is_none() {
        return Err(invalid("attach requires --spec <FILE>").into());
    }
    if let Some(file) = spec {
        // The wire limit is 4 MiB; whitespace in a formatted spec need not be sent.
        const MAX_SPEC: u64 = 4 * 1024 * 1024;
        let mut contents = Vec::new();
        std::fs::File::open(file)?
            .take(MAX_SPEC + 1)
            .read_to_end(&mut contents)?;
        if contents.len() as u64 > MAX_SPEC {
            return Err(invalid("spec file exceeds 4 MiB").into());
        }
        let value: Value = serde_json::from_slice(&contents)?;
        if !value.is_object() {
            return Err(invalid("--spec must contain a JSON object").into());
        }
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

pub(crate) fn value<'a>(args: &mut std::slice::Iter<'a, String>, flag: &str) -> io::Result<&'a String> {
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
Save this single JSON object as worker.json (not a boot config):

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
  working_dir       Existing directory or null (default: kernel's working
                    directory). Set the absolute directory of worker.py if
                    the script is not in the kernel's working directory.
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
        if cmd.op == "handlers" {
            println!("\nDiscovery options  {}\nLegacy JSON  --view full --json --scope business", discovery_cli::OPTIONS);
            println!("Runtime guarantees and responsibilities: {}", discovery_cli::TRUST_HELP);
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
