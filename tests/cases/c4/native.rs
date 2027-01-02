use super::*;
use std::io::{Read, Seek, Write};
use std::process::Command;

fn open(root: &Path) -> Arc<Mutex<ObjectHub>> {
    open_with_mode(root, std::env::var("C4_TEST_MODE").ok().as_deref())
}

fn open_with_mode(root: &Path, mode: Option<&str>) -> Arc<Mutex<ObjectHub>> {
    let db = Connection::open(root.join("hub.db")).unwrap();
    let mut hub = ObjectHub::with_db(root.join("data"), Arc::new(Mutex::new(db))).unwrap();
    hub.enable_native(&root.join("views"), mode).unwrap();
    Arc::new(Mutex::new(hub))
}

fn view(hub: &Arc<Mutex<ObjectHub>>, owner: &str, id: u64) -> View {
    let mut v = View::start(hub, owner).unwrap();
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
    let alias = reader
        .stage
        .join("objects")
        .join("producer/media/movie.bin");
    let logical = "media/movie.bin";
    let stage = "out.bin";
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
    #[cfg(windows)]
    if std::env::var("C4_TEST_MODE").as_deref() == Ok("winfsp-mountmgr") {
        let resolved = dunce::canonicalize(&output).unwrap();
        assert_eq!(resolved, output);
        assert_eq!(fs::read(resolved).unwrap(), b"XB_");
        assert_eq!(dunce::canonicalize(&writer.stage).unwrap(), writer.stage);
    }
    assert!(!alias.exists());
    assert!(hub.lock().list("producer").is_empty());
    for (owner, id) in [("consumer", 2), ("producer", 3)] {
        assert!(
            ObjectHub::put_for_generation(&hub, owner, id, "producer", logical, stage).is_err()
        );
    }
    let escape = writer.stage.join("../outside.bin");
    fs::write(
        writer.backing.parent().unwrap().join("outside.bin"),
        b"outside",
    )
    .unwrap();
    assert!(
        ObjectHub::put_for_generation(
            &hub,
            "producer",
            1,
            "producer",
            logical,
            escape.to_str().unwrap()
        )
        .is_err()
    );
    let first =
        ObjectHub::put_for_generation(&hub, "producer", 1, "producer", logical, stage).unwrap();
    assert!(
        ObjectHub::put_for_generation(
            &hub,
            "producer",
            1,
            "producer",
            "bad",
            alias.to_str().unwrap()
        )
        .is_err()
    );
    assert!(!output.exists());
    assert_eq!(fs::read(&alias).unwrap(), b"XB_");
    #[cfg(windows)]
    if std::env::var("C4_TEST_MODE").as_deref() == Ok("winfsp-mountmgr") {
        let resolved = dunce::canonicalize(&alias).unwrap();
        assert_eq!(resolved, alias);
        assert_eq!(fs::read(resolved).unwrap(), b"XB_");
        assert_eq!(dunce::canonicalize(&reader.stage).unwrap(), reader.stage);
    }
    assert!(fs::OpenOptions::new().write(true).open(&alias).is_ok());
    assert_eq!(fs::read_dir(alias.parent().unwrap()).unwrap().count(), 1);
    let foreign = alias.with_file_name("unpublished.bin");
    let created = fs::File::create_new(&foreign);
    eprintln!(
        "C4 create under foreign objects directory: {:?}",
        created.as_ref().map(|_| ())
    );
    assert!(created.is_err());
    assert!(!foreign.exists());
    assert!(!hub.lock().contains("producer", "media/unpublished.bin"));
    let mut old = fs::File::open(&alias).unwrap();
    fs::write(&output, b"new-value").unwrap();
    let new =
        ObjectHub::put_for_generation(&hub, "producer", 1, "producer", logical, stage).unwrap();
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
        ObjectHub::put_for_generation(
            &hub,
            "producer",
            3,
            "producer",
            logical,
            residual.to_str().unwrap()
        )
        .is_err()
    );
    assert_eq!(fs::read(residual).unwrap(), b"unpublished");
    drop(hub);
    let hub = open(tmp.path());
    let reader = view(&hub, "consumer", 3);
    let alias = reader
        .stage
        .join("objects")
        .join("producer/media/movie.bin");
    assert_eq!(fs::read(&alias).unwrap(), b"new-value");
    fs::remove_file(&alias).unwrap();
    assert!(!hub.lock().contains("producer", logical));
    assert!(!Path::new(&new.physical_path).exists());
    assert!(!alias.exists());
}

