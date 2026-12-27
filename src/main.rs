use std::fs;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};
use serde_json::json;

mod discovery_cli;
mod control_cli;
mod shutdown;
mod sdk_cli;

use atelier_kernel::core::protocol::{now_secs_f64, parse_target_address};
use atelier_kernel::frontend::invocation::{self, InvocationHost};
use atelier_kernel::services::logs::logging::LogQuery;
use atelier_kernel::{
    AtelierKernel, ContractStatus, DomainStatus, DomainStorageEngine, InteractiveFrontendDomain,
    KernelToDomainFrame, check_constitution_with_db,
};

const DEFAULT_DATABASE: &str = "./data/atelier_kernel.db";
const DEFAULT_ROOT: &str = "./data";

const SAMPLE_PY_DOMAIN: &str = r#"#!/usr/bin/env python3
import asyncio

from atelier_sdk import AtelierDomain

domain = AtelierDomain("sample_py")


@domain.handler("ping", {
    "purpose": "Record a health probe and echo its payload",
    "version": 1,
    "messages": [{
        "message_type": "ping",
        "params_schema": {"const": {}},
        "data_schema": {"type": "object"},
        "result_schema": {"type": "object", "required": ["pong", "from", "received"],
                          "properties": {"pong": {"const": True}, "from": {"const": "sample_py"},
                                         "received": {"type": "object"}}},
        "example": {"params": {}, "data": {}, "result": {"pong": True, "from": "sample_py", "received": {}}},
    }],
})
async def on_ping(msg):
    domain.logger.info("Received ping", source=msg.source_domain)
    await domain.storage_insert("last_ping", "health", msg.data)
    return {"pong": True, "from": "sample_py", "received": msg.data}


if __name__ == "__main__":
    asyncio.run(domain.run_async())
"#;

fn init_variant_skeleton(target_dir: &str) -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(target_dir);
    let domains_dir = root.join("domains");
    fs::create_dir_all(&domains_dir)?;

    let spec_path = root.join("sample_py.json");
    if !spec_path.exists() {
        let spec = json!({
            "domain_id": "sample_py",
            "command": "python3",
            "args": ["-u", "domains/sample_domain.py"],
            "working_dir": dunce::canonicalize(root)?,
        });
        fs::write(&spec_path, serde_json::to_vec_pretty(&spec)?)?;
    }

    let sample_py_path = domains_dir.join("sample_domain.py");
    if !sample_py_path.exists() {
        fs::write(&sample_py_path, SAMPLE_PY_DOMAIN)?;
    }

    println!(
        "Initialized Atelier Kernel variant skeleton at: {}",
        root.display()
    );
    println!("  - Spec:    {}", spec_path.display());
    println!("  - Domain:  {}", sample_py_path.display());
    println!("Start a kernel with a control pipe, then use control attach --spec {}", spec_path.display());
    Ok(())
}

/// Boots a variant and waits for registration. Dispatches only an explicitly selected probe.
fn run_variant_smoke_test(
    db_path: &str,
    project_root: &str,
    probe: Option<(&str, &str, &str)>,
) -> Result<(), Box<dyn std::error::Error>> {
    println!("[SmokeTest] Restoring domain assembly from {}", db_path);
    let kernel = AtelierKernel::open_cli_host(db_path, project_root)?;
    kernel.restore_domains()?;
    let specs = kernel.supervisor().list_specs();
    if specs.is_empty() {
        return Err("No domains registered in the selected instance".into());
    }

    let domains: Vec<_> = specs.iter().map(|spec| spec.domain_id.as_str()).collect();
    let active_routes = wait_for_demo_routes(&kernel, &domains)?;
    println!(
        "[SmokeTest] All configured domains Active! Registered routes: {:?}",
        active_routes
    );

    if let Some((target, message_type, expected_log)) = probe {
        run_smoke_probe(&kernel, target, message_type, expected_log)?;
    }

    let checks = if probe.is_some() {
        "registration + 4-stage messaging + hub_logs verified"
    } else {
        "registration verified"
    };
    println!("[SmokeTest] Variant smoke test PASSED ({checks})!");
    Ok(())
}

