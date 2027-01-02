//! Native handler contracts and the adjacent frame and event protocols.
use std::sync::LazyLock;

use serde_json::{Value, json};

use crate::core::protocol::*;
use crate::services::logs::logging::LOG_PAGE_MAX_ROWS;
use crate::services::objects::file_type_for;

pub(super) fn catalog() -> &'static [(&'static str, Value, usize)] {
    static CATALOG: LazyLock<Vec<(&str, Value, usize)>> = LazyLock::new(|| {
        [
            (
                KERNEL_REGISTRY_TARGET,
                "Handler registration and discovery",
                registry(),
            ),
            (
                KERNEL_STORAGE_TARGET,
                "Domain records and C4 file objects",
                storage(),
            ),
            (
                KERNEL_LOGGER_TARGET,
                "Structured logs and live progress",
                logger(),
            ),
            (
                KERNEL_TELEMETRY_TARGET,
                "Live domain telemetry",
                stream(KERNEL_TELEMETRY_TARGET),
            ),
            (
                KERNEL_NOTIFY_TARGET,
                "Domain notifications and alerts",
                stream(KERNEL_NOTIFY_TARGET),
            ),
            (
                KERNEL_RUNTIME_TARGET,
                "Runtime topology and diagnostics",
                runtime(),
            ),
            (
                KERNEL_OBSERVER_TARGET,
                "Message and domain lifecycle observation",
                observer(),
            ),
            (
                KERNEL_EVENTS_TARGET,
                "Directed events from committed runtime state",
                domain_events(),
            ),
            (
                KERNEL_SUPERVISOR_TARGET,
                "Managed process lifecycle",
                supervisor(),
            ),
        ]
        .into_iter()
        .map(|(target, purpose, messages)| {
            let (_, name) = parse_target_address(target).unwrap();
            let contract =
                json!({"name": name, "purpose": purpose, "version": 1, "messages": messages});
            let bytes = serde_json::to_vec(&contract).unwrap().len() + 1;
            (target, contract, bytes)
        })
        .collect()
    });
    &CATALOG
}

pub(crate) fn handler_definitions() -> Value {
    Value::Array(catalog().iter().map(|(_, description, _)| {
        let mut definition = description.clone();
        let messages = definition["messages"].as_array_mut().unwrap();
        messages.retain(|message| message["protocol"] == "domain_message");
        // QueryObserver has historically advertised its fixed name and the
        // same schema for other caller-defined names in a single entry.
        if let Some(shared) = messages.iter().find(|message| message["accepts_other_message_types"] == true) {
            let mut fallback = shared.clone();
            let fields = fallback.as_object_mut().unwrap();
            fields.remove("message_type");
            fields.insert("message_type_mode".into(), json!("caller_defined"));
            messages.push(fallback);
        }
        definition
    }).collect())
}

fn object(required: &[&str], properties: Value) -> Value {
    json!({"type": "object", "required": required, "properties": properties})
}

fn string() -> Value {
    json!({"type": "string"})
}
fn integer() -> Value {
    json!({"type": "integer"})
}
fn count() -> Value {
    json!({"type": "integer", "minimum": 0})
}
fn boolean() -> Value {
    json!({"type": "boolean"})
}
fn array(items: Value) -> Value {
    json!({"type": "array", "items": items})
}
fn exact(value: Value) -> Value {
    json!({"const": value})
}

fn example(params: Value, data: Value, result: Value) -> Value {
    json!({"params": params, "data": data, "result": result})
}

fn message(
    name: &str,
    purpose: &str,
    params: Value,
    data: Value,
    result: Value,
    example: Value,
) -> Value {
    json!({
        "message_type": name, "purpose": purpose, "protocol": "domain_message",
        "reply": "completed_receipt", "params_schema": params, "data_schema": data,
        "result_schema": result, "example": example,
    })
}

fn query(
    name: &str,
    purpose: &str,
    params: Value,
    result: Value,
    input: Value,
    output: Value,
) -> Value {
    message(
        name,
        purpose,
        params,
        json!(true),
        result,
        example(input, json!({}), output),
    )
}

fn subscription(target: &str, name: &str, status: &str, purpose: &str, params: Value) -> Value {
    let result = json!({"status": status, "target": target});
    query(
        name,
        purpose,
        params,
        exact(result.clone()),
        json!({}),
        result,
    )
}