#[cfg(windows)]
#[test]
#[ignore = "requires native WinFsp and Python"]
fn mounted_windows_file_identity() {
    let tmp = tempfile::tempdir().unwrap();
    let hub = open(tmp.path());
    let writer = view(&hub, "producer", 1);
    for (stage, logical) in [("one.part", "one.bin"), ("two.part", "two.bin")] {
        fs::write(writer.stage.join(stage), stage).unwrap();
        ObjectHub::put_for_generation(&hub, "producer", 1, "producer", logical, stage).unwrap();
    }
    assert!(
        Command::new("python")
            .current_dir(&writer.stage)
            .args([
                "-c",
                r#"
import os
import shutil
from pathlib import Path

source = Path('jobs/probe-job/work/artifact.txt')
source.parent.mkdir(parents=True)
source.write_bytes(b'native kernel artifact')
target = Path('staging.part')
target.touch()
formal = [Path('objects/producer/one.bin'), Path('objects/producer/two.bin')]
paths = [source, target, *formal]
ids = [(p, os.stat(p)) for p in paths]
print([(str(p), s.st_dev, s.st_ino, s.st_size) for p, s in ids], flush=True)
shutil.copyfile(source, target)
assert target.read_bytes() == source.read_bytes()
assert all(s.st_ino for _, s in ids)
assert len({(s.st_dev, s.st_ino) for _, s in ids}) == len(paths)
assert os.path.samefile(source, source.absolute())
assert os.path.samefile(formal[0], formal[0].absolute())
assert not os.path.samefile(source, target)
try:
    shutil.copyfile(source, source.absolute())
except shutil.SameFileError:
    pass
else:
    raise AssertionError('the same file must be rejected')
"#,
            ])
            .status()
            .unwrap()
            .success()
    );
}

#[test]
#[ignore = "requires native filesystem support, Python, FFmpeg and the built client library"]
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
import asyncio, ctypes, os, shutil, subprocess, sys
from pathlib import Path
from atelier_sdk import AtelierDomain, lib, take, U, S, P
lib.atelier_put_object.argtypes, lib.atelier_put_object.restype = [U,S,S],P
lib.atelier_new_staging_file.argtypes, lib.atelier_new_staging_file.restype = [U],P
d = AtelierDomain("producer")
@d.handler("render", dict(purpose="Native C4",version=1,messages=[
    dict(message_type="Render",params_schema=dict(type="object"),data_schema=True,result_schema=True,
         example=dict(params={},data={},result={}))]))
