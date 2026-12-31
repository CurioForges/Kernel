use std::collections::HashMap;
use std::sync::Arc;

use jsonschema::{PatternOptions, Validator};
use serde_json::{Value, json};

pub(crate) const MAX_REGISTRATION_BYTES: usize = 1024 * 1024;
pub(crate) const MAX_HANDLERS: usize = 128;
pub(crate) const MAX_MESSAGES: usize = 32;
pub(crate) const MAX_SCHEMA_BYTES: usize = 16 * 1024;
const DRAFT: &str = "https://json-schema.org/draft/2020-12/schema";

pub(crate) type Handlers = HashMap<String, Arc<HandlerContract>>;

pub(crate) struct HandlerContract {
    pub(crate) definition: Value,
    pub(crate) bytes: usize,
    messages: HashMap<String, Arc<MessageContract>>,
    caller_defined: Option<Arc<MessageContract>>,
}

impl HandlerContract {
    pub(crate) fn message(&self, message_type: &str) -> Option<Arc<MessageContract>> {
        self.messages.get(message_type).or(self.caller_defined.as_ref()).cloned()
    }
}

pub(crate) struct MessageContract {
    pub(crate) params: Validator,
    pub(crate) data: Validator,
    pub(crate) result: Validator,
    pub(crate) chunk: Option<Validator>,
    pub(crate) session: bool,
    pub(crate) params_rejection_code: Option<String>,
}

pub(crate) fn error(
    code: &str,
    target: &str,
    message_type: Option<&str>,
    field: &str,
    schema_path: &str,
) -> Value {
    let mut result = json!({
        "error": code,
        "target": target,
        "message_type": message_type,
        "field": field,
        "schema_path": schema_path,
    });
    if schema_path.ends_with("/x-atelier-c4") {
        result["reason"] = json!(
            "Pass a C4 file object returned by StorageObjectPut/Get and open its relative access_path. Do not pass a physical path."
        );
    }
    result
}

