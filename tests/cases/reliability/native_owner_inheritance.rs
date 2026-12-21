// Scoped process-creation oracle for the real ledger owner resource.
use super::super::acquire_database_owner;
use std::{
    fs::File,
    io::Read,
    process::{Command, Stdio},
};

const RAW: &str = "ATELIER_TEST_INHERITANCE_RAW";
const PATH: &str = "ATELIER_TEST_INHERITANCE_LOCK";
const MARKER: &str = "owner-inheritance-positive-stdio-control";

#[cfg(unix)]
fn native(file: &File) -> usize {
    use std::os::fd::AsRawFd;
    file.as_raw_fd() as usize
}

#[cfg(windows)]
fn native(file: &File) -> usize {
    use std::os::windows::io::AsRawHandle;
    file.as_raw_handle() as usize
}

#[cfg(unix)]
fn marked_noninheritable(raw: usize) -> bool {
    let flags = unsafe { libc::fcntl(raw as libc::c_int, libc::F_GETFD) };
    assert!(flags >= 0, "{}", std::io::Error::last_os_error());
    flags & libc::FD_CLOEXEC != 0
}

#[cfg(windows)]
fn marked_noninheritable(raw: usize) -> bool {
    use windows_sys::Win32::Foundation::{GetHandleInformation, HANDLE_FLAG_INHERIT};
    let mut flags = 0;
    assert_ne!(
        unsafe { GetHandleInformation(raw as _, &mut flags) },
        0,
        "{}",
        std::io::Error::last_os_error()
    );
    flags & HANDLE_FLAG_INHERIT == 0
}

#[cfg(unix)]
fn file_identity(raw: usize) -> Option<(u64, u64)> {
    let mut info = std::mem::MaybeUninit::<libc::stat>::uninit();
    if unsafe { libc::fstat(raw as libc::c_int, info.as_mut_ptr()) } != 0 {
        return None;
    }
    let info = unsafe { info.assume_init() };
    Some((info.st_dev as u64, info.st_ino as u64))
}

#[cfg(windows)]
fn file_identity(raw: usize) -> Option<(u64, u64)> {
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
    if unsafe { GetFileInformationByHandle(raw as _, info.as_mut_ptr()) } == 0 {
        return None;
    }
    let info = unsafe { info.assume_init() };
    Some((
        u64::from(info.dwVolumeSerialNumber),
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    ))
}

#[test]
fn database_owner_is_not_inherited_across_native_spawn() {
    let fixture = tempfile::tempdir().unwrap();
    let database = fixture.path().join("ledger.sqlite");
    let (_, owner) = acquire_database_owner(&database).unwrap();
    let owner_handle = native(&owner.0);
    assert!(marked_noninheritable(owner_handle));
    let lock = fixture.path().join("ledger.sqlite.kernel-owner.lock");
    let control = fixture.path().join("stdio.txt");
    std::fs::write(&control, MARKER).unwrap();
    assert_ne!(file_identity(owner_handle), None);
    let stdout = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "services::ledger::tests::native_inheritance::owner_exec_fixture",
            "--ignored",
            "--nocapture",
        ])
        .env(RAW, owner_handle.to_string())
        .env(PATH, &lock)
        .stdin(Stdio::from(File::open(control).unwrap()))
        .output()
        .unwrap();
    assert!(
        stdout.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&stdout.stdout),
        String::from_utf8_lossy(&stdout.stderr)
    );
    assert!(String::from_utf8_lossy(&stdout.stdout).contains(MARKER));
    assert!(
        acquire_database_owner(&database).is_err(),
        "live parent lost its lock"
    );
    drop(owner);
    assert!(
        acquire_database_owner(&database).is_ok(),
        "released parent lock did not reopen"
    );
}

#[test]
#[ignore = "started by the native handle inheritance test"]
fn owner_exec_fixture() {
    let raw: usize = std::env::var(RAW).unwrap().parse().unwrap();
    // First inspect the original value, before opening the positive control.
    // A reused numeric descriptor can exist but must refer to a different object.
    let inherited = file_identity(raw);
    let actual = File::open(std::env::var_os(PATH).unwrap()).unwrap();
    let expected = file_identity(native(&actual)).expect("positive lock-file identity");
    assert_ne!(
        inherited,
        Some(expected),
        "native child inherited the parent lock file"
    );
    let mut marker = String::new();
    std::io::stdin().read_to_string(&mut marker).unwrap();
    assert_eq!(marker, MARKER);
    println!("{MARKER}");
}