async def render(msg):
    assert not {"ATELIER_FILES_ROOT","ATELIER_C4_STAGE","ATELIER_C4_OBJECTS"} & os.environ.keys()
    stage = Path("clip.txt")
    subprocess.run([sys.executable, "-c", "import pathlib,sys; pathlib.Path(sys.argv[1]).write_bytes(sys.argv[2].encode())",
                    stage,msg.data["text"]],check=True)
    if msg.data.get("crash"):
        os._exit(42)
    if os.name == 'nt':
        target = Path(take(lib.atelier_new_staging_file(d.scope.get())))
        shutil.copyfile(stage, target)
        assert target.read_bytes() == stage.read_bytes()
        stage = target
    result=take(lib.atelier_put_object(d.scope.get(),b"out/clip.txt",str(stage).encode()))
    return (await d.request("renderer.copy","Copy",{},dict(clip=result)))["data"]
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
    let mut renderer = spec.clone();
    renderer.domain_id = "renderer".into();
    renderer.args=vec!["-c".into(),r#"
import asyncio,subprocess
from pathlib import Path
from atelier_sdk import AtelierDomain
d=AtelierDomain("renderer")
@d.handler("copy",dict(purpose="Open a C4 input with an unmodified process",version=1,messages=[
    dict(message_type="Copy",params_schema=True,data_schema={"properties":{"clip":{"x-atelier-c4":True}}},
         result_schema=True,example=dict(params={},data={},result={}))]))
async def copy(msg):
    path=msg.data["clip"]["access_path"]
    subprocess.run(["ffmpeg","-nostdin","-v","error","-y","-f","rawvideo","-pix_fmt","gray","-s","1x1",
                    "-i",path,"-c:v","copy","-f","rawvideo","result.gray"],check=True)
    return dict(text=Path("result.gray").read_text())
asyncio.run(d.run_async())
"#.into()];
    kernel.spawn_process_domain(renderer).unwrap();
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
            && kernel
                .router()
                .active_routes()
                .iter()
                .any(|s| s == "renderer.copy")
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
    assert!(kernel.supervisor().stop_process_domain("renderer"));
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
    let mode = std::env::var("C4_TEST_MODE").unwrap_or_else(|_| {
        if cfg!(windows) {
            "winfsp".into()
        } else {
            "passthrough".into()
        }
    });
    assert!(matches!(
        mode.as_str(),
        "passthrough" | "ordinary" | "winfsp"
    ));
    let hub = open_with_mode(tmp.path(), Some(&mode));
    let writer = view(&hub, "producer", 1);
    let mut cmd = Command::new(if cfg!(windows) { "python" } else { "python3" });
    cmd.arg("tests/cases/c4/media.py")
        .arg(tmp.path())
        .arg(&writer.stage)
        .arg(writer.stage.join("objects"));
    #[cfg(target_os = "linux")]
    let _ordinary = if mode == "passthrough" {
        hub.lock().native.as_mut().unwrap().mode = linux::Mode::Ordinary;
        let v = view(&hub, "producer", 2);
        cmd.arg(&v.stage).arg(v.stage.join("objects"));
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
            "producer",
            file.file_name().unwrap().to_str().unwrap(),
            file.file_name().unwrap().to_str().unwrap(),
        )
        .unwrap();
        cmd.arg(obj.physical_path);
    }
    assert!(cmd.status().unwrap().success());
}