fn wait_for_demo_routes(
    kernel: &AtelierKernel,
    domains: &[&str],
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let routes = kernel.router().active_routes();
        if domains.iter().all(|domain| {
            kernel.router().domain_status(domain) == Some(DomainStatus::Active)
                && routes.iter().any(|r| r.split_once('.').is_some_and(|(owner, _)| owner == *domain))
        }) {
            return Ok(routes);
        }
        if Instant::now() >= deadline {
            return Err(format!("Timed out waiting for {domains:?} to become ready. Current routes: {routes:?}").into());
        }
        thread::sleep(Duration::from_millis(40));
    }
}

fn run_smoke_probe(
    kernel: &AtelierKernel,
    target: &str,
    message_type: &str,
    expected_log: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let (domain, _) =
        parse_target_address(target).ok_or("--smoke-probe requires a <domain.handler> target")?;
    let handler = kernel
        .router()
        .available_handlers(Some(domain), Some(target), None, false)
        .into_iter()
        .next()
        .ok_or_else(|| format!("Smoke probe route is not registered: '{target}'"))?;
    let message = handler.contract["messages"]
        .as_array()
        .expect("registered handler contract has a message list")
        .iter()
        .find(|message| message["message_type"] == message_type)
        .ok_or_else(|| {
            format!("Smoke probe '{target}' does not declare message type '{message_type}'")
        })?;
    let probe = kernel.attach_domain("smoke_verifier");
    let dispatched_at = now_secs_f64();
    let id = probe.send_one(
        vec![handler.target],
        message_type,
        message["example"]["params"].clone(),
        message["example"]["data"].clone(),
    );
    println!("[SmokeTest] Sent selected probe to '{target}': {id}");

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut stages = Vec::new();
    loop {
        let frame = probe
            .recv_frame_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|err| {
                format!("Waiting for receipts from '{target}': {err}. Seen stages: {stages:?}")
            })?;
        if let KernelToDomainFrame::Receipt(receipt) = frame
            && receipt.message_id == id
        {
            if receipt.logical_id.is_empty() || receipt.logical_id == receipt.message_id {
                return Err("Receipt must carry distinct logical_id and message_id".into());
            }
            stages.push(receipt.status);
            if receipt.status.is_terminal() {
                if receipt.status != ContractStatus::Completed {
                    return Err(format!(
                        "Probe failed for '{target}' with status {:?}: {:?}",
                        receipt.status, receipt.data
                    )
                    .into());
                }
                break;
            }
        }
    }
    if stages
        != [
            ContractStatus::Sent,
            ContractStatus::Received,
            ContractStatus::Started,
            ContractStatus::Completed,
        ]
    {
        return Err(format!("Unexpected receipt stages for '{target}': {stages:?}").into());
    }
    println!("[SmokeTest] '{target}' completed all 4 receipt stages");

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let logs = kernel.logger().query_logs_page(&LogQuery {
            since_ts: Some(dispatched_at),
            source_domain: Some(domain),
            keyword: Some(expected_log),
            ..LogQuery::default()
        })?;
        if logs.logs.iter().any(|log| log.message == expected_log) {
            println!("[SmokeTest] Verified hub_logs persistence for '{domain}'");
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "No persisted log matching {expected_log:?} from '{domain}' since probe dispatch"
            )
            .into());
        }
        thread::sleep(Duration::from_millis(25));
    }
}

