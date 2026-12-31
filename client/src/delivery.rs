use serde::{Deserialize, Serialize};

/// Delivery intent for a business message.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageDelivery {
    #[default]
    Durable,
    Volatile,
}

impl MessageDelivery {
    pub(crate) fn describe() -> serde_json::Value {
        serde_json::json!({"enum": [Self::Durable, Self::Volatile], "default": Self::default()})
    }
}