fn domain_events() -> Vec<Value> {
    let subscribed = json!({
        "status": "subscribed",
        "target": KERNEL_EVENTS_TARGET,
        "subscription_id": "7a43d524-ec8e-4b51-af75-820b23dbc28e",
    });
    let data = json!({
        "type": "object",
        "required": ["kind", "event_id", "subscription_id", "sequence", "timestamp", "recipient"],
        "properties": {
            "kind": {"enum": ["snapshot_item", "snapshot_complete", "snapshot_failed", "change"]},
            "event_id": string(),
            "subscription_id": string(),
            "sequence": {"type":"integer", "minimum":1},
            "timestamp": integer(),
            "recipient": object(&["domain_id", "instance_id"],
                json!({"domain_id": string(), "instance_id": count()})),
            "object": object(&["type", "id"], json!({"type": string(), "id": true})),
            "state": true,
            "event_type": string(),
            "cause": string(),
            "reason": string(),
        },
        "allOf": [
            {"if":{"properties":{"kind":{"const":"snapshot_item"}}},
             "then":{"required":["object","state"]}},
            {"if":{"properties":{"kind":{"const":"snapshot_failed"}}},
             "then":{"required":["reason"]}},
            {"if":{"properties":{"kind":{"const":"change"}}},
             "then":{"required":["object","state","event_type","cause"]}},
        ],
    });
    vec![
        query(
            MSG_SUBSCRIBE_DOMAIN_EVENTS,
            "Subscribe this generation to its current objects and subsequent committed changes.",
            json!(true),
            object(&["target", "status", "subscription_id"], json!({
                "target": exact(json!(KERNEL_EVENTS_TARGET)),
                "status": exact(json!("subscribed")),
                "subscription_id": string(),
            })),
            json!({}),
            subscribed,
        ),
        subscription(
            KERNEL_EVENTS_TARGET,
            MSG_UNSUBSCRIBE_DOMAIN_EVENTS,
            "unsubscribed",
            "Stop accepting new events for this generation's subscription.",
            json!(true),
        ),
        event(
            MSG_SYSTEM_DOMAIN_EVENT,
            "An ordered snapshot item, completion or failure marker, or committed change. Storage association changes use the same subscription.",
            exact(json!({})),
            data,
            json!({}),
            json!({
                "kind": "snapshot_complete",
                "event_id": "1d28b1fa-fd4c-40fe-b4d7-21d5ff29976c",
                "subscription_id": "7a43d524-ec8e-4b51-af75-820b23dbc28e",
                "sequence": 1,
                "timestamp": 1700000000000_i64,
                "recipient": {"domain_id": "worker", "instance_id": 42},
            }),
        ),
    ]
}

fn event(
    name: &str,
    purpose: &str,
    params: Value,
    data: Value,
    sample_params: Value,
    sample_data: Value,
) -> Value {
    json!({
        "message_type": name, "purpose": purpose, "protocol": "kernel_to_domain_event",
        "reply": "none", "params_schema": params, "data_schema": data,
        "result_schema": null, "example": {"params": sample_params, "data": sample_data},
    })
}

fn registry() -> Vec<Value> {
    let summary = object(
        &["target", "domain", "handler", "description"],
        json!({
            "target": string(), "domain": string(), "handler": string(), "description": string(),
            "instance_id": count(), "status": string(), "kind": {"enum":["builtin","business"]},
            "version": count(), "message_types": array(string()), "frame_types": array(string()),
            "caller_defined_message_types": {"const":true}, "accepts_other_message_types": {"const":true},
            "contract": object(&["name","purpose","version","messages"], json!({
                "name":string(),"purpose":string(),"version":count(),"messages":array(json!({"type":"object"}))
            })),
        }),
    );
    vec![
        query(
            MSG_REGISTER_HANDLERS,
            "Compile a nonempty batch of strict business contracts and publish it atomically for the calling generation. Candidate routes stay private until cutover. Schemas use JSON Schema 2020-12 with bounded local references. Each example must validate. Each handler has a nonempty purpose and positive version. x-atelier-c4:true declares a published C4 reference; the kernel checks owner, virtual_path, matching relative access_path, and rejects physical_path only in the declared slot. Registration examples need valid logical names but no live object.",
            object(&[], json!({"handlers":{"description":format!("Batch of named handler contracts. The registration compiler checks the whole batch and returns detailed registration errors. Current limits: {} handlers per batch, {} serialized bytes per batch, {} messages per handler, {} serialized bytes per schema; only bounded local references.", crate::handler_contracts::MAX_HANDLERS, crate::handler_contracts::MAX_REGISTRATION_BYTES, crate::handler_contracts::MAX_MESSAGES, crate::handler_contracts::MAX_SCHEMA_BYTES)}})),
            object(
                &["domain", "status", "registered_routes", "handlers"],
                json!({
                    "domain":string(),"status":{"enum":["active","candidate_ready"]},
                    "registered_routes":array(string()),"handlers":array(summary.clone()),
                }),
            ),
            json!({"handlers":[{"name":"ping","purpose":"Health probe","version":1,"messages":[{
                "message_type":"Ping","params_schema":{"const":{}},"data_schema":{"const":{}},
                "result_schema":{"const":{"ok":true}},"example":{"params":{},"data":{},"result":{"ok":true}}
            }]}]}),
            json!({"domain":"worker","status":"active","registered_routes":["worker.ping"],
                "handlers":[{"target":"worker.ping","domain":"worker","handler":"ping","description":"Health probe"}]}),
        ),
        query(
            MSG_UNREGISTER_HANDLERS,
            "Remove the active calling generation's registered handlers.",
            json!(true),
            object(
                &["domain", "unregistered_routes"],
                json!({"domain":string(),"unregistered_routes":array(string())}),
            ),
            json!({}),
            json!({"domain":"worker","unregistered_routes":["worker.ping"]}),
        ),
        query(
            MSG_QUERY_HANDLERS,
            "Describe registered business and built-in handlers. Default full/business preserves the legacy response. Candidate generations are private. Empty string filters are unset; message_type selects targets declaring that literal type, preserving each matching contract in full. A response exceeding the discovery budget returns handler_discovery_limit; request directory or narrow the filters.",
            object(
                &[],
                json!({"view":{"examples":["directory","full"],"default":"full"},
                "scope":{"examples":["business","builtin","all"],"default":"business"},
                "domain":{"description":"Domain ID filter."},"target":{"description":"Full address filter."},
                "handler":{"description":"Handler name filter."},"message_type":{"description":"Literal message type filter."},
                "include_inactive":{"default":false}}),
            ),
            object(
                &["count", "routes", "handlers", "description"],
                json!({"count":count(),"routes":array(string()),
                "handlers":array(summary),"description":{"type":["string","null"]}}),
            ),
            json!({"view":"directory","scope":"all","target":"worker.missing"}),
            json!({"count":0,"routes":[],"handlers":[],"description":null}),
        ),
    ]
}

