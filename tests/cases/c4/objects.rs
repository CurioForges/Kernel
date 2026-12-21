//! C4 存储枢纽端到端验证（宪法 C4）：
//! 业务域只用逻辑路径；内核分配内部 id 并把文件平铺到域根；
//! 读写查询删可跨域，创建只写本域；删除对象 = 删物理文件 + 删索引行。

use atelier_kernel::{
    AtelierKernel, ContractStatus as S, DomainPipeClient, KernelToDomainFrame as F,
    MSG_STORAGE_OBJECT_DELETE, MSG_STORAGE_OBJECT_GET, MSG_STORAGE_OBJECT_LIST,
    MSG_STORAGE_OBJECT_PUT,
};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

fn terminal(frames: Vec<F>) -> atelier_kernel::MessageReceipt {
    frames
        .into_iter()
        .find_map(|f| match f {
            F::Receipt(r) if r.status.is_terminal() => Some(r),
            _ => None,
        })
        .unwrap()
}

fn temp_root(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("atelier-c4-{tag}-{}", uuid::Uuid::new_v4()))
}

fn stage(root: &Path, owner: &str, name: &str, bytes: &[u8]) -> String {
    let dir = root.join(".staging").join(owner);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    fs::write(&path, bytes).unwrap();
    path.to_string_lossy().to_string()
}

fn put(
    client: &DomainPipeClient,
    root: &Path,
    owner: &str,
    virtual_path: &str,
    bytes: &[u8],
) -> Value {
    let staging = stage(root, owner, &format!("{}.bin", uuid::Uuid::new_v4()), bytes);
    client.send(
        vec!["kernel.storage".into()],
        MSG_STORAGE_OBJECT_PUT,
        json!({"virtual_path": virtual_path, "staging_path": staging}),
        json!({}),
    );
    let rec = terminal(client.drain_frames());
    assert_eq!(rec.status, S::Completed, "put failed: {:?}", rec.data);
    rec.data.unwrap()
}

fn get(
    client: &DomainPipeClient,
    virtual_path: &str,
    owner: Option<&str>,
) -> atelier_kernel::MessageReceipt {
    let params = match owner {
        Some(owner) => json!({"virtual_path": virtual_path, "owner": owner}),
        None => json!({"virtual_path": virtual_path}),
    };
    client.send(
        vec!["kernel.storage".into()],
        MSG_STORAGE_OBJECT_GET,
        params,
        json!({}),
    );
    terminal(client.drain_frames())
}

fn delete(
    client: &DomainPipeClient,
    virtual_path: &str,
    owner: Option<&str>,
) -> atelier_kernel::MessageReceipt {
    let params = match owner {
        Some(owner) => json!({"virtual_path": virtual_path, "owner": owner}),
        None => json!({"virtual_path": virtual_path}),
    };
    client.send(
        vec!["kernel.storage".into()],
        MSG_STORAGE_OBJECT_DELETE,
        params,
        json!({}),
    );
    terminal(client.drain_frames())
}

fn kernel_with_root(root: &Path) -> AtelierKernel {
    fs::create_dir_all(root).unwrap();
    let db = root.join("kernel.db");
    AtelierKernel::open_with_db_and_root(&db, root).unwrap()
}

