//! Each supervised generation gets its own TMP root and a shared view of
//! published names. ObjectHub alone decides whether a publication creates
//! an object or replaces an existing one.
use super::*;
use std::{fs, io};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(all(test, any(target_os = "linux", windows)))]
#[path = "../../../tests/cases/c4/native.rs"]
mod tests;
pub(crate) mod tmp;
#[cfg(windows)]
mod windows;

pub(crate) struct Root {
    #[cfg(any(target_os = "linux", windows))]
    base: PathBuf,
    #[cfg(target_os = "linux")]
    direct: bool,
    #[cfg(unix)]
    projection: Option<tempfile::TempDir>,
    stages: BTreeMap<(String, u64), PathBuf>,
}

pub(crate) struct View {
    hub: Arc<Mutex<ObjectHub>>,
    owner: String,
    generation: Option<u64>,
    pub(crate) stage: PathBuf,
    backing: PathBuf,
    #[cfg(target_os = "linux")]
    activity: Option<linux::Activity>,
    #[cfg(target_os = "linux")]
    mount: Option<fuser::BackgroundSession>,
    #[cfg(windows)]
    mount: Option<windows::Mount>,
    #[cfg(any(target_os = "linux", windows))]
    _point: Option<tempfile::TempDir>,
}

impl ObjectHub {
    pub(crate) fn default_mount(&self) -> PathBuf {
        self.root.join(".views")
    }

    pub(crate) fn access_path(owner: &str, path: &str) -> String {
        format!("objects/{owner}/{path}")
    }
    pub(crate) fn logical_key(owner: &str, path: &str) -> Result<(), String> {
        if !crate::DomainProcessSpec::valid_id(owner)
            || path.split('/').any(|p| {
                p.is_empty()
                    || p.ends_with(['.', ' '])
                    || p.contains(['\\', ':', '*', '?', '"', '<', '>', '|', '\0'])
            })
        {
            return Err("object_invalid_path: expected a relative C4 logical name".into());
        }
        Ok(())
    }

    pub(crate) fn enable_native(&mut self, base: &Path, mode: Option<&str>) -> io::Result<()> {
        fs::create_dir_all(base)?;
        let base = dunce::canonicalize(base)?;
        #[cfg(target_os = "linux")]
        let projection = match mode.unwrap_or("passthrough") {
            "passthrough" | "ordinary" => false,
            "links" => true,
            _ => {
                return Err(io::Error::other(
                    "expected C4 passthrough, ordinary or links",
                ));
            }
        };
        #[cfg(windows)]
        {
            if !matches!(mode, None | Some("winfsp")) {
                return Err(io::Error::other("expected C4 winfsp on Windows"));
            }
            windows::check()?;
        }
        #[cfg(all(unix, not(target_os = "linux")))]
        let projection = match mode {
            None | Some("links") => true,
            _ => return Err(io::Error::other("unsupported C4 mode")),
        };
        let root = Root {
            #[cfg(unix)]
            projection: if projection {
                Some(tempfile::Builder::new().prefix("c4-").tempdir_in(&base)?)
            } else {
                None
            },
            #[cfg(any(target_os = "linux", windows))]
            base,
            #[cfg(target_os = "linux")]
            direct: mode != Some("ordinary"),
            stages: BTreeMap::new(),
        };
        #[cfg(unix)]
        if root.projection.is_some() {
            for obj in self.objects.values() {
                Self::logical_key(&obj.owner, &obj.virtual_path).map_err(io::Error::other)?;
                let target = Path::new(&obj.physical_path);
                if target.is_file() {
                    root.link(&obj.owner, &obj.virtual_path, target)?;
                }
            }
        }
        self.native = Some(root);
        Ok(())
    }