fn storage() -> Vec<Value> {
    let record = object(
        &[
            "record_id",
            "message_id",
            "category",
            "message_type",
            "params",
            "data",
            "created_at",
            "updated_at",
        ],
        json!({
            "record_id":string(),"message_id":string(),"category":string(),"message_type":string(),
            "params":true,"data":true,"created_at":integer(),"updated_at":integer(),
        }),
    );
    let file = object(
        &[
            "owner",
            "virtual_path",
            "access_path",
            "size",
            "file_type",
            "created_at",
            "updated_at",
        ],
        json!({
            "owner":string(),"virtual_path":string(),"access_path":string(),"size":count(),
            "file_type":{"type":"string","description":"MIME type inferred from virtual_path."},"created_at":integer(),"updated_at":integer(),
        }),
    );
    let file_example = json!({"owner":"worker","virtual_path":"out/clip.bin","access_path":"objects/worker/out/clip.bin",
        "size":3,"file_type":file_type_for("out/clip.bin"),"created_at":1700000000000_i64,"updated_at":1700000000000_i64});
    let id = json!({"type":"string","pattern":"\\S"});
    let owner_path = object(
        &[],
        json!({"owner":{"description":"Defaults to the caller."},"virtual_path":{"description":"Required logical path for the object."}}),
    );
    let page_order = json!({
        "type":"object","additionalProperties":false,"required":["column"],
        "properties":{"column":{"enum":["created_at","updated_at","data","params"]},"key":string(),
            "type":{"enum":["integer","string"]},"direction":{"enum":["asc","desc"],"default":"asc"}},
        "if":{"properties":{"column":{"enum":["data","params"]}}},
        "then":{"required":["key","type"]},
        "else":{"not":{"anyOf":[{"required":["key"]},{"required":["type"]}]}}
    });
    let query_params = json!({
        "type":"object",
        "x-atelier-rejection-code":"invalid_storage_query",
        "properties":{"domain":string(),"target_domain":string(),"record_id":string(),
            "category":string(),"filter":{"type":"object"},"page":boolean(),"limit":{"type":"integer","minimum":0,"description":"Defaults to 500 for lists and pages only. For the nonpaged list, limit=0 returns at most one matching record; paging requires a positive limit."},
            "order_by":page_order,"cursor":{"type":["string","null"]},"aggregate":{"enum":["count","exists"]}},
        "examples":[{"category":"jobs","aggregate":"count"},{"record_id":"r1","aggregate":"exists"}],
        "dependentSchemas":{"aggregate":{"properties":{
            "domain":{"pattern":"\\S"},"target_domain":{"pattern":"\\S"},
            "limit":false,"page":false,"order_by":false,"cursor":false}}},
        "if":{"required":["page"],"properties":{"page":{"const":true}}},
        "then":{"properties":{"limit":{"minimum":1,"maximum":2000},"domain":{"pattern":"\\S"},"target_domain":{"pattern":"\\S"}}},
        "else":{"not":{"anyOf":[{"required":["order_by"]},{"required":["cursor"]}]}}
    });
    let mut messages = vec![
        message(
            MSG_STORAGE_INSERT,
            "Insert in the calling domain's store. Blank record_id/category use the message ID/type. A matching stored message_id is an idempotent replay. The boolean upsert defaults to true, so a different message_id replaces the record unless upsert=false, which yields DuplicateRecord. Active association changes are atomic.",
            object(
                &[],
                json!({"domain":string(),"target_domain":string(),"record_id":string(),"category":string(),
                    "upsert":{"type":"boolean","default":true},"permanent":{"type":"boolean","default":false,"description":"true inserts or promotes to permanent storage; false or omitted preserves an existing permanent record and otherwise uses the temporary lifecycle."},"expected_revision":association_revisions()}),
            ),
            json!(true),
            json!({"type":"object","required":["domain","record_id","inserted"],"properties":{
                "domain":string(),"record_id":string(),"inserted":boolean(),"category":string(),
                "upserted":{"const":true},"idempotent_replay":{"const":true}},
                "oneOf":[{"required":["category"],"properties":{"inserted":{"const":true}}},
                    {"required":["upserted"],"properties":{"inserted":{"const":false}}},
                    {"required":["idempotent_replay"],"properties":{"inserted":{"const":false}}}]}),
            example(
                json!({"record_id":"r1","category":"jobs"}),
                json!({"state":"ready"}),
                json!({"domain":"worker","record_id":"r1","category":"jobs","inserted":true}),
            ),
        ),
        query(
            MSG_STORAGE_QUERY,
            "Query the calling or selected domain's store. Filter keys match data or params. Lists use created_at/record_id order by default. Paging supports signed cursors, selected ordering and a 2 MiB page budget. List and page count is the number of returned items. Returning a temporary business record renews its activity; aggregate count or exists returns only domain and the requested field for all matches in one read snapshot and does not renew records. Temporary records expire after three days of inactivity, using UTC daily storage; permanent records do not expire. Historical log reads are independent and do not renew logs. Invalid modes or combinations with limit, page, order_by or cursor yield invalid_storage_query.",
            query_params,
            json!({"type":"object","required":["domain"],"properties":{
                "domain":string(),"count":count(),"exists":boolean(),"items":array(record),"has_more":boolean(),"next_cursor":{"type":["null","string"]}},
                "oneOf":[{"required":["count"]},{"required":["exists"]}],
                "examples":[{"domain":"worker","count":2},{"domain":"worker","exists":true}],
                "dependentRequired":{"items":["count"],"has_more":["items","next_cursor"],"next_cursor":["items","has_more"]}}),
            json!({"domain":"worker","category":"jobs","page":true,"limit":20}),
            json!({"domain":"worker","count":0,"items":[],"has_more":false,"next_cursor":null}),
        ),
        message(
            MSG_STORAGE_UPDATE,
            "Patch data recursively by default, or replace it with patch=false. Active associations synchronize atomically. expected_revision maps group IDs to revisions.",
            object(
                &["record_id"],
                json!({"domain":string(),"target_domain":string(),"record_id":id,"patch":{"type":"boolean","default":true},
                    "permanent":{"type":"boolean","default":false,"description":"true inserts or promotes to permanent storage; false or omitted preserves an existing permanent record and otherwise uses the temporary lifecycle."},"expected_revision":association_revisions()}),
            ),
            json!(true),
            json!({"type":"object","required":["record_id","updated_count"],"properties":{
                "record_id":string(),"updated_count":{"enum":[0,1]},"data":true},
                "if":{"properties":{"updated_count":{"const":1}}},"then":{"required":["data"]}}),
            example(
                json!({"record_id":"r1"}),
                json!({"state":"done"}),
                json!({"record_id":"r1","updated_count":1,"data":{"state":"done"}}),
            ),
        ),
        query(
            MSG_STORAGE_DELETE,
            "Delete matching records from the calling domain. record_id takes precedence over category. A matching association member rejects the entire delete.",
            json!({"type":"object","anyOf":[{"required":["record_id"]},{"required":["category"]}],
                "properties":{"domain":string(),"target_domain":string(),"record_id":string(),"category":string()}}),
            object(&["deleted_count"], json!({"deleted_count":count()})),
            json!({"record_id":"r1"}),
            json!({"deleted_count":1}),
        ),
        query(
            MSG_STORAGE_OBJECT_PUT,
            "Publish a closed TMP in the caller working directory. Creates in the caller namespace or replaces an existing object of any owner.",
            object(
                &[],
                json!({"owner": string(),"virtual_path":{"description":"Required logical path."},"staging_path":{"description":"Relative TMP path in the current generation."}}),
            ),
            file.clone(),
            json!({"virtual_path":"out/clip.bin","staging_path":"clip.bin"}),
            file_example.clone(),
        ),
        query(
            MSG_STORAGE_OBJECT_GET,
            "Look up an object by virtual path; owner defaults to the caller and may identify another domain.",
            owner_path.clone(),
            file.clone(),
            json!({"virtual_path":"out/clip.bin"}),
            file_example.clone(),
        ),
        query(
            MSG_STORAGE_OBJECT_DELETE,
            "Delete the indexed file and its entry; owner defaults to the caller. A missing object returns deleted=false.",
            owner_path,
            json!({"oneOf":[{"const":{"deleted":true}},{"const":{"deleted":false,"reason":"object_not_found"}}]}),
            json!({"virtual_path":"out/clip.bin"}),
            json!({"deleted":true}),
        ),
        query(
            MSG_STORAGE_OBJECT_LIST,
            "List file objects for the caller or selected owner.",
            object(&[], json!({"owner":{"description":"Defaults to the caller."}})),
            object(&["objects"], json!({"objects":array(file)})),
            json!({"owner":"worker"}),
            json!({"objects":[file_example]}),
        ),
    ];
    messages.push(association_query());
    messages
}

