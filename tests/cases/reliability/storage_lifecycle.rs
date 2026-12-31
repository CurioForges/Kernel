use super::*;
use crate::core::protocol::DeliveryPolicy;
use crate::services::daily::DAY_MS;

fn message(domain: &str, kind: &str, params: Value, data: Value) -> KernelMessage {
    let id = uuid::Uuid::new_v4().to_string();
    KernelMessage {
        session: None,
        result_mode: Default::default(),
        logical_id: id.clone(),
        message_id: id,
        source_domain: domain.into(),
        target: "kernel.storage".into(),
        targets: vec!["kernel.storage".into()],
        message_type: kind.into(),
        delivery: DeliveryPolicy::Durable,
        params,
        timestamp: now_millis(),
        data,
    }
}

fn call(
    storage: &DomainStorageEngine,
    domain: &str,
    kind: &str,
    params: Value,
    data: Value,
) -> Value {
    storage
        .execute_message(&message(domain, kind, params, data))
        .unwrap()
}

fn insert(storage: &DomainStorageEngine, domain: &str, id: &str, permanent: bool) {
    call(
        storage,
        domain,
        MSG_STORAGE_INSERT,
        json!({"record_id":id,"category":"records","permanent":permanent}),
        json!({"value":1}),
    );
}

fn activity(storage: &DomainStorageEngine, domain: &str, id: &str) -> Option<(i64, i64)> {
    storage
        .conn
        .lock()
        .query_row(
            "SELECT day, activity FROM storage_tmp WHERE table_name=?1 AND record_id=?2",
            params![format!("store_{domain}"), id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .unwrap()
}

fn open(path: &Path) -> DomainStorageEngine {
    DomainStorageEngine::open_file_with_owner(path, None).unwrap()
}

#[test]
fn issue113_day_files_renew_only_returned_records_and_preserve_permanent_upserts() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("host.sqlite");
    let store = open(&path);
    let midnight = Day::at(now_millis()).start();
    let before = midnight - 1;
    *store.clock.lock() = Some(before);
    insert(&store, "owner", "a", false);
    insert(&store, "owner", "b", false);
    insert(&store, "owner", "c", false);
    let previous_file = service_dir(&path, "business").join(
        chrono::DateTime::from_timestamp_millis(before)
            .unwrap()
            .format("%Y-%m-%d.sqlite")
            .to_string(),
    );
    assert!(previous_file.is_file());

    *store.clock.lock() = Some(midnight);
    let count = call(
        &store,
        "reader",
        MSG_STORAGE_QUERY,
        json!({"domain":"owner","aggregate":"count"}),
        json!({}),
    );
    assert_eq!(count["count"], 3);
    assert_eq!(
        activity(&store, "owner", "a"),
        Some((midnight - DAY_MS, before))
    );
    let page = call(
        &store,
        "reader",
        MSG_STORAGE_QUERY,
        json!({"domain":"owner","page":true,"limit":1}),
        json!({}),
    );
    assert_eq!(page["items"][0]["record_id"], "a");
    assert_eq!(page["items"][0]["created_at"], before);
    assert_eq!(page["items"][0]["updated_at"], before);
    assert_eq!(activity(&store, "owner", "a"), Some((midnight, midnight)));
    assert_eq!(
        activity(&store, "owner", "b"),
        Some((midnight - DAY_MS, before))
    );
    let continuation = call(
        &store,
        "reader",
        MSG_STORAGE_QUERY,
        json!({"domain":"owner","page":true,"limit":1,"cursor":page["next_cursor"]}),
        json!({}),
    );
    assert_eq!(continuation["items"][0]["record_id"], "b");
    assert_eq!(
        activity(&store, "owner", "c"),
        Some((midnight - DAY_MS, before))
    );
    call(
        &store,
        "owner",
        MSG_STORAGE_UPDATE,
        json!({"record_id":"b","permanent":true}),
        json!({"promoted":true}),
    );
    call(
        &store,
        "owner",
        MSG_STORAGE_INSERT,
        json!({"record_id":"b","category":"records"}),
        json!({"value":3}),
    );
    assert_eq!(activity(&store, "owner", "b"), None);

    store.collect_expired(before + RETENTION_MS - 1).unwrap();
    assert!(previous_file.exists());
    *store.clock.lock() = Some(before + RETENTION_MS);
    store.collect_expired(before + RETENTION_MS).unwrap();
    assert!(!previous_file.exists());
    assert_eq!(
        call(
            &store,
            "owner",
            MSG_STORAGE_QUERY,
            json!({"aggregate":"count"}),
            json!({})
        )["count"],
        2
    );
    *store.clock.lock() = Some(midnight + RETENTION_MS);
    store.collect_expired(midnight + RETENTION_MS).unwrap();
    let rows = call(&store, "owner", MSG_STORAGE_QUERY, json!({}), json!({}));
    assert_eq!(rows["count"], 1);
    assert_eq!(rows["items"][0]["record_id"], "b");
    assert_eq!(rows["items"][0]["data"]["value"], 3);
    assert_eq!(
        call(
            &store,
            "owner",
            MSG_STORAGE_DELETE,
            json!({"category":"records"}),
            json!({})
        )["deleted_count"],
        1
    );
}

#[test]
fn issue113_cross_day_associated_update_and_promotion_rollback_and_commit_together() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("host.sqlite");
    let store = open(&path);
    let midnight = Day::at(now_millis()).start();
    for (domain, created) in [("left", midnight - DAY_MS - 1), ("right", midnight - 1)] {
        *store.clock.lock() = Some(created);
        insert(&store, domain, "row", false);
        let params = json!([{"record_id":"row","group_id":"group","path":"/value"}]);
        let declaration = associations::PreparedAssociationDeclaration::new(domain, Some(&params));
        assert!(store.confirm_associations(domain, &declaration).unwrap().0);
    }
    *store.clock.lock() = Some(midnight);
    let attempt = message(
        "left",
        MSG_STORAGE_UPDATE,
        json!({"record_id":"row","permanent":true,"expected_revision":{"group":"stale"}}),
        json!({"value":9}),
    );
    assert!(matches!(
        store.execute_message(&attempt),
        Err(StorageError::AssociationRejected {
            code: "association_revision_conflict",
            ..
        })
    ));
    assert_eq!(
        activity(&store, "left", "row").unwrap().1,
        midnight - DAY_MS - 1
    );
    assert_eq!(activity(&store, "right", "row").unwrap().1, midnight - 1);
    call(
        &store,
        "left",
        MSG_STORAGE_UPDATE,
        json!({"record_id":"row","permanent":true}),
        json!({"value":9}),
    );
    assert!(activity(&store, "left", "row").is_none());
    assert_eq!(activity(&store, "right", "row"), Some((midnight, midnight)));
    drop(store);
    let store = open(&path);
    for domain in ["left", "right"] {
        let rows = call(&store, domain, MSG_STORAGE_QUERY, json!({}), json!({}));
        assert_eq!(rows["count"], 1);
        assert_eq!(rows["items"][0]["data"]["value"], 9);
        let delete = message(
            domain,
            MSG_STORAGE_DELETE,
            json!({"record_id":"row"}),
            json!({}),
        );
        assert!(matches!(
            store.execute_message(&delete),
            Err(StorageError::AssociationRejected {
                code: "association_bound_record",
                ..
            })
        ));
    }
}

