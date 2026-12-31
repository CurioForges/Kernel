//! Encoded packets keep typed metadata separate from business values. A local
//! consumer may take an already parsed request directly from the memory queue.
use super::protocol::{DomainToKernelFrame, KernelToDomainFrame as Frame};
use atelier_client::wire;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{io, sync::Arc};

pub(crate) type Payload = Arc<String>;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Request<P = Value> {
    pub params: P,
    pub data: P,
}

pub(crate) fn inbound(parts: wire::Parts) -> io::Result<(DomainToKernelFrame, Option<Payload>)> {
    let mut meta: Value = serde_json::from_slice(&parts.envelope).map_err(wire::invalid)?;
    let fields = meta
        .as_object_mut()
        .ok_or_else(|| wire::invalid("invalid IPC envelope"))?;
    if fields.contains_key("params") || fields.contains_key("data") {
        return Err(wire::invalid("payload field in IPC envelope"));
    }
    let body = String::from_utf8(parts.payload).map_err(wire::invalid)?;
    if fields.get("frame_type").and_then(Value::as_str) == Some("stream_chunk") {
        fields.insert("data".into(), Value::Null);
    }
    if fields.get("frame_type").and_then(Value::as_str) == Some("log") && !body.is_empty() {
        fields.insert(
            "record".into(),
            serde_json::from_str(&body).map_err(wire::invalid)?,
        );
        return Ok((serde_json::from_value(meta).map_err(wire::invalid)?, None));
    }
    let mut frame = serde_json::from_value(meta).map_err(wire::invalid)?;
    #[cfg(test)]
    let _parse = (!body.is_empty()).then(|| crate::payload_tests::sample("parse"));
    match &mut frame {
        DomainToKernelFrame::Send(m) => {
            let request: Request = serde_json::from_str(&body).map_err(wire::invalid)?;
            m.params = request.params;
            m.data = request.data;
        }
        DomainToKernelFrame::StreamChunk(c) => {
            c.data = serde_json::from_str(&body).map_err(wire::invalid)?
        }
        DomainToKernelFrame::Receipt(r) if !body.is_empty() => {
            r.data = serde_json::from_str(&body).map_err(wire::invalid)?;
        }
        _ if body.is_empty() => return Ok((frame, None)),
        _ => return Err(wire::invalid("unexpected IPC payload")),
    }
    Ok((frame, Some(Arc::new(body))))
}

#[derive(Clone, Debug)]
pub(crate) struct Packet {
    pub frame: Frame,
    pub envelope: String,
    pub payload: Option<Payload>,
}

impl Packet {
    pub fn new(mut frame: Frame, raw: Option<Payload>) -> serde_json::Result<Self> {
        #[cfg(test)]
        let _encode = (raw.is_none()
            && match &frame {
                Frame::Deliver(_) | Frame::StreamChunk(_) => true,
                Frame::Receipt(m) => m.data.is_some(),
                _ => false,
            })
        .then(|| crate::payload_tests::sample("encode"));
        let mut payload = raw;
        match &mut frame {
            Frame::Deliver(m) => {
                if payload.is_none() {
                    payload = Some(Arc::new(serde_json::to_string(&Request {
                        params: &m.params,
                        data: &m.data,
                    })?));
                }
                m.params = Value::Null;
                m.data = Value::Null;
            }
            Frame::Receipt(m) => {
                if let Some(value) = m.data.take()
                    && payload.is_none()
                {
                    payload = Some(Arc::new(serde_json::to_string(&value)?));
                }
            }
            Frame::StreamChunk(m) => {
                if payload.is_none() {
                    payload = Some(Arc::new(serde_json::to_string(&m.chunk.data)?));
                }
                m.chunk.data = Value::Null;
            }
            _ => {}
        }
        let mut meta = serde_json::to_value(&frame)?;
        let fields = meta.as_object_mut().unwrap();
        fields.remove("params");
        fields.remove("data");
        Ok(Self {
            envelope: serde_json::to_string(&meta)?,
            frame,
            payload,
        })
    }

