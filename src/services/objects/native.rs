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
    mode: linux::Mode,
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

    pub(crate) fn configure_native(&mut self) -> io::Result<()> {
        let base = std::env::var_os("ATELIER_C4_MOUNT_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|| self.default_mount());
        let mode = std::env::var("ATELIER_C4_MODE").ok();
        self.enable_native(&base, mode.as_deref())
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    pub(crate) fn enable_native(&mut self, _: &Path, _: Option<&str>) -> io::Result<()> {
        Err(unsupported())
    }

    #[cfg(any(target_os = "linux", windows))]
    pub(crate) fn enable_native(&mut self, base: &Path, mode: Option<&str>) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        let mode = linux::Mode::parse(mode)?;
        #[cfg(windows)]
        {
            if !matches!(mode, None | Some("winfsp")) {
                return Err(io::Error::other("expected C4 winfsp on Windows"));
            }
            windows::check()?;
        }
        fs::create_dir_all(base).map_err(|e| mount_error(base, e))?;
        self.native = Some(Root {
            base: dunce::canonicalize(base).map_err(|e| mount_error(base, e))?,
            #[cfg(target_os = "linux")]
            mode,
            stages: BTreeMap::new(),
        });
        Ok(())
    }

    /// Validate the real mount and data path before creating a variant.
    #[doc(hidden)]
    pub fn initialize_c4() -> io::Result<()> {
        #[cfg(windows)]
        windows::initialize_dependency()?;
        let temp = tempfile::tempdir()?;
        let hub = Arc::new(Mutex::new(Self::new(temp.path().to_owned())));
        let view = View::start(&hub, "init")?;
        let path = view.stage.join("probe");
        let probe = || -> io::Result<()> {
            fs::write(&path, b"C4")?;
            if fs::read(&path)? != b"C4" {
                return Err(io::Error::other("probe read returned unexpected content"));
            }
            fs::remove_file(&path)
        };
        probe().map_err(|e| mount_error(&view.stage, e))?;
        println!("C4 native mount, write, read and delete passed.");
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

    pub(super) fn publish_file(stage: &Path, target: &Path) -> io::Result<()> {
        #[cfg(windows)]
        return windows::replace(stage, target);
        #[cfg(not(windows))]
        fs::rename(stage, target)
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        format!(
            "C4 native filesystem unsupported on {}: a native mount backend is required",
            std::env::consts::OS
        ),
    )
}

fn mount_error(path: &Path, error: io::Error) -> io::Error {
    #[cfg(target_os = "linux")]
    let requirement = "Linux requires /dev/fuse and FUSE mount permissions (fusermount3 for an unprivileged mount)";
    #[cfg(windows)]
    let requirement =
        "Windows requires an installed compatible WinFsp driver and a mountable directory";
    #[cfg(not(any(target_os = "linux", windows)))]
    let requirement = "a native C4 mount backend is required";
    io::Error::new(
        error.kind(),
        format!(
            "C4 mount or file probe at {}: {error}. {requirement}.",
            path.display()
        ),
    )
}

impl View {
    #[cfg(not(any(target_os = "linux", windows)))]
    pub(crate) fn start(_: &Arc<Mutex<ObjectHub>>, _: &str) -> io::Result<Self> {
        Err(unsupported())
    }

    #[cfg(any(target_os = "linux", windows))]
    pub(crate) fn start(hub: &Arc<Mutex<ObjectHub>>, owner: &str) -> io::Result<Self> {
        let mut guard = hub.lock();
        if guard.native.is_none() {
            guard.configure_native()?;
        }
        let root = guard.native.as_ref().unwrap();
        let point = tempfile::Builder::new()
            .prefix("c4-")
            .tempdir_in(&root.base)
            .map_err(|e| mount_error(&root.base, e))?;
        #[cfg(target_os = "linux")]
        let mode = root.mode;
        let parent = guard.staging_root.join(owner).join(".atelier-native");
        drop(guard);
        fs::create_dir_all(&parent)?;
        let temp = tempfile::Builder::new()
            .prefix("c4-")
            .tempdir_in(dunce::canonicalize(parent)?)?;
        #[cfg(windows)]
        let stage = point.path().join("root");
        #[cfg(target_os = "linux")]
        let stage = point.path().to_owned();
        #[cfg(windows)]
        let mount =
            windows::mount(hub.clone(), temp.path(), &stage).map_err(|e| mount_error(&stage, e))?;
        #[cfg(target_os = "linux")]
        let mount =
            linux::mount(hub, temp.path(), &stage, mode).map_err(|e| mount_error(&stage, e))?;
        let mut view = Self {
            hub: hub.clone(),
            owner: owner.into(),
            generation: None,
            stage,
            backing: temp.path().to_owned(),
            #[cfg(target_os = "linux")]
            activity: None,
            mount: Some(mount),
            _point: Some(point),
        };
        #[cfg(target_os = "linux")]
        {
            view.activity = Some(
                linux::Activity::start(&view.stage, &view.backing)
                    .map_err(|e| mount_error(&view.stage, e))?,
            );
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
                && let Err(error) = linux::unmount(mount, &self.stage)
            {
                eprintln!("C4 unmount {:?}: {error}", self.stage);
            }
        }
        #[cfg(windows)]
        drop(self.mount.take());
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
