//! Domain IPC v2. Shared with the host and the local invocation client.
use serde_json::{json, Value};
use std::io;
use tokio::io::{AsyncRead, AsyncReadExt};

pub const VERSION: [u8; 4] = *b"AK02";
pub const HEADER: usize = 20;

pub fn invalid(reason: impl ToString) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason.to_string())
}

pub fn header(envelope: usize, payload: usize) -> [u8; HEADER] {
    let mut bytes = [0; HEADER];
    bytes[..4].copy_from_slice(&VERSION);
    bytes[4..12].copy_from_slice(&(envelope as u64).to_be_bytes());
    bytes[12..].copy_from_slice(&(payload as u64).to_be_bytes());
    bytes
}

fn sizes(bytes: [u8; HEADER]) -> io::Result<[usize; 2]> {
    let envelope = u64::from_be_bytes(bytes[4..12].try_into().unwrap());
    let payload = u64::from_be_bytes(bytes[12..].try_into().unwrap());
    if envelope == 0 || envelope.max(payload) > isize::MAX as u64 {
        return Err(invalid("invalid IPC section length"));
    }
    Ok([envelope as usize, payload as usize])
}

pub struct Parts {
    pub envelope: Vec<u8>,
    pub payload: Vec<u8>,
}

impl Parts {
    pub fn encode(mut frame: Value) -> io::Result<Self> {
        let fields = frame
            .as_object_mut()
            .ok_or_else(|| invalid("expected IPC object"))?;
        let body = match fields.get("frame_type").and_then(Value::as_str) {
            Some("send" | "deliver") => {
                let mut object = serde_json::Map::new();
                for key in ["params", "data"] {
                    object.insert(key.into(), fields.remove(key).unwrap_or_else(|| json!({})));
                }
                Some(Value::Object(object))
            }
            Some("receipt" | "stream_chunk") => fields.remove("data"),
            Some("log") => fields.remove("record"),
            _ => None,
        };
        Ok(Self {
            envelope: serde_json::to_vec(&frame)?,
            payload: body
                .map(|v| serde_json::to_vec(&v))
                .transpose()?
                .unwrap_or_default(),
        })
    }

    pub fn decode(&self) -> io::Result<Value> {
        let mut frame: Value = serde_json::from_slice(&self.envelope).map_err(invalid)?;
        let fields = frame
            .as_object_mut()
            .ok_or_else(|| invalid("expected IPC object"))?;
        if fields.contains_key("params") || fields.contains_key("data") {
            return Err(invalid("payload field in IPC envelope"));
        }
        match fields.get("frame_type").and_then(Value::as_str) {
            Some("send" | "deliver") => {
                let mut body: serde_json::Map<String, Value> =
                    serde_json::from_slice(&self.payload).map_err(invalid)?;
                for key in ["params", "data"] {
                    fields.insert(
                        key.into(),
                        body.remove(key)
                            .ok_or_else(|| invalid("missing request field"))?,
                    );
                }
            }
            Some("log") if !self.payload.is_empty() => {
                fields.insert(
                    "record".into(),
                    serde_json::from_slice(&self.payload).map_err(invalid)?,
                );
            }
            Some("receipt") if self.payload.is_empty() => {}
            Some("receipt" | "stream_chunk") => {
                fields.insert(
                    "data".into(),
                    serde_json::from_slice(&self.payload).map_err(invalid)?,
                );
            }
            Some(_) if self.payload.is_empty() => {}
            _ => return Err(invalid("invalid IPC envelope or unexpected payload")),
        }
        Ok(frame)
    }

    pub fn write(&self, mut out: impl io::Write) -> io::Result<()> {
        out.write_all(&header(self.envelope.len(), self.payload.len()))?;
        out.write_all(&self.envelope)?;
        out.write_all(&self.payload)
    }
}

