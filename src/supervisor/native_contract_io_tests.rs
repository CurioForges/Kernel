use super::{pump_lines, pump_lines_lossy};
use crate::core::protocol::{DomainToKernelFrame, OutboundMessage};
use crate::edge::endpoint;
use serde_json::json;
use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

struct Chunks<'a>(std::collections::VecDeque<&'a [u8]>);

impl Read for Chunks<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let Some(bytes) = self.0.pop_front() else {
            return Ok(0);
        };
        buf[..bytes.len()].copy_from_slice(bytes);
        Ok(bytes.len())
    }
}

#[test]
fn supervisor_frames_preserve_boundaries_across_native_stream_chunk_shapes() {
    let encode = |seq| {
        let frame = DomainToKernelFrame::Send(OutboundMessage {
            seq,
            targets: vec!["probe.echo".into()],
            message_type: "Echo".into(),
            delivery: None,
            params: json!({}),
            data: json!({"text": "起点\nend", "seq": seq}),
        });
        let mut bytes = serde_json::to_vec(&frame).unwrap();
        bytes.push(b'\n');
        bytes
    };
    let first = encode(1);
    let second = encode(2);
    let third = encode(3);
    let combined = [first.as_slice(), second.as_slice(), third.as_slice()].concat();
    let utf8_split = first
        .windows("起".len())
        .position(|w| w == "起".as_bytes())
        .unwrap()
        + 1;
    for chunks in [
        vec![combined.as_slice()],
        vec![
            &combined[..utf8_split],
            &combined[utf8_split..first.len() - 1],
            &combined[first.len() - 1..first.len() + second.len() + 1],
            &combined[first.len() + second.len() + 1..],
        ],
        combined.chunks(1).collect(),
    ] {
        let mut decoded = Vec::new();
        pump_lines(
            Chunks(chunks.into()),
            &AtomicBool::new(false),
            None,
            |line| {
                assert!(line.ends_with('\n'));
                match serde_json::from_str(line).unwrap() {
                    DomainToKernelFrame::Send(frame) => {
                        assert_eq!(frame.targets, ["probe.echo"]);
                        decoded.push((frame.seq, frame.data));
                    }
                    _ => panic!("wrong frame kind"),
                }
            },
        )
        .unwrap();
        assert_eq!(
            decoded,
            (1..=3)
                .map(|seq| (seq, json!({"text": "起点\nend", "seq": seq})))
                .collect::<Vec<_>>()
        );
    }
}

struct ObservedReader<R>(R, Option<mpsc::Sender<()>>);

impl<R: Read> Read for ObservedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let result = self.0.read(buf);
        if matches!(&result, Err(e) if e.kind() == io::ErrorKind::WouldBlock) {
            if let Some(signal) = self.1.take() {
                signal.send(()).unwrap();
            }
        }
        result
    }
}

#[test]
fn idle_native_reader_exits_on_stop_and_on_orderly_peer_close() {
    for by_stop in [true, false] {
        let path = endpoint::endpoint_path("idle", &uuid::Uuid::new_v4().simple().to_string());
        let mut listener = endpoint::bind(&path).unwrap();
        let mut peer = Some(endpoint::connect(&path).unwrap());
        let (reader, _writer) = listener.accept().unwrap().into_split();
        #[cfg(unix)]
        reader.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let (entered, ready) = mpsc::channel();
        let (complete, done) = mpsc::channel();
        let mut worker = Some(thread::spawn(move || {
            let mut count = 0;
            let result = pump_lines(
                ObservedReader(reader, Some(entered)),
                &worker_stop,
                None,
                |_| {
                    count += 1;
                },
            );
            complete.send((result, count)).unwrap();
        }));
        let limit = Duration::from_secs(5);
        let idle = ready.recv_timeout(limit);
        if by_stop {
            stop.store(true, Ordering::Release);
        } else {
            drop(peer.take());
        }
        let finished = done.recv_timeout(limit);
        // Clean up even when the expected event did not wake the reader.
        stop.store(true, Ordering::Release);
        drop(peer.take());
        if finished.is_ok() {
            worker.take().unwrap().join().unwrap();
        }
        idle.expect("reader never reached the real native idle-read path");
        let (result, count) = finished.expect("reader did not terminate after stop/peer close");
        result.unwrap();
        assert_eq!(count, 0, "an idle connection invented a frame");
    }
}

#[test]
fn diagnostic_reader_preserves_mixed_line_endings_and_unicode() {
    let wire = "准备\r\n\ncomplete\n末尾".as_bytes();
    let mut seen = Vec::new();
    pump_lines_lossy(
        Chunks(wire.chunks(1).collect()),
        &AtomicBool::new(false),
        None,
        |line| seen.push(line.to_owned()),
    )
    .unwrap();
    assert_eq!(seen, ["准备\r\n", "\n", "complete\n", "末尾"]);
}
