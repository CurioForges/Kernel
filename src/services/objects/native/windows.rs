//! NTFS resolves the target of a symbolic link on each fresh open. Keep the
//! link stable across replacements. The link tree is disposable, never read
//! back as an object index.
use super::*;
use std::fs::File;
use std::os::windows::{
    ffi::OsStrExt,
    fs::{OpenOptionsExt, symlink_file},
    io::AsRawHandle,
};
use windows_sys::Win32::Storage::FileSystem::*;

pub(in crate::services::objects) struct Projection {
    dir: tempfile::TempDir,
    readers: BTreeMap<PathBuf, File>,
}

impl Projection {
    pub(super) fn new<'a>(
        base: &Path,
        mode: Option<&str>,
        objects: impl Iterator<Item = &'a Object>,
    ) -> io::Result<Self> {
        if mode.unwrap_or("ntfs") != "ntfs" {
            return Err(io::Error::other("expected C4 ntfs"));
        }
        let dir = tempfile::Builder::new().prefix("c4-").tempdir_in(base)?;
        let mut view = Self {
            dir,
            readers: BTreeMap::new(),
        };
        for obj in objects {
            let target = Path::new(&obj.physical_path);
            let reader = match protect(target) {
                Ok(f) => f,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            if view.link(&obj.owner, &obj.virtual_path, target)?.is_some() {
                view.readers.insert(target.to_owned(), reader);
            }
        }
        Ok(view)
    }

    pub(super) fn path(&self) -> &Path {
        self.dir.path()
    }

    fn alias(&self, owner: &str, path: &str) -> Option<PathBuf> {
        let mut alias = self.path().to_owned();
        for name in std::iter::once(owner).chain(path.split('/')) {
            if name.is_empty()
                || name.ends_with(['.', ' '])
                || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|', '\0'])
            {
                return None;
            }
            alias.push(name);
        }
        Some(alias)
    }

    fn link(&self, owner: &str, path: &str, target: &Path) -> io::Result<Option<PathBuf>> {
        let Some(alias) = self.alias(owner, path) else {
            return Ok(None);
        };
        let mut parent = self.path().to_owned();
        for component in alias.parent().unwrap().strip_prefix(self.path()).unwrap() {
            parent.push(component);
            match fs::create_dir(&parent) {
                Ok(()) => (),
                Err(e)
                    if e.kind() == io::ErrorKind::AlreadyExists
                        && parent.symlink_metadata()?.is_dir() =>
                {
                    ()
                }
                Err(e) => return Err(e),
            }
        }
        symlink_file(std::path::absolute(target)?, &alias)?;
        Ok(Some(alias))
    }

    pub(super) fn publish(
        &mut self,
        stage: &Path,
        target: &Path,
        key: &(String, String),
    ) -> io::Result<()> {
        let new_link = if !self.readers.contains_key(target) {
            match self.link(&key.0, &key.1, target)? {
                Some(link) => Some(link),
                None => return fs::rename(stage, target),
            }
        } else {
            None
        };
        let result = protect(stage).and_then(|guard| {
            replace(stage, target)?;
            self.readers.insert(target.to_owned(), guard);
            Ok(())
        });
        if result.is_err()
            && let Some(link) = new_link
        {
            let _ = fs::remove_file(link);
        }
        result
    }

    pub(in crate::services::objects) fn unlink(&mut self, owner: &str, path: &str, target: &str) {
        if self.readers.remove(Path::new(target)).is_some()
            && let Some(alias) = self.alias(owner, path)
        {
            let _ = fs::remove_file(&alias);
            for dir in alias.ancestors().skip(1) {
                if dir == self.path() || fs::remove_dir(dir).is_err() {
                    break;
                }
            }
        }
    }
}

fn protect(file: &Path) -> io::Result<File> {
    File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
        .open(file)
}

// FILE_RENAME_FLAG_REPLACE_IF_EXISTS | FILE_RENAME_FLAG_POSIX_SEMANTICS.
// The destination may still be open by readers of the previous version.
fn replace(stage: &Path, target: &Path) -> io::Result<()> {
    let file = File::options().access_mode(DELETE).open(stage)?;
    let name: Vec<u16> = std::path::absolute(target)?
        .as_os_str()
        .encode_wide()
        .collect();
    let bytes = name.len() * 2;
    let len = size_of::<FILE_RENAME_INFO>() + bytes;
    let mut storage = vec![0usize; len.div_ceil(size_of::<usize>())];
    let info = storage.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // SAFETY: the zeroed buffer is pointer-aligned, includes space for the
    // entire UTF-16 name and lives through this synchronous Windows call.
    let ok = unsafe {
        (*info).Anonymous.Flags = 3;
        (*info).FileNameLength = bytes as u32;
        std::ptr::copy_nonoverlapping(
            name.as_ptr(),
            std::ptr::addr_of_mut!((*info).FileName).cast(),
            name.len(),
        );
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileRenameInfoEx,
            info.cast(),
            len as u32,
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
