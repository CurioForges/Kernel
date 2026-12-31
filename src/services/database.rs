//! Ownership and write admission for the host SQLite database.

use std::path::Path;

use parking_lot::{FairMutex, FairMutexGuard};

use super::storage::StorageError;

/// The host's exclusive file ownership and FIFO admission for its SQLite writers.
pub(crate) struct DatabaseOwner {
    file: std::fs::File,
    writers: FairMutex<()>,
}

pub(crate) type WritePermit<'a> = FairMutexGuard<'a, ()>;

/// Acquire only for a write statement or transaction on this owner's database.
pub(crate) fn acquire_writer(owner: Option<&DatabaseOwner>) -> Option<WritePermit<'_>> {
    owner.map(|owner| owner.writers.lock())
}

impl Drop for DatabaseOwner {
    fn drop(&mut self) {
        // A forked child can still hold this open file description before exec.
        // Unlock explicitly instead of relying on the last descriptor closing.
        let _ = self.file.unlock();
    }
}

pub(crate) fn acquire_database_owner(
    path: &Path,
) -> Result<(std::path::PathBuf, DatabaseOwner), StorageError> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    let canonical = path.canonicalize()?;
    // SQLite WAL 数据库必须是单一文件系统名；硬链接别名有不同 WAL/lock 名，拒绝。
    #[cfg(unix)]
    let metadata = std::fs::metadata(&canonical)?;
    #[cfg(unix)]
    let links = {
        use std::os::unix::fs::MetadataExt;
        metadata.nlink()
    };
    #[cfg(windows)]
    let links = {
        use std::os::windows::io::AsRawHandle;
        #[repr(C)]
        #[derive(Default)]
        struct FileInformation {
            attributes: u32,
            creation: [u32; 2],
            access: [u32; 2],
            write: [u32; 2],
            volume: u32,
            size_high: u32,
            size_low: u32,
            links: u32,
            index_high: u32,
            index_low: u32,
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetFileInformationByHandle(
                handle: *mut std::ffi::c_void,
                info: *mut FileInformation,
            ) -> i32;
        }
        let file = std::fs::File::open(&canonical)?;
        let mut info = FileInformation::default();
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        info.links as u64
    };
    #[cfg(not(any(unix, windows)))]
    let links = 1;
    if links > 1 {
        return Err(StorageError::Io(std::io::Error::other(
            "hard-linked SQLite database is unsafe; use its canonical path or a symbolic link",
        )));
    }
    let mut lock_path = canonical.as_os_str().to_os_string();
    lock_path.push(".kernel-owner.lock");
    let owner = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(std::path::PathBuf::from(lock_path))?;
    owner.try_lock().map_err(|error| {
        let kind = match &error {
            std::fs::TryLockError::WouldBlock => std::io::ErrorKind::WouldBlock,
            std::fs::TryLockError::Error(error) => error.kind(),
        };
        StorageError::Io(std::io::Error::new(
            kind,
            format!(
                "cannot acquire exclusive kernel database owner for {}: {error}",
                canonical.display()
            ),
        ))
    })?;
    Ok((
        canonical,
        DatabaseOwner {
            file: owner,
            writers: FairMutex::new(()),
        },
    ))
}

#[cfg(test)]
#[path = "../../tests/cases/reliability/native_owner_inheritance.rs"]
mod native_inheritance;