#[test]
fn issue113_crash_child_during_promotion() {
    let Some(path) = std::env::var_os("ATELIER_ISSUE113_CRASH_DB") else {
        return;
    };
    let store = open(Path::new(&path));
    let now = now_millis();
    let mut db = store.conn.lock();
    let source = lifecycle::record_table(&db, "store_owner", "row", now)
        .unwrap()
        .unwrap();
    db.execute_batch("PRAGMA main.cache_size=1").unwrap();
    let tx = db.transaction().unwrap();
    lifecycle::write_table(&tx, "store_owner", "row", now, Some(&source), true).unwrap();
    tx.execute("UPDATE main.store_owner SET data=json_object('spill',printf('%.*c',262144,'x')) WHERE record_id='row'", []).unwrap();
    std::process::exit(113);
}

#[test]
fn issue113_uncommitted_promotion_recovers_single_temporary_row_after_process_exit() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("host.sqlite");
    let store = open(&path);
    insert(&store, "owner", "row", false);
    let original = activity(&store, "owner", "row");
    drop(store);
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "services::storage::lifecycle_tests::issue113_crash_child_during_promotion",
        ])
        .env("ATELIER_ISSUE113_CRASH_DB", &path)
        .output()
        .unwrap();
    assert_eq!(
        result.status.code(),
        Some(113),
        "{}",
        String::from_utf8_lossy(&result.stdout)
    );
    let store = open(&path);
    assert_eq!(activity(&store, "owner", "row"), original);
    let result = call(
        &store,
        "owner",
        MSG_STORAGE_QUERY,
        json!({"record_id":"row"}),
        json!({}),
    );
    assert_eq!(result["count"], 1);
    assert_eq!(result["items"][0]["data"]["value"], 1);
}

