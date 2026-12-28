//! Handler discovery projects registered contracts and the static kernel catalog.
mod builtin;
pub(crate) use builtin::handler_definitions as builtin_handler_definitions;

use serde::Serialize;
use serde_json::{Value, json};

use crate::core::protocol::{DomainStatus, HandlerDescriptor, parse_target_address};

const RESPONSE_BUDGET: usize = 3 * 1024 * 1024;
const LIMIT: &str = "handler_discovery_limit";

pub fn error_message(code: &str) -> &'static str {
    match code {
        LIMIT => {
            "handler discovery exceeds its response budget; use view=directory or filter by domain, target, handler or message_type"
        }
        "invalid_handler_view" => "view must be directory or full",
        "invalid_handler_scope" => "scope must be business, builtin or all",
        _ => {
            "expected string filters (domain, target, handler, message_type) and a boolean include_inactive"
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Directory,
    Full,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Business,
    Builtin,
    All,
}

pub(crate) struct Query<'a> {
    view: View,
    scope: Scope,
    pub(crate) domain: Option<&'a str>,
    pub(crate) target: Option<&'a str>,
    pub(crate) handler: Option<&'a str>,
    pub(crate) include_inactive: bool,
    message_type: Option<&'a str>,
}

impl<'a> Query<'a> {
    pub(crate) fn parse(params: &'a Value) -> Result<Self, &'static str> {
        fn string<'a>(params: &'a Value, key: &str) -> Result<Option<&'a str>, &'static str> {
            params
                .get(key)
                .map(|v| v.as_str().ok_or("invalid_handler_filter"))
                .transpose()
        }

        let view = match params.get("view") {
            None => View::Full,
            Some(v) if v == "directory" => View::Directory,
            Some(v) if v == "full" => View::Full,
            _ => return Err("invalid_handler_view"),
        };
        let scope = match params.get("scope") {
            None => Scope::Business,
            Some(v) if v == "business" => Scope::Business,
            Some(v) if v == "builtin" => Scope::Builtin,
            Some(v) if v == "all" => Scope::All,
            _ => return Err("invalid_handler_scope"),
        };
        Ok(Self {
            view,
            scope,
            domain: string(params, "domain")?,
            target: string(params, "target")?,
            handler: string(params, "handler")?,
            include_inactive: params
                .get("include_inactive")
                .map(|v| v.as_bool().ok_or("invalid_handler_filter"))
                .transpose()?
                .unwrap_or(false),
            message_type: string(params, "message_type")?,
        })
    }

    pub(crate) fn business(
        domain: Option<&'a str>,
        target: Option<&'a str>,
        handler: Option<&'a str>,
        include_inactive: bool,
    ) -> Self {
        Self {
            view: View::Full,
            scope: Scope::Business,
            domain,
            target,
            handler,
            include_inactive,
            message_type: None,
        }
    }

    pub(crate) fn includes_business(&self) -> bool {
        self.scope != Scope::Builtin
    }

    pub(crate) fn matches_domain(&self, domain: &str) -> bool {
        matches_filter(self.domain, domain)
    }

    fn matches_message(&self, entry: &Description<'_>) -> bool {
        self.message_type
            .filter(|v| !v.is_empty())
            .is_none_or(|kind| {
                messages(entry.contract)
                    .iter()
                    .any(|message| message["message_type"] == kind)
            })
    }
}

fn matches_filter(filter: Option<&str>, value: &str) -> bool {
    filter.is_none_or(|filter| filter.is_empty() || filter == value)
}

fn messages(contract: &Value) -> &[Value] {
    contract["messages"].as_array().unwrap()
}

#[derive(Default, Serialize)]
struct DirectoryMessages<'a> {
    message_types: Vec<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    streaming_message_types: Vec<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    session_message_types: Vec<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    frame_types: Vec<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    caller_defined_message_types: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    accepts_other_message_types: Option<bool>,
}

impl<'a> DirectoryMessages<'a> {
    fn project(contract: &'a Value, builtin: bool) -> Self {
        let mut summary = Self::default();
        for message in messages(contract) {
            summary
                .message_types
                .extend(message["message_type"].as_str());
            if !builtin && message["result_mode"] == "stream" {
                summary
                    .streaming_message_types
                    .extend(message["message_type"].as_str());
            }
            if !builtin && message["interaction_mode"] == "session" {
                summary.session_message_types.extend(message["message_type"].as_str());
            }
            if message["message_type_mode"] == "caller_defined" {
                summary.caller_defined_message_types = Some(true);
            }
            if builtin {
                summary.frame_types.extend(message["frame_type"].as_str());
                if message["accepts_other_message_types"] == true {
                    summary.accepts_other_message_types = Some(true);
                }
            }
        }
        summary
    }
}

pub(crate) fn purpose(contract: &Value) -> &str {
    contract["purpose"].as_str().unwrap()
}

pub(crate) struct Description<'a> {
    pub(crate) target: String,
    pub(crate) domain: &'a str,
    pub(crate) handler: &'a str,
    pub(crate) contract: &'a Value,
    pub(crate) bytes: usize,
    pub(crate) generation: Option<(u64, DomainStatus)>,
}

impl Description<'_> {
    pub(crate) fn typed(self) -> HandlerDescriptor {
        let (instance_id, status) = self.generation.unwrap();
        HandlerDescriptor {
            target: self.target,
            domain: self.domain.into(),
            handler: self.handler.into(),
            description: purpose(self.contract).into(),
            contract: self.contract.clone(),
            instance_id,
            status,
        }
    }
}

