use super::*;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};

fn connect_mock(d:&AtelierDomain)->(BufReader<tokio::io::ReadHalf<DuplexStream>>,tokio::io::WriteHalf<DuplexStream>){
    let (a,b)=tokio::io::duplex(65536);
    let (r,w)=tokio::io::split(a);
    d.attach(r,w).unwrap();
    let (r,w)=tokio::io::split(b);
    (BufReader::new(r),w)
}
async fn next(r:&mut BufReader<tokio::io::ReadHalf<DuplexStream>>)->Value{
    let mut s=String::new();
    tokio::time::timeout(Duration::from_secs(2),r.read_line(&mut s)).await.unwrap().unwrap();
    serde_json::from_str(&s).unwrap()
}
async fn push(w:&mut tokio::io::WriteHalf<DuplexStream>,v:Value){
    let mut b=serde_json::to_vec(&v).unwrap();b.push(b'\n');w.write_all(&b).await.unwrap();
}
#[tokio::test]
async fn request_and_nested_handler(){
    let d=AtelierDomain::new("a");
    let (mut r,mut w)=connect_mock(&d);
    d.handler("echo","",|msg|async move{Ok(msg.data)});
    let clone=d.clone();
    let job=tokio::spawn(async move{clone.request("b.echo","Echo",json!({}),json!({"n":7}),None).await.unwrap()});
    let f=next(&mut r).await;
    assert_eq!(f["data"]["n"],7);
    push(&mut w,json!({"frame_type":"receipt","message_id":"m1","target":"b.echo","status":"sent","seq":f["seq"]})).await;
    push(&mut w,json!({"frame_type":"message","message_id":"incoming","target":"a.echo","message_type":"Echo","source_domain":"b","params":{},"data":{"n":3}})).await;
    for status in ["received","started","completed"]{
        let f=next(&mut r).await;assert_eq!(f["status"],status);
    }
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
    push(&mut w,json!({"frame_type":"receipt","message_id":"late","target":"b.echo","seq":f["seq"],"status":"completed","data":{"ok":true}})).await;
    for _ in 0..100 {if d.stats().results==1{break;}tokio::time::sleep(Duration::from_millis(2)).await;}
    assert_eq!(d.wait_result("late",None).await.unwrap().data["ok"],true);
    assert_eq!(d.stats().orphans,0);
    d.shutdown();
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
    push(&mut w,json!({"message_type":"ObservationEvent","data":{"revision":3}})).await;
    assert_eq!(tokio::time::timeout(Duration::from_secs(1),rx.recv()).await.unwrap().unwrap()["revision"],3);
    let mut s=String::new();
    assert!(tokio::time::timeout(Duration::from_millis(30),r.read_line(&mut s)).await.is_err());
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