fn print_help() {
    println!(
        "Atelier Kernel v{} — Single-Machine Multi-Domain Microkernel Runtime",
        env!("CARGO_PKG_VERSION")
    );
    println!();
    println!("USAGE:");
    println!("  atelier-kernel [OPTIONS]");
    println!("  atelier-kernel control <OP> [ARGS] --pipe <NAME>");
    println!("  atelier-kernel sdk --help");
    println!("  atelier-kernel handlers --builtin {}", discovery_cli::OPTIONS);
    println!("  {}", discovery_cli::TRUST_HELP);
    println!("  atelier-kernel call <domain>.<handler> '<JSON>' [--db <path>] [--envelope]");
    println!("  atelier-kernel <domain>.<handler> '<JSON>' [--db <path>] [--envelope]");
    println!();
    println!("Run control --help, call --help or handlers --help for command-specific help.");
    println!();
    println!("OPTIONS:");
    println!(
        "  --rebuild-storage-indexes  Backfill domain storage and build missing indexes, then exit"
    );
    println!(
        "  --control-pipe <name>  Enable the local control pipe for lifecycle operations"
    );
    println!("  --control-token <token>  Handshake token compared by the `hello` control op");
    println!("  --db <path>       Instance database (default: ./data/atelier_kernel.db; required with --control-pipe)");
    println!("  --root <path>     Instance file root (default: ./data; required with --control-pipe)");
    println!("  --envelope        Send explicit message_type, params and data in a CLI call");
    println!("  --smoke-test      Restore an instance, verify domain readiness, and exit");
    println!("  --smoke-probe <domain.handler> <message-type> <expected-log>");
    println!(
        "                    With --smoke-test, invoke the selected example and verify receipts and the exact expected log"
    );
    println!("  --cli             Run interactive CLI REPL frontend domain");
    println!("  --auto, -a        Run automated 7-stage kernel verification suite and exit");
    println!(
        "  --check [path]    Check domain sources or a process spec; add --db to inspect an existing database"
    );
    println!("  --init <dir>      Generate a sample domain and its process spec");
    println!("  --version, -v     Print version information");
    println!("  --help, -h        Print this help message");
}

/// 取 `--flag value` 形式的参数值。
fn flag_value(args: &[String], name: &str) -> Option<String> {
    args.windows(2)
        .find(|window| window[0] == name)
        .map(|window| window[1].clone())
}

/// 相对路径一律解析到内核自己的 cwd：控制通道模式下 `--db` / `--root` 由启动器传入，
/// 写相对路径会随 cwd 漂移，落出一个"看起来正常但读错了账本/文件根"的内核。
fn absolute_path(path: &str) -> String {
    let path = Path::new(path);
    if path.is_absolute() {
        return path.to_string_lossy().into_owned();
    }
    std::env::current_dir()
        .map(|cwd| cwd.join(path).to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_string_lossy().into_owned())
}

/// `--control-pipe` 分支：零引导域启动 + 控制通道监听。
///
/// 这是"内核不解析域清单"的那条路：装配责任整体移交给启动器，
/// 域在运行期通过控制通道逐条 `attach` 进来。
fn run_host(
    db_path: &str,
    project_root: &str,
    control: Option<(&str, Option<String>)>,
) -> Result<(), Box<dyn std::error::Error>> {
    let shutdown_event = shutdown::ShutdownEvent::new()?;
    let kernel = std::sync::Arc::new(AtelierKernel::open_cli_host(db_path, project_root)?);
    let _invocation = InvocationHost::start(&kernel, db_path).map_err(std::io::Error::other)?;
    kernel.restore_domains()?;
    let channel = match control {
        Some((pipe, token)) => Some(atelier_kernel::frontend::control::spawn(&kernel, pipe, token)?),
        None => None,
    };

    if let Some(channel) = &channel {
        println!("[AtelierKernel] Control plane listening on {} (db={}, root={})",
                 channel.path(), db_path, project_root);
    } else {
        println!("[AtelierKernel] Microkernel runtime active ({} domain(s) supervised)",
                 kernel.supervisor().list_specs().len());
    }
    let result = shutdown_event.wait();
    if let Some(channel) = &channel {
        channel.stop();
    }
    drop(kernel);
    if let Some(channel) = channel {
        channel.close();
    }
    result?;
    Ok(())
}