fn association_revisions() -> Value {
    json!({"type":"object",
           "additionalProperties":{"type":"string","minLength":1}})
}

fn association_query() -> Value {
    use crate::services::storage::associations::{MAX_ID, MAX_PATH};

    let id = json!({"type":"string","pattern":"\\S","maxLength":MAX_ID});
    let mut member = json!({"type":"object","additionalProperties":false,
        "required":["domain","record_id","path"],
        "properties":{"domain":{"type":"string","pattern":"^[A-Za-z0-9_]+$","maxLength":MAX_ID},
        "record_id":id,"path":{"type":"string","pattern":"^(/([^~/]|~[01])*)+$","maxLength":MAX_PATH}}});
    let params = json!({"type":"object","additionalProperties":false,
        "properties":{"group_id":id},"examples":[{},{"group_id":"job-status"}]});
    member["required"].as_array_mut().unwrap().push(json!("authorized"));
    member["properties"]["authorized"] = boolean();
    let group = json!({"type":"object","additionalProperties":false,
        "required":["group_id","state","revision","members"],"properties":{
        "group_id":id,"state":{"enum":["active","suspended"]},"revision":string(),
        "members":{"type":"array","items":member}}});
    let result = json!({"oneOf":[group, {
        "type":"object","additionalProperties":false,"required":["groups"],
        "properties":{"groups":array(group)},"examples":[{"groups":[]}]
    }]});
    let active = json!({"group_id":"job-status","state":"active","revision":"9fb2ce64-fe85-4499-a901-4effc600ce11","members":[
        {"domain":"dashboard","record_id":"row9","path":"/item/status","authorized":false},
        {"domain":"worker","record_id":"r1","path":"/state","authorized":true},
    ]});
    message(MSG_STORAGE_ASSOCIATION_QUERY,
        "Discover all association groups and member bindings as groups (empty when none), or pass group_id for one group's state, revision and bindings. Any authenticated domain can read committed metadata, including offline members and suspended groups. An unknown group returns association_not_found. Always uses ephemeral infrastructure delivery; caller business delivery intent does not override this policy.",
        params, exact(json!({})), result,
        example(json!({"group_id":"job-status"}), json!({}), active))

}