#[derive(Serialize)]
struct Row<'a> {
    target: &'a str,
    domain: &'a str,
    handler: &'a str,
    description: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    kind: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    instance_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<DomainStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<&'a Value>,
    #[serde(flatten)]
    messages: Option<DirectoryMessages<'a>>,
}

fn builtins<'a>() -> impl Iterator<Item = Description<'a>> {
    builtin::catalog().iter().map(|(target, contract, bytes)| {
        let (domain, handler) = parse_target_address(target).unwrap();
        Description {
            target: (*target).into(),
            domain,
            handler,
            contract,
            bytes: *bytes,
            generation: None,
        }
    })
}

/// Query the offline catalog without creating or connecting to a kernel instance.
pub fn query_builtin_handlers(params: &Value) -> Result<Value, &'static str> {
    let mut query = Query::parse(params)?;
    query.scope = Scope::Builtin;
    project(&query, std::iter::empty())
}

pub(crate) fn project<'a>(
    query: &Query<'_>,
    business: impl Iterator<Item = Description<'a>>,
) -> Result<Value, &'static str> {
    let builtins = (query.scope != Scope::Business)
        .then(builtins)
        .into_iter()
        .flatten()
        .filter(|entry| {
            query.matches_domain(entry.domain)
                && matches_address(query, &entry.target, entry.handler)
        });
    let directory = query.view == View::Directory;
    let mut handlers = Vec::new();
    let mut bytes = 128; // Response keys, count, separators and null description.
    let mut legacy_bytes = 0;
    for entry in business
        .chain(builtins)
        .filter(|entry| query.matches_message(entry))
    {
        let (instance_id, status) = entry.generation.unzip();
        let kind = if entry.generation.is_none() {
            Some("builtin")
        } else if directory || query.scope == Scope::All {
            Some("business")
        } else {
            None
        }; // Preserve the full business wire descriptor.
        let row = Row {
            target: &entry.target,
            domain: entry.domain,
            handler: entry.handler,
            description: purpose(entry.contract),
            kind,
            instance_id,
            status,
            version: directory.then(|| &entry.contract["version"]),
            messages: directory
                .then(|| DirectoryMessages::project(entry.contract, entry.generation.is_none())),
        };
        // Count the projection before copying a contract. Include the repeated route
        // and reserve the top-level description if this is the only matching row.
        let row_bytes = serde_json::to_vec(&row).unwrap().len();
        let route_bytes = serde_json::to_vec(row.target).unwrap().len();
        if !directory {
            // Preserve the existing conservative full business budget.
            if entry.generation.is_some() {
                legacy_bytes += entry.bytes * 2 + entry.target.len() * 4 + 256;
            }
            bytes += entry.bytes + 13; // ,"contract": plus bounded delimiter overhead.
        }
        bytes += row_bytes + route_bytes + 2;
        let single_description_bytes = if handlers.is_empty() {
            serde_json::to_vec(row.description).unwrap().len()
        } else {
            0
        };
        if bytes > RESPONSE_BUDGET || legacy_bytes > RESPONSE_BUDGET {
            return Err(LIMIT);
        }
        let mut projected = serde_json::to_value(row).unwrap();
        if !directory {
            projected["contract"] = entry.contract.clone();
        }
        handlers.push((entry.target, projected, single_description_bytes));
    }
    handlers.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    if handlers.len() == 1 && bytes + handlers[0].2 > RESPONSE_BUDGET {
        return Err(LIMIT);
    }
    let description = (handlers.len() == 1).then(|| handlers[0].1["description"].clone());
    let mut routes = Vec::with_capacity(handlers.len());
    let rows: Vec<_> = handlers
        .into_iter()
        .map(|(target, row, _)| {
            routes.push(target);
            row
        })
        .collect();
    Ok(Value::Object(
        [
            ("count".into(), json!(rows.len())),
            (
                "routes".into(),
                Value::Array(routes.into_iter().map(Value::String).collect()),
            ),
            ("handlers".into(), Value::Array(rows)),
            ("description".into(), description.unwrap_or(Value::Null)),
        ]
        .into_iter()
        .collect(),
    ))
}

pub(crate) fn matches_address(query: &Query<'_>, target: &str, handler: &str) -> bool {
    matches_filter(query.target, target) && matches_filter(query.handler, handler)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_budget_applies_to_the_selected_projection() {
        let contract = json!({
            "name":"read","purpose":"Read fixture data","version":1,
            "messages":[{"message_type":"Read","data_schema":{"description":"x".repeat(120_000)}}],
        });
        let bytes = serde_json::to_vec(&contract).unwrap().len() + 1;
        let domains: Vec<_> = (0..16).map(|i| format!("worker_{i:02}")).collect();
        let descriptions = || {
            domains.iter().map(|domain| Description {
                target: format!("{domain}.read"),
                domain,
                handler: "read",
                contract: &contract,
                bytes,
                generation: Some((1, DomainStatus::Active)),
            })
        };
        let params = json!({"view":"directory"});
        let directory = project(&Query::parse(&params).unwrap(), descriptions()).unwrap();
        assert_eq!(directory["count"], 16);
        assert!(
            directory["handlers"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row.get("contract").is_none())
        );
        let full = Query::business(None, None, None, false);
        assert_eq!(project(&full, descriptions()), Err(LIMIT));

        let oversized_summary =
            json!({"purpose":"x".repeat(RESPONSE_BUDGET),"version":1,"messages":[]});
        let row = Description {
            target: "worker.read".into(),
            domain: "worker",
            handler: "read",
            contract: &oversized_summary,
            bytes: 0,
            generation: Some((1, DomainStatus::Active)),
        };
        assert_eq!(
            project(&Query::parse(&params).unwrap(), std::iter::once(row)),
            Err(LIMIT)
        );
    }
}