fn run_invocation(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    if args.first().is_some_and(|arg| control_cli::is_help(arg))
        || args.get(1).is_some_and(|arg| control_cli::is_help(arg))
        || args.get(2..).is_some_and(|opts| opts.iter().any(|arg| control_cli::is_help(arg)))
    {
        println!(
            "Send one message to a running kernel over local IPC.\n\n\
            Usage: atelier-kernel call <domain>.<handler> '<JSON>' [OPTIONS]\n\n\
            Legacy form: omit 'call'.\n\n\
            Targets use the kernel's normal routing, including built-in handlers.\n\n\
            Options:\n\
            \x20 --db <PATH>      Select the running kernel by its ledger path.\n\
            \x20 --envelope       Use JSON with explicit message_type, params and data.\n\
            \x20 --stream         Consume a streaming handler and print newline-delimited frames.\n\
            \x20 -h, --help      Print this help without connecting.\n\n\
            Without --envelope, JSON becomes data and the handler name becomes message_type.\n\
            With --envelope, message_type is a required string. Omitted params and data\n\
            each default to an empty JSON object ({{}}).\n\n\
            Examples (probe.echo must be registered on the selected kernel):\n\
            \x20 atelier-kernel call probe.echo '{{}}' --db ./data/atelier_kernel.db\n\
            \x20 atelier-kernel call probe.echo '{{\"message_type\":\"Probe\",\"params\":{{\"origin\":42}},\"data\":{{\"value\":17}}}}' --envelope --db ./data/atelier_kernel.db\n\n\
            Prints the terminal receipt. Exit 0 means completed; other results are nonzero.\n\
            If a business handler's SDK response exceeds the IPC frame limit, the receipt\n\
            reports execution_failed with data.error=response_too_large."
        );
        return Ok(());
    }
    let target = args.first().ok_or("expected a <domain>.<handler> address; see 'atelier-kernel call --help'")?;
    let body = args.get(1).ok_or("expected a JSON argument after the handler address")?;
    let options = &args[2..];
    if options.iter().any(|arg| arg == "--config") {
        return Err("--config has been removed; use --db to select the instance".into());
    }
    let db_path = flag_value(options, "--db").unwrap_or_else(|| DEFAULT_DATABASE.into());
    let envelope = options.iter().any(|arg| arg == "--envelope");
    let streaming = options.iter().any(|arg| arg == "--stream");
    let receipt = if streaming {
        invocation::cli_stream(db_path, target, body, envelope, |increment| {
            use std::io::Write;
            let mut output = std::io::stdout().lock();
            serde_json::to_writer(&mut output, increment)?;
            output.write_all(b"\n")?;
            output.flush()
        })?
    } else {
        invocation::cli(db_path, target, body, envelope)?
    };
    if streaming {
        println!("{}", serde_json::to_string(&atelier_kernel::KernelToDomainFrame::Receipt(receipt.clone()))?);
    } else {
        println!("{}", serde_json::to_string(&receipt)?);
    }
    if receipt.status != ContractStatus::Completed {
        std::process::exit(1);
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();

    match args.get(1).map(String::as_str) {
        Some("--kernel-preflight-fixture") if args.len() == 3 => {
            return AtelierKernel::run_preflight_fixture(&args[2]);
        }
        Some("control") => {
            if !control_cli::run(&args[2..])? {
                std::process::exit(1);
            }
            return Ok(());
        }
        Some("call") => return run_invocation(&args[2..]),
        Some("sdk") => {
            let code = sdk_cli::run(&args[2..]);
            if code != 0 {
                std::process::exit(code);
            }
            return Ok(());
        }
        Some("handlers") => {
            if !discovery_cli::run_offline(&args[2..])? {
                std::process::exit(1);
            }
            return Ok(());
        }
        Some(arg) if !arg.starts_with('-') => return run_invocation(&args[1..]),
        _ => {}
    }

    if args.iter().any(|arg| control_cli::is_help(arg)) {
        print_help();
        return Ok(());
    }

    if args.iter().any(|a| a == "--version" || a == "-v") {
        println!("atelier-kernel {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    if let Some(target_dir) = args
        .windows(2)
        .find(|w| w[0] == "--init")
        .map(|w| w[1].as_str())
    {
        return init_variant_skeleton(target_dir);
    }

    if let Some(address) = args
        .windows(2)
        .find(|w| w[0] == "--port-relay")
        .map(|w| w[1].as_str())
    {
        return atelier_kernel::services::ports::run(address.parse()?).map_err(Into::into);
    }
    if args.iter().any(|arg| arg == "--http-listen") {
        return Err("--http-listen has been removed".into());
    }
    if args.iter().any(|arg| arg == "--config") {
        return Err("--config has been removed; use --db, --root and control attach".into());
    }

    let selected_db = flag_value(&args, "--db");
    let selected_root = flag_value(&args, "--root");
    let pipe = flag_value(&args, "--control-pipe");
    if pipe.is_some() && (selected_db.is_none() || selected_root.is_none()) {
        return Err("--control-pipe requires explicit --db <path> and --root <path>".into());
    }
    let db_path = absolute_path(selected_db.as_deref().unwrap_or(DEFAULT_DATABASE));
    let project_root = absolute_path(selected_root.as_deref().unwrap_or(DEFAULT_ROOT));
    if let Some(check_pos) = args.iter().position(|a| a == "--check") {
        let check_target = args
            .get(check_pos + 1)
            .filter(|a| !a.starts_with('-'))
            .map(|s| s.as_str())
            .unwrap_or(".");
        let report = check_constitution_with_db(check_target, selected_db.as_deref().map(Path::new));
        println!(
            "[ConstitutionCheck] Target: {} (configs={}, files={}, tables={})",
            report.target, report.checked_configs, report.checked_files, report.checked_tables
        );
        if report.is_ok() {
            println!("[ConstitutionCheck] PASSED — 0 violations found by the configured checks.");
            return Ok(());
        } else {
            eprintln!(
                "[ConstitutionCheck] FAILED — {} violation(s) found:",
                report.violations.len()
            );
            for v in &report.violations {
                eprintln!("  - {}", v);
            }
            std::process::exit(1);
        }
    }

    if args.iter().any(|a| a == "--rebuild-storage-indexes") {
        let created = DomainStorageEngine::rebuild_file_indexes(&db_path)?;
        println!("[StorageIndexes] Built {created} missing indexes.");
        return Ok(());
    }

    let smoke_test = args.iter().any(|a| a == "--smoke-test");
    let smoke_probe = args.iter().position(|a| a == "--smoke-probe");
    if smoke_test {
        let probe = if let Some(pos) = smoke_probe {
            let Some([target, message_type, expected_log]) = args.get(pos + 1..pos + 4) else {
                return Err(
                    "--smoke-probe requires <domain.handler> <message-type> <expected-log>".into(),
                );
            };
            if expected_log.trim().is_empty() || expected_log.starts_with("--") {
                return Err("--smoke-probe requires a non-empty expected log message".into());
            }
            Some((
                target.as_str(),
                message_type.as_str(),
                expected_log.as_str(),
            ))
        } else {
            None
        };
        return run_variant_smoke_test(&db_path, &project_root, probe);
    }
    if smoke_probe.is_some() {
        return Err("--smoke-probe requires --smoke-test".into());
    }

    if args.iter().any(|a| a == "--auto" || a == "-a") {
        let kernel = AtelierKernel::open_cli_host(&db_path, &project_root)?;
        let frontend = InteractiveFrontendDomain::attach(&kernel);
        kernel.restore_domains()?;
        wait_for_demo_routes(&kernel, &["order", "inventory"])?;
        frontend.run_all_automated_demos();
        return Ok(());
    }

    if args.iter().any(|a| a == "--cli") {
        let kernel = AtelierKernel::open_cli_host(&db_path, &project_root)?;
        let frontend = InteractiveFrontendDomain::attach(&kernel);
        kernel.restore_domains()?;
        frontend.run_repl();
        return Ok(());
    }

    let token = flag_value(&args, "--control-token").filter(|token| !token.is_empty());
    run_host(&db_path, &project_root, pipe.as_deref().map(|pipe| (pipe, token)))
}
