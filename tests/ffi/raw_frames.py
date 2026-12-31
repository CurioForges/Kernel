import json
import struct
import sys


def _encode_frame(frame, *, handler_result=False):
    envelope = frame.copy()
    kind = frame["frame_type"]
    def encode(value):
        return json.dumps(value, ensure_ascii=False,
                          allow_nan=not (handler_result or kind == "stream_chunk")).encode("utf-8")
    if kind in ("send", "deliver"):
        payload = encode({key: envelope.pop(key, {}) for key in ("params", "data")})
    elif kind in ("receipt", "stream_chunk") and "data" in envelope:
        payload = encode(envelope.pop("data"))
    elif kind == "log":
        payload = encode(envelope.pop("record"))
    else:
        payload = b""
    metadata = encode(envelope)
    return struct.pack(">4sQQ", b"AK02", len(metadata), len(payload)), metadata, payload


def _read_frame(pipe):
    def section(size):
        if size > sys.maxsize:
            raise ValueError("unrepresentable IPC length")
        buf = bytearray()
        while len(buf) < size:
            chunk = pipe.read(min(size - len(buf), 65536))
            if not chunk:
                raise EOFError("IPC stream closed" if not buf else "truncated IPC section")
            buf.extend(chunk)
        return buf

    if section(4) != b"AK02":
        raise ValueError("IPC version mismatch")
    meta_size, body_size = struct.unpack(">QQ", section(16))
    frame = json.loads(section(meta_size).decode("utf-8"))
    kind = frame["frame_type"]
    if kind in ("deliver", "send"):
        body = json.loads(section(body_size).decode("utf-8"))
        frame["params"], frame["data"] = body["params"], body["data"]
    elif kind in ("stream_chunk", "receipt", "log") and body_size:
        frame["record" if kind == "log" else "data"] = json.loads(section(body_size).decode("utf-8"))
    elif body_size or kind == "stream_chunk":
        raise ValueError("invalid IPC payload")
    return frame
