use serde_json::json;
use std::path::PathBuf;

mod distribution;
mod install;
mod process;
mod project;
mod toolchain;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const _: () = {
    let kernel = VERSION.as_bytes();
    let sdk = atelier_sdk::VERSION.as_bytes();
    assert!(
        kernel.len() == sdk.len(),
        "Kernel and Rust SDK versions differ"
    );
    let mut index = 0;
    while index < kernel.len() {
        assert!(
            kernel[index] == sdk[index],
            "Kernel and Rust SDK versions differ"
        );
        index += 1;
    }
};

pub const USAGE: &str = "\
Usage:
  atelier-kernel sdk install <python|node|rust> [--project DIR] [--env PATH] [--runtime VERSION] [--artifacts DIR] [--offline] [--json]
  atelier-kernel sdk status [python|node|rust] [--project DIR] [--env PATH] [--json]
  atelier-kernel sdk <python|node|rust> --help [SYMBOL] [--project DIR] [--env PATH] [--json]

--env selects a Python venv directory or a Node/Cargo executable.
--artifacts selects a local SDK package directory with matching .sha256 files.";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Language {
    Python,
    Node,
    Rust,
}

impl Language {
    const ALL: [Self; 3] = [Self::Python, Self::Node, Self::Rust];

    fn name(self) -> &'static str {
        match self {
            Self::Python => "python",
            Self::Node => "node",
            Self::Rust => "rust",
        }
    }

    fn parse(name: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|lang| lang.name() == name)
            .ok_or_else(|| fail("usage", format!("Unknown language: {name}")))
    }
}

#[derive(Debug)]
struct Error {
    code: &'static str,
    message: String,
}
type Result<T> = std::result::Result<T, Error>;

fn fail(code: &'static str, message: impl Into<String>) -> Error {
    Error {
        code,
        message: message.into(),
    }
}

impl<T: Into<Box<dyn std::error::Error>>> From<T> for Error {
    fn from(error: T) -> Self {
        fail("sdk_error", error.into().to_string())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Install,
    Status,
    Help,
}

#[derive(Clone)]
struct Options {
    project: PathBuf,
    env: Option<PathBuf>,
    runtime: Option<String>,
    artifacts: Option<PathBuf>,
    offline: bool,
}

fn parse(args: &[String]) -> Result<(Action, Vec<Language>, Options, Option<String>)> {
    let mut positionals = Vec::new();
    let mut opts = Options {
        project: std::env::current_dir()?,
        env: None,
        runtime: None,
        artifacts: None,
        offline: false,
    };
    let mut explicit_project = false;
    let mut help = false;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let value = |value: Option<&String>| {
            value
                .filter(|s| !s.starts_with("--"))
                .cloned()
                .ok_or_else(|| fail("usage", format!("{arg} needs a value")))
        };
        match arg.as_str() {
            "--project" if !explicit_project => {
                opts.project = value(args.next())?.into();
                explicit_project = true;
            }
            "--env" if opts.env.is_none() => opts.env = Some(value(args.next())?.into()),
            "--artifacts" if opts.artifacts.is_none() => {
                opts.artifacts = Some(value(args.next())?.into())
            }
            "--runtime" if opts.runtime.is_none() => {
                opts.runtime = Some(value(args.next())?.to_owned())
            }
            "--help" | "-h" if !help => help = true,
            "--json" => (),
            "--offline" if !opts.offline => opts.offline = true,
            flag if flag.starts_with('-') => {
                return Err(fail("usage", format!("Unexpected option {flag}")));
            }
            word => positionals.push(word),
        }
    }
    let (action, languages, symbol) = match positionals.as_slice() {
        ["install", language] if !help => (Action::Install, vec![Language::parse(language)?], None),
        ["status"] if !help => (Action::Status, Language::ALL.to_vec(), None),
        ["status", language] if !help => (Action::Status, vec![Language::parse(language)?], None),
        [language] if help => (Action::Help, vec![Language::parse(language)?], None),
        [language, symbol] if help => (
            Action::Help,
            vec![Language::parse(language)?],
            Some((*symbol).to_owned()),
        ),
        _ => return Err(fail("usage", USAGE)),
    };
    if action != Action::Install
        && (opts.artifacts.is_some() || opts.runtime.is_some() || opts.offline)
    {
        return Err(fail(
            "usage",
            "Installation options apply only to sdk install",
        ));
    }
    if opts.env.is_some() && languages.len() != 1 {
        return Err(fail("usage", "--env requires one language"));
    }
    if let Some(version) = &opts.runtime {
        let parts: Vec<_> = version.split('.').collect();
        if parts.len() != 3 || parts.iter().any(|part| part.parse::<u32>().is_err()) {
            return Err(fail(
                "usage",
                "--runtime requires a stable version of the form X.Y.Z",
            ));
        }
    }
    opts.project = std::path::absolute(&opts.project)?;
    if !opts.project.is_dir() {
        return Err(fail(
            "project_missing",
            format!("Project directory not found: {}", opts.project.display()),
        ));
    }
    opts.project = dunce::canonicalize(opts.project)?;
    for path in [&mut opts.env, &mut opts.artifacts].into_iter().flatten() {
        *path = std::path::absolute(&path)?;
    }
    Ok((action, languages, opts, symbol))
}

pub fn run(args: &[String]) -> i32 {
    let json_mode = args.iter().any(|arg| arg == "--json");
    if args.is_empty() || matches!(args, [arg] if arg == "--help" || arg == "-h") {
        println!("{USAGE}");
        return 0;
    }
    let result = parse(args).and_then(|(action, languages, opts, symbol)| match action {
        Action::Install => install::install(&opts, languages[0]),
        Action::Status => {
            let mut statuses = Vec::new();
            for lang in languages {
                let status = project::inspect(&opts, lang, None, Action::Status);
                statuses.push(match status {
                    Ok(status) => status,
                    Err(err) => json!({"language": lang.name(), "state": "error",
                            "error": {"code": err.code, "message": err.message}}),
                });
            }
            Ok(json!({"project": opts.project, "kernel_version": VERSION, "sdks": statuses}))
        }
        Action::Help => project::inspect(&opts, languages[0], symbol.as_deref(), Action::Help),
    });
    match result {
        Ok(body) => {
            let failed = body["sdks"].as_array().is_some_and(|rows| {
                rows.iter().any(|row| {
                    matches!(
                        row["state"].as_str(),
                        Some("error" | "version_mismatch" | "source_mismatch")
                    )
                })
            });
            if json_mode {
                println!("{}", serde_json::to_string_pretty(&body).unwrap());
            } else if let Some(entries) = body["entries"].as_array() {
                println!("{} SDK {}", body["language"].as_str().unwrap(), VERSION);
                for entry in entries {
                    println!(
                        "\n{}\n{}",
                        entry["name"].as_str().unwrap(),
                        entry["signature"].as_str().unwrap()
                    );
                    if let Some(signature) = entry["implementation"].as_str() {
                        println!("Runtime signature: {signature}");
                    }
                    if let Some(doc) = entry["documentation"].as_str().filter(|s| !s.is_empty()) {
                        println!("{doc}");
                    }
                }
            } else {
                println!("{}", serde_json::to_string_pretty(&body).unwrap());
            }
            i32::from(failed)
        }
        Err(err) => {
            if json_mode {
                println!(
                    "{}",
                    json!({"error": {"code": err.code, "message": err.message}})
                );
            } else {
                eprintln!("{}: {}", err.code, err.message);
            }
            if err.code == "usage" { 2 } else { 1 }
        }
    }
}