fn logger() -> Vec<Value> {
    // Description-only properties preserve the existing validator:
    // sparse/unverified context and future extra fields remain accepted.
    let causal = json!({"type":"object","description":"Optional kernel-assigned context on actual log and progress records. A log without context omits causal; unverified context can contain only event and attribution. Historical terminals carry their verified producing period and the period's existing log group, when available.","properties":{
            "event":{"description":"log for ordinary log records and existing live context; progress_terminal for retained progress terminals."},
            "attribution":{"description":"root, verified or unverified; unverified does not establish a parent."},
            "message_id":{"description":"Current executing message ID (string, when established)."},
            "logical_id":{"description":"Logical submission ID shared by the message's targets (string)."},
            "kernel_instance":{"description":"Kernel instance identity (string)."},
            "source_message_id":{"description":"Direct source message ID, string or null; not necessarily the effective display parent."},
            "source_route":{"description":"Direct source handler route, string or null."},
            "source_period_instance":{"description":"Direct source explicit period instance, integer or null."},
            "source_domain":{"description":"Authenticated submitting domain (string)."},
            "source_generation":{"description":"Source generation, integer or null."},
            "target":{"description":"Current message target (string)."},
            "producer_domain":{"description":"Authenticated log producer (string)."},
            "producer_generation":{"description":"Producer generation (integer)."},
            "producer_route":{"description":"Current handler or explicit named period route (string)."},
            "attempt":{"description":"Current message and execution generation identity (string)."},
            "period_id":{"description":"Actual producing period ID (string); for a handler root the message ID."},
            "period_instance":{"description":"Explicit named child period instance (integer); omitted for implicit handler period."},
            "period_name":{"description":"Explicit named period name (string); omitted for implicit handler period."},
            "sequence":{"description":"Journal-accepted record sequence within the kernel instance (integer)."},
            "event_id":{"description":"Unique journal event identity, instance plus sequence (string)."},
            "group_id":{"description":"First ordinary log event ID of the producing period under its effective parent (string). A terminal reuses the period's existing group, when available."},
            "parent_group_id":{"description":"Nearest ancestor with an accepted log group, string or null if none."},
            "parent_period_id":{"description":"Period ID of that effective ancestor, string or null if none."}
        }});
    let properties = json!({
        "source_domain":{"type":["string","null"]},"id":{"type":["integer","null"]},
        "ts":{"type":"number"},"level":string(),"layer":string(),"component":string(),
        "message":string(),"phase":string(),"console_only":boolean(),"ephemeral":boolean(),
        "key":{"type":["string","null"]},"frac":{"type":["number","null"]},
        "waiting":boolean(),"done":boolean(),
                "state":{"enum":["running","completed","failed","cancelled",null]},
        "causal":causal,
        "lifecycle":object(&["operation_id","operation","generation","pid","stage"],json!({
            "operation_id":string(),"operation":string(),"generation":{"type":["integer","null"]},
            "pid":{"type":["integer","null"]},"stage":string()
        })),
    });
    let record = object(
        &[
            "source_domain",
            "id",
            "ts",
            "level",
            "layer",
            "component",
            "message",
            "phase",
            "console_only",
            "ephemeral",
            "key",
            "frac",
            "waiting",
            "done",
        ],
        properties.clone(),
    );
    let record_example = json!({"source_domain":"worker","id":null,"ts":1700000000.0,"level":"INFO",
        "layer":"worker","component":"worker","message":"Ready","phase":"","console_only":false,
        "ephemeral":false,"key":null,"frac":null,"waiting":false,"done":false});
    let group = object(
        &["group_id", "parent_group_id", "parent_missing", "summary", "log_count", "child_group_count"],
        json!({
            "group_id":string(),
            "parent_group_id":{"type":["string","null"]},
            "parent_missing":{"type":"boolean","description":"The recorded parent group has no retained records, independent of query filters."},
            "summary":record.clone(),
            "log_count":{"type":"integer","minimum":1,"description":"Matching records in this group, including retained terminals."},
            "child_group_count":{"type":"integer","minimum":0,"description":"Distinct direct child groups with matching records."},
        }),
    );
    let mut log_result = object(&["total", "has_more"], json!({
        "logs":array(record.clone()),"groups":array(group),"total":count(),"has_more":boolean(),
        "next_before_id":{"type":["integer","null"]},
        "next_before_group_id":{"type":["string","null"]},
        "coverage":{"const":"observed"},"records_missed":count(),
        "period_ends_unknown":array(json!({"type":"object"})),
    }));
    log_result["oneOf"] = json!([
        {"required":["logs","next_before_id"]},
        {"required":["groups","next_before_group_id"]},
    ]);
    vec![
        query(
            MSG_QUERY_LOGS,
            "Read imported log history across UTC day files with 72-hour retention. Omit parent_group_id for newest-first raw records and use group_id to select one group's own records. Raw pages use before_id. Set ungrouped_only to true to select raw records without a group ID; omit group selectors. Set parent_group_id to null for true roots and separately marked groups with missing parents, or to a group ID for its direct children. Group pages use before_group_id in descending group ID order. Each summary is the latest matching original record by ID. Keep the same filters for continuations. Retained progress terminals include ephemeral=true, a key, the reported fraction, terminal state and causal.event=progress_terminal. Running updates remain live only.",
            object(
                &[],
                json!({"limit":{"type":"integer","minimum":1,"default":200,
                "description":format!("Clamped to {LOG_PAGE_MAX_ROWS}")},
                "before_id":{"type":["integer","null"],"minimum":1},"layer":string(),"level":string(),
                "group_id":{"type":["string","null"],"minLength":1,"description":"Select raw records belonging to this group. Omit parent_group_id."},
                "ungrouped_only":{"type":"boolean","default":false,"description":"True selects only raw records without a causal group ID, including ungrouped retained terminal progress. Omit group selectors; use before_id."},
                "parent_group_id":{"type":["string","null"],"minLength":1,"description":"Omit for raw records. Null requests roots and marked missing-parent groups. A string requests direct children. Omit group_id and before_id for group pages."},
                "before_group_id":{"type":["string","null"],"minLength":1,"description":"Continue a group page using next_before_group_id with the same parent_group_id and filters."},
                "component":string(),"phase":string(),"since_ts":{"type":["number","null"]},
                "domain_id":string(),"domain":string(),"source_domain":string(),"keyword":string(),"query":string(),"operation_id":{"type":["string","null"],"minLength":1},
                "message_id":string(),"logical_id":string(),"period_instance":{"type":"integer","minimum":1},
                "source_route":string(),"producer_route":string(),"status":string(),
                "source_generation":{"type":"integer","minimum":1},"producer_generation":{"type":"integer","minimum":1},
                "execution_generation":{"type":"integer","minimum":1},"until_ts":{"type":"number"}}),
            ),
            log_result,
            json!({"level":"ERROR","limit":20}),
            json!({"logs":[],"total":0,"has_more":false,"next_before_id":null}),
        ),
        query(
            MSG_QUERY_PROGRESS,
            "Read currently active progress records. Retained progress terminals are available through QueryLogs.",
            json!(true),
            object(
                &["progress", "count"],
                json!({"progress":array(record.clone()),"count":count()}),
            ),
            json!({}),
            json!({"progress":[],"count":0}),
        ),
        subscription(
            KERNEL_LOGGER_TARGET,
            MSG_SUBSCRIBE_LOGS,
            "subscribed",
            "Subscribe to live log and progress records.",
            object(
                &[],
                json!({"level":{"type":"string","description":"Minimum severity; ALL disables filtering."},
                "source_domain":string(),"domain":string()}),
            ),
        ),
        subscription(
            KERNEL_LOGGER_TARGET,
            MSG_UNSUBSCRIBE_LOGS,
            "unsubscribed",
            "Stop receiving live logs and progress.",
            json!(true),
        ),
        json!({
            "frame_type":"log","purpose":"Submit a structured log or progress update. The kernel binds source_domain to the pipe identity.",
            "protocol":"domain_to_kernel_frame","reply":"none",
            "data_schema":{"anyOf":[object(&["record"],json!({"record":object(&[],properties.clone())})),
                object(&[],properties)]},
            "result_schema":null,"example":{"data":{"record":{"level":"INFO","message":"Ready"}}},
        }),
        event(
            MSG_SYSTEM_LOG_EVENT,
            "Live log or progress record delivered to subscribers.",
            exact(json!({})),
            record,
            json!({}),
            record_example,
        ),
    ]
}

