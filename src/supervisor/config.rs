use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::services::ports::PortBinding;

#[derive(Debug, Error)]
pub enum SupervisorError {
    #[error("invalid process specification '{path}': {reason}")]
    ConfigValidationFailed { path: String, reason: String },
    #[error("failed to spawn process for domain '{domain}': {source}")]
    SpawnFailed {
        domain: String,
        source: std::io::Error,
    },
    #[error("failed to capture stdio pipes for domain '{0}'")]
    StdioCaptureFailed(String),
    #[error("unknown domain spec for '{0}'")]
    UnknownDomainSpec(String),
    #[error("domain update validation failed for '{domain}': {reason}")]
    UpdateValidationFailed { domain: String, reason: String },
    #[error("domain assembly was not written (SQLite code: {sqlite_code:?})")]
    AssemblyPersistenceFailed { sqlite_code: Option<i32> },
    #[error("domain assembly outcome is unknown (SQLite code: {sqlite_code:?}); restart the kernel to restore from its database")]
    AssemblyOutcomeUnknown { sqlite_code: Option<i32> },
    #[error("domain assembly was committed but runtime publication failed; restart the kernel to restore from its database")]
    AssemblyCommittedNotPublished,
}

impl SupervisorError {
    pub(crate) fn assembly_code(&self) -> Option<&'static str> {
        match self {
            Self::AssemblyPersistenceFailed { .. } => Some("assembly_persistence_failed"),
            Self::AssemblyOutcomeUnknown { .. } => Some("assembly_outcome_unknown"),
            Self::AssemblyCommittedNotPublished => Some("assembly_committed_runtime_failed"),
            _ => None,
        }
    }

    pub(crate) fn requires_recovery(&self) -> bool {
        matches!(self, Self::AssemblyOutcomeUnknown { .. } | Self::AssemblyCommittedNotPublished)
    }
}

pub fn default_windows_job() -> bool {
    true
}

pub fn default_auto_restart() -> bool {
    true
}

pub fn default_max_restarts() -> Option<u32> {
    Some(10)
}

pub fn default_restart_delay_ms() -> u64 {
    500
}

/// Configuration for spawning a language-agnostic OS process Domain.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DomainProcessSpec {
    pub domain_id: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// Per-process overrides of inherited environment; kernel IPC keys are reserved.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Public ingress bindings owned by the kernel, not by a domain generation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<PortBinding>,
    #[serde(default)]
    pub working_dir: Option<String>,
    /// On Windows, attach the process tree to a kernel-owned Job Object.
    #[serde(default = "default_windows_job")]
    pub windows_job: bool,
    #[serde(default = "default_auto_restart")]
    pub auto_restart: bool,
    #[serde(default = "default_max_restarts")]
    pub max_restarts: Option<u32>,
    #[serde(default = "default_restart_delay_ms")]
    pub restart_delay_ms: u64,
}

impl std::fmt::Debug for DomainProcessSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DomainProcessSpec").field("domain_id", &self.domain_id).finish_non_exhaustive()
    }
}

impl Default for DomainProcessSpec {
    fn default() -> Self {
        Self {
            domain_id: String::new(),
            command: String::new(),
            args: Vec::new(),
            env: BTreeMap::new(),
            ports: Vec::new(),
            working_dir: None,
            windows_job: default_windows_job(),
            auto_restart: default_auto_restart(),
            max_restarts: default_max_restarts(),
            restart_delay_ms: default_restart_delay_ms(),
        }
    }
}

impl DomainProcessSpec {
    pub(crate) fn valid_id(id: &str) -> bool {
        !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.domain_id == crate::core::protocol::KERNEL_DOMAIN_ID {
            return Err("the kernel domain is owned by the host".into());
        }
        if !Self::valid_id(&self.domain_id) {
            return Err(format!(
                "[M1] invalid domain_id {:?}: expected non-empty ASCII alphanumeric or '_'",
                self.domain_id
            ));
        }
        if self.command.trim().is_empty()
            || self.command.contains('\0')
            || self.args.iter().any(|arg| arg.contains('\0'))
        {
            return Err("[M6] empty command or NUL in process arguments".into());
        }
        let mut bindings = HashSet::new();
        for binding in &self.ports {
            if binding.name.is_empty()
                || !bindings.insert(&binding.name)
                || binding.listen.port() == 0
            {
                return Err(
                    "[M6] port bindings require unique nonempty names and nonzero public ports"
                        .into(),
                );
            }
        }
        let mut env_names = HashSet::new();
        for (key, value) in &self.env {
            let normalized = key.to_ascii_uppercase();
            if key.is_empty() || key.contains(['=', '\0']) || value.contains('\0') {
                return Err("[M6] invalid environment key or NUL in environment value".into());
            }
            if normalized.starts_with("ATELIER_IPC_")
                || normalized == "ATELIER_PORT_BINDINGS"
                || normalized == "ATELIER_MANAGED_READY"
            {
                return Err(
                    "[C1] ATELIER_IPC_* environment keys are reserved by the kernel".into(),
                );
            }
            if !env_names.insert(normalized) {
                return Err("[M6] environment keys must not differ only by ASCII case".into());
            }
        }
        if let Some(dir) = &self.working_dir {
            if dir.contains('\0') || !std::path::Path::new(dir).is_dir() {
                return Err(format!("[M6] working_dir is not a directory: {dir:?}"));
            }
        }
        Ok(())
    }
    pub fn new(
        domain_id: impl Into<String>,
        command: impl Into<String>,
        args: Vec<String>,
    ) -> Self {
        Self {
            domain_id: domain_id.into(),
            command: command.into(),
            args,
            env: BTreeMap::new(),
            ports: Vec::new(),
            working_dir: None,
            windows_job: default_windows_job(),
            auto_restart: default_auto_restart(),
            max_restarts: default_max_restarts(),
            restart_delay_ms: default_restart_delay_ms(),
        }
    }
}

/// Result of a smooth domain rolling update or rollback.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DomainUpdateResult {
    pub domain_id: String,
    pub new_pid: u32,
    pub old_pid: Option<u32>,
    pub instance_id: u64,
    pub status: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub association_warnings: Vec<crate::AssociationWarning>,
}