#[test]
#[ignore = "requires native filesystem support"]
fn mounted_tmp() {
    use std::time::{Duration, SystemTime};
    let dir = tempfile::tempdir().unwrap();
    let hub = open(dir.path());
    let v = view(&hub, "producer", 1);
    let name = "temp.bin";
    fs::write(v.stage.join(name), b"read again").unwrap();
    let physical = v.backing.join(name);
    let last = || tmp::last_use(&physical.metadata().unwrap()).unwrap();
    #[cfg(windows)]
    let events = |idx: usize| windows::TMP_EVENTS[idx].load(std::sync::atomic::Ordering::Relaxed);
    let mut reader = fs::File::open(v.stage.join(name)).unwrap();
    for _ in 0..2 {
        let before = last();
        std::thread::sleep(Duration::from_millis(1100));
        let started = SystemTime::now() - Duration::from_millis(25);
        #[cfg(windows)]
        let reads = events(0);
        reader.read_exact(&mut [0u8; 1]).unwrap();
        #[cfg(windows)]
        {
            eprintln!(
                "WinFsp TMP read callbacks persisted {} -> {}",
                reads,
                events(0)
            );
            assert!(events(0) > reads);
        }
        for _ in 0..100 {
            if last() >= started {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        eprintln!("TMP read {before:?}, threshold {started:?} -> {:?}", last());
        assert!(last() >= started && last() > before);
    }
    let before = last();
    std::thread::sleep(Duration::from_millis(1100));
    #[cfg(windows)]
    let writes = events(1);
    fs::write(v.stage.join(name), b"updated").unwrap();
    #[cfg(windows)]
    {
        eprintln!(
            "WinFsp TMP write callbacks persisted {} -> {}",
            writes,
            events(1)
        );
        assert!(events(1) > writes);
    }
    eprintln!("TMP write {before:?} -> {:?}", last());
    assert!(last() > before);
    let used = last();
    let sweep = |days: u64| {
        tmp::sweep(
            &v.backing,
            &Arc::downgrade(&hub),
            used + Duration::from_secs(days * 86400) - Duration::from_secs(3 * 86400),
        )
        .unwrap()
    };
    sweep(4);
    assert!(physical.exists(), "open file");
    drop(reader);
    sweep(2);
    assert!(physical.exists(), "within TTL");
    for _ in 0..20 {
        sweep(4);
        if !physical.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!physical.exists(), "expired");
    fs::create_dir(v.stage.join("nested")).unwrap();
    fs::write(v.stage.join("nested/item"), b"published").unwrap();
    let file = ObjectHub::put_for_generation(&hub, "producer", 1, "producer", "out", "nested/item")
        .unwrap();
    fs::write(v.stage.join("orphan"), b"unused").unwrap();
    let orphan = v.backing.join("orphan");
    drop(v);
    drop(hub);
    let hub = open(dir.path());
    tmp::sweep(
        &dir.path().join("data/.staging"),
        &Arc::downgrade(&hub),
        SystemTime::now() + Duration::from_secs(1),
    )
    .unwrap();
    assert!(!orphan.exists());
    assert_eq!(fs::read(file.physical_path).unwrap(), b"published");
}

#[test]
fn collector_recovers_abandoned_tmp_by_last_use() {
    use std::time::{Duration, SystemTime};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let stage = root.join(".staging/producer/.atelier-native/c4-retired");
    fs::create_dir_all(&stage).unwrap();
    let old = SystemTime::now() - Duration::from_secs(73 * 3600);
    for (name, last) in [("unused", old), ("recent", SystemTime::now())] {
        let file = fs::File::create(stage.join(name)).unwrap();
        file.set_times(fs::FileTimes::new().set_modified(old).set_accessed(last))
            .unwrap();
    }
    let hub = Arc::new(Mutex::new(ObjectHub::new(root.to_owned())));
    let _collector = tmp::Collector::start(&hub).unwrap();
    for _ in 0..200 {
        if !stage.join("unused").exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!stage.join("unused").exists());
    assert!(stage.join("recent").is_file());
}

#[cfg(windows)]
#[test]
fn winfsp_installer_missing_or_changed_is_rejected_before_elevation() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        windows::installer(dir.path()).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    let spec: serde_json::Value =
        serde_json::from_str(include_str!("../../../ci/winfsp.json")).unwrap();
    let name = spec["url"].as_str().unwrap().rsplit('/').next().unwrap();
    fs::write(dir.path().join(name), b"not an installer").unwrap();
    assert!(
        windows::installer(dir.path())
            .unwrap_err()
            .to_string()
            .contains("does not match")
    );
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires a FUSE mount"]
fn mounted_retirement_detaches_a_pinned_mount() {
    let tmp = tempfile::tempdir().unwrap();
    let hub = open(tmp.path());
    let view = view(&hub, "producer", 1);
    let point = view.stage.clone();
    let handle = fs::File::open(&point).unwrap();
    drop(view);
    assert_eq!(
        point.symlink_metadata().unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    drop(handle);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires a FUSE mount"]
fn mounted_retirement_reclaims_worker_after_last_open_handle() {
    let tmp = tempfile::tempdir().unwrap();
    let hub = open(tmp.path());
    let mut view = view(&hub, "producer", 1);
    let point = view.stage.clone();
    fs::write(point.join("draft"), b"retired but pinned").unwrap();
    let file = ObjectHub::put_for_generation(&hub, "producer", 1, "producer", "pinned.bin", "draft").unwrap();
    let mut old = fs::File::open(point.join("objects/producer").join(file.virtual_path)).unwrap();
    let worker = linux::unmount(view.mount.take().unwrap(), &point).unwrap()
        .expect("open handle must use lazy detach instead of synchronous join");
    drop(view);
    assert_eq!(point.symlink_metadata().unwrap_err().kind(), io::ErrorKind::NotFound);
    let mut bytes = Vec::new();
    old.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"retired but pinned");
    assert!(!worker.is_finished(), "old handle must still have a live FUSE connection");
    drop(old);
    // The OS releases the connection when the final pin is closed. Do not
    // measure retirement performance as a correctness threshold.
    // FUSE may report disconnection as ENODEV (normalized to Ok by
    // fuser) or ECONNABORTED. At this point the namespace is detached,
    // the pinned read succeeded, and the final open handle was closed.
    // The worker must be reclaimed; any other error or panic still fails.
    match worker.join().unwrap() {
        Ok(()) => {}
        Err(error) if error.raw_os_error() == Some(libc::ECONNABORTED) => {}
        Err(error) => panic!("retired FUSE worker failed: {error}"),
    }
}

#[cfg(any(target_os = "linux", windows))]
#[test]
#[ignore = "requires a native C4 mount"]
fn mounted_logical_names_keep_case_and_unicode_and_reject_invalid_keys() {
    let dir=tempfile::tempdir().unwrap();
    let hub=open(dir.path());
    let writer=view(&hub,"producer",1);
    let reader=view(&hub,"consumer",2);
    let long="a".repeat(255);
    let names=["Case.bin","case.bin","caf\u{e9}.bin","cafe\u{301}.bin","\u{6587}\u{4ef6}.bin",&long];
    for (i,name) in names.iter().enumerate() {
        fs::write(writer.stage.join("item"),[i as u8]).unwrap();
        let file=ObjectHub::put_for_generation(&hub,"producer",1,"producer",name,"item").unwrap();
        assert_eq!(file.virtual_path,*name);
    }
    let objects=reader.stage.join("objects/producer");
    for (i,name) in names.iter().enumerate() {
        assert_eq!(fs::read(objects.join(name)).unwrap(),[i as u8],"logical name changed: {name}");
    }
    assert_eq!(hub.lock().list("producer").len(),names.len());
    fs::write(writer.stage.join("item"),b"temporary").unwrap();
    for invalid in ["../bad","bad/","bad?name","bad:name","trailing.","trailing "] {
        assert!(ObjectHub::put_for_generation(&hub,"producer",1,"producer",invalid,"item").is_err(),"accepted {invalid}");
    }
    assert_eq!(fs::read(writer.stage.join("item")).unwrap(),b"temporary");
    assert_eq!(hub.lock().list("producer").len(),names.len());
}

#[cfg(any(target_os = "linux", windows))]
#[test]
#[ignore = "requires a native C4 mount"]
fn mounted_delete_retains_already_open_handle_and_removes_name() {
    let dir=tempfile::tempdir().unwrap();
    let hub=open(dir.path());
    let writer=view(&hub,"producer",1);
    let reader=view(&hub,"consumer",2);
    fs::write(writer.stage.join("item"),b"pinned").unwrap();
    ObjectHub::put_for_generation(&hub,"producer",1,"producer","pinned.bin","item").unwrap();
    let alias=reader.stage.join("objects/producer/pinned.bin");
    let mut handle=fs::File::open(&alias).unwrap();
    fs::remove_file(&alias).unwrap();
    assert!(!hub.lock().contains("producer","pinned.bin"));
    assert!(fs::File::open(&alias).is_err());
    let mut bytes=Vec::new();
    handle.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes,b"pinned");
}