fn stream(target: &str) -> Vec<Value> {
    let (
        subscribe,
        unsubscribe,
        event_type,
        publish,
        params,
        result,
        sample_result,
        data,
        sample_data,
    ) = if target == KERNEL_TELEMETRY_TARGET {
        (
            MSG_SUBSCRIBE_TELEMETRY,
            MSG_UNSUBSCRIBE_TELEMETRY,
            MSG_SYSTEM_TELEMETRY_EVENT,
            "Record telemetry under a caller-selected type. Nonempty object data is forwarded with missing metric_name/source_domain filled in; other values are wrapped with the original params and data.",
            json!(true),
            object(
                &["status", "telemetry_type", "source"],
                json!({"status":{"const":"recorded"},"telemetry_type":string(),"source":string()}),
            ),
            json!({"status":"recorded","telemetry_type":"BuildMetric","source":"worker"}),
            object(
                &["metric_name", "source_domain"],
                json!({"metric_name":true,"source_domain":true,"params":true,"data":true}),
            ),
            json!({"metric_name":"BuildMetric","source_domain":"worker","value":1}),
        )
    } else {
        (
            MSG_SUBSCRIBE_NOTIFY,
            MSG_UNSUBSCRIBE_NOTIFY,
            MSG_SYSTEM_NOTIFY_EVENT,
            "Send a notification under a caller-selected type. severity (alias level) defaults to info. The first of text, greeting or message supplies the log text, with message type as fallback. The delivered result acknowledges kernel handling, not that a subscriber exists or consumed the event.",
            object(&[], json!({"severity":{"description":"Severity string, defaults to info."},"level":{"description":"Alias for severity."}})),
            object(
                &["status", "notification_type", "source"],
                json!({"status":{"const":"delivered"},"notification_type":string(),"source":string()}),
            ),
            json!({"status":"delivered","notification_type":"BuildNotice","source":"worker"}),
            object(
                &[
                    "notification_type",
                    "source_domain",
                    "severity",
                    "message",
                    "details",
                    "params",
                ],
                json!({
                    "notification_type":string(),"source_domain":string(),"severity":string(),"message":string(),
                    "details":true,"params":true,
                }),
            ),
            json!({"notification_type":"BuildNotice","source_domain":"worker","severity":"info",
                    "message":"BuildNotice","details":{},"params":{}}),
        )
    };
    vec![
        subscription(
            target,
            subscribe,
            "subscribed",
            "Subscribe to live events on this target.",
            json!(true),
        ),
        subscription(
            target,
            unsubscribe,
            "unsubscribed",
            "Stop receiving live events on this target.",
            json!(true),
        ),
        json!({
            "message_type_mode":"caller_defined","except_message_types":[subscribe,unsubscribe],
            "example_message_type":sample_result.get("telemetry_type").or_else(|| sample_result.get("notification_type")).unwrap(),
            "purpose":publish,"protocol":"domain_message","reply":"completed_receipt",
            "params_schema":params,"data_schema":true,"result_schema":result,
            "example":example(json!({}), if target == KERNEL_TELEMETRY_TARGET { json!({"value":1}) } else { json!({}) }, sample_result),
        }),
        event(
            event_type,
            "Live event delivered to subscribers. The native listener receives only event data, not its outer envelope. For telemetry, nonempty object data is forwarded with missing metric_name/source_domain filled in but params are not injected; other values are wrapped with params/data. Notification data includes params and details.",
            json!(true),
            data,
            json!({}),
            sample_data,
        ),
    ]
}