#[test]
fn logical_path_is_the_only_address_and_ids_stay_inside_the_kernel() {
    let root = temp_root("address");
    let k = kernel_with_root(&root);
    let producer = k.attach_domain("producer");
    let consumer = k.attach_domain("consumer");

    let obj = put(&producer, &root, "producer", "users/avatars/a.png", b"avatar");
    // 业务可见字段里没有 object_id
    assert!(obj.get("object_id").is_none(), "object_id must not leak: {obj}");
    assert_eq!(obj["virtual_path"], "users/avatars/a.png");
    assert_eq!(obj["size"], 6);
    assert_eq!(obj["file_type"], "image/png");
    let physical = obj["physical_path"].as_str().unwrap().to_string();
    let physical_path = std::path::Path::new(&physical);
    assert_eq!(
        physical_path.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()),
        Some("producer"),
        "physical file lives flat under the owner root: {physical}"
    );
    assert!(
        physical_path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.len() == 32 && n.chars().all(|c| c.is_ascii_hexdigit())),
        "physical file is named by the uuid object id: {physical}"
    );

    // 跨域按逻辑路径读取（带 owner）
    let read = get(&consumer, "users/avatars/a.png", Some("producer"));
    assert_eq!(read.status, S::Completed, "{:?}", read.data);
    let read = read.data.unwrap();
    assert_eq!(read["physical_path"], obj["physical_path"]);
    assert_eq!(read["size"], 6);

    // 跨域查询
    consumer.send(
        vec!["kernel.storage".into()],
        MSG_STORAGE_OBJECT_LIST,
        json!({"owner": "producer"}),
        json!({}),
    );
    let listed = terminal(consumer.drain_frames());
    assert_eq!(listed.status, S::Completed);
    let objects = listed.data.unwrap()["objects"].as_array().unwrap().clone();
    assert_eq!(objects.len(), 1);
    assert_eq!(objects[0]["virtual_path"], "users/avatars/a.png");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn cross_domain_delete_removes_the_physical_file() {
    let root = temp_root("delete");
    let k = kernel_with_root(&root);
    let producer = k.attach_domain("producer");
    let rogue = k.attach_domain("rogue");

    let obj = put(&producer, &root, "producer", "out/a.bin", b"payload");
    let physical = PathBuf::from(obj["physical_path"].as_str().unwrap());
    assert!(physical.exists());

    // 跨域删除允许，且删除文件
    let deleted = delete(&rogue, "out/a.bin", Some("producer"));
    assert_eq!(deleted.status, S::Completed, "{:?}", deleted.data);
    assert_eq!(deleted.data.unwrap()["deleted"], true);
    assert!(!physical.exists(), "physical file must be removed");

    // 删后读取 → not_found
    let gone = get(&rogue, "out/a.bin", Some("producer"));
    assert_eq!(gone.status, S::ExecutionFailed);
    assert_eq!(gone.data.unwrap()["error"], "object_not_found");

    // 幂等
    let again = delete(&rogue, "out/a.bin", Some("producer"));
    assert_eq!(again.status, S::Completed);
    assert_eq!(again.data.unwrap()["deleted"], false);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn overwrite_reuses_the_same_object_path() {
    let root = temp_root("overwrite");
    let k = kernel_with_root(&root);
    let producer = k.attach_domain("producer");

    let first = put(&producer, &root, "producer", "final/clip.mp4", b"old");
    let second = put(&producer, &root, "producer", "final/clip.mp4", b"new-content");
    assert_eq!(first["physical_path"], second["physical_path"]);
    assert_eq!(second["size"], 11);
    assert_eq!(second["file_type"], "video/mp4");
    assert_eq!(
        fs::read(second["physical_path"].as_str().unwrap()).unwrap(),
        b"new-content"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
#[cfg(any(unix, windows))]
fn overwriting_held_c4_object_matches_native_rename_and_consumes_stage() {
    use std::io::Read;

    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let kernel = kernel_with_root(root);
    let owner = kernel.attach_domain("producer");

    let mut share_delete_options = vec![true];
    if cfg!(windows) {
        share_delete_options.push(false);
    }
    for share_delete in share_delete_options {
        let open_reader = |path: &Path| {
            let mut opts = fs::OpenOptions::new();
            opts.read(true);
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                opts.share_mode(if share_delete { 7 } else { 3 });
            }
            opts.open(path).unwrap()
        };
        let logical = format!("out/held-{share_delete}.bin");
        let original = b"original bytes";
        let replacement = b"replacement bytes with a different length";
        let first = put(&owner, root, "producer", &logical, original);
        let physical = PathBuf::from(first["physical_path"].as_str().unwrap());
        let mut held = open_reader(&physical);

        let native_target = fixture.path().join(format!("native-target-{share_delete}"));
        let native_source = fixture.path().join(format!("native-source-{share_delete}"));
        fs::write(&native_target, original).unwrap();
        fs::write(&native_source, replacement).unwrap();
        let native_handle = open_reader(&native_target);
        let control = fs::rename(&native_source, &native_target);
        #[cfg(unix)]
        assert!(control.is_ok(), "{control:?}");
        #[cfg(windows)]
        if !share_delete {
            assert!(control.is_err(), "non-delete-sharing handle must block replacement");
        }

        let stage_path = stage(root, "producer", &format!("held-{share_delete}.stage"), replacement);
        let submit = || {
            owner.send(
                vec!["kernel.storage".into()],
                MSG_STORAGE_OBJECT_PUT,
                json!({"virtual_path": logical, "staging_path": stage_path}),
                json!({}),
            );
            terminal(owner.drain_frames())
        };
        let read_index = || {
            let db = rusqlite::Connection::open_with_flags(
                root.join("kernel.db"),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            db.query_row(
                "SELECT object_id, physical_path, size FROM objects WHERE owner=?1 AND virtual_path=?2",
                ["producer", &logical],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                },
            )
            .unwrap()
        };
        let initial = read_index();
        let received = submit();
        let mut bytes = Vec::new();
        held.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, original);
        drop(held);
        drop(native_handle);
        let committed = if control.is_err() {
            assert_eq!(received.status, S::ExecutionFailed, "{:?}", received.data);
            let error = received.data.unwrap();
            assert_eq!(error["error"], "object_put_failed");
            assert!(error["reason"].as_str().unwrap().starts_with("object_rename_failed:"));
            assert_eq!(fs::read(&physical).unwrap(), original);
            assert_eq!(fs::read(&stage_path).unwrap(), replacement);
            assert_eq!(read_index(), initial);
            submit()
        } else {
            received
        };
        assert_eq!(committed.status, S::Completed, "{:?}", committed.data);
        assert_eq!(committed.data.unwrap()["physical_path"], first["physical_path"]);
        assert!(!Path::new(&stage_path).exists(), "rename must consume the staged file");
        assert_eq!(fs::read(&physical).unwrap(), replacement);
        assert_eq!(read_index(), (initial.0, initial.1, replacement.len() as i64));
        assert_eq!(get(&owner, &logical, None).data.unwrap()["size"], replacement.len());
    }
}

#[test]
fn index_survives_restart() {
    let root = temp_root("restart");
    let db = root.join("kernel.db");
    fs::create_dir_all(&root).unwrap();

    let (physical, size) = {
        let k = AtelierKernel::open_with_db_and_root(&db, &root).unwrap();
        let producer = k.attach_domain("producer");
        let obj = put(&producer, &root, "producer", "a/b.bin", b"restart-persistent");
        (
            obj["physical_path"].as_str().unwrap().to_string(),
            obj["size"].as_u64().unwrap(),
        )
    };

    let k = AtelierKernel::open_with_db_and_root(&db, &root).unwrap();
    let producer = k.attach_domain("producer");
    let read = get(&producer, "a/b.bin", None);
    assert_eq!(read.status, S::Completed, "{:?}", read.data);
    let read = read.data.unwrap();
    assert_eq!(read["physical_path"], physical);
    assert_eq!(read["size"], size);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn case_distinct_logical_paths_keep_separate_objects_across_restart() {
    let root = temp_root("logical-case");
    let upper = "output/Clip.bin";
    let lower = "output/clip.bin";
    let missing = "output/CLIP.bin";
    let paths = {
        let kernel = kernel_with_root(&root);
        let owner = kernel.attach_domain("producer");
        let first = put(&owner, &root, "producer", upper, b"upper");
        let second = put(&owner, &root, "producer", lower, b"lower-case");
        let missing_result = get(&owner, missing, None);
        assert_eq!(missing_result.status, S::ExecutionFailed);
        assert_eq!(missing_result.data.unwrap()["error"], "object_not_found");
        [first, second].map(|obj| PathBuf::from(obj["physical_path"].as_str().unwrap()))
    };

    {
        let kernel = kernel_with_root(&root);
        let owner = kernel.attach_domain("producer");
        assert_ne!(paths[0], paths[1]);
        for (logical, expected, physical) in [
            (upper, &b"upper"[..], &paths[0]),
            (lower, &b"lower-case"[..], &paths[1]),
        ] {
            let receipt = get(&owner, logical, None);
            assert_eq!(receipt.status, S::Completed);
            let object = receipt.data.unwrap();
            assert_eq!(object["virtual_path"], logical);
            assert_eq!(
                Path::new(object["physical_path"].as_str().unwrap()),
                physical
            );
            assert_eq!(physical.parent(), Some(root.join("producer").as_path()));
            assert_eq!(fs::read(physical).unwrap(), expected);
        }

        let missing_result = get(&owner, missing, None);
        assert_eq!(missing_result.status, S::ExecutionFailed);
        assert_eq!(missing_result.data.unwrap()["error"], "object_not_found");
    }

    fs::remove_dir_all(root).unwrap();
}

#[test]
fn logical_names_do_not_inherit_native_filename_limits() {
    let root = temp_root("logical-name-boundaries");
    // These are storage keys, not names ever opened by the test on the host.
    let long_path = format!("virtual/{}.bin", "x".repeat(300));
    let cases = [
        ("virtual/ordinary.bin", &b"ordinary"[..]),
        ("virtual/CON", &b"reserved-stem"[..]),
        ("virtual/NUL.txt", &b"reserved-with-extension"[..]),
        (long_path.as_str(), &b"long-component"[..]),
    ];
    {
        let kernel = kernel_with_root(&root);
        let owner = kernel.attach_domain("producer");
        let owner_root = root.join("producer");
        let mut paths = std::collections::BTreeSet::new();
        for (key, bytes) in cases {
            let stored = put(&owner, &root, "producer", key, bytes);
            let result = get(&owner, key, None);
            assert_eq!(result.status, S::Completed);
            let found = result.data.unwrap();
            assert_eq!(found["virtual_path"], key);
            assert_eq!(found["physical_path"], stored["physical_path"]);
            let physical = PathBuf::from(found["physical_path"].as_str().unwrap());
            assert_eq!(physical.parent(), Some(owner_root.as_path()));
            let leaf = physical.file_name().unwrap().to_str().unwrap();
            assert_eq!(leaf.len(), 32);
            assert!(leaf.bytes().all(|byte| byte.is_ascii_hexdigit()));
            assert_eq!(fs::read(&physical).unwrap(), bytes);
            assert!(paths.insert(physical));
        }
        let physical_entries = fs::read_dir(owner_root)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                assert!(entry.file_type().unwrap().is_file());
                entry.path()
            })
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(physical_entries, paths);

        owner.send(
            vec!["kernel.storage".into()],
            MSG_STORAGE_OBJECT_LIST,
            json!({}),
            json!({}),
        );
        let listed = terminal(owner.drain_frames());
        assert_eq!(listed.status, S::Completed);
        let listed = listed.data.unwrap();
        let keys = listed["objects"]
            .as_array()
            .unwrap()
            .iter()
            .map(|object| object["virtual_path"].as_str().unwrap())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(keys, cases.map(|(key, _)| key).into_iter().collect());
    }
    fs::remove_dir_all(root).unwrap();
}

