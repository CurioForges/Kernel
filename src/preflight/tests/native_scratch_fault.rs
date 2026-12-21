//! Isolated process-death probe for scratch ownership.
use super::*;

#[test]
#[ignore = "spawned only by scratch_survives_kill_without_being_adopted_on_next_boot"]
fn parked_scratch_owner_for_fault_fixture() {
    let root = PathBuf::from(std::env::var_os("ATELIER_SCRATCH_FAULT_ROOT").unwrap());
    let scratch = Scratch::new(&root).unwrap();
    fs::write(scratch.0.join("evidence"), b"owned by killed fixture").unwrap();
    let leaf = scratch.0.file_name().unwrap().to_str().unwrap();
    fs::write(root.join("ready-tmp"), leaf).unwrap();
    fs::rename(root.join("ready-tmp"), root.join("ready")).unwrap();
    loop {
        std::thread::park();
    }
}

#[test]
fn scratch_survives_kill_without_being_adopted_on_next_boot() {
    struct FixtureChild(std::process::Child);
    impl Drop for FixtureChild {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "preflight::tests::native_scratch_fault::parked_scratch_owner_for_fault_fixture",
            "--ignored",
        ])
        .env("ATELIER_SCRATCH_FAULT_ROOT", root)
        .spawn()
        .unwrap();
    let mut child = FixtureChild(child);
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    let ready = root.join("ready");
    while !ready.exists() {
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "scratch fixture exited early"
        );
        assert!(
            std::time::Instant::now() < deadline,
            "scratch fixture did not become ready"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let leaf = fs::read_to_string(&ready).unwrap();
    assert!(leaf.starts_with(".atelier-preflight-") && !leaf.contains(['/', '\\']));
    let orphan = root.join(leaf);
    let evidence = orphan.join("evidence");
    assert_eq!(fs::read(&evidence).unwrap(), b"owned by killed fixture");
    child.0.kill().unwrap();
    assert!(!child.0.wait().unwrap().success());

    let kernel = crate::AtelierKernel::open_with_db_and_root(root.join("kernel.db"), root).unwrap();
    drop(kernel);
    assert_eq!(fs::read(&evidence).unwrap(), b"owned by killed fixture");
    let mut remaining = fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(".atelier-preflight-")
        })
        .collect::<Vec<_>>();
    assert_eq!(remaining.pop(), Some(orphan));
    assert!(
        remaining.is_empty(),
        "next boot leaked or reused scratch space"
    );
}
