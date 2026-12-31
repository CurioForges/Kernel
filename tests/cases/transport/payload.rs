//! Drive the actual router and queues, stopping at the consumer decode boundary.
use crate::core::packet::{Packet, Payload, inbound};
use crate::{
    AtelierKernel, ContractStatus as Status, DomainPipeClient, KernelToDomainFrame as Frame,
};
use atelier_client::wire;
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    io::Read,
    sync::Arc,
    time::{Duration, Instant},
};

type Samples = BTreeMap<&'static str, (usize, u128)>;
thread_local! { static SAMPLES: RefCell<Option<Samples>> = const { RefCell::new(None) }; }
pub(crate) struct Timer(&'static str, Instant);
impl Drop for Timer {
    fn drop(&mut self) {
        let ns = self.1.elapsed().as_nanos();
        SAMPLES.with_borrow_mut(|samples| {
            if let Some(map) = samples {
                let item = map.entry(self.0).or_default();
                item.0 += 1;
                item.1 += ns;
            }
        });
    }
}
pub(crate) fn sample(key: &'static str) -> Option<Timer> {
    SAMPLES.with_borrow(|s| s.is_some().then(|| Timer(key, Instant::now())))
}

const WAIT: Duration = Duration::from_secs(10);

fn begin() {
    SAMPLES.set(Some(Samples::new()));
}
fn finish(label: &str, checks: usize, restores: usize) {
    let samples = SAMPLES.take().unwrap();
    eprintln!("WORK88 {label} {samples:?}");
    assert_eq!(samples["parse"].0, 1);
    assert_eq!(samples.get("schema").copied().unwrap_or_default().0, checks);
    assert_eq!(
        samples.get("restore").copied().unwrap_or_default().0,
        restores
    );
    assert!(!samples.contains_key("encode") && !samples.contains_key("materialize"));
}

fn submit(client: &DomainPipeClient, envelope: Value, body: &str) -> (Payload, Vec<String>) {
    let metadata = serde_json::to_vec(&envelope).unwrap();
    let header = wire::header(metadata.len(), body.len());
    let mut sections = header
        .as_slice()
        .chain(metadata.as_slice())
        .chain(body.as_bytes());
    let mut reads = 0;
    let mut copied = 0;
    let parts = {
        struct Count<'a, R>(&'a mut R, &'a mut usize, &'a mut usize);
        impl<R: Read> Read for Count<'_, R> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = self.0.read(buf)?;
                *self.1 += 1;
                *self.2 += n;
                Ok(n)
            }
        }
        let mut input = Count(&mut sections, &mut reads, &mut copied);
        let _read = sample("read");
        wire::read(&mut input).unwrap().unwrap()
    };
    assert_eq!(copied, header.len() + metadata.len() + body.len());
    assert_eq!(parts.payload.len(), body.len());
    eprintln!(
        "READ88 {} {reads} {copied} {}",
        envelope["frame_type"],
        parts.payload.len()
    );
    let ptr = parts.payload.as_ptr();
    let (frame, raw) = inbound(parts).unwrap();
    let bytes = raw.unwrap();
    assert_eq!(ptr, bytes.as_ptr());
    let ids = {
        let _route = sample("submit");
        client
            .submit_packet(frame, Some(bytes.clone()))
            .unwrap_or_default()
    };
    (bytes, ids)
}

fn recv(client: &DomainPipeClient) -> Packet {
    let _lease = sample("lease");
    client.recv_packet(WAIT).unwrap()
}

fn verify(p: &Packet, raw: &Payload, memory: bool) {
    assert_eq!(Arc::ptr_eq(p.payload.as_ref().unwrap(), raw), memory);
    assert!(p.body().as_bytes() == raw.as_bytes());
    let mut bytes = Vec::new();
    {
        let _ipc = sample("write");
        p.write(&mut bytes).unwrap();
    }
    assert_eq!(bytes.len(), p.len());
    assert!(bytes.ends_with(raw.as_bytes()));
    assert!(!p.envelope.contains("\"data\":") && !p.envelope.contains("\"params\":"));
}