#[test]
fn issue113_concurrent_point_queries_and_updates_keep_one_record_per_identity() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("host.sqlite");
    let store = open(&path);
    let midnight = Day::at(now_millis()).start();
    *store.clock.lock() = Some(midnight - 1);
    for worker in 0..4 {
        for index in 0..50 {
            insert(
                &store,
                &format!("domain_{worker}"),
                &format!("record_{index}"),
                false,
            );
        }
    }
    *store.clock.lock() = Some(midnight);
    let start = std::time::Instant::now();
    std::thread::scope(|scope| {
        for worker in 0..4 {
            let store = &store;
            scope.spawn(move || {
                let domain = format!("domain_{worker}");
                for index in 0..50 {
                    let id = format!("record_{index}");
                    let query = call(
                        store,
                        "reader",
                        MSG_STORAGE_QUERY,
                        json!({"domain":domain,"record_id":id}),
                        json!({}),
                    );
                    assert_eq!(query["count"], 1);
                    assert_eq!(query["items"][0]["created_at"], midnight - 1);
                    let result = call(
                        store,
                        &domain,
                        MSG_STORAGE_UPDATE,
                        json!({"record_id":id,"permanent":index%2==0}),
                        json!({"value":index}),
                    );
                    assert_eq!(result["updated_count"], 1);
                }
            });
        }
    });
    let elapsed = start.elapsed();
    for worker in 0..4 {
        let rows = call(
            &store,
            &format!("domain_{worker}"),
            MSG_STORAGE_QUERY,
            json!({"aggregate":"count"}),
            json!({}),
        );
        assert_eq!(rows["count"], 50);
    }
    eprintln!(
        "issue113: 4 threads, 200 cross-day point reads and 200 updates (100 promotions), elapsed {elapsed:?}"
    );
}

