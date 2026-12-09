//! Offline documentation for the kernel's domain-message targets.
use std::io;

use atelier_kernel::core::protocol as ipc;

struct Target {
    name: &'static str,
    purpose: &'static str,
    messages: &'static [(&'static str, &'static str)],
}

const BUILTINS: &[Target] = &[
    Target {
        name: ipc::KERNEL_REGISTRY_TARGET,
        purpose: "Handler registration and discovery",
        messages: &[
            (
                ipc::MSG_REGISTER_HANDLERS,
                "Register the calling domain's handlers.",
            ),
            (
                ipc::MSG_UNREGISTER_HANDLERS,
                "Remove the calling domain's handlers.",
            ),
            (
                ipc::MSG_QUERY_HANDLERS,
                "List registered business handlers, excluding kernel targets.",
            ),
        ],
    },
    Target {
        name: ipc::KERNEL_STORAGE_TARGET,
        purpose: "Domain records and C4 objects",
        messages: &[
            (
                ipc::MSG_STORAGE_INSERT,
                "Insert a record into the calling domain's store.",
            ),
            (
                ipc::MSG_STORAGE_QUERY,
                "Query records with filters; reads can target another domain.",
            ),
            (
                ipc::MSG_STORAGE_UPDATE,
                "Update a record in the calling domain's store.",
            ),
            (
                ipc::MSG_STORAGE_DELETE,
                "Delete a record from the calling domain's store.",
            ),
            (
                ipc::MSG_STORAGE_OBJECT_PUT,
                "Publish a staged file and assign its object ID.",
            ),
            (
                ipc::MSG_STORAGE_OBJECT_GET,
                "Look up a file object by owner and virtual path.",
            ),
            (
                ipc::MSG_STORAGE_OBJECT_DELETE,
                "Delete a file object by owner and virtual path.",
            ),
            (
                ipc::MSG_STORAGE_OBJECT_LIST,
                "List an owner's file objects.",
            ),
        ],
    },
    Target {
        name: ipc::KERNEL_LOGGER_TARGET,
        purpose: "Logs and progress",
        messages: &[
            (ipc::MSG_QUERY_LOGS, "Query stored logs."),
            (ipc::MSG_QUERY_PROGRESS, "Query active progress."),
            (ipc::MSG_SUBSCRIBE_LOGS, "Subscribe to live logs."),
            (ipc::MSG_UNSUBSCRIBE_LOGS, "Stop receiving live logs."),
        ],
    },
    Target {
        name: ipc::KERNEL_TELEMETRY_TARGET,
        purpose: "Publish metrics with a domain-defined message type, or manage subscriptions",
        messages: &[
            (ipc::MSG_SUBSCRIBE_TELEMETRY, "Subscribe to live telemetry."),
            (ipc::MSG_UNSUBSCRIBE_TELEMETRY, "Stop receiving telemetry."),
        ],
    },
    Target {
        name: ipc::KERNEL_NOTIFY_TARGET,
        purpose: "Publish alerts with a domain-defined message type, or manage subscriptions",
        messages: &[
            (
                ipc::MSG_SUBSCRIBE_NOTIFY,
                "Subscribe to live notifications.",
            ),
            (ipc::MSG_UNSUBSCRIBE_NOTIFY, "Stop receiving notifications."),
        ],
    },
    Target {
        name: ipc::KERNEL_RUNTIME_TARGET,
        purpose: "Runtime topology",
        messages: &[
            (
                ipc::MSG_QUERY_RUNTIME,
                "Query domains, routes, process state and runtime counts.",
            ),
            (ipc::MSG_QUERY_DOMAIN_ASSEMBLY, "Alias of QueryRuntime."),
        ],
    },
    Target {
        name: ipc::KERNEL_OBSERVER_TARGET,
        purpose: "Message and domain lifecycle events",
        messages: &[
            (ipc::MSG_QUERY_OBSERVER, "Query recent observation events."),
            (
                ipc::MSG_SUBSCRIBE_OBSERVER,
                "Subscribe to events and receive the current domain state snapshot.",
            ),
            (
                ipc::MSG_UNSUBSCRIBE_OBSERVER,
                "Stop receiving observations.",
            ),
        ],
    },
    Target {
        name: ipc::KERNEL_SUPERVISOR_TARGET,
        purpose: "Managed domain lifecycle",
        messages: &[
            (
                ipc::MSG_START_DOMAIN,
                "Start a managed domain using a supplied or saved spec.",
            ),
            (
                ipc::MSG_STOP_DOMAIN,
                "Stop a managed domain and retain its spec.",
            ),
            (
                ipc::MSG_RESTART_DOMAIN,
                "Restart a managed domain from its saved spec.",
            ),
            (
                ipc::MSG_UPDATE_DOMAIN,
                "Roll forward to a new process generation.",
            ),
        ],
    },
];

pub fn run(args: &[String]) -> io::Result<()> {
    match args {
        [] => print_help(),
        [arg] if super::control_cli::is_help(arg) => print_help(),
        [arg] if arg == "--builtin" => {
            println!("Built-in kernel message targets (offline catalog)\n");
            for target in BUILTINS {
                println!("{}: {}", target.name, target.purpose);
                for (name, description) in target.messages {
                    println!("  {name:<25} {description}");
                }
            }
            println!(
                "\nThese targets are reached through domain SDK messages, not through the call CLI.\nUse control snapshot to see the business routes of a running kernel."
            );
        }
        [flag, help] if flag == "--builtin" && super::control_cli::is_help(help) => print_help(),
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected 'handlers --builtin'; see 'atelier-kernel handlers --help'",
            ));
        }
    }
    Ok(())
}

fn print_help() {
    println!(
        "List built-in kernel message targets and their supported message types.\n\n\
        Usage: atelier-kernel handlers --builtin\n\n\
        Options:\n\
        \x20 --builtin     Print the offline catalog; no kernel instance or token required.\n\
        \x20 -h, --help    Print this help.\n\n\
        Example: atelier-kernel handlers --builtin\n\n\
        This does not list live business handlers or invoke kernel targets."
    );
}
