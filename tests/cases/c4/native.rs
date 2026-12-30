use super::*;
use std::io::{Read, Seek, Write};
use std::process::Command;

fn open(root: &Path) -> Arc<Mutex<ObjectHub>> {
    let db = Connection::open(root.join("hub.db")).unwrap();
    let mut hub = ObjectHub::with_db(root.join("data"), Arc::new(Mutex::new(db))).unwrap();
    hub.enable_native(
        &root.join("views"),
        std::env::var("C4_TEST_MODE").ok().as_deref(),
    )
    .unwrap();
    Arc::new(Mutex::new(hub))
}

fn view(hub: &Arc<Mutex<ObjectHub>>, owner: &str, id: u64) -> View {
    let mut v = View::start(hub, owner).unwrap().unwrap();
    v.bind(id);
    v
}

#[test]
#[ignore = "requires native filesystem support; see #97 acceptance commands"]
fn mounted_versions() {
    let tmp = tempfile::tempdir().unwrap();
    let hub = open(tmp.path());
    let writer = view(&hub, "producer", 1);
    let reader = view(&hub, "consumer", 2);
    let output = writer.stage.join("out.bin");
    let alias = reader.objects.join("producer/media/movie.bin");
    let logical = "media/movie.bin";
    let stage = output.to_str().unwrap();
    let draft = writer.stage.join("draft.bin");
    {
        let mut file = fs::File::create(&draft).unwrap();
        file.write_all(b"AB_").unwrap();
        file.rewind().unwrap();
        file.write_all(b"X").unwrap();
        file.sync_all().unwrap();
    }
    fs::rename(&draft, &output).unwrap();
    assert_eq!(fs::read(&output).unwrap(), b"XB_");
    assert!(!alias.exists());
    assert!(hub.lock().list("producer").is_empty());
    for (owner, id) in [("consumer", 2), ("producer", 3)] {
        assert!(ObjectHub::put_for_generation(&hub, owner, id, logical, stage).is_err());
    }
    let escape = writer.stage.join("../outside.bin");
    fs::write(
        writer.backing.parent().unwrap().join("outside.bin"),
        b"outside",
    )
    .unwrap();
    assert!(
        ObjectHub::put_for_generation(&hub, "producer", 1, logical, escape.to_str().unwrap())
            .is_err()
    );
    let first = ObjectHub::put_for_generation(&hub, "producer", 1, logical, stage).unwrap();
    assert!(
        ObjectHub::put_for_generation(&hub, "producer", 1, "bad", alias.to_str().unwrap()).is_err()
    );
    assert!(!output.exists());
    assert_eq!(fs::read(&alias).unwrap(), b"XB_");
    assert!(fs::OpenOptions::new().write(true).open(&alias).is_err());
    assert_eq!(fs::read_dir(alias.parent().unwrap()).unwrap().count(), 1);
    let mut old = fs::File::open(&alias).unwrap();
    fs::write(&output, b"new-value").unwrap();
    let new = ObjectHub::put_for_generation(&hub, "producer", 1, logical, stage).unwrap();
    assert_eq!(new.physical_path, first.physical_path);
    assert_eq!(new.size, 9);
    assert_eq!(fs::read(&alias).unwrap(), b"new-value");
    let mut bytes = Vec::new();
    old.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"XB_");
    drop(old);
    std::thread::scope(|scope| {
        for i in 0..8 {
            let alias = &alias;
            let stage = &writer.stage;
            scope.spawn(move || {
                let file = stage.join(format!("temp-{i}"));
                fs::write(&file, fs::read(alias).unwrap()).unwrap();
                assert_eq!(fs::read(&file).unwrap(), b"new-value");
                fs::remove_file(file).unwrap();
            });
        }
    });
    drop(reader);
    fs::write(&output, b"unpublished").unwrap();
    let residual = writer.backing.join("out.bin");
    drop(writer);
    assert!(
        ObjectHub::put_for_generation(&hub, "producer", 3, logical, residual.to_str().unwrap())
            .is_err()
    );
    assert_eq!(fs::read(residual).unwrap(), b"unpublished");
    drop(hub);
    let hub = open(tmp.path());
    let reader = view(&hub, "consumer", 3);
    let alias = reader.objects.join("producer/media/movie.bin");
    assert_eq!(fs::read(&alias).unwrap(), b"new-value");
    assert_eq!(
        hub.lock().delete("producer", logical),
        DeleteOutcome::Deleted
    );
    assert!(!alias.exists());
}

