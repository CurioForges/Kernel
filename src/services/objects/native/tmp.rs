//! TMP records are the regular files in ObjectHub's staging tree. Their
//! directory identifies the creator. Promotion moves the same file out of
//! this set, so there is no second database to reconcile after a crash.
use super::*;
use std::thread;
use std::time::{Duration, SystemTime};

pub(crate) struct Collector {
    stop: std::sync::mpsc::Sender<()>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Collector {
    pub(crate) fn start(hub: &Arc<Mutex<ObjectHub>>) -> io::Result<Self> {
        let days = std::env::var("ATELIER_C4_TMP_DAYS")
            .unwrap_or_else(|_| "3".into())
            .parse::<u64>()
            .map_err(io::Error::other)?;
        let ttl = Duration::from_secs(
            days.checked_mul(86400)
                .ok_or_else(|| io::Error::other("C4 TMP days overflow"))?,
        );
        let (stop, rx) = std::sync::mpsc::channel();
        let root = hub.lock().staging_root.clone();
        let hub = Arc::downgrade(hub);
        let thread = thread::Builder::new()
            .name("c4-tmp".into())
            .spawn(move || {
                loop {
                    if let Some(cutoff) = SystemTime::now().checked_sub(ttl)
                        && let Err(error) = sweep(&root, &hub, cutoff)
                        && error.kind() != io::ErrorKind::NotFound
                    {
                        eprintln!("C4 TMP collection: {error}");
                    }
                    if !matches!(
                        rx.recv_timeout(Duration::from_secs(60)),
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                    ) {
                        break;
                    }
                }
            })?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}
impl Drop for Collector {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

pub(super) fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes()
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

pub(super) fn last_use(meta: &fs::Metadata) -> io::Result<SystemTime> {
    Ok(meta.modified()?.max(meta.accessed()?))
}

pub(super) fn sweep(
    dir: &Path,
    hub: &std::sync::Weak<Mutex<ObjectHub>>,
    cutoff: SystemTime,
) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let Ok(meta) = entry.metadata() else { continue };
        if is_link(&meta) {
            continue;
        }
        if meta.is_dir() {
            if let Err(error) = sweep(&path, hub, cutoff)
                && error.kind() != io::ErrorKind::NotFound
            {
                eprintln!("C4 TMP: {error}");
            }
        } else if meta.is_file() && last_use(&meta)? <= cutoff {
            let Some(hub) = hub.upgrade() else {
                return Ok(());
            };
            let guard = hub.lock();
            #[cfg(windows)]
            let result = windows::expire(&path, cutoff);
            #[cfg(unix)]
            let result = expire(&guard, &path, cutoff);
            drop(guard);
            if let Err(error) = result
                && error.kind() != io::ErrorKind::NotFound
            {
                eprintln!("C4 TMP expire: {error}");
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
fn expire(hub: &ObjectHub, path: &Path, cutoff: SystemTime) -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    // A link-only view has no FUSE release callback. Defer deletion there
    // until retirement rather than unlink a descriptor still in use.
    if let Some(root) = &hub.native
        && root.projection.is_some()
        && root.stages.values().any(|stage| path.starts_with(stage))
    {
        return Ok(());
    }
    let file = fs::File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    if file.try_lock().is_ok() && last_use(&file.metadata()?)? <= cutoff {
        fs::remove_file(path)?;
    }
    Ok(())
}