    pub fn body(&self) -> &str {
        self.payload.as_ref().map_or("", |s| s.as_str())
    }

    pub fn len(&self) -> usize {
        wire::HEADER + self.envelope.len() + self.body().len()
    }

    pub fn write(&self, mut output: impl io::Write) -> io::Result<()> {
        output.write_all(&wire::header(self.envelope.len(), self.body().len()))?;
        output.write_all(self.envelope.as_bytes())?;
        output.write_all(self.body().as_bytes())
    }

    // Keep a single TEXT value in the existing transaction. Compact metadata
    // contains no literal LF, so dequeue never scans the JSON payload for a boundary.
    pub fn stored(&self) -> String {
        let mut row = String::with_capacity(self.len());
        row.push('[');
        row.push_str(&self.envelope);
        if let Some(body) = &self.payload {
            row.push_str(",\n");
            row.push_str(body);
        }
        row.push(']');
        row
    }

    fn split(row: &str) -> io::Result<(Frame, &str, Option<&str>)> {
        let inner = row
            .strip_prefix('[')
            .and_then(|v| v.strip_suffix(']'))
            .ok_or_else(|| wire::invalid("invalid outbox row"))?;
        let (envelope, body) = inner
            .split_once(",\n")
            .map_or((inner, None), |(e, p)| (e, Some(p)));
        let mut meta: Value = serde_json::from_str(envelope).map_err(wire::invalid)?;
        if meta.get("params").is_some() || meta.get("data").is_some() {
            return Err(wire::invalid("payload field in stored envelope"));
        }
        match meta["frame_type"].as_str() {
            Some("deliver") => {
                meta["params"] = Value::Null;
                meta["data"] = Value::Null;
            }
            Some("receipt" | "stream_chunk") => meta["data"] = Value::Null,
            _ => {}
        }
        let frame = serde_json::from_value(meta).map_err(wire::invalid)?;
        match (&frame, body) {
            (Frame::Deliver(_) | Frame::StreamChunk(_), None) | (_, Some("")) => {
                return Err(wire::invalid("missing outbox payload"));
            }
            (Frame::Deliver(_) | Frame::StreamChunk(_) | Frame::Receipt(_), _) | (_, None) => {}
            (_, Some(_)) => return Err(wire::invalid("unexpected outbox payload")),
        }
        Ok((frame, envelope, body))
    }

    pub fn restore(row: &str) -> io::Result<Self> {
        #[cfg(test)]
        let _restore = crate::payload_tests::sample("restore");
        let (frame, envelope, body) = Self::split(row)?;
        Ok(Self {
            frame,
            envelope: envelope.to_owned(),
            payload: body.map(|s| Arc::new(s.to_owned())),
        })
    }

    pub fn recovery_frame(row: &str) -> io::Result<Frame> {
        // Pre-v2 pending envelopes share this table. No replay or migration.
        if !row.starts_with('[') {
            return serde_json::from_str(row).map_err(wire::invalid);
        }
        let (frame, _, body) = Self::split(row)?;
        if let Some(body) = body {
            if matches!(frame, Frame::Deliver(_)) {
                serde_json::from_str::<Request<serde::de::IgnoredAny>>(body).map_err(wire::invalid)?;
            } else {
                serde_json::from_str::<serde::de::IgnoredAny>(body).map_err(wire::invalid)?;
            }
        }
        Ok(frame)
    }

    pub fn materialize(mut self) -> serde_json::Result<Frame> {
        if let Some(body) = self.payload {
            #[cfg(test)]
            let _decode = crate::payload_tests::sample("materialize");
            match &mut self.frame {
                Frame::Deliver(m) => {
                    let request: Request = serde_json::from_str(&body)?;
                    m.params = request.params;
                    m.data = request.data;
                }
                Frame::Receipt(m) => m.data = serde_json::from_str(&body)?,
                Frame::StreamChunk(m) => m.chunk.data = serde_json::from_str(&body)?,
                _ => {}
            }
        }
        Ok(self.frame)
    }
}