fn exercise(size: usize, kind: &str, n: usize, stream: bool) {
    let kernel = AtelierKernel::new_in_memory().unwrap();
    let worker = kernel.attach_domain("worker");
    let source = kernel.attach_domain("source");
    let handlers: Vec<_> = ["left", "right"].into_iter().map(|name| {
        let mut message = json!({"message_type":kind,"params_schema":{"type":"object"},
            "data_schema":{"type":"string"},"result_schema":{"type":"string"},
            "example":{"params":{},"data":"ok","result":"ok"}});
        if stream {
            message["result_mode"] = json!("stream");
            message["chunk_schema"] = json!({"type":"string"});
            message["example"]["chunk"] = json!("ok");
        }
        json!({"name":name,"purpose":"Exercise actual delivery","version":1,"messages":[message]})
    }).collect();
    let id = worker.register_handlers(&handlers);
    loop {
        if let Frame::Receipt(r) = worker.recv_frame_timeout(WAIT).unwrap()
            && r.message_id == id
            && r.status.is_terminal()
        {
            assert_eq!(r.status, Status::Completed, "{:?}", r.data);
            break;
        }
    }
    let observed = kernel.observer().subscribe_encoded();
    let targets = &["worker.left", "worker.right"][..n];
    let request = |seq| {
        json!({"frame_type":"send","seq":seq,"message_type":kind,"targets":targets,
        "context":{"root":true},"accepts_stream":stream,"delivery":if kind == "Durable" { "durable" } else { "volatile" }})
    };
    let value = format!(" \"{}\\u96ea\" \n", "x".repeat(size));
    let payload = format!("{{ \"data\":{value}, \"params\": {{\"n\":1e0}} }}");
    let label = format!("{size} {kind} {n} {stream}");
    let disk = kind == "Durable" || size > 2 * 1024 * 1024;
    let spill = size > 2 * 1024 * 1024;
    begin();
    let (raw, ids) = submit(&source, request(1), &payload);
    assert_eq!(ids.len(), n);
    for id in &ids {
        let packet = recv(&worker);
        verify(&packet, &raw, !disk);
        assert!(
            matches!(packet.frame,Frame::Deliver(ref m) if &m.message_id==id && m.data.is_null() && m.params.is_null())
        );
        assert!(matches!(recv(&source).frame,Frame::Receipt(r) if r.status==Status::Sent));
    }
    finish(&format!("request {label}"), 2 * n, usize::from(disk) * n);
    for (id, target) in ids.iter().zip(targets) {
        let receipt = |status: &str| json!({"frame_type":"receipt","message_id":id,"target":target,"status":status});
        begin();
        let (progress, _) = submit(&worker, receipt("received"), " { \"step\":1e0 } ");
        verify(&recv(&source), &progress, true);
        finish("received", 0, 0);
        worker.report_receipt(id, *target, Status::Started, None);
        verify(&recv(&source), &progress, true);
        if stream {
            begin();
            let (raw, _) = submit(
                &worker,
                json!({"frame_type":"stream_chunk","message_id":id,"index":0}),
                &value,
            );
            let chunk = recv(&source);
            verify(&chunk, &raw, !spill);
            assert!(matches!(chunk.frame, Frame::StreamChunk(_)));
            finish(&format!("chunk {label}"), 1, usize::from(spill));
            let (credit, _) = inbound(
                wire::Parts::encode(
                    json!({"frame_type":"stream_credit","message_id":id,"index":0}),
                )
                .unwrap(),
            )
            .unwrap();
            source.submit_frame(credit);
            assert!(matches!(recv(&worker).frame, Frame::StreamCredit(_)));
        }
        begin();
        let (result, _) = submit(&worker, receipt("completed"), &value);
        let packet = recv(&source);
        verify(&packet, &result, !spill);
        assert!(
            matches!(packet.frame,Frame::Receipt(r) if r.status==Status::Completed && r.message_id==*id)
        );
        let event = observed
            .try_iter()
            .find(|o| o.event.message_id == *id && o.event.status == Status::Completed)
            .unwrap();
        assert!(Arc::ptr_eq(event.raw.as_ref().unwrap(), &result));
        finish(&format!("receipt {label}"), 1, usize::from(spill));
        if kind == "Durable" {
            let db = kernel.ledger().db_conn.as_ref().unwrap().lock();
            let data: String = db
                .query_row("SELECT data FROM audit WHERE message_id=?", [id], |r| {
                    r.get(0)
                })
                .unwrap();
            assert!(data == value);
        }
    }
    if kind == "Durable" || (kind == "Volatile" && !spill) {
        begin();
        let (_, replayed) = submit(&source, request(1), &payload);
        assert_eq!(ids, replayed);
        for id in &ids {
            let packet = recv(&source);
            assert!(packet.body() == value);
            assert!(
                matches!(packet.frame,Frame::Receipt(r) if r.message_id==*id && r.status==Status::Completed)
            );
        }
        finish(&format!("replay {label}"), 0, usize::from(spill) * n);
    }
    // Same source/route, new data. Neither an earlier success nor another target approves it.
    begin();
    let (_, rejected) = submit(&source, request(2), r#"{"params":{},"data":false}"#);
    assert_eq!(rejected.len(), n);
    for _ in rejected {
        assert!(
            matches!(recv(&source).frame,Frame::Receipt(r) if r.status==Status::ContractInvalid)
        );
    }
    let checks = SAMPLES.take().unwrap();
    assert_eq!(checks["schema"].0, 2 * n);
    assert_eq!(checks["parse"].0, 1);
}

#[test]
fn shared_payload() {
    exercise(256, "Volatile", 2, false);
    exercise(256, "Durable", 1, true);
    exercise(3 << 20, "Volatile", 1, true);
    exercise(3 << 20, "Durable", 2, false);
}

#[test]
#[ignore = "large measured in-process round trips"]
fn shared_payload_measurements() {
    for size in [17, 32, 64, 96] {
        exercise(size << 20, "Durable", 1, true);
    }
    exercise(17 << 20, "Durable", 2, false);
}

#[test]
fn recovery_rejects_mismatched_pending_rows_before_cleanup() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("kernel.db");
    drop(crate::KernelLedger::open_with_db(Some(&path)).unwrap());
    let packet = Packet::new(
        serde_json::from_value(json!({
            "frame_type":"deliver", "message_id":"child", "logical_id":"parent",
            "source_domain":"source", "target":"worker.echo", "targets":["worker.echo"],
            "delivery":"durable", "message_type":"Durable", "timestamp":1, "params":{}, "data":42
        }))
        .unwrap(),
        None,
    )
    .unwrap();
    assert!(matches!(
        Packet::recovery_frame(&packet.stored()).unwrap(),
        Frame::Deliver(_)
    ));
    let wrong_type = Packet::new(
        Frame::CancelInvocation {
            message_id: "child".into(),
            cause: "cancelled".into(),
        },
        None,
    )
    .unwrap();
    let missing_payload = format!("[{}]", packet.envelope);
    let unexpected_payload = format!("[{},\nnull]", wrong_type.envelope);
    for row in [&missing_payload, &unexpected_payload] {
        assert!(Packet::restore(row).is_err());
        assert!(Packet::recovery_frame(row).is_err());
    }
    let db = rusqlite::Connection::open(&path).unwrap();
    for (priority, id, frame) in [
        (0, "child", packet.stored()),
        (1, "other", packet.stored()),
        (1, "child", wrong_type.stored()),
        (1, "child", missing_payload),
        (
            1,
            "child",
            format!("[{},\n{{\"params\":{{}},\"data\":}}]", packet.envelope),
        ),
    ] {
        db.execute("INSERT OR REPLACE INTO kernel_outbox(id,channel,delivery_id,priority,frame) VALUES(1,'old',?1,?2,?3)",
            rusqlite::params![id, priority, frame]).unwrap();
        assert!(matches!(
            crate::KernelLedger::open_with_db(Some(&path)),
            Err(crate::StorageError::CorruptLedgerRecord(_))
        ));
        let retained: String = db
            .query_row("SELECT frame FROM kernel_outbox WHERE id=1", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(retained, frame);
    }
}
