use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

mod discovery_cli;
mod control_cli;
mod shutdown;
mod sdk_cli;

use atelier_kernel::core::protocol::{now_secs_f64, parse_target_address};
use atelier_kernel::frontend::invocation::{self, InvocationHost};
use atelier_kernel::services::logs::logging::LogQuery;
use atelier_kernel::{
    AtelierKernel, ContractStatus, DomainStatus, DomainStorageEngine, InteractiveFrontendDomain,
    KernelBootConfig, KernelToDomainFrame, check_constitution,
};

const DEFAULT_TEMPLATE_JSON: &str = r#"{
  "db_path": "./data/atelier_kernel.db",
  "domains": [
    {
      "domain_id": "sample_py",
      "command": "python3",
      "args": ["-u", "domains/sample_domain.py"],
      "working_dir": null
    }
  ]
}
"#;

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

    let cfg_path = root.join("kernel_boot.json");
    if !cfg_path.exists() {
        fs::write(&cfg_path, DEFAULT_TEMPLATE_JSON)?;
    }

    let sample_py_path = domains_dir.join("sample_domain.py");
    if !sample_py_path.exists() {
        fs::write(&sample_py_path, SAMPLE_PY_DOMAIN)?;
    }

    println!(
        "Initialized Atelier Kernel variant skeleton at: {}",
        root.display()
    );
    println!("  - Config:  {}", cfg_path.display());
    println!("  - Domain:  {}", sample_py_path.display());
    println!("Run with: atelier-kernel --config {}", cfg_path.display());
    Ok(())
}

/// Boots a variant and waits for registration. Dispatches only an explicitly selected probe.
fn run_variant_smoke_test(
    config_path: &str,
    boot_config: &KernelBootConfig,
    probe: Option<(&str, &str, &str)>,
) -> Result<(), Box<dyn std::error::Error>> {
    println!("[SmokeTest] Booting variant from config: {}", config_path);
    let kernel =
        AtelierKernel::open_cli_host(&boot_config.db_path, &boot_config.project_root)?;

    if boot_config.domains.is_empty() {
        return Err("No domains declared in boot configuration".into());
    }

    let spawn_results = kernel.supervisor().boot_from_config(boot_config);
    for (domain_id, res) in spawn_results {
        match res {
            Ok(pid) => println!("[SmokeTest] Spawned domain '{}' (pid={})", domain_id, pid),
            Err(err) => {
                return Err(format!("Failed to spawn domain '{}': {}", domain_id, err).into());
            }
        }
    }

    // 1. Wait for all configured domains to register handlers and become Active
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let all_active = boot_config.domains.iter().all(|spec| {
            kernel.router().domain_status(&spec.domain_id) == Some(DomainStatus::Active)
                && kernel
                    .router()
                    .active_routes()
                    .iter()
                    .any(|r| r.starts_with(&format!("{}.", spec.domain_id)))
        });
        if all_active {
            break;
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "Timed out waiting for domains to register handlers. Current routes: {:?}",
                kernel.router().active_routes()
            )
            .into());
        }
        thread::sleep(Duration::from_millis(40));
    }

    let active_routes = kernel.router().active_routes();
    println!(
        "[SmokeTest] All configured domains Active! Registered routes: {:?}",
        active_routes
    );

    if let Some((target, message_type, expected_log)) = probe {
        run_smoke_probe(&kernel, target, message_type, expected_log)?;
    }

    for spec in &boot_config.domains {
        kernel.supervisor().stop_process_domain(&spec.domain_id);
    }
    let checks = if probe.is_some() {
        "registration + 4-stage messaging + hub_logs verified"
    } else {
        "registration verified"
    };
    println!("[SmokeTest] Variant smoke test PASSED ({checks})!");
    Ok(())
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
    println!("  atelier-kernel call <domain>.<handler> '<JSON>' [--config <path> | --db <path>] [--envelope]");
    println!("  atelier-kernel <domain>.<handler> '<JSON>' [--config <path> | --db <path>] [--envelope]");
    println!();
    println!("Run control --help, call --help or handlers --help for command-specific help.");
    println!();
    println!("OPTIONS:");
    println!("  --config <path>   Path to boot configuration JSON (default: ./kernel_boot.json)");
    println!(
        "  --rebuild-storage-indexes  Backfill domain storage and build missing indexes, then exit"
    );
    println!(
        "  --control-pipe <name>  Listen on a named control pipe and boot with ZERO domains;"
    );
    println!(
        "                    the launcher attaches every business domain at runtime."
    );
    println!("                    When given, --config is ignored.");
    println!("  --control-token <token>  Handshake token compared by the `hello` control op");
    println!("  --db <path>       Ledger path (required with --control-pipe; selects the host for a CLI call)");
    println!("  --root <path>     C4 file root / project root (required with --control-pipe)");
    println!(
        "  --http-listen <IP:PORT>  Enable the HTTP invocation endpoint (off by default)"
    );
    println!("  --headless        Run without an HTTP listener");
    println!("  --envelope        Send explicit message_type, params and data in a CLI call");
    println!("  --smoke-test      Boot variant, verify domain registration, and exit");
    println!("  --smoke-probe <domain.handler> <message-type> <expected-log>");
    println!(
        "                    With --smoke-test, invoke the selected example and verify receipts and the exact expected log"
    );
    println!("  --cli             Run interactive CLI REPL frontend domain");
    println!("  --auto, -a        Run automated 7-stage kernel verification suite and exit");
    println!(
        "  --check [path]    Run Machine Constitution (M1-M7) check on config or domain directory"
    );
    println!("  --init <dir>      Initialize a new product variant directory with config template");
    println!("  --version, -v     Print version information");
    println!("  --help, -h        Print this help message");
}

