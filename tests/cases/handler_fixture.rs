use serde_json::{Value, json};

// Generic receipt/transport fixtures relay arbitrary JSON for these explicit types.
pub(crate) fn handler(name: &str, types: &[&str]) -> Value {
    let messages: Vec<_> = types
        .iter()
        .map(|kind| {
            json!({
                "message_type": kind,
                "params_schema": {"type": "object"},
                "data_schema": true,
                "result_schema": true,
                "example": {"params": {}, "data": {}, "result": {}},
            })
        })
        .collect();
    json!({"name": name, "purpose": "Exercise kernel message transport", "version": 1, "messages": messages})
}