fn valid_label(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

// Bound both document depth and the expanded work through local references.
// Visit only schema positions. A property named "$ref", for example, is ordinary data.
fn bounded_schema(schema: &Value, root: &Value, depth: usize, budget: &mut usize) -> bool {
    if depth > 32 || *budget == 0 {
        return false;
    }
    *budget -= 1;
    let Some(object) = schema.as_object() else {
        return true; // The library checks the shape.
    };
    if object.get("$schema").is_some_and(|v| v != DRAFT)
        || object.contains_key("$dynamicRef")
        || (depth != 0 && object.contains_key("$id"))
    {
        return false;
    }
    if let Some(reference) = object.get("$ref") {
        let resolved = reference
            .as_str()
            .and_then(|r| r.strip_prefix('#'))
            .filter(|p| p.starts_with('/') && !p.contains('%'))
            .and_then(|p| root.pointer(p));
        if !resolved.is_some_and(|value| bounded_schema(value, root, depth + 1, budget)) {
            return false;
        }
    }
    object
        .iter()
        .all(|(keyword, value)| match keyword.as_str() {
            "$defs" | "properties" | "patternProperties" | "dependentSchemas" => value
                .as_object()
                .into_iter()
                .flat_map(|map| map.values())
                .all(|child| bounded_schema(child, root, depth + 1, budget)),
            "allOf" | "anyOf" | "oneOf" | "prefixItems" => value
                .as_array()
                .into_iter()
                .flatten()
                .all(|child| bounded_schema(child, root, depth + 1, budget)),
            "items"
            | "contains"
            | "additionalProperties"
            | "propertyNames"
            | "not"
            | "if"
            | "then"
            | "else"
            | "unevaluatedProperties"
            | "unevaluatedItems" => bounded_schema(value, root, depth + 1, budget),
            _ => true,
        })
}

type Hub = Arc<parking_lot::Mutex<crate::ObjectHub>>;
type Binding = Arc<std::sync::OnceLock<std::sync::Weak<parking_lot::Mutex<crate::ObjectHub>>>>;
struct FileReference(Binding);

impl<'i> jsonschema::Keyword<'i> for FileReference {
    fn validate(&self, value: &'i Value) -> Result<(), jsonschema::ValidationError<'i>> {
        if self.is_valid(value) {
            Ok(())
        } else {
            Err(jsonschema::ValidationError::custom("invalid C4 object"))
        }
    }
    fn is_valid(&self, value: &'i Value) -> bool {
        let (Some(owner), Some(path), Some(access)) = (
            value["owner"].as_str(),
            value["virtual_path"].as_str(),
            value["access_path"].as_str(),
        ) else {
            return false;
        };
        if value.get("physical_path").is_some()
            || access != crate::ObjectHub::access_path(owner, path)
        {
            return false;
        }
        // Registration examples describe a shape and need no live objects.
        match self.0.get() {
            None => crate::ObjectHub::logical_key(owner, path).is_ok(),
            Some(hub) => hub
                .upgrade()
                .is_some_and(|h| h.lock().contains(owner, path)),
        }
    }
}

fn validator(
    binding: Binding,
    schema: &Value,
    target: &str,
    message_type: Option<&str>,
    field: &str,
) -> Result<Validator, Value> {
    let invalid = |code, path: &str| error(code, target, message_type, field, path);
    if serde_json::to_vec(schema).unwrap().len() > MAX_SCHEMA_BYTES
        || !bounded_schema(schema, schema, 0, &mut 512)
    {
        return Err(invalid("unsupported_handler_schema", ""));
    }
    jsonschema::draft202012::options()
        .offline()
        .with_keyword("x-atelier-c4", move |_, value, _| {
            if value != true {
                return Err(jsonschema::ValidationError::schema(
                    "expected x-atelier-c4 true",
                ));
            }
            Ok(Box::new(FileReference(binding.clone())))
        })
        .with_pattern_options(
            PatternOptions::fancy_regex()
                .backtrack_limit(10_000)
                .size_limit(256 * 1024)
                .dfa_size_limit(256 * 1024),
        )
        .build(schema)
        .map_err(|e| invalid("invalid_handler_schema", &e.schema_path().to_string()))
}

pub(crate) fn compile(domain: &str, handlers: &Value, hub: &Hub) -> Result<Handlers, Value> {
    compile_definitions(domain, handlers, Some(hub))
}

pub(crate) fn compile_native(handlers: &Value) -> Result<Handlers, Value> {
    compile_definitions(crate::core::protocol::KERNEL_DOMAIN_ID, handlers, None)
}

fn compile_definitions(domain: &str, handlers: &Value, hub: Option<&Hub>) -> Result<Handlers, Value> {
    let binding = Binding::default();
    let native = hub.is_none();
    let batch_error = |code| error(code, domain, None, "handlers", "");
    let list = handlers
        .as_array()
        .filter(|list| !list.is_empty())
        .ok_or_else(|| batch_error("handler_contract_required"))?;
    if list.len() > MAX_HANDLERS || serde_json::to_vec(list).unwrap().len() > MAX_REGISTRATION_BYTES
    {
        return Err(batch_error("handler_contract_limit"));
    }
    let mut compiled = HashMap::with_capacity(list.len());
    for (index, definition) in list.iter().enumerate() {
        let name = definition["name"]
            .as_str()
            .filter(|name| valid_label(name) && !name.contains('.'))
            .ok_or_else(|| {
                error(
                    if definition.is_object() {
                        "invalid_handler_name"
                    } else {
                        "handler_contract_required"
                    },
                    domain,
                    None,
                    &format!("handlers/{index}/name"),
                    "",
                )
            })?;
        let target = format!("{domain}.{name}");
        let invalid = |code, field| error(code, &target, None, field, "");
        if compiled.contains_key(name) {
            return Err(invalid("duplicate_handler", "name"));
        }
        if definition["purpose"]
            .as_str()
            .is_none_or(|s| s.trim().is_empty())
        {
            return Err(invalid("handler_contract_required", "purpose"));
        }
        if definition["version"].as_u64().is_none_or(|v| v == 0) {
            return Err(invalid("handler_contract_required", "version"));
        }
        let specs = definition["messages"]
            .as_array()
            .filter(|specs| !specs.is_empty() && specs.len() <= MAX_MESSAGES)
            .ok_or_else(|| invalid("invalid_handler_messages", "messages"))?;
        let mut messages = HashMap::with_capacity(specs.len());
        let mut caller_defined = None;
        for spec in specs {
            let message_type = match spec.get("message_type_mode").map(Value::as_str) {
                None => Some(spec["message_type"].as_str()
                    .filter(|s| valid_label(s))
                    .ok_or_else(|| invalid("invalid_handler_message_type", "message_type"))?),
                Some(Some("caller_defined")) if spec.get("message_type").is_none() => None,
                _ => return Err(invalid("invalid_handler_message_type", "message_type_mode")),
            };
            if message_type.map_or(caller_defined.is_some(), |kind| messages.contains_key(kind)) {
                return Err(error(
                    "duplicate_handler_message_type",
                    &target,
                    message_type,
                    if message_type.is_some() { "message_type" } else { "message_type_mode" },
                    "",
                ));
            }
            let compile_field = |field| {
                let schema = spec.get(field).ok_or_else(|| {
                    error(
                        "handler_contract_required",
                        &target,
                        message_type,
                        field,
                        "",
                    )
                })?;
                validator(binding.clone(), schema, &target, message_type, field)
            };
            let chunk = match spec.get("result_mode").map(Value::as_str) {
                None | Some(Some("single")) => None,
                Some(Some("stream")) => Some(compile_field("chunk_schema")?),
                _ => {
                    return Err(error(
                        "invalid_handler_result_mode",
                        &target,
                        message_type,
                        "result_mode",
                        "",
                    ));
                }
            };
            let contract = MessageContract {
                params: compile_field("params_schema")?,
                data: compile_field("data_schema")?,
                result: compile_field("result_schema")?,
                chunk,
                params_rejection_code: if native {
                    spec["params_schema"]["x-atelier-rejection-code"].as_str().map(str::to_owned)
                } else {
                    None
                },
                session: match spec.get("interaction_mode").map(Value::as_str) {
                    None | Some(Some("ordinary")) => false,
                    Some(Some("session")) => true,
                    _ => return Err(error(
                        "invalid_handler_interaction_mode", &target, message_type,
                        "interaction_mode", "",
                    )),
                },
            };
            let examples = [
                ("params", &contract.params),
                ("data", &contract.data),
                ("result", &contract.result),
            ];
            for (field, validator) in examples
                .into_iter()
                .chain(contract.chunk.as_ref().map(|schema| ("chunk", schema)))
            {
                let path = format!("example/{field}");
                let example = spec["example"]
                    .get(field)
                    .filter(|v| field != "params" || v.is_object())
                    .ok_or_else(|| {
                        error(
                            "invalid_handler_example",
                            &target,
                            message_type,
                            &path,
                            "",
                        )
                    })?;
                if let Err(e) = validator.validate(example) {
                    return Err(error(
                        "invalid_handler_example",
                        &target,
                        message_type,
                        &path,
                        &e.schema_path().to_string(),
                    ));
                }
            }
            let contract = Arc::new(contract);
            if let Some(kind) = message_type {
                messages.insert(kind.into(), contract);
            } else {
                caller_defined = Some(contract);
            }
        }
        compiled.insert(
            name.into(),
            Arc::new(HandlerContract {
                bytes: serde_json::to_vec(definition).unwrap().len() + 1,
                definition: definition.clone(),
                messages,
                caller_defined,
            }),
        );
    }
    if let Some(hub) = hub {
        let _ = binding.set(Arc::downgrade(hub));
    }
    Ok(compiled)
}