#[test]
#[ignore = "requires native filesystem support, Python and the built client library"]
fn mounted_process() {
    use crate::{AtelierKernel, ContractStatus, DomainProcessSpec, receipt_fixture::terminal};
    use serde_json::json;
    use std::time::{Duration, Instant};

    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("kernel.db");
    let root = tmp.path().join("data");
    let kernel = AtelierKernel::open_with_db_and_root(&db, &root).unwrap();
    kernel
        .object_hub()
        .lock()
        .enable_native(
            &tmp.path().join("views"),
            std::env::var("C4_TEST_MODE").ok().as_deref(),
        )
        .unwrap();
    let program = tmp.path().join("writer.py");
    fs::write(&program,r#"
import asyncio, ctypes, os, subprocess, sys
from pathlib import Path
from atelier_sdk import AtelierDomain, lib, take, U, S, P
lib.atelier_put_object.argtypes, lib.atelier_put_object.restype = [U,S,S],P
d = AtelierDomain("producer")
@d.handler("render", dict(purpose="Native C4",version=1,messages=[
    dict(message_type="Render",params_schema=dict(type="object"),data_schema=True,result_schema=True,
         example=dict(params={},data={},result={}))]))
async def render(msg):
    stage = Path(os.environ["ATELIER_C4_STAGE"])/"clip.txt"
    subprocess.run([sys.executable, "-c", "import pathlib,sys; pathlib.Path(sys.argv[1]).write_bytes(sys.argv[2].encode())",
                    stage,msg.data["text"]],check=True)
    if msg.data.get("crash"):
        os._exit(42)
    take(lib.atelier_put_object(d.scope.get(),b"out/clip.txt",str(stage).encode()))
    return dict(text=(Path(os.environ["ATELIER_C4_OBJECTS"])/"producer/out/clip.txt").read_text())
asyncio.run(d.run_async())
"#).unwrap();
    let mut spec = DomainProcessSpec::new(
        "producer",
        if cfg!(windows) { "python" } else { "python3" },
        vec![program.display().to_string()],
    );
    spec.auto_restart = false;
    spec.env.insert(
        "PYTHONPATH".into(),
        std::path::absolute("tests/ffi/python")
            .unwrap()
            .display()
            .to_string(),
    );
    kernel.spawn_process_domain(spec.clone()).unwrap();
    let caller = kernel.attach_domain("consumer");
    let wait = |ready: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !ready() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    wait(&|| {
        kernel
            .router()
            .active_routes()
            .iter()
            .any(|s| s == "producer.render")
    });
    let render = |text: &str, crash: bool| {
        caller.send(
            vec!["producer.render".into()],
            "Render",
            json!({}),
            json!({"text":text,"crash":crash}),
        );
        let receipt = terminal(&caller, None);
        if crash {
            assert_ne!(receipt.status, ContractStatus::Completed);
            return;
        }
        assert_eq!(
            receipt.status,
            ContractStatus::Completed,
            "{:?}",
            receipt.data
        );
        assert_eq!(receipt.data.unwrap()["text"], text);
    };
    render("original", false);
    kernel
        .supervisor()
        .update_process_domain("producer", Some(spec), None, Duration::from_secs(10))
        .unwrap();
    render("replacement", false);
    render("uncommitted", true);
    wait(&|| {
        kernel
            .object_hub()
            .lock()
            .native
            .as_ref()
            .unwrap()
            .stages
            .is_empty()
    });
    drop(caller);
    drop(kernel);
    let restored = AtelierKernel::open_with_db_and_root(&db, &root).unwrap();
    let GetOutcome::Found(file) = restored.object_hub().lock().get("producer", "out/clip.txt")
    else {
        panic!()
    };
    assert_eq!(fs::read(file.physical_path).unwrap(), b"replacement");
}

#[test]
#[ignore = "manual native media comparison; requires Python, FFmpeg and ffprobe"]
fn mounted_media() {
    let tmp = tempfile::tempdir().unwrap();
    let hub = open(tmp.path());
    let writer = view(&hub, "producer", 1);
    let mut cmd = Command::new(if cfg!(windows) { "python" } else { "python3" });
    cmd.arg("tests/cases/c4/media.py")
        .arg(tmp.path())
        .arg(&writer.stage)
        .arg(&writer.objects);
    #[cfg(target_os = "linux")]
    let _ordinary = if hub.lock().native.as_ref().unwrap().direct {
        hub.lock().native.as_mut().unwrap().direct = false;
        let v = view(&hub, "producer", 2);
        cmd.arg(&v.stage).arg(&v.objects);
        Some(v)
    } else {
        None
    };
    let mut input = Command::new("ffmpeg");
    let video = writer.stage.join("source.mp4");
    assert!(
        input
            .args([
                "-nostdin",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=1280x720:rate=30",
                "-t",
                "8",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-threads",
                "2"
            ])
            .arg(&video)
            .status()
            .unwrap()
            .success()
    );
    let payload = writer.stage.join("payload.bin");
    {
        let mut f = fs::File::create(&payload).unwrap();
        let block = vec![95; 1024 * 1024];
        for _ in 0..96 {
            f.write_all(&block).unwrap();
        }
        f.sync_all().unwrap();
    }
    for file in [video, payload] {
        let obj = ObjectHub::put_for_generation(
            &hub,
            "producer",
            1,
            file.file_name().unwrap().to_str().unwrap(),
            file.to_str().unwrap(),
        )
        .unwrap();
        cmd.arg(obj.physical_path);
    }
    assert!(cmd.status().unwrap().success());
}
