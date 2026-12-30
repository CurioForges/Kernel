//! Native views have the lifetime of a supervised process tree. Only the
//! authenticated storage invocation can promote a staged file.
use super::*;
use std::{fs, io};

#[cfg(all(test, any(target_os = "linux", windows)))]
#[path = "../../../tests/cases/c4/native.rs"]
mod tests;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

pub(crate) struct Root {
    #[cfg(not(windows))]
    base: PathBuf,
    #[cfg(target_os = "linux")]
    direct: bool,
    #[cfg(windows)]
    pub(super) windows: windows::Projection,
    stages: BTreeMap<(String, u64), (PathBuf, PathBuf)>,
}

pub(crate) struct View {
    hub: Arc<Mutex<ObjectHub>>,
    owner: String,
    generation: Option<u64>,
    pub(crate) objects: PathBuf,
    pub(crate) stage: PathBuf,
    backing: PathBuf,
    #[cfg(target_os = "linux")]
    mount: Option<fuser::BackgroundSession>,
    #[cfg(target_os = "linux")]
    _point: tempfile::TempDir,
}

impl ObjectHub {
    pub(crate) fn enable_native(&mut self, base: &Path, mode: Option<&str>) -> io::Result<()> {
        #[cfg(not(any(windows, target_os = "linux")))]
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("C4 {mode:?} at {base:?}"),
        ));

        #[cfg(any(windows, target_os = "linux"))]
        {
            fs::create_dir_all(base)?;
            let base = dunce::canonicalize(base)?;
            #[cfg(windows)]
            let windows = windows::Projection::new(&base, mode, self.objects.values())?;
            #[cfg(target_os = "linux")]
            let direct = match mode.unwrap_or("passthrough") {
                "passthrough" => true,
                "ordinary" => false,
                _ => return Err(io::Error::other("expected C4 passthrough or ordinary")),
            };
            self.native = Some(Root {
                #[cfg(not(windows))]
                base,
                #[cfg(target_os = "linux")]
                direct,
                #[cfg(windows)]
                windows,
                stages: BTreeMap::new(),
            });
            Ok(())
        }
    }

    pub(crate) fn put_for_generation(
        hub: &Mutex<Self>,
        owner: &str,
        generation: u64,
        path: &str,
        source: &str,
    ) -> Result<FileObject, String> {
        let mut guard = hub.lock();
        if let Some(root) = &guard.native {
            let source_path = Path::new(source);
            if let Some((stage, backing)) = root.stages.get(&(owner.to_owned(), generation))
                && let Ok(relative) = source_path.strip_prefix(stage)
            {
                // Flat staging names only. Never traverse a mount while holding
                // the hub lock: a FUSE lookup can itself need the hub.
                if relative.file_name().map(Path::new) != Some(relative) {
                    return Err("object_invalid_staging: expected a file name".into());
                }
                let file = backing.join(relative);
                if !file.symlink_metadata().is_ok_and(|m| m.is_file()) {
                    return Err("object_source_missing: expected a regular staged file".into());
                }
                return guard.put_checked(owner, path, file);
            }
            // Even a legacy path can resolve to a FUSE mount through a
            // symlink. Release the index lock before resolving that path.
            let expected = guard.staging_root.join(owner);
            drop(guard);
            let file = Self::checked_staging(&expected, source, true)?;
            return hub.lock().put_checked(owner, path, file);
        }
        guard.put(owner, path, source)
    }

    pub(super) fn publish_file(
        &mut self,
        stage: &Path,
        target: &Path,
        _key: &(String, String),
    ) -> io::Result<()> {
        #[cfg(windows)]
        if let Some(root) = &mut self.native {
            return root.windows.publish(stage, target, _key);
        }
        fs::rename(stage, target)
    }
}

impl View {
    pub(crate) fn start(hub: &Arc<Mutex<ObjectHub>>, owner: &str) -> io::Result<Option<Self>> {
        let guard = hub.lock();
        let Some(root) = &guard.native else {
            return Ok(None);
        };
        let parent = guard.staging_root.join(owner).join(".atelier-native");
        fs::create_dir_all(&parent)?;
        let temp = tempfile::Builder::new()
            .prefix("c4-")
            .tempdir_in(dunce::canonicalize(parent)?)?;
        #[cfg(target_os = "linux")]
        let (point, mount, objects, stage) = {
            let point = tempfile::Builder::new()
                .prefix("c4-")
                .tempdir_in(&root.base)?;
            let direct = root.direct;
            drop(guard);
            let session = linux::mount(hub.clone(), temp.path(), point.path(), direct)?;
            let objects = point.path().join("objects");
            let stage = point.path().join("stage");
            (point, session, objects, stage)
        };
        #[cfg(windows)]
        let (objects, stage) = (root.windows.path().to_owned(), temp.path().to_owned());
        #[cfg(not(any(windows, target_os = "linux")))]
        let (objects, stage) = (root.base.clone(), temp.path().to_owned());
        Ok(Some(Self {
            hub: hub.clone(),
            owner: owner.to_owned(),
            generation: None,
            objects,
            stage,
            backing: temp.keep(),
            #[cfg(target_os = "linux")]
            mount: Some(mount),
            #[cfg(target_os = "linux")]
            _point: point,
        }))
    }

    pub(crate) fn bind(&mut self, generation: u64) {
        self.hub.lock().native.as_mut().unwrap().stages.insert(
            (self.owner.clone(), generation),
            (self.stage.clone(), self.backing.clone()),
        );
        self.generation = Some(generation);
    }
}

impl Drop for View {
    fn drop(&mut self) {
        if let Some(generation) = self.generation {
            self.hub
                .lock()
                .native
                .as_mut()
                .unwrap()
                .stages
                .remove(&(self.owner.clone(), generation));
        }
        #[cfg(target_os = "linux")]
        if let Some(mount) = self.mount.take()
            && let Err(error) = mount.umount_and_join()
        {
            eprintln!("C4 unmount {:?}: {error}", self.stage);
        }
        // Keep unsubmitted output for the existing explicit recovery policy.
        let _ = fs::remove_dir(&self.backing);
    }
}