/// 取 `--flag value` 形式的参数值。
fn flag_value(args: &[String], name: &str) -> Option<String> {
    args.windows(2)
        .find(|window| window[0] == name)
        .map(|window| window[1].clone())
}

fn http_listen(args: &[String]) -> Result<Option<SocketAddr>, Box<dyn std::error::Error>> {
    if args.iter().any(|arg| arg == "--headless") {
        return Ok(None);
    }
    match args.iter().position(|arg| arg == "--http-listen") {
        Some(index) => Ok(Some(args.get(index + 1).ok_or("--http-listen requires IP:PORT")?.parse()?)),
        None => Ok(None),
    }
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
fn run_control_host(
    args: &[String],
    pipe_name: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(db_path) = flag_value(args, "--db") else {
        return Err("--control-pipe requires an explicit --db <path>".into());
    };
    let Some(project_root) = flag_value(args, "--root") else {
        return Err("--control-pipe requires an explicit --root <path>".into());
    };
    let token = flag_value(args, "--control-token").filter(|token| !token.is_empty());
    let shutdown_event = shutdown::ShutdownEvent::new()?;

    let boot_config = KernelBootConfig::for_control_host(
        absolute_path(&db_path),
        absolute_path(&project_root),
    );
    let kernel = std::sync::Arc::new(AtelierKernel::open_cli_host(
        &boot_config.db_path,
        &boot_config.project_root,
    )?);
    let _invocation = InvocationHost::start(&kernel, &boot_config.db_path, http_listen(args)?)
        .map_err(std::io::Error::other)?;

    // 空 `domains` 也必须调用：`boot_from_config` 是 `files_root` 的唯一写入点，
    // 而 `files_root` 决定 `ATELIER_FILES_ROOT` 的注入。少了这一步，
    // 之后 attach 进来的**每一个**域做 vfs 操作都会直接失败。
    kernel.supervisor().boot_from_config(&boot_config);

    let channel = atelier_kernel::frontend::control::spawn(&kernel, pipe_name, token)?;
    println!(
        "[AtelierKernel] Control plane listening on {} (0 bootstrap domains; db={}, root={})",
        channel.path(),
        boot_config.db_path,
        boot_config.project_root
    );

    let result = shutdown_event.wait();
    channel.stop();
    drop(kernel); // Signal the supervisor before joining workers with in-flight lifecycle calls.
    channel.close();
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
            \x20 --config <PATH>  Read the ledger path from a boot config (default: ./kernel_boot.json).\n\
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
    let db_path = match flag_value(options, "--db") {
        Some(path) => path,
        None => {
            let path = flag_value(options, "--config").unwrap_or_else(|| "./kernel_boot.json".into());
            KernelBootConfig::load_from_file(path)?.db_path
        }
    };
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
    // Load external startup configuration (`kernel_boot.json`)
    let config_path = args
        .windows(2)
        .find(|w| w[0] == "--config")
        .map(|w| w[1].as_str())
        .unwrap_or("./kernel_boot.json");

    // 控制通道模式：内核不再解析域清单，以**零域**启动，业务域由启动器逐条 attach。
    // 该分支刻意不读 `--config`（没有引导域），也不参与 `--smoke-test` / `--check`。
    if let Some(pipe_name) = flag_value(&args, "--control-pipe") {
        return run_control_host(&args, &pipe_name);
    }

    if let Some(check_pos) = args.iter().position(|a| a == "--check") {
        let check_target = args
            .get(check_pos + 1)
            .filter(|a| !a.starts_with('-'))
            .map(|s| s.as_str())
            .unwrap_or(config_path);
        let report = check_constitution(check_target);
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

    let boot_config = KernelBootConfig::load_from_file(config_path)?;

    if args.iter().any(|a| a == "--rebuild-storage-indexes") {
        let created = DomainStorageEngine::rebuild_file_indexes(&boot_config.db_path)?;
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
        return run_variant_smoke_test(config_path, &boot_config, probe);
    }
    if smoke_probe.is_some() {
        return Err("--smoke-probe requires --smoke-test".into());
    }

    if args.iter().any(|a| a == "--auto" || a == "-a") {
        let kernel = AtelierKernel::open_cli_host(&boot_config.db_path, &boot_config.project_root)?;
        let frontend = InteractiveFrontendDomain::attach_and_boot(&kernel);
        frontend.run_all_automated_demos();
        return Ok(());
    }

    if args.iter().any(|a| a == "--cli") {
        let kernel = AtelierKernel::open_cli_host(&boot_config.db_path, &boot_config.project_root)?;
        let frontend = InteractiveFrontendDomain::attach_and_boot(&kernel);
        frontend.run_repl();
        return Ok(());
    }

    let listen = http_listen(&args)?;
    #[cfg(windows)]
    let shutdown_event = shutdown::ShutdownEvent::new()?;
    let kernel = AtelierKernel::open_cli_host(&boot_config.db_path, &boot_config.project_root)?;
    let _invocation = InvocationHost::start(&kernel, &boot_config.db_path, listen)
        .map_err(std::io::Error::other)?;
    let spawned = kernel.supervisor().boot_from_config(&boot_config);
    println!(
        "[AtelierKernel] Microkernel runtime active ({} domain(s) supervised from {})",
        spawned.len(),
        config_path
    );
    #[cfg(windows)]
    {
        shutdown_event.wait()?;
        Ok(()) // Dropping the kernel runs the existing supervisor shutdown and reclamation.
    }
    #[cfg(not(windows))]
    loop { thread::sleep(Duration::from_secs(3600)); }
}