    pub(crate) fn put_for_generation(
        hub: &Mutex<Self>,
        caller: &str,
        generation: u64,
        owner: &str,
        path: &str,
        source: &str,
    ) -> Result<FileObject, String> {
        let mut guard = hub.lock();
        let stage = guard
            .native
            .as_ref()
            .and_then(|root| root.stages.get(&(caller.into(), generation)))
            .cloned();
        let Some(stage) = stage else {
            // Embedded callers have no supervised CWD. Never resolve paths
            // across a FUSE mount while holding the ObjectHub lock.
            let root = guard.staging_root.join(caller);
            drop(guard);
            let file = Self::checked_staging(&root, source, true)?;
            return hub.lock().publish_as(caller, owner, path, file);
        };
        let mut file = stage;
        let name = Path::new(source);
        if name.starts_with("objects") {
            return Err("object_invalid_staging: expected TMP".into());
        }
        for part in name.components() {
            use std::path::Component;
            match part {
                Component::CurDir => continue,
                Component::Normal(n) => file.push(n),
                _ => return Err("object_invalid_staging: expected a relative TMP path".into()),
            }
            let meta = file
                .symlink_metadata()
                .map_err(|e| format!("object_source_missing: {e}"))?;
            if tmp::is_link(&meta) {
                return Err("object_invalid_staging: symlink".into());
            }
        }
        if !file.is_file() {
            return Err("object_source_missing: expected regular file".into());
        }
        guard.publish_as(caller, owner, path, file)
    }

    fn publish_as(
        &mut self,
        caller: &str,
        owner: &str,
        path: &str,
        file: PathBuf,
    ) -> Result<FileObject, String> {
        if caller != owner && !self.contains(owner, path) {
            return Err("object_not_found: create new objects in the calling domain".into());
        }
        self.put_checked(owner, path, file)
    }

    pub(super) fn publish_file(
        &mut self,
        stage: &Path,
        target: &Path,
        #[cfg_attr(windows, allow(unused_variables))] key: &(String, String),
    ) -> io::Result<()> {
        #[cfg(unix)]
        let link = if let Some(root) = &self.native {
            root.link(&key.0, &key.1, target)?
        } else {
            None
        };
        #[cfg(windows)]
        let moved = windows::replace(stage, target);
        #[cfg(not(windows))]
        let moved = fs::rename(stage, target);
        #[cfg(unix)]
        if moved.is_err()
            && let Some(link) = link
        {
            let _ = fs::remove_file(link);
        }
        moved
    }
}

#[cfg(unix)]
impl Root {
    fn link(&self, owner: &str, path: &str, target: &Path) -> io::Result<Option<PathBuf>> {
        let Some(root) = &self.projection else {
            return Ok(None);
        };
        let link = root.path().join(owner).join(path);
        let target = std::path::absolute(target)?;
        if fs::read_link(&link).is_ok_and(|p| p == target) {
            return Ok(None);
        }
        let mut parent = root.path().to_owned();
        for part in link.parent().unwrap().strip_prefix(root.path()).unwrap() {
            parent.push(part);
            match fs::create_dir(&parent) {
                Ok(()) => (),
                Err(e)
                    if e.kind() == io::ErrorKind::AlreadyExists
                        && !tmp::is_link(&parent.symlink_metadata()?)
                        && parent.is_dir() =>
                {
                    ()
                }
                Err(e) => return Err(e),
            }
        }
        std::os::unix::fs::symlink(target, &link)?;
        Ok(Some(link))
    }

    pub(super) fn unlink(&self, owner: &str, path: &str) {
        if let Some(root) = &self.projection {
            let link = root.path().join(owner).join(path);
            let _ = fs::remove_file(&link);
            for dir in link.ancestors().skip(1) {
                if dir == root.path() || fs::remove_dir(dir).is_err() {
                    break;
                }
            }
        }
    }
}

