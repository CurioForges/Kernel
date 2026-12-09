//! One-shot client for the existing Control Pipe protocol.
use std::io::{self, BufRead, BufReader, Write};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{MAX_FRAME_BYTES, pipe_path};
use crate::edge::endpoint;

/// Authenticate and send one operation on the same local connection.
/// The returned value is the kernel's reply, including protocol-level errors.
pub fn request(name: &str, token: Option<&str>, mut operation: Value) -> io::Result<Value> {
    if name.is_empty() || name.contains(['/', '\\', '\0']) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a bare local pipe name",
        ));
    }
    let mut hello = json!({"id": 1, "op": "hello"});
    if let Some(token) = token {
        hello["token"] = json!(token);
    }
    let hello_frame = encode(&hello)?;
    let op = operation.as_object_mut().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a control operation object",
        )
    })?;
    let operation_frame = if op.get("op").and_then(Value::as_str) == Some("hello") {
        None
    } else {
        op.insert("id".into(), json!(2));
        Some(encode(&operation)?)
    };

    let path = pipe_path(name);
    let deadline = Instant::now() + Duration::from_millis(500);
    let stream = loop {
        match endpoint::connect(&path) {
            Ok(stream) => break stream,
            // The single-listener server rebinds between connections.
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(err) => {
                return Err(io::Error::new(
                    err.kind(),
                    format!("cannot connect to {path}: {err}"),
                ));
            }
        }
    };
    let mut stream = BufReader::new(stream);
    let reply = exchange(&mut stream, &hello_frame, 1)?;
    match operation_frame {
        Some(frame) if reply["ok"] == true => exchange(&mut stream, &frame, 2),
        _ => Ok(reply),
    }
}

fn encode(frame: &Value) -> io::Result<Vec<u8>> {
    let mut line = serde_json::to_vec(frame).map_err(io::Error::other)?;
    if line.len() > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "control request exceeds 4 MiB",
        ));
    }
    line.push(b'\n');
    Ok(line)
}

fn exchange(
    stream: &mut BufReader<impl io::Read + Write>,
    frame: &[u8],
    id: u64,
) -> io::Result<Value> {
    stream.get_mut().write_all(frame)?;
    stream.get_mut().flush()?;
    let mut line = Vec::new();
    stream.read_until(b'\n', &mut line)?;
    if line.last() != Some(&b'\n') {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "incomplete control reply",
        ));
    }
    let reply: Value = serde_json::from_slice(&line)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid control reply JSON"))?;
    if reply["id"].as_u64() != Some(id) || !reply["ok"].is_boolean() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid control reply id or status",
        ));
    }
    Ok(reply)
}