#[test]
fn issue113_concurrent_read_renewals_share_one_commit() {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    let directory = tempfile::tempdir().unwrap();
    let store = open(&directory.path().join("host.sqlite"));
    let midnight = Day::at(now_millis()).start();
    *store.clock.lock() = Some(midnight - 1);
    for id in ["a", "b", "c", "d"] {
        insert(&store, "owner", id, false);
    }
    *store.clock.lock() = Some(midnight);
    std::thread::scope(|scope| {
        let writer = store.conn.lock();
        for id in ["a", "b", "c", "d"] {
            let store = &store;
            scope.spawn(move || {
                let query = call(
                    store,
                    "reader",
                    MSG_STORAGE_QUERY,
                    json!({"domain":"owner","record_id":id}),
                    json!({}),
                );
                assert_eq!(query["count"], 1);
            });
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        let queued = loop {
            let count = store.pending_renewals.lock().len();
            if count == 4 || Instant::now() >= deadline {
                break count;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        drop(writer);
        assert_eq!(queued, 4);
    });
    assert_eq!(store.renewal_commits.load(Ordering::Relaxed), 1);
    for id in ["a", "b", "c", "d"] {
        assert_eq!(activity(&store, "owner", id), Some((midnight, midnight)));
    }
}

#[test]
fn issue113_built_indexes_follow_tmp_days_and_promotion_and_drive_queries() {
    use indexes::JsonColumn;

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("host.sqlite");
    let midnight = Day::at(now_millis()).start();
    let first_day = midnight - DAY_MS - 1;
    let second_day = midnight - 1;
    let sort = json!({"column":"data","key":"rank","type":"integer","direction":"asc"});
    let page_options = json!({"category":"ranked","page":true,"order_by":sort,"limit":3});

    let put = |store: &DomainStorageEngine,
               id: &str,
               rank: i64,
               data_tag: &str,
               params_tag: Option<&str>,
               permanent: bool| {
        let mut params = json!({"record_id":id,"category":"ranked"});
        if let Some(tag) = params_tag {
            params["tag"] = json!(tag);
        }
        if permanent {
            params["permanent"] = json!(true);
        }
        call(
            store,
            "owner",
            MSG_STORAGE_INSERT,
            params,
            json!({"rank":rank,"tag":data_tag}),
        );
    };
    let store = open(&path);
    *store.clock.lock() = Some(first_day);
    put(&store, "permanent", 0, "match", None, true);
    put(&store, "ignored", 1, "other", None, false);
    put(&store, "promoted", 2, "match", None, false);
    put(&store, "stay", 4, "match", Some("match"), false);
    put(&store, "moved", 8, "other", Some("match"), false);
    call(
        &store,
        "owner",
        MSG_STORAGE_QUERY,
        page_options.clone(),
        json!({}),
    );
    let order_name = pagination::Page::from_params(
        &page_options,
        "owner",
        None,
        Some("ranked"),
        None,
        &store.cursor_signing_key,
    )
    .unwrap()
    .unwrap()
    .index
    .name("store_owner")
    .unwrap();
    drop(store);
    assert!(DomainStorageEngine::rebuild_file_indexes(&path).unwrap() > 0);

    let store = open(&path);
    *store.clock.lock() = Some(second_day);
    put(&store, "second", 2, "match", None, false);
    call(
        &store,
        "owner",
        MSG_STORAGE_QUERY,
        json!({"record_id":"moved"}),
        json!({}),
    );
    call(
        &store,
        "owner",
        MSG_STORAGE_UPDATE,
        json!({"record_id":"promoted","permanent":true}),
        json!({}),
    );
    assert_eq!(
        activity(&store, "owner", "moved"),
        Some((Day::at(second_day).start(), second_day))
    );
    assert_eq!(activity(&store, "owner", "promoted"), None);

    *store.clock.lock() = Some(midnight);
    put(&store, "third", 2, "match", None, false);
    let data_index = JsonColumn::Data.index_name("store_owner", "tag");
    let params_index = JsonColumn::Params.index_name("store_owner", "tag");
    let mut schemas = vec!["main".to_owned()];
    schemas.extend(
        [first_day, second_day, midnight]
            .into_iter()
            .map(|instant| Day::at(instant).schema()),
    );
    {
        let db = store.conn.lock();
        for schema in &schemas {
            for index in [&order_name, &data_index, &params_index] {
                assert!(
                    indexes::exists_in(&db, schema, index).unwrap(),
                    "{schema} lacks {index}"
                );
            }
        }
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM main.store_owner WHERE record_id='promoted'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
    }

    let started = std::time::Instant::now();
    let ids = |page: &Value| -> Vec<String> {
        page["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["record_id"].as_str().unwrap().to_owned())
            .collect()
    };
    *store.query_plans.lock() = Some(Vec::new());
    let first = call(
        &store,
        "owner",
        MSG_STORAGE_QUERY,
        page_options.clone(),
        json!({}),
    );
    assert_eq!(ids(&first), ["permanent", "ignored", "promoted"]);
    let first_plan = store.query_plans.lock().take().unwrap();
    assert_eq!(
        first_plan
            .iter()
            .filter(|line| line.contains(&order_name))
            .count(),
        schemas.len(),
        "{first_plan:?}"
    );
    assert!(
        first_plan
            .iter()
            .any(|line| line.contains("MERGE (UNION ALL)")),
        "{first_plan:?}"
    );
    assert!(
        !first_plan.iter().any(|line| line.contains("TEMP B-TREE")),
        "{first_plan:?}"
    );

    *store.query_plans.lock() = Some(Vec::new());
    let mut continuation = page_options.clone();
    continuation["cursor"] = first["next_cursor"].clone();
    let second = call(&store, "owner", MSG_STORAGE_QUERY, continuation, json!({}));
    assert_eq!(ids(&second), ["second", "third", "stay"]);
    let continuation_plan = store.query_plans.lock().take().unwrap();
    assert!(
        continuation_plan
            .iter()
            .any(|line| line.contains(&order_name) && line.contains("<expr>=?")),
        "{continuation_plan:?}"
    );
    assert!(
        continuation_plan
            .iter()
            .any(|line| line.contains(&order_name) && line.contains("<expr>>?")),
        "{continuation_plan:?}"
    );

    *store.query_plans.lock() = Some(Vec::new());
    let mut filtered = page_options.clone();
    filtered["filter"] = json!({"tag":"match"});
    filtered["limit"] = json!(20);
    let page = call(&store, "owner", MSG_STORAGE_QUERY, filtered, json!({}));
    assert_eq!(
        ids(&page),
        ["permanent", "promoted", "second", "third", "stay", "moved"]
    );
    let filter_plan = store.query_plans.lock().take().unwrap();
    for index in [&data_index, &params_index] {
        assert_eq!(
            filter_plan
                .iter()
                .filter(|line| line.contains(index))
                .count(),
            schemas.len(),
            "{filter_plan:?}"
        );
    }
    eprintln!(
        "issue113 indexed: 4 stores, 12 inherited or maintained indexes, first/continued/filtered pages, elapsed {:?}",
        started.elapsed()
    );
    eprintln!(
        "issue113 index plans: ordered={first_plan:?}; continued={continuation_plan:?}; filtered={filter_plan:?}"
    );

    let today = Day::at(midnight).schema();
    store
        .association_test_sql(&format!("DROP INDEX {today}.{order_name}"))
        .unwrap();
    let fallback = call(
        &store,
        "owner",
        MSG_STORAGE_QUERY,
        page_options.clone(),
        json!({}),
    );
    assert_eq!(ids(&fallback), ids(&first));
    let mut pending = page_options;
    pending["order_by"]["key"] = json!("new_rank");
    assert_eq!(
        call(
            &store,
            "owner",
            MSG_STORAGE_QUERY,
            pending.clone(),
            json!({})
        )["count"],
        0
    );
    let pending_index = pagination::Page::from_params(
        &pending,
        "owner",
        None,
        Some("ranked"),
        None,
        &store.cursor_signing_key,
    )
    .unwrap()
    .unwrap()
    .index
    .name("store_owner")
    .unwrap();
    assert!(!indexes::exists_in(&store.conn.lock(), &today, &pending_index).unwrap());
    call(
        &store,
        "owner",
        MSG_STORAGE_UPDATE,
        json!({"record_id":"third"}),
        json!({"new_rank":1}),
    );
    drop(store);
    assert!(DomainStorageEngine::rebuild_file_indexes(&path).unwrap() > 0);
    let store = open(&path);
    assert!(indexes::exists_in(&store.conn.lock(), &today, &order_name).unwrap());
    assert!(indexes::exists_in(&store.conn.lock(), &today, &pending_index).unwrap());
    assert_eq!(
        ids(&call(
            &store,
            "owner",
            MSG_STORAGE_QUERY,
            pending,
            json!({})
        )),
        ["third"]
    );
}
