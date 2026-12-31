use super::*;
use tokio::io::{AsyncWriteExt, BufReader, DuplexStream};

fn connect_mock(d:&AtelierDomain)->(BufReader<tokio::io::ReadHalf<DuplexStream>>,tokio::io::WriteHalf<DuplexStream>){
    let (a,b)=tokio::io::duplex(65536);
    let (r,w)=tokio::io::split(a);
    d.attach(r,w).unwrap();
    let (r,w)=tokio::io::split(b);
    (BufReader::new(r),w)
}
async fn next(r:&mut BufReader<tokio::io::ReadHalf<DuplexStream>>)->Value{
    tokio::time::timeout(Duration::from_secs(2), wire::receive(r)).await.unwrap().unwrap().decode().unwrap()
}
async fn push(w:&mut tokio::io::WriteHalf<DuplexStream>,v:Value){
    let mut b = Vec::new();
    wire::Parts::encode(v).unwrap().write(&mut b).unwrap();
    w.write_all(&b).await.unwrap();
}

#[tokio::test]
async fn storage_association_query_omits_an_unspecified_group() {
    let domain = AtelierDomain::new("a");
    let (mut reader, mut writer) = connect_mock(&domain);
    for (index, (group, params, result)) in [
        (None, json!({}), json!({"groups": []})),
        (
            Some("job-status"),
            json!({"group_id":"job-status"}),
            json!({"group_id":"job-status","state":"suspended","revision":"r1","members":[]}),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let caller = domain.clone();
        let request = tokio::spawn(async move { caller.storage_association_query(group).await });
        let frame = next(&mut reader).await;
        assert_eq!(frame["targets"], json!(["kernel.storage"]));
        assert_eq!(frame["message_type"], "StorageAssociationQuery");
        assert_eq!(frame["params"], params);
        assert_eq!(frame["data"], json!({}));
        let id = format!("association-{index}");
        push(&mut writer, json!({"frame_type":"receipt","message_id":id,"target":"kernel.storage","status":"sent","seq":frame["seq"]})).await;
        push(&mut writer, json!({"frame_type":"receipt","message_id":id,"target":"kernel.storage","status":"completed","data":result})).await;
        assert_eq!(request.await.unwrap().unwrap(), result);
    }
    domain.shutdown();
}
#[tokio::test]
async fn request_and_nested_handler(){
    let d=AtelierDomain::new("a");
    let (mut r,mut w)=connect_mock(&d);
    d.handler("echo",json!({"purpose":"Echo JSON", "version":1, "messages":[{"message_type":"Echo", "params_schema":{"const":{}}, "data_schema":true, "result_schema":true, "example":{"params":{},"data":{},"result":{}}}]}),|msg|async move{Ok(msg.data)});
    let clone=d.clone();
    let job=tokio::spawn(async move{clone.request("b.echo","Echo",json!({}),json!({"n":7}),None).await.unwrap()});
    let f=next(&mut r).await;
    assert_eq!(f["frame_type"], "send");
    assert_eq!(f["data"]["n"],7);
    push(&mut w,json!({"frame_type":"receipt","message_id":"m1","target":"b.echo","status":"sent","seq":f["seq"]})).await;
    push(&mut w,json!({"frame_type":"deliver","message_id":"incoming","target":"a.echo","message_type":"Echo","source_domain":"b","params":{},"data":{"n":3}})).await;
    for status in ["received", "started"] {
        let frame = next(&mut r).await;
        assert_eq!(frame["frame_type"], "receipt");
        assert_eq!(frame["status"], status);
    }
    for event in ["handler_enter", "handler_exit"] {
        let frame = next(&mut r).await;
        assert_eq!(frame["frame_type"], "log");
        assert_eq!(frame["context"]["message_id"], "incoming");
        assert_eq!(frame["context"]["event"], event);
        if event == "handler_exit" {
            assert_eq!(frame["context"]["status"], "completed");
        }
    }
    let terminal = next(&mut r).await;
    assert_eq!(terminal["frame_type"], "receipt");
    assert_eq!(terminal["status"], "completed");
    push(&mut w,json!({"frame_type":"receipt","message_id":"m1","target":"b.echo","status":"completed","data":{"n":7}})).await;
    assert_eq!(job.await.unwrap().data["n"],7);
    assert_eq!(d.stats().results,0);
    d.shutdown();
}
#[tokio::test]
async fn orphan_and_late_receipt(){
    let d=AtelierDomain::new("a");
    let (mut r,mut w)=connect_mock(&d);
    let clone=d.clone();
    let job=tokio::spawn(async move{clone.send("b.echo","Echo",json!({}),json!({}),Some(Duration::from_millis(40))).await});
    let f=next(&mut r).await;
    assert_eq!(job.await.unwrap().unwrap_err().status,"local_timeout");
    assert_eq!(d.stats().orphans,1);
    push(&mut w,json!({"frame_type":"receipt","message_id":"late","target":"b.echo","seq":f["seq"],"status":"sent"})).await;
    for _ in 0..100 {if d.stats().results==1{break;}tokio::time::sleep(Duration::from_millis(2)).await;}
    let (result, ()) = tokio::join!(d.wait_result("late", None), push(&mut w, json!({
        "frame_type":"receipt","message_id":"late","target":"b.echo","status":"completed","data":{"ok":true}
    })));
    assert_eq!(result.unwrap().data["ok"], true);
    assert_eq!(d.stats().orphans,0);
    assert_eq!(d.stats().results,0);
    d.shutdown();
}

#[tokio::test]
async fn orphans_survive_old_limit_and_release_on_receipts_and_shutdown() {
    let domain = AtelierDomain::new("a");
    let (mut reader, _writer) = connect_mock(&domain);
    let mut first_seq = None;
    for _ in 0..4097 {
        let client = domain.clone();
        let job = tokio::spawn(async move {
            client.send_many(&["b.echo", "b.other"], "Echo", json!({}), json!({}), None).await
        });
        let frame = next(&mut reader).await;
        first_seq.get_or_insert(frame["seq"].as_u64().unwrap());
        job.abort();
        assert!(job.await.unwrap_err().is_cancelled());
    }
    assert_eq!(domain.stats().orphans, 4097);
    let receive = |id, target, status| domain.handle_frame(json!({"frame_type":"receipt",
        "message_id":id,"target":target,"status":status,"seq":first_seq}));
    receive("wrong", "unknown.target", "sent");
    receive("oldest", "b.echo", "started");
    assert_eq!(domain.stats().results, 1);
    receive("oldest", "b.echo", "completed");
    assert_eq!(domain.stats().results, 0);
    assert_eq!(domain.stats().orphans, 4097);
    receive("other", "b.other", "target_invalid");
    assert_eq!(domain.stats().orphans, 4096);
    assert_eq!(domain.stats().results, 0);
    assert_eq!(domain.stats().dropped_orphan_receipts, 0);
    assert_eq!(domain.stats().unmatched_receipts, 1);
    domain.shutdown();
    assert_eq!(domain.stats().orphans, 0);
}

#[tokio::test]
async fn closing_after_initial_receipt_preserves_the_confirmed_identity() {
    let domain = AtelierDomain::new("a");
    let (mut reader, _writer) = connect_mock(&domain);
    let client = domain.clone();
    let job = tokio::spawn(async move {
        client.send("b.echo", "Echo", json!({}), json!({}), None).await
    });
    let frame = next(&mut reader).await;
    domain.handle_frame(json!({"frame_type":"receipt", "message_id":"confirmed",
        "target":"b.echo", "status":"sent", "seq":frame["seq"]}));
    domain.shutdown();
    assert_eq!(job.await.unwrap().unwrap(), "confirmed");
    assert_eq!(domain.stats().pending, 0);
    assert_eq!(domain.stats().results, 0);
}
#[tokio::test]
async fn multi_target_terminal_errors_and_dedup(){
    let d=AtelierDomain::new("a");
    let (mut r,mut w)=connect_mock(&d);
    let clone=d.clone();
    let job=tokio::spawn(async move{clone.send_many(&["b.x","c.y","b.x"],"Work",json!({}),json!({}),None).await.unwrap()});
    let f=next(&mut r).await;assert_eq!(f["targets"],json!(["b.x","c.y"]));
    push(&mut w,json!({"frame_type":"receipt","message_id":"c","target":"c.y","seq":f["seq"],"status":"target_invalid","data":{"reason":"gone"}})).await;
    push(&mut w,json!({"frame_type":"receipt","message_id":"b","target":"b.x","seq":f["seq"],"status":"completed","data":{"ok":true}})).await;
    let ids=job.await.unwrap();assert_eq!(ids,vec!["b","c"]);
    let results=d.wait_results(&ids,None).await;
    assert_eq!(results[0].as_ref().unwrap().data["ok"],true);
    assert_eq!(results[1].as_ref().unwrap_err().status,"target_invalid");
    d.shutdown();
}
#[tokio::test]
async fn eof_fails_pending_and_rejects_new_send(){
    let d=AtelierDomain::new("a");
    let (mut r,w)=connect_mock(&d);
    let clone=d.clone();
    let job=tokio::spawn(async move{clone.send("b.x","Echo",json!({}),json!({}),None).await});
    let _=next(&mut r).await;
    drop(w);drop(r);
    let error=tokio::time::timeout(Duration::from_secs(2),job).await.unwrap().unwrap().unwrap_err();
    assert_eq!(error.status,"transport_closed");
    assert_eq!(d.send("b.x","Echo",json!({}),json!({}),None).await.unwrap_err().status,"local_backpressure");
}
#[tokio::test]
async fn events_have_no_receipts(){
    let d=AtelierDomain::new("a");
    let (mut r,mut w)=connect_mock(&d);
    let (tx,mut rx)=mpsc::unbounded_channel();
    d.on_observation(move|v|{let _=tx.send(v);});
    for event in ["ObservationEvent", "KernelStats"] {
        push(&mut w, json!({"frame_type":"deliver", "target":"kernel.observer", "message_type":event, "data":{"revision":3}})).await;
        assert_eq!(tokio::time::timeout(Duration::from_secs(1),rx.recv()).await.unwrap().unwrap()["revision"],3);
    }
    assert!(tokio::time::timeout(Duration::from_millis(30), wire::receive(&mut r)).await.is_err());
    d.shutdown();
}

#[tokio::test]
async fn request_timeout_releases_result_but_wait_timeout_does_not(){
    let d=AtelierDomain::new("a");
    let (mut r,mut w)=connect_mock(&d);
    let clone=d.clone();
    let job=tokio::spawn(async move{clone.request("b.echo","Echo",json!({}),json!({}),Some(Duration::from_millis(150))).await});
    let f=next(&mut r).await;
    push(&mut w,json!({"frame_type":"receipt","message_id":"m","target":"b.echo","status":"sent","seq":f["seq"]})).await;
    let e=job.await.unwrap().unwrap_err();assert_eq!(e.status,"local_timeout");assert_eq!(e.message_id.as_deref(),Some("m"));
    assert_eq!(d.stats().results,0);
    let clone=d.clone();
    let job=tokio::spawn(async move{clone.send("b.echo","Echo",json!({}),json!({}),None).await});
    let f=next(&mut r).await;
    push(&mut w,json!({"frame_type":"receipt","message_id":"later","target":"b.echo","status":"sent","seq":f["seq"]})).await;
    let id=job.await.unwrap().unwrap();
    assert_eq!(d.wait_result(&id,Some(Duration::from_millis(20))).await.unwrap_err().status,"local_timeout");
    assert_eq!(d.stats().results,1);
    push(&mut w,json!({"frame_type":"receipt","message_id":"later","target":"b.echo","status":"completed","data":{"ok":true}})).await;
    assert_eq!(d.wait_result(&id,None).await.unwrap().data["ok"],true);
    d.shutdown();
}

#[tokio::test]
async fn malformed_unknown_and_duplicate_terminal_do_not_corrupt_result(){
    let d=AtelierDomain::new("a");
    let (mut r,mut w)=connect_mock(&d);
    let clone=d.clone();
    let j=tokio::spawn(async move{clone.send("b.x","Echo",json!({}),json!({}),None).await.unwrap()});
    let f=next(&mut r).await;
    push(&mut w,json!({"frame_type":"receipt","message_id":"m","target":"b.x","seq":f["seq"],"status":"future_status"})).await;
    push(&mut w,json!({"frame_type":"receipt","message_id":"unknown","target":"b.x","status":"completed"})).await;
    for n in [1,2]{
        push(&mut w,json!({"frame_type":"receipt","message_id":"m","target":"b.x","seq":f["seq"],"status":"completed","data":{"n":n}})).await;
    }
    let id=j.await.unwrap();
    assert_eq!(d.wait_result(&id,None).await.unwrap().data["n"],1);
    assert_eq!(d.stats().malformed_frames,0);
    assert_eq!(d.stats().unknown_statuses,1);
    assert!(d.stats().unmatched_receipts>=1);
    d.shutdown();
}
#[tokio::test]
async fn canceled_wait_does_not_consume_or_resubmit(){
    let d=AtelierDomain::new("a");
    let (mut r,mut w)=connect_mock(&d);
    let clone=d.clone();
    let j=tokio::spawn(async move{clone.send("b.x","Echo",json!({}),json!({}),None).await.unwrap()});
    let f=next(&mut r).await;
    push(&mut w,json!({"frame_type":"receipt","message_id":"m","target":"b.x","seq":f["seq"],"status":"sent"})).await;
    let id=j.await.unwrap();
    let clone=d.clone();let mid=id.clone();
    let wait=tokio::spawn(async move{clone.wait_result(&mid,None).await});
    for _ in 0..100 {
        if d.0.state.lock().unwrap().results[&id].waiters==1{break;}
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert_eq!(d.forget_result(&id).unwrap_err().status,"result_in_use");
    wait.abort();let _=wait.await;
    assert_eq!(d.stats().results,1);
    push(&mut w,json!({"frame_type":"receipt","message_id":"m","target":"b.x","status":"completed","data":{"ok":true}})).await;
    assert_eq!(d.wait_result(&id,None).await.unwrap().data["ok"],true);
    d.shutdown();
}
#[tokio::test]
async fn blocked_writer_has_bounded_queue_and_shutdown_wakes_all(){
    let d=AtelierDomain::new("a");
    let (a,_peer)=tokio::io::duplex(32);
    let (r,w)=tokio::io::split(a);d.attach(r,w).unwrap();
    let mut jobs=Vec::new();
    for _ in 0..24{
        let d=d.clone();
        jobs.push(tokio::spawn(async move{d.send("b.x","Large",json!({}),json!({"s":"x".repeat(128*1024)}),None).await}));
    }
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(d.stats().pending<=WRITE_BUFFER+1,"writer queued too many submissions: {:?}",d.stats());
    d.shutdown();
    for j in jobs{assert!(tokio::time::timeout(Duration::from_secs(2),j).await.unwrap().unwrap().is_err());}
    assert_eq!(d.stats().pending,0);
    assert_eq!(d.stats().results,0);
}
#[tokio::test]
async fn many_concurrent_large_frames_keep_correlation(){
    let d=AtelierDomain::new("a");
    let (mut r,mut w)=connect_mock(&d);
    let mut jobs=Vec::new();
    for i in 0..32{
        let d=d.clone();
        jobs.push(tokio::spawn(async move{
            let receipt=d.request("b.echo","Echo",json!({}),json!({"i":i,"payload":"ü".repeat(65536)}),None).await.unwrap();
            assert_eq!(receipt.data["i"],i);
        }));
    }
    let mut frames=Vec::new();
    for _ in 0..32{
        let f=next(&mut r).await;
        assert_eq!(f["data"]["payload"].as_str().unwrap().len(),131072);
        frames.push(f);
    }
    for f in frames.into_iter().rev(){
        push(&mut w,json!({"frame_type":"receipt","message_id":format!("m{}",f["seq"]),"target":"b.echo","seq":f["seq"],"status":"completed","data":{"i":f["data"]["i"]}})).await;
    }
    for j in jobs{tokio::time::timeout(Duration::from_secs(3),j).await.unwrap().unwrap();}
    assert_eq!(d.stats().pending,0);assert_eq!(d.stats().results,0);
    d.shutdown();
}
#[tokio::test]
async fn partial_payload_at_eof_never_dispatches(){
    let d=AtelierDomain::new("a");let (r,mut w)=connect_mock(&d);
    let (tx,mut rx)=mpsc::unbounded_channel();d.on_observation(move|v|{let _=tx.send(v);});
    let mut frame = Vec::new();
    wire::Parts::encode(json!({"frame_type":"deliver","target":"kernel.observer","message_type":"ObservationEvent","data":{"revision":3}}))
        .unwrap().write(&mut frame).unwrap();
    frame.pop();
    w.write_all(&frame).await.unwrap();
    drop(w);drop(r);
    for _ in 0..100{if d.stats().transport_closed{break;}tokio::time::sleep(Duration::from_millis(5)).await;}
    assert!(d.stats().transport_closed);assert_eq!(d.stats().malformed_frames,1);assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn unexpected_version_closes_pending_transport() {
    let d = AtelierDomain::new("a");
    let (_reader, mut writer) = connect_mock(&d);
    writer.write_all(b"AK01").await.unwrap();
    for _ in 0..100 {
        if d.stats().transport_closed { break; }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(d.stats().transport_closed);
    assert_eq!(d.stats().malformed_frames, 1);
}
