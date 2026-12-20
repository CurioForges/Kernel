use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{fs, io, path::Path};

/// Version of the linked SDK.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const ENTRIES: &str = include_str!(concat!(env!("OUT_DIR"), "/api.json"));
const SOURCE_HASHES: &str = include_str!(concat!(env!("OUT_DIR"), "/api-source.json"));

/// Checks whether the SDK source at a Cargo package root matches this build.
/// Line endings may differ across checkouts. Missing source returns an I/O error.
pub fn source_matches(root: &Path) -> io::Result<bool> {
    let files: Vec<(String, String)> =
        serde_json::from_str(SOURCE_HASHES).expect("generated SDK source manifest");
    for (name, expected) in files {
        let source = fs::read_to_string(root.join(name))?.replace("\r\n", "\n");
        if format!("{:x}", Sha256::digest(source)) != expected {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Returns public declarations, or one exact name such as AtelierDomain::send.
/// An unknown name is returned as an error.
pub fn describe(symbol: Option<&str>) -> Result<Value, String> {
    let mut entries: Vec<Value> =
        serde_json::from_str(ENTRIES).expect("generated SDK declarations");
    if let Some(symbol) = symbol {
        entries.retain(|entry| entry["name"] == symbol);
        if entries.is_empty() {
            return Err(format!("Unknown SDK symbol: {symbol}"));
        }
    }
    Ok(json!({ "language": "rust", "version": VERSION, "entries": entries }))
}