fn domain_selector() -> Value {
    object(&[], json!({"domain":string(),"domain_id":string()}))
}

fn runtime() -> Vec<Value> {
    let process = json!({"type":["object","null"],"properties":{
        "pid":{"type":["integer","null"]},"in_process":boolean(),"command":string(),"args":array(string()),
        "ports":{"type":"array"},"windows_job":boolean(),
        "active_managed_ports":array(object(&["name","service_listen","internal_bind"],json!({
            "name":string(),
            "service_listen":{"type":"string","description":"Kernel-managed service listener (socket address)."},
            "internal_bind":{"type":"string","description":"Current business process internal loopback bind (socket address)."},
        }))),
        "auto_restart":boolean(),"max_restarts":{"type":["integer","null"]},"restart_delay_ms":count(),
        "restart_count":count(),"is_stopped":boolean(),
    }});
    let domain = object(
        &[
            "domain_id",
            "status",
            "instance_id",
            "routes",
            "handlers",
            "process",
        ],
        json!({
            "domain_id":string(),"status":{"enum":["Spawning","Active","Faulted","Stopped"]},"instance_id":count(),
            "routes":array(string()),"handlers":{"type":"object","additionalProperties":string()},"process":process,
        }),
    );
    let result = object(
        &[
            "count",
            "domains",
            "domain",
            "ledger",
            "observations",
            "logging",
        ],
        json!({
            "count":count(),"domains":array(domain.clone()),"domain":{"oneOf":[domain,{"type":"null"}]},
            "ledger":{"type":"object"},"observations":object(&["dropped_total"],json!({"dropped_total":count()})),
            "logging":object(&["persistence_error"],json!({"persistence_error":{"type":["string","null"]},"records_missed":{"description":"Number of missed log records (integer)"}})),
        }),
    );
    let output = json!({"count":0,"domains":[],"domain":null,"ledger":{
        "sent_total":1,"terminal_total":0,"resident_records":1,"record_capacity":1,
        "durable_records":0,"volatile_records":0,"ephemeral_inflight":1,"nonpersistent_evicted":0,
        "submissions":1,"submission_capacity":null,"logical_groups":1,"logical_capacity":1,
        "child_links":1,"child_capacity":1
    },"observations":{"dropped_total":0},
        "logging":{"persistence_error":null,"records_missed":0}});
    [MSG_QUERY_RUNTIME, MSG_QUERY_DOMAIN_ASSEMBLY].into_iter().map(|name| {
        message(name,"Read the topology, process state and runtime counts. domain/domain_id can be supplied in params or data.",
            domain_selector(), json!({"description":"Optional fallback domain/domain_id object; other data is ignored."}),
            result.clone(), example(json!({"domain":"missing"}),json!({}),output.clone()))
    }).collect()
}

fn observer() -> Vec<Value> {
    let observed = object(
        &[
            "logical_id",
            "event_id",
            "timestamp",
            "source_domain",
            "target",
            "message_id",
            "seq",
            "message_type",
            "status",
            "details",
        ],
        json!({
            "logical_id":string(),"event_id":count(),"timestamp":integer(),"source_domain":string(),
            "target":string(),"message_id":string(),"seq":count(),"message_type":string(),"status":string(),"details":true,
        }),
    );
    let mut read = query(
        MSG_QUERY_OBSERVER,
        "Read recent observation events. The limit defaults to 100 and is clamped to 1000. Other inbound types on this target behave as QueryObserver, except the two subscription commands.",
        object(
            &[],
            json!({"message_id":string(),"target":string(),"source_domain":string(),
            "limit":{"type":"integer","minimum":0,"default":100,"description":"Clamped to 1000"}}),
        ),
        object(
            &["count", "events"],
            json!({"count":count(),"events":array(observed.clone())}),
        ),
        json!({"limit":0}),
        json!({"count":0,"events":[]}),
    );
    read["accepts_other_message_types"] = json!(true);
    read["except_message_types"] = json!([MSG_SUBSCRIBE_OBSERVER, MSG_UNSUBSCRIBE_OBSERVER]);
    vec![
        read,
        subscription(
            KERNEL_OBSERVER_TARGET,
            MSG_SUBSCRIBE_OBSERVER,
            "subscribed",
            "Subscribe to observation events and receive the current domain state snapshot.",
            json!(true),
        ),
        subscription(
            KERNEL_OBSERVER_TARGET,
            MSG_UNSUBSCRIBE_OBSERVER,
            "unsubscribed",
            "Stop receiving observations.",
            json!(true),
        ),
        event(
            MSG_SYSTEM_OBSERVER_EVENT,
            "A message observation or domain lifecycle state event.",
            exact(json!({})),
            observed,
            json!({}),
            json!({"logical_id":"logical_1","event_id":1,"timestamp":1700000000000_i64,
            "source_domain":"worker","target":"service.run","message_id":"msg_1","seq":2,
            "message_type":"Run","status":"sent","details":null}),
        ),
    ]
}