impl View {
    pub(crate) fn start(hub: &Arc<Mutex<ObjectHub>>, owner: &str) -> io::Result<Self> {
        let mut guard = hub.lock();
        if guard.native.is_none() {
            let base = guard.default_mount();
            #[cfg(unix)]
            guard.enable_native(&base, Some("links"))?;
            #[cfg(windows)]
            guard.enable_native(&base, None)?;
        }
        let root = guard.native.as_ref().unwrap();
        let parent = guard.staging_root.join(owner).join(".atelier-native");
        fs::create_dir_all(&parent)?;
        let temp = tempfile::Builder::new()
            .prefix("c4-")
            .tempdir_in(dunce::canonicalize(parent)?)?;
        let mut view = Self {
            hub: hub.clone(),
            owner: owner.into(),
            generation: None,
            stage: temp.path().to_owned(),
            backing: temp.path().to_owned(),
            #[cfg(target_os = "linux")]
            activity: None,
            #[cfg(any(target_os = "linux", windows))]
            mount: None,
            #[cfg(any(target_os = "linux", windows))]
            _point: None,
        };
        #[cfg(windows)]
        {
            let point = tempfile::Builder::new()
                .prefix("c4-")
                .tempdir_in(&root.base)?;
            drop(guard);
            view.stage = point.path().join("root");
            view.mount = Some(windows::mount(hub.clone(), &view.backing, &view.stage)?);
            view._point = Some(point);
        }
        #[cfg(unix)]
        if let Some(dir) = &root.projection {
            std::os::unix::fs::symlink(dir.path(), temp.path().join("objects"))?;
            drop(guard);
        } else {
            #[cfg(target_os = "linux")]
            {
                let point = tempfile::Builder::new()
                    .prefix("c4-")
                    .tempdir_in(&root.base)?;
                let direct = root.direct;
                drop(guard);
                view.mount = Some(linux::mount(
                    hub.clone(),
                    temp.path(),
                    point.path(),
                    direct,
                )?);
                view.stage = point.path().to_owned();
                view._point = Some(point);
            }
        }
        #[cfg(target_os = "linux")]
        {
            view.activity = Some(linux::Activity::start(&view.stage, &view.backing)?);
        }
        view.backing = temp.keep();
        Ok(view)
    }
    pub(crate) fn bind(&mut self, generation: u64) {
        self.hub
            .lock()
            .native
            .as_mut()
            .unwrap()
            .stages
            .insert((self.owner.clone(), generation), self.backing.clone());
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
        {
            drop(self.activity.take());
            if let Some(mount) = self.mount.take()
                && let Err(error) = mount.umount_and_join()
            {
                eprintln!("C4 unmount {:?}: {error}", self.stage);
            }
        }
        #[cfg(windows)]
        drop(self.mount.take());
        #[cfg(unix)]
        {
            let alias = self.backing.join("objects");
            if alias.is_symlink() {
                let _ = fs::remove_file(alias);
            }
        }
        let _ = fs::remove_dir(&self.backing);
    }
}

// Both native drivers use the same ObjectHub index and virtual directory rules.
// None denotes a directory. Opening the returned backing under the hub lock
// pins the version resolved by this lookup.
#[cfg(any(target_os = "linux", windows))]
impl ObjectHub {
    fn published(&self, path: &str) -> io::Result<Option<&Path>> {
        if path == "objects" {
            return Ok(None);
        }
        let name = path
            .strip_prefix("objects/")
            .ok_or(io::ErrorKind::NotFound)?;
        let (owner, logical) = name.split_once('/').unwrap_or((name, ""));
        if let Some(id) = self.by_path.get(&(owner.into(), logical.into())) {
            return Ok(Some(Path::new(&self.objects[id].physical_path)));
        }
        let prefix = if logical.is_empty() {
            String::new()
        } else {
            format!("{logical}/")
        };
        if self
            .by_path
            .range((owner.to_owned(), prefix.clone())..)
            .next()
            .is_some_and(|((o, p), _)| o == owner && p.starts_with(&prefix))
        {
            return Ok(None);
        }
        Err(io::ErrorKind::NotFound.into())
    }

    fn published_children(&self, dir: &str) -> BTreeMap<String, bool> {
        let mut items = BTreeMap::new();
        if dir == "objects" {
            for (owner, _) in self.by_path.keys() {
                items.insert(owner.clone(), true);
            }
        } else if let Some(name) = dir.strip_prefix("objects/") {
            let (owner, prefix) = name
                .split_once('/')
                .map_or((name, String::new()), |(o, p)| (o, format!("{p}/")));
            for (o, path) in self
                .by_path
                .range((owner.to_owned(), prefix.clone())..)
                .map(|(k, _)| k)
            {
                if o != owner || !path.starts_with(&prefix) {
                    break;
                }
                let tail = &path[prefix.len()..];
                let (name, directory) = tail
                    .split_once('/')
                    .map_or((tail, false), |(name, _)| (name, true));
                if !matches!(name, "" | "." | "..") && !name.contains('\0') {
                    items.entry(name.to_owned()).or_insert(directory);
                }
            }
        }
        items
    }
}