// The filesystem decides if an open native handle permits unlink. This fixture
// holds a real file reader, and checks the C4 result against a same-volume control.
#[test]
#[cfg(any(unix, windows))]
fn native_filesystem_delete_open_file_matches_native_unlink() {
    check_open_object_delete(false);
    #[cfg(windows)]
    check_open_object_delete(true);
}

#[cfg(any(unix, windows))]
fn check_open_object_delete(_share_delete: bool) {
    use std::io::{Read, Seek, SeekFrom};

    fn held_reader(path: &Path, _share_delete: bool) -> fs::File {
        let mut opts = fs::OpenOptions::new();
        opts.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // FILE_SHARE_READ | FILE_SHARE_WRITE, optionally FILE_SHARE_DELETE.
            opts.share_mode(if _share_delete { 7 } else { 3 });
        }
        opts.open(path).unwrap()
    }

    let root = temp_root("delete-open-file");
    let logical = "out/read-held.bin";
    let bytes = b"fixture bytes held by a reader";
    {
        let k = kernel_with_root(&root);
        let owner = k.attach_domain("producer");
        let obj = put(&owner, &root, "producer", logical, bytes);
        let physical = PathBuf::from(obj["physical_path"].as_str().unwrap());
        let sibling = put(
            &owner,
            &root,
            "producer",
            "out/sibling.bin",
            b"other object",
        );
        let rows = || -> i64 {
            let db = rusqlite::Connection::open_with_flags(
                root.join("kernel.db"),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            db.query_row(
                "SELECT count(*) FROM objects WHERE owner = ?1 AND virtual_path = ?2",
                ["producer", logical],
                |row| row.get(0),
            )
            .unwrap()
        };
        assert_eq!(rows(), 1);
        let control = physical.parent().unwrap().join("unlink-control");
        fs::write(&control, bytes).unwrap();
        let mut native_control = held_reader(&control, _share_delete);
        let unlink_control = fs::remove_file(&control);
        #[cfg(windows)]
        if !_share_delete {
            assert_eq!(
                unlink_control.as_ref().unwrap_err().raw_os_error(),
                Some(32)
            );
        }
        #[cfg(unix)]
        assert!(unlink_control.is_ok(), "{unlink_control:?}");

        let mut held = held_reader(&physical, _share_delete);
        let outcome = delete(&owner, logical, None);
        if unlink_control.is_ok() {
            assert_eq!(outcome.status, S::Completed, "{:?}", outcome.data);
            assert_eq!(outcome.data.unwrap()["deleted"], true);
            assert!(
                physical.exists() == control.exists(),
                "C4 and native unlink disagree on directory-entry visibility"
            );
        } else {
            assert_eq!(outcome.status, S::ExecutionFailed, "{:?}", outcome.data);
            assert_eq!(outcome.data.unwrap()["error"], "object_unlink_failed");
            let still_there = get(&owner, logical, None);
            assert_eq!(still_there.status, S::Completed);
            assert_eq!(
                still_there.data.unwrap()["physical_path"],
                obj["physical_path"]
            );
        }
        assert_eq!(rows(), i64::from(unlink_control.is_err()));
        for handle in [&mut native_control, &mut held] {
            handle.seek(SeekFrom::Start(0)).unwrap();
            let mut read = Vec::new();
            handle.read_to_end(&mut read).unwrap();
            assert_eq!(read, bytes);
        }
        drop(held);
        drop(native_control);
        if unlink_control.is_err() {
            fs::remove_file(control).unwrap();
            let retry = delete(&owner, logical, None);
            assert_eq!(retry.status, S::Completed, "{:?}", retry.data);
            assert_eq!(retry.data.unwrap()["deleted"], true);
        }
        assert!(!physical.exists());
        assert_eq!(rows(), 0);
        let gone = get(&owner, logical, None);
        assert_eq!(gone.status, S::ExecutionFailed);
        assert_eq!(gone.data.unwrap()["error"], "object_not_found");
        let repeat = delete(&owner, logical, None);
        assert_eq!(repeat.status, S::Completed);
        assert_eq!(repeat.data.unwrap()["deleted"], false);
        assert_eq!(
            fs::read(sibling["physical_path"].as_str().unwrap()).unwrap(),
            b"other object"
        );
    }
    {
        let k = kernel_with_root(&root);
        let owner = k.attach_domain("producer");
        let gone = get(&owner, logical, None);
        assert_eq!(gone.status, S::ExecutionFailed);
        assert_eq!(gone.data.unwrap()["error"], "object_not_found");
        let sibling = get(&owner, "out/sibling.bin", None);
        assert_eq!(sibling.status, S::Completed);
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn native_filesystem_unicode_keys_ignore_host_case_and_normalization() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let keys = [
        "output/\u{00c9}.bin",
        "output/\u{00e9}.bin",
        "output/e\u{0301}.bin",
    ];
    let payloads = [&b"case-upper"[..], &b"case-lower"[..], &b"decomposed"[..]];
    let paths = {
        let kernel = kernel_with_root(root);
        let owner = kernel.attach_domain("producer");
        std::array::from_fn::<_, 3, _>(|i| {
            let object = put(&owner, root, "producer", keys[i], payloads[i]);
            PathBuf::from(object["physical_path"].as_str().unwrap())
        })
    };
    assert_eq!(
        paths
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        3
    );
    let kernel = kernel_with_root(root);
    let owner = kernel.attach_domain("producer");
    for ((key, bytes), path) in keys.into_iter().zip(payloads).zip(paths) {
        let receipt = get(&owner, key, None);
        assert_eq!(receipt.status, S::Completed, "{:?}", receipt.data);
        let object = receipt.data.unwrap();
        assert_eq!(object["virtual_path"], key);
        assert_eq!(Path::new(object["physical_path"].as_str().unwrap()), path);
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
    let missing = get(&owner, "output/E\u{0301}.bin", None);
    assert_eq!(missing.status, S::ExecutionFailed);
    assert_eq!(missing.data.unwrap()["error"], "object_not_found");
}

#[test]
fn native_filesystem_staging_respects_native_component_limits() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let kernel = kernel_with_root(root);
    let owner = kernel.attach_domain("producer");
    let stage_dir = root.join(".staging").join("producer");
    fs::create_dir_all(&stage_dir).unwrap();
    let path = stage_dir.join("x".repeat(1024));
    // Compare with the actual platform's physical filename limit; C4 keys
    // themselves have separate coverage for long and reserved logical names.
    let native_error = fs::write(&path, b"must not appear").unwrap_err();
    assert!(native_error.raw_os_error().is_some(), "{native_error:?}");
    assert_eq!(fs::read_dir(&stage_dir).unwrap().count(), 0);
    let logical = "out/length.bin";
    let submit = |path: &Path| {
        owner.send(
            vec!["kernel.storage".into()],
            MSG_STORAGE_OBJECT_PUT,
            json!({"virtual_path": logical, "staging_path": path.to_str().unwrap()}),
            json!({}),
        );
        terminal(owner.drain_frames())
    };
    let rejected = submit(&path);
    assert_eq!(rejected.status, S::ExecutionFailed, "{:?}", rejected.data);
    let error = rejected.data.unwrap();
    assert_eq!(error["error"], "object_put_failed");
    assert!(
        error["reason"]
            .as_str()
            .unwrap()
            .starts_with("object_source_missing:")
    );
    assert_eq!(
        get(&owner, logical, None).data.unwrap()["error"],
        "object_not_found"
    );
    assert_eq!(fs::read_dir(&stage_dir).unwrap().count(), 0);

    // Multiple valid components also exercise a path beyond legacy MAX_PATH,
    // without relying on an absolute path limit shared by all the OSes.
    let nested = stage_dir
        .join("a".repeat(105))
        .join("b".repeat(105))
        .join("c".repeat(105));
    fs::create_dir_all(&nested).unwrap();
    let valid = nested.join("payload.bin");
    fs::write(&valid, b"native retry").unwrap();
    let completion = submit(&valid);
    assert_eq!(completion.status, S::Completed, "{:?}", completion.data);
    let object = completion.data.unwrap();
    assert_eq!(
        fs::read(object["physical_path"].as_str().unwrap()).unwrap(),
        b"native retry"
    );
    assert!(!valid.exists());
    assert_eq!(get(&owner, logical, None).status, S::Completed);
}

#[cfg(any(unix, windows))]
#[test]
#[ignore = "requires two native volumes; run through ci/native_c4_cross_volume.py"]
fn native_cross_volume_put_refuses_without_publishing_or_replacing() {
    let secondary = PathBuf::from(std::env::var_os("ATELIER_C4_SECOND_VOLUME").unwrap());
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let foreign = tempfile::tempdir_in(secondary).unwrap();
    let probe = foreign.path().join("native-probe");
    fs::write(&probe, b"control").unwrap();
    let err = fs::rename(&probe, root.join("native-probe")).expect_err("test needs two native volumes");
    assert_eq!(err.kind(), std::io::ErrorKind::CrossesDevices, "{err}");
    assert_eq!(fs::read(&probe).unwrap(), b"control");

    let kernel = kernel_with_root(root);
    let actor = kernel.attach_domain("producer");
    let old = put(&actor, root, "producer", "old.bin", b"original");
    let physical = PathBuf::from(old["physical_path"].as_str().unwrap());
    let local = root.join(".staging/producer");
    let parked = root.join(".staging/local-control");
    fs::rename(&local, &parked).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(foreign.path(), &local).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(foreign.path(), &local).unwrap();
    let db = rusqlite::Connection::open_with_flags(
        root.join("kernel.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    ).unwrap();
    let rows = || -> Vec<(String, String, String, i64)> {
        db.prepare("SELECT object_id, virtual_path, physical_path, size FROM objects ORDER BY object_id")
            .unwrap().query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))
            .unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap()
    };
    let before = rows();
    assert_eq!(before.len(), 1);
    for logical in ["new.bin", "old.bin"] {
        let staged = local.join(format!("{logical}.stage"));
        let bytes = b"cross-volume data";
        fs::write(&staged, bytes).unwrap();
        actor.send(
            vec!["kernel.storage".into()], MSG_STORAGE_OBJECT_PUT,
            json!({"virtual_path": logical, "staging_path": staged.to_str().unwrap()}), json!({}),
        );
        let receipt = terminal(actor.drain_frames());
        assert_eq!(receipt.status, S::ExecutionFailed);
        let data = receipt.data.unwrap();
        assert_eq!(data["error"], "object_put_failed");
        assert!(data["reason"].as_str().unwrap().starts_with("object_rename_failed:"), "{data}");
        assert_eq!(fs::read(&staged).unwrap(), bytes);
        assert_eq!(fs::read(&physical).unwrap(), b"original");
        assert_eq!(fs::read_dir(physical.parent().unwrap()).unwrap().count(), 1);
        assert_eq!(rows(), before);
        assert_eq!(get(&actor, "new.bin", None).data.unwrap()["error"], "object_not_found");
    }
    #[cfg(unix)]
    fs::remove_file(&local).unwrap();
    #[cfg(windows)]
    fs::remove_dir(&local).unwrap();
    fs::rename(&parked, &local).unwrap();
    let retry = put(&actor, root, "producer", "old.bin", b"cross-volume data");
    assert_eq!(retry["physical_path"], old["physical_path"]);
    assert_eq!(rows()[0].0, before[0].0);
    assert_eq!(fs::read(physical).unwrap(), b"cross-volume data");
    let new = put(&actor, root, "producer", "new.bin", b"cross-volume data");
    assert_eq!(fs::read(new["physical_path"].as_str().unwrap()).unwrap(), b"cross-volume data");
    assert_eq!(rows().len(), 2);
}