fn supervisor() -> Vec<Value> {
    [
        (MSG_START_DOMAIN,"Start a managed process with a supplied spec or its saved spec. A spec-bearing start may report pending durable assembly.","started"),
        (MSG_STOP_DOMAIN,"Stop the domain and retain its saved spec.","stopped"),
        (MSG_RESTART_DOMAIN,"Respawn a managed domain using its saved spec.","restarted"),
        (MSG_UPDATE_DOMAIN,"Roll to a ready candidate and commit its process spec. Without spec, reuse the saved spec. probe_handler is accepted for compatibility and ignored.","updated"),
    ].into_iter().map(|(name,purpose,status)| {
        let mut fields = json!({"domain":string(),"domain_id":string()});
        if matches!(name, MSG_START_DOMAIN | MSG_UPDATE_DOMAIN) {
            fields["spec"] = json!({"description":"Optional DomainProcessSpec. The supervisor validates the specification and reports lifecycle diagnostics on failure."});
        }
        if name == MSG_UPDATE_DOMAIN {
            fields["timeout_ms"] = json!({"default":5000,"description":"Nonnegative timeout in milliseconds."});
            fields["probe_handler"] = string();
        }
        let (result, output) = match name {
            MSG_STOP_DOMAIN => (
                object(&["domain_id","status","was_running"],json!({"domain_id":string(),"status":{"const":status},"was_running":boolean(),"operation_id":string(),"diagnostics":{"type":"object"}})),
                json!({"domain_id":"worker","status":status,"was_running":true})),
            MSG_UPDATE_DOMAIN => (
                object(&["domain_id","status","new_pid","old_pid","instance_id"],json!({"domain_id":string(),
                    "status":{"enum":["started","updated"]},"operation_id":string(),"new_pid":count(),"old_pid":{"type":["integer","null"]},"instance_id":count(),
                    "association_warnings":array(object(&["domain","reason","state"],
                        json!({"domain":string(),"group_id":string(),"reason":string(),"state":string(),
                            "record_id":string(),"path":string(),"detail":string()})))})),
                json!({"domain_id":"worker","status":status,"new_pid":7001,"old_pid":7000,"instance_id":2})),
            MSG_START_DOMAIN => (
                object(&["domain_id","status","pid"],json!({"domain_id":string(),"status":{"const":status},
                    "pid":count(),"operation_id":string(),"assembly_status":{"const":"pending"}})),
                json!({"domain_id":"worker","status":status,"pid":7000})),
            _ => (object(&["domain_id","status","pid"],json!({"domain_id":string(),"status":{"const":status},"pid":count(),"operation_id":string()})),
                json!({"domain_id":"worker","status":status,"pid":7000})),
        };
        let mut description = message(name,purpose,object(&[],fields),json!({"description":"Optional fallback fields when omitted from params."}),result,
            example(json!({"domain":"worker"}),json!({}),output));
        description["input_constraints"] = json!("Supply domain or domain_id in params or data. Params take precedence. A supplied spec's domain_id is overwritten by the selected domain. Existing process configuration and port rules apply.");
        description
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_handler_contracts_compile_with_the_ordinary_compiler() {
        let handlers = crate::handler_contracts::compile_native(&handler_definitions())
            .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(handlers.len(), catalog().len());
        for (handler, fixed, event) in [
            ("telemetry", MSG_SUBSCRIBE_TELEMETRY, MSG_SYSTEM_TELEMETRY_EVENT),
            ("notify", MSG_SUBSCRIBE_NOTIFY, MSG_SYSTEM_NOTIFY_EVENT),
            ("observer", MSG_QUERY_OBSERVER, MSG_SYSTEM_OBSERVER_EVENT),
        ] {
            let handler = &handlers[handler];
            let fixed = handler.message(fixed).unwrap();
            let dynamic = handler.message("ApplicationMessageType").unwrap();
            assert!(!std::sync::Arc::ptr_eq(&fixed, &dynamic));
            assert!(std::sync::Arc::ptr_eq(&dynamic, &handler.message(event).unwrap()));
        }
        assert!(handlers["logger"].message(MSG_SYSTEM_LOG_EVENT).is_none());
    }

    #[test]
    fn catalog_examples_are_valid_descriptions_without_executing_messages() {
        for (target, contract, _) in catalog() {
            for message in contract["messages"].as_array().unwrap() {
                let name = message
                    .get("message_type")
                    .or_else(|| message.get("frame_type"))
                    .or_else(|| message.get("message_type_mode"))
                    .unwrap();
                for (field, schema) in [
                    ("params", "params_schema"),
                    ("data", "data_schema"),
                    ("result", "result_schema"),
                ] {
                    if message[schema].is_null() {
                        assert!(
                            message["example"].get(field).is_none(),
                            "{target} {name} {field}"
                        );
                        continue;
                    }
                    let validator = jsonschema::draft202012::options()
                        .offline()
                        .build(&message[schema])
                        .unwrap_or_else(|error| panic!("{target} {name} {schema}: {error}"));
                    assert!(message["example"].get(field).is_some());
                    if let Err(error) = validator.validate(&message["example"][field]) {
                        panic!("{target} {name} {field}: {error}");
                    }
                }
                if message["protocol"] != "domain_message" {
                    assert_eq!(message["reply"], "none");
                    assert!(message["result_schema"].is_null());
                }
            }
        }
    }
}
