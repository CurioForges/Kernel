//! C4 存储枢纽端到端验证（宪法 C4）：
//! 业务域只用逻辑路径；内核分配内部 id 并把文件平铺到域根；
//! 读写查询删可跨域，创建只写本域；删除对象 = 删物理文件 + 删索引行。

use atelier_kernel::{
    AtelierKernel, ContractStatus as S, DomainPipeClient,
    MSG_STORAGE_OBJECT_DELETE, MSG_STORAGE_OBJECT_GET, MSG_STORAGE_OBJECT_LIST,
    MSG_STORAGE_OBJECT_PUT,
};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

fn backing(root:&Path,object:&Value)->PathBuf{
    assert!(object.get("physical_path").is_none());
    let db=rusqlite::Connection::open(root.join("kernel.db")).unwrap();
    let path:String=db.query_row("SELECT physical_path FROM objects WHERE owner=?1 AND virtual_path=?2",
        [object["owner"].as_str().unwrap(),object["virtual_path"].as_str().unwrap()],|row|row.get(0)).unwrap();
    PathBuf::from(path)
}

fn terminal(client: &atelier_kernel::DomainPipeClient) -> atelier_kernel::MessageReceipt {
    crate::receipt_fixture::terminal(client, None)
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
    let rec = put_staged(client, virtual_path, &staging);
    assert_eq!(rec.status, S::Completed, "put failed: {:?}", rec.data);
    rec.data.unwrap()
}

fn put_staged(client: &DomainPipeClient, virtual_path: &str, staging: &str) -> atelier_kernel::MessageReceipt {
    client.send(
        vec!["kernel.storage".into()],
        MSG_STORAGE_OBJECT_PUT,
        json!({"virtual_path": virtual_path, "staging_path": staging}),
        json!({}),
    );
    terminal(client)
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
    terminal(client)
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
    terminal(client)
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
    let physical = backing(&root,&obj).display().to_string();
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
    assert_eq!(read["access_path"], obj["access_path"]);
    assert_eq!(read["size"], 6);

    // 跨域查询
    consumer.send(
        vec!["kernel.storage".into()],
        MSG_STORAGE_OBJECT_LIST,
        json!({"owner": "producer"}),
        json!({}),
    );
    let listed = terminal(&consumer);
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
    let physical = backing(&root,&obj);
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
    assert_eq!(first["access_path"], second["access_path"]);
    assert_eq!(second["size"], 11);
    assert_eq!(second["file_type"], "video/mp4");
    assert_eq!(
        fs::read(backing(&root,&second)).unwrap(),
        b"new-content"
    );

    let _ = fs::remove_dir_all(&root);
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
            obj["access_path"].as_str().unwrap().to_string(),
            obj["size"].as_u64().unwrap(),
        )
    };

    let k = AtelierKernel::open_with_db_and_root(&db, &root).unwrap();
    let producer = k.attach_domain("producer");
    let read = get(&producer, "a/b.bin", None);
    assert_eq!(read.status, S::Completed, "{:?}", read.data);
    let read = read.data.unwrap();
    assert_eq!(read["access_path"], physical);
    assert_eq!(read["size"], size);

    let _ = fs::remove_dir_all(&root);
}

fn object_failure(receipt: atelier_kernel::MessageReceipt, code: &str, details: &[&str]) {
    assert_eq!(receipt.status, S::ExecutionFailed, "{receipt:?}");
    let data = receipt.data.unwrap();
    assert_eq!(data["error"], code, "{data}");
    for detail in details {
        assert!(data["reason"].as_str().unwrap().contains(detail), "{data}");
    }
}