// Never reserve a peer-declared length. Grow only with bytes actually received.
fn append(section: &mut Vec<u8>, bytes: &[u8]) -> io::Result<()> {
    section.try_reserve(bytes.len()).map_err(io::Error::other)?;
    section.extend_from_slice(bytes);
    Ok(())
}

pub fn read(mut input: impl io::Read) -> io::Result<Option<Parts>> {
    let mut prefix = [0; HEADER];
    loop {
        match input.read(&mut prefix[..4]) {
            Ok(0) => return Ok(None),
            Ok(n) => {
                input.read_exact(&mut prefix[n..4])?;
                break;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    if prefix[..4] != VERSION {
        return Err(invalid("IPC version mismatch"));
    }
    input.read_exact(&mut prefix[4..])?;
    let [mut envelope, mut payload] = [Vec::new(), Vec::new()];
    let mut buf = [0; 32768];
    for (mut left, section) in sizes(prefix)?
        .into_iter()
        .zip([&mut envelope, &mut payload])
    {
        while left != 0 {
            let count = left.min(buf.len());
            match input.read(&mut buf[..count]) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => {
                    append(section, &buf[..n])?;
                    left -= n;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
    }
    Ok(Some(Parts { envelope, payload }))
}

pub(crate) async fn receive(input: &mut (impl AsyncRead + Unpin)) -> io::Result<Parts> {
    let mut prefix = [0; HEADER];
    if input.read(&mut prefix[..1]).await? == 0 {
        return Err(io::ErrorKind::BrokenPipe.into());
    }
    input.read_exact(&mut prefix[1..4]).await?;
    if prefix[..4] != VERSION {
        return Err(invalid("IPC version mismatch"));
    }
    input.read_exact(&mut prefix[4..]).await?;
    let [mut envelope, mut payload] = [Vec::new(), Vec::new()];
    let mut buf = [0; 8192];
    for (mut left, section) in sizes(prefix)?
        .into_iter()
        .zip([&mut envelope, &mut payload])
    {
        while left != 0 {
            let count = left.min(buf.len());
            let n = input.read(&mut buf[..count]).await?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            append(section, &buf[..n])?;
            left -= n;
        }
    }
    Ok(Parts { envelope, payload })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    struct Partial(Vec<u8>);
    impl Write for Partial {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let n = bytes.len().min(3);
            self.0.extend_from_slice(&bytes[..n]);
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    #[test]
    fn segmented_unicode_control_and_back_to_back() {
        let mut out = Partial(Vec::new());
        let frames = [
            json!({"frame_type":"send","params":{"k":1},"data":"雪🌍"}),
            json!({"frame_type":"ready"}),
        ];
        for f in &frames {
            let parts = Parts::encode(f.clone()).unwrap();
            assert!(!String::from_utf8_lossy(&parts.envelope).contains("data"));
            parts.write(&mut out).unwrap();
        }
        struct Short<'a>(&'a [u8]);
        impl io::Read for Short<'_> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                let n = buf.len().min(2);
                io::Read::read(&mut self.0, &mut buf[..n])
            }
        }
        let mut input = Short(out.0.as_slice());
        for f in frames {
            assert_eq!(read(&mut input).unwrap().unwrap().decode().unwrap(), f);
        }
        assert!(read(&mut input).unwrap().is_none());
        for end in 1..out.0.len() {
            let mut truncated = &out.0[..end];
            if read(&mut truncated).is_ok() {
                if truncated.is_empty() {
                    continue;
                }
                assert!(read(&mut truncated).is_err());
            }
        }
    }
    #[test]
    fn wrong_version_impossible_or_incomplete_lengths() {
        assert!(read(&b"AK01"[..]).is_err());
        for prefix in [header(0, 1), header(1, usize::MAX), header(usize::MAX, 0)] {
            assert_eq!(
                read(prefix.as_slice()).err().unwrap().kind(),
                io::ErrorKind::InvalidData
            );
        }
        let prefix = header(1 << 30, 0);
        assert_eq!(
            read(prefix.as_slice()).err().unwrap().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }
}