fn object_rows(db: &rusqlite::Connection, owner: &str) -> Vec<(String, i64)> {
    db.prepare("SELECT virtual_path, size FROM objects WHERE owner=?1 ORDER BY virtual_path")
        .unwrap().query_map([owner], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap().collect::<Result<_, _>>().unwrap()
}

#[test]
fn failed_object_index_writes_report_actual_file_state_and_recover() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let kernel = kernel_with_root(root);
    let owner = kernel.attach_domain("producer");
    let blocked = kernel.attach_domain("blocked");
    let db = rusqlite::Connection::open(root.join("kernel.db")).unwrap();
    let sql = |text| db.execute_batch(text).unwrap();
    let healthy = put(&owner, root, "producer", "healthy", b"keep");
    let staged = stage(root, "producer", "fixture", b"payload");

    sql("CREATE TRIGGER reject_insert BEFORE INSERT ON objects WHEN NEW.virtual_path='fixture'
         BEGIN SELECT RAISE(ABORT,'fixture insert rejected'); END;");
    object_failure(put_staged(&owner, "fixture", &staged), "object_put_failed",
        &["persist new index", "producer", "fixture insert rejected", "memory index was not added"]);
    assert!(Path::new(&staged).is_file());
    object_failure(get(&owner, "fixture", None), "object_not_found", &[]);
    assert_eq!(object_rows(&db, "producer"), vec![("healthy".into(), 4)]);
    sql("DROP TRIGGER reject_insert");
    let adopted = put_staged(&owner, "fixture", &staged);
    assert_eq!(adopted.status, S::Completed, "{adopted:?}");
    let data = adopted.data.unwrap();
    let file=backing(root,&data);
    let physical = file.as_path();
    assert_eq!(object_rows(&db, "producer"), vec![("fixture".into(), 7), ("healthy".into(), 4)]);

    let blocked_stage = stage(root, "blocked", "fixture", b"directory");
    fs::write(root.join("blocked"), b"already a regular file").unwrap();
    object_failure(put_staged(&blocked, "fixture", &blocked_stage), "object_put_failed",
        &["create object directory", "blocked", "new index removed"]);
    assert!(Path::new(&blocked_stage).is_file());
    assert!(object_rows(&db, "blocked").is_empty());
    object_failure(get(&blocked, "fixture", None), "object_not_found", &[]);

    sql("CREATE TRIGGER reject_meta BEFORE UPDATE OF size ON objects WHEN OLD.virtual_path='fixture'
         BEGIN SELECT RAISE(ABORT,'fixture metadata rejected'); END;");
    let overwrite = stage(root, "producer", "overwrite", b"replacement");
    object_failure(put_staged(&owner, "fixture", &overwrite), "object_put_failed",
        &["persist object metadata", "fixture metadata rejected", "file moved"]);
    assert!(!Path::new(&overwrite).exists());
    assert_eq!(fs::read(physical).unwrap(), b"replacement");
    for _ in 0..2 {
        object_failure(get(&owner, "fixture", None), "object_get_failed",
            &["persist object metadata", "fixture metadata rejected", "file was present"]);
    }
    assert_eq!(object_rows(&db, "producer")[0], ("fixture".into(), 7));
    sql("DROP TRIGGER reject_meta");
    assert_eq!(get(&owner, "fixture", None).data.unwrap()["size"], 11);
    assert_eq!(object_rows(&db, "producer")[0], ("fixture".into(), 11));

    sql("CREATE TRIGGER reject_delete BEFORE DELETE ON objects WHEN OLD.virtual_path='fixture'
         BEGIN SELECT RAISE(ABORT,'fixture delete rejected'); END;");
    object_failure(delete(&owner, "fixture", None), "object_delete_failed",
        &["delete persistent index", "fixture delete rejected", "file is absent", "memory index retained"]);
    assert!(!physical.exists());
    object_failure(get(&owner, "fixture", None), "object_file_missing", &[]);
    assert_eq!(object_rows(&db, "producer")[0], ("fixture".into(), 11));
    assert_eq!(get(&owner, "healthy", None).data.unwrap(), healthy);

    sql("DROP TRIGGER reject_delete");
    drop((owner, blocked, kernel));
    let kernel = kernel_with_root(root);
    let owner = kernel.attach_domain("producer");
    let blocked = kernel.attach_domain("blocked");
    object_failure(get(&blocked, "fixture", None), "object_not_found", &[]);
    object_failure(get(&owner, "fixture", None), "object_file_missing", &[]);
    assert_eq!(get(&owner, "healthy", None).data.unwrap(), healthy);
    let cleaned = delete(&owner, "fixture", None);
    assert_eq!(cleaned.status, S::Completed, "{cleaned:?}");
    assert_eq!(cleaned.data.unwrap()["deleted"], true);
    assert_eq!(object_rows(&db, "producer"), vec![("healthy".into(), 4)]);
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn failed_object_rename_preserves_existing_objects_and_reports_failed_index_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let kernel = kernel_with_root(root);
    let owner = kernel.attach_domain("producer");
    let healthy = put(&owner, root, "producer", "healthy", b"keep");
    #[cfg(target_os = "linux")]
    let other_fs = {
        let other_fs = tempfile::tempdir_in("/dev/shm").unwrap();
        let staging = root.join(".staging").join("producer");
        fs::remove_dir(&staging).unwrap();
        std::os::unix::fs::symlink(other_fs.path(), staging).unwrap();
        other_fs
    };
    let staged = stage(root, "producer", "rename", b"payload");
    #[cfg(windows)]
    let held = {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new().read(true).share_mode(0x3).open(&staged).unwrap()
    };

    let db = rusqlite::Connection::open(root.join("kernel.db")).unwrap();
    object_failure(put_staged(&owner, "fixture", &staged), "object_put_failed",
        &["object_rename_failed", "new index removed"]);
    object_failure(get(&owner, "fixture", None), "object_not_found", &[]);
    assert_eq!(object_rows(&db, "producer"), vec![("healthy".into(), 4)]);
    object_failure(put_staged(&owner, "healthy", &staged), "object_put_failed",
        &["object_rename_failed", "existing index retained"]);

    db.execute_batch("CREATE TRIGGER reject_rollback BEFORE DELETE ON objects WHEN OLD.virtual_path='fixture'
        BEGIN SELECT RAISE(ABORT,'fixture rollback rejected'); END;").unwrap();
    object_failure(put_staged(&owner, "fixture", &staged), "object_put_failed",
        &["object_rename_failed", "rollback failed", "fixture rollback rejected", "memory index retained"]);
    object_failure(get(&owner, "fixture", None), "object_file_missing", &[]);
    assert_eq!(object_rows(&db, "producer"), vec![("fixture".into(), 0), ("healthy".into(), 4)]);
    assert!(Path::new(&staged).is_file());

    #[cfg(windows)]
    drop(held);
    #[cfg(target_os = "linux")]
    {
        fs::remove_file(root.join(".staging").join("producer")).unwrap();
        drop(other_fs);
    }
    db.execute_batch("DROP TRIGGER reject_rollback").unwrap();
    drop((owner, kernel));
    let kernel = kernel_with_root(root);
    let owner = kernel.attach_domain("producer");
    object_failure(get(&owner, "fixture", None), "object_file_missing", &[]);
    assert_eq!(get(&owner, "healthy", None).data.unwrap(), healthy);
    assert_eq!(fs::read(backing(root,&healthy)).unwrap(), b"keep");
    assert_eq!(put(&owner, root, "producer", "fixture", b"recovered")["size"], 9);
    assert_eq!(object_rows(&db, "producer")[0], ("fixture".into(), 9));
}
