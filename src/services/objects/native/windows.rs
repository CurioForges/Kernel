use super::*;
use std::fs::File;
use std::os::windows::{
    ffi::{OsStrExt, OsStringExt},
    fs::OpenOptionsExt,
    io::AsRawHandle,
};
use windows_sys::Win32::Storage::FileSystem::*;

pub(super) fn expire(path: &Path, cutoff: std::time::SystemTime) -> io::Result<()> {
    let file = match File::options()
        .access_mode(DELETE | FILE_READ_ATTRIBUTES)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if matches!(e.raw_os_error(), Some(32 | 2)) => return Ok(()),
        Err(e) => return Err(e),
    };
    let meta = file.metadata()?;
    if meta.is_file() && super::tmp::last_use(&meta)? <= cutoff {
        let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
        // Mark this specific exclusively opened file for deletion on close.
        let ok = unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileDispositionInfo,
                std::ptr::from_ref(&disposition).cast(),
                size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

// FILE_RENAME_FLAG_REPLACE_IF_EXISTS | FILE_RENAME_FLAG_POSIX_SEMANTICS.
// The destination may still be open by readers of the previous version.
pub(super) fn replace(stage: &Path, target: &Path) -> io::Result<()> {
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

fn installed() -> Option<PathBuf> {
    [r"SOFTWARE\WOW6432Node\WinFsp", r"SOFTWARE\WinFsp"]
        .iter()
        .find_map(|key| {
            windows_registry::LOCAL_MACHINE
                .open(*key)
                .ok()?
                .get_string("InstallDir")
                .ok()
                .map(PathBuf::from)
        })
}
pub(super) fn check() -> io::Result<()> {
    static LOADED: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();
    LOADED
        .get_or_init(load_driver)
        .clone()
        .map_err(io::Error::other)
}

fn load_driver() -> Result<(), String> {
    let dir = installed().ok_or(
        "C4 WinFsp missing. Run atelier-kernel --init <dir> from the Windows distribution.",
    )?;
    let dll = dir.join("bin").join(if cfg!(target_arch = "aarch64") {
        "winfsp-a64.dll"
    } else {
        "winfsp-x64.dll"
    });
    let path = winfsp::U16CString::from_os_str(&dll).map_err(|e| e.to_string())?;
    // Resolve the delay-loaded imports from the machine installation and
    // retain the module for the process lifetime, including all mounts.
    let mut version = 0;
    unsafe {
        if windows_sys::Win32::System::LibraryLoader::LoadLibraryW(path.as_ptr()).is_null() {
            return Err(format!(
                "C4 WinFsp {}: {}",
                dll.display(),
                io::Error::last_os_error()
            ));
        }
        if winfsp_sys::FspVersion(&mut version) < 0 || version >> 16 != 2 || (version & 65535) < 1 {
            return Err(format!(
                "C4 requires WinFsp 2.1+ (2.x), detected {version:#x}"
            ));
        }
        let mut device = winfsp::U16CString::from_str("WinFsp.Disk").unwrap();
        let status = winfsp_sys::FspFileSystemPreflight(device.as_mut_ptr(), std::ptr::null_mut());
        if status < 0 {
            return Err(format!(
                "C4 WinFsp driver unavailable (NTSTATUS {status:#x}). Check the installed WinFsp driver."
            ));
        }
    }
    Ok(())
}

use std::ffi::c_void;
use std::os::windows::fs::FileExt;
use std::time::SystemTime;
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_INVALID_NAME, FILETIME, STATUS_END_OF_FILE,
};
use winfsp::{
    FspError, Result as FspResult, U16CStr,
    filesystem::*,
    host::{FileSystemHost, VolumeParams},
};

pub(super) type Mount = FileSystemHost<Volume>;
pub(super) struct Volume {
    hub: Arc<Mutex<ObjectHub>>,
    stage: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Winfsp,
    MountManager,
}
impl Mode {
    pub(super) fn parse(mode: Option<&str>) -> io::Result<Self> {
        let mode = match mode {
            None | Some("winfsp") => Self::Winfsp,
            Some("winfsp-mountmgr") => Self::MountManager,
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "ATELIER_C4_MODE must be winfsp or winfsp-mountmgr on Windows",
                ));
            }
        };
        // The actual driver mount is authoritative: an administrator or the
        // explicitly configured WinFsp driver can register the volume.
        check()?;
        Ok(mode)
    }

    fn mount_point(self, point: &Path) -> io::Result<PathBuf> {
        use std::path::{Component, Prefix};
        if self == Self::Winfsp {
            return Ok(point.to_owned());
        }
        // WinFsp treats the \\.\ prefix as a Mount Manager request. Only
        // this driver argument changes; the application's C4 root does not.
        let mut name = point.as_os_str().encode_wide().collect::<Vec<_>>();
        match point.components().next() {
            Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)) => {}
            Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::VerbatimDisk(_)) => {
                name.drain(..4);
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "C4 winfsp-mountmgr requires a local drive directory",
                ));
            }
        }
        let mut mount = r"\\.\".encode_utf16().collect::<Vec<_>>();
        mount.extend(name);
        Ok(PathBuf::from(std::ffi::OsString::from_wide(&mount)))
    }
}

#[cfg(test)]
#[test]
fn mount_manager_uses_local_directory_prefix_only() {
    let point = Path::new(r"G:\temp\c4-卷\root");
    assert_eq!(Mode::Winfsp.mount_point(point).unwrap(), point);
    let expected = Path::new(r"\\.\G:\temp\c4-卷\root");
    assert_eq!(Mode::MountManager.mount_point(point).unwrap(), expected);
    assert_eq!(
        Mode::MountManager
            .mount_point(Path::new(r"\\?\G:\temp\c4-卷\root"))
            .unwrap(),
        expected
    );
    assert!(
        Mode::MountManager
            .mount_point(Path::new(r"\\server\share\root"))
            .is_err()
    );
}

pub(super) fn mount(
    hub: Arc<Mutex<ObjectHub>>,
    stage: &Path,
    point: &Path,
    mode: Mode,
) -> io::Result<Mount> {
    let mut params = VolumeParams::new();
    // Zero timeout disables cached data I/O. Reads must reach us even on a
    // long-lived handle, and opens after publication must see the new file.
    params
        .filesystem_name("AtelierC4")
        .sector_size(512)
        .sectors_per_allocation_unit(8)
        .max_component_length(255)
        .file_info_timeout(0)
        .case_sensitive_search(true)
        .case_preserved_names(true)
        .unicode_on_disk(true)
        .flush_and_purge_on_cleanup(true)
        .supports_posix_unlink_rename(true);
    let fail = |e| io::Error::other(format!("C4 WinFsp mount {}: {e:?}", point.display()));
    let mut host: Mount = FileSystemHost::new(
        params,
        Volume {
            hub,
            stage: stage.to_owned(),
        },
    )
    .map_err(fail)?;
    host.mount(mode.mount_point(point)?).map_err(|error| {
        if mode == Mode::MountManager {
            io::Error::other(format!(
                "C4 WinFsp Mount Manager mount {}: {error:?}. Requires an authorized WinFsp driver configuration or administrator startup",
                point.display()
            ))
        } else {
            fail(error)
        }
    })?;
    host.start_with_threads(4).map_err(fail)?;
    Ok(host)
}

// The backing handle is per open, not per pathname. WinFsp enforces the
// caller's Windows share mode on the upper volume, while the backing always
// allows delete sharing so ObjectHub can replace it with old readers alive.
pub(super) struct Handle {
    name: Mutex<String>,
    file: Option<File>,
    tmp: bool,
}
fn published(name: &str) -> bool {
    name == "objects" || name.starts_with("objects/")
}
fn relative(raw: &U16CStr) -> FspResult<String> {
    let path = raw
        .to_string()
        .map_err(|_| FspError::WIN32(ERROR_INVALID_NAME))?;
    let name = path.trim_start_matches('\\').replace('\\', "/");
    if name.contains(':')
        || (!name.is_empty() && name.split('/').any(|p| matches!(p, "." | ".." | "")))
    {
        return Err(FspError::WIN32(ERROR_INVALID_NAME));
    }
    Ok(name)
}
fn file_info(file: &File) -> io::Result<FileInfo> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: file owns a live handle and info is writable for the call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let combine = |high, low| (u64::from(high) << 32) | u64::from(low);
    let time = |value: FILETIME| combine(value.dwHighDateTime, value.dwLowDateTime);
    let file_size = combine(info.nFileSizeHigh, info.nFileSizeLow);
    Ok(FileInfo {
        file_attributes: info.dwFileAttributes,
        file_size,
        allocation_size: file_size.next_multiple_of(4096),
        creation_time: time(info.ftCreationTime),
        last_access_time: time(info.ftLastAccessTime),
        last_write_time: time(info.ftLastWriteTime),
        change_time: time(info.ftLastWriteTime),
        index_number: combine(info.nFileIndexHigh, info.nFileIndexLow),
        ..Default::default()
    })
}
fn directory() -> FileInfo {
    FileInfo {
        file_attributes: FILE_ATTRIBUTE_DIRECTORY,
        ..Default::default()
    }
}
#[cfg(test)]
pub(super) static TMP_EVENTS: [std::sync::atomic::AtomicU64; 2] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 2];
impl Handle {
    fn file(&self) -> FspResult<&File> {
        self.file
            .as_ref()
            .ok_or(FspError::IO(io::ErrorKind::IsADirectory))
    }
    fn info(&self, out: &mut FileInfo) -> FspResult<()> {
        *out = match &self.file {
            Some(f) => file_info(f)?,
            None => directory(),
        };
        Ok(())
    }
    fn touch(&self, read: bool) -> FspResult<()> {
        if self.tmp {
            let now = SystemTime::now();
            let times = fs::FileTimes::new();
            self.file()?.set_times(if read {
                times.set_accessed(now)
            } else {
                times.set_modified(now)
            })?;
            #[cfg(test)]
            TMP_EVENTS[usize::from(!read)].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        Ok(())
    }
}
impl Volume {
    fn lookup<T>(
        &self,
        name: &str,
        dir: T,
        op: impl FnOnce(&Path) -> io::Result<T>,
    ) -> FspResult<T> {
        if published(name) {
            let hub = self.hub.lock();
            return Ok(match hub.published(name)? {
                Some(path) => op(path)?,
                None => dir,
            });
        }
        let path = self.stage.join(name);
        let meta = path.symlink_metadata()?;
        if tmp::is_link(&meta) {
            return Err(FspError::WIN32(ERROR_ACCESS_DENIED));
        }
        Ok(if meta.is_dir() { dir } else { op(&path)? })
    }
    fn info(&self, name: &str) -> FspResult<FileInfo> {
        self.lookup(name, directory(), |path| {
            file_info(&File::options().access_mode(0).open(path)?)
        })
    }
    fn open_handle(
        &self,
        name: String,
        options: u32,
        create: bool,
        info: &mut OpenFileInfo,
    ) -> FspResult<Handle> {
        let tmp = !published(&name);
        let mut opts = File::options();
        opts.read(true)
            .write(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        let file = if create {
            if !tmp {
                return Err(FspError::WIN32(ERROR_ACCESS_DENIED));
            }
            let path = self.stage.join(&name);
            if options & 1 != 0 {
                fs::create_dir(path)?;
                None
            } else {
                Some(opts.create_new(true).open(path)?)
            }
        } else {
            self.lookup(&name, None, |p| opts.open(p).map(Some))?
        };
        let h = Handle {
            name: Mutex::new(name),
            file,
            tmp,
        };
        h.info(info.as_mut())?;
        Ok(h)
    }
    fn remove(&self, name: &str, dir: bool) -> io::Result<()> {
        let mut hub = self.hub.lock();
        if let Some((owner, path)) = name
            .strip_prefix("objects/")
            .and_then(|s| s.split_once('/'))
        {
            return match hub.delete(owner, path) {
                DeleteOutcome::Deleted | DeleteOutcome::Unknown => Ok(()),
                DeleteOutcome::UnlinkFailed(e) | DeleteOutcome::IndexDeleteFailed(e) => {
                    Err(io::Error::other(e))
                }
            };
        }
        if published(name) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let path = self.stage.join(name);
        if dir {
            fs::remove_dir(path)
        } else {
            fs::remove_file(path)
        }
    }
}
impl FileSystemContext for Volume {
    type FileContext = Handle;
    fn get_security_by_name(
        &self,
        file_name: &U16CStr,
        _: Option<&mut [c_void]>,
        _: impl FnOnce(&U16CStr) -> Option<FileSecurity>,
    ) -> FspResult<FileSecurity> {
        Ok(FileSecurity {
            attributes: self.info(&relative(file_name)?)?.file_attributes,
            reparse: false,
            sz_security_descriptor: 0,
        })
    }
    fn get_security(&self, _: &Handle, _: Option<&mut [c_void]>) -> FspResult<u64> {
        Ok(0)
    }
    fn get_volume_info(&self, out: &mut VolumeInfo) -> FspResult<()> {
        let root = winfsp::U16CString::from_os_str(&self.stage)
            .map_err(|_| FspError::WIN32(ERROR_INVALID_NAME))?;
        // The volume stores bytes on the staging volume, without a separate quota.
        if unsafe {
            GetDiskFreeSpaceExW(
                root.as_ptr(),
                &mut out.free_size,
                &mut out.total_size,
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error().into());
        }
        out.set_volume_label("Atelier C4");
        Ok(())
    }
    fn open(
        &self,
        path: &U16CStr,
        options: u32,
        _: u32,
        info: &mut OpenFileInfo,
    ) -> FspResult<Handle> {
        self.open_handle(relative(path)?, options, false, info)
    }
    fn create(
        &self,
        path: &U16CStr,
        options: u32,
        _: u32,
        _: u32,
        _: Option<&[c_void]>,
        _: u64,
        _: Option<&[u8]>,
        _: bool,
        info: &mut OpenFileInfo,
    ) -> FspResult<Handle> {
        self.open_handle(relative(path)?, options, true, info)
    }
    fn close(&self, _: Handle) {}
    fn get_file_info(&self, h: &Handle, out: &mut FileInfo) -> FspResult<()> {
        h.info(out)
    }
    fn overwrite(
        &self,
        h: &Handle,
        _: u32,
        _: bool,
        _: u64,
        _: Option<&[u8]>,
        out: &mut FileInfo,
    ) -> FspResult<()> {
        self.set_file_size(h, 0, false, out)
    }
    fn set_file_size(
        &self,
        h: &Handle,
        size: u64,
        allocation: bool,
        out: &mut FileInfo,
    ) -> FspResult<()> {
        let f = h.file()?;
        if !allocation || size < f.metadata()?.len() {
            f.set_len(size)?;
            h.touch(false)?
        }
        h.info(out)
    }
    fn flush(&self, h: Option<&Handle>, out: &mut FileInfo) -> FspResult<()> {
        if let Some(h) = h {
            if let Some(f) = &h.file {
                f.sync_all()?;
            }
            h.info(out)?;
        }
        Ok(())
    }
    fn read(&self, h: &Handle, buffer: &mut [u8], offset: u64) -> FspResult<u32> {
        let n = h.file()?.seek_read(buffer, offset)?;
        if n == 0 && !buffer.is_empty() {
            return Err(FspError::NTSTATUS(STATUS_END_OF_FILE));
        }
        if n > 0 {
            h.touch(true)?;
        }
        Ok(n as u32)
    }
    fn write(
        &self,
        h: &Handle,
        buffer: &[u8],
        offset: u64,
        append: bool,
        constrained: bool,
        out: &mut FileInfo,
    ) -> FspResult<u32> {
        let f = h.file()?;
        let offset = if append { f.metadata()?.len() } else { offset };
        let n = if constrained {
            buffer
                .len()
                .min(f.metadata()?.len().saturating_sub(offset) as usize)
        } else {
            buffer.len()
        };
        let bytes = f.seek_write(&buffer[..n], offset)?;
        if bytes > 0 {
            h.touch(false)?;
        }
        h.info(out)?;
        Ok(bytes as u32)
    }
    fn read_directory(
        &self,
        h: &Handle,
        _: Option<&U16CStr>,
        marker: DirMarker,
        buffer: &mut [u8],
    ) -> FspResult<u32> {
        let name = h.name.lock().clone();
        let mut items = if published(&name) {
            self.hub.lock().published_children(&name)
        } else {
            let mut items = BTreeMap::new();
            if name.is_empty() {
                items.insert("objects".into(), true);
            }
            for e in fs::read_dir(self.stage.join(&name))? {
                let e = e?;
                let ty = e.file_type()?;
                if ty.is_file() || ty.is_dir() {
                    items.insert(e.file_name().to_string_lossy().into_owned(), ty.is_dir());
                }
            }
            items
        };
        if !name.is_empty() {
            items.insert(".".into(), true);
            items.insert("..".into(), true);
        }
        let mut cursor = 0;
        let after = marker.inner().map(String::from_utf16_lossy);
        for (item, dir) in items {
            if after.as_ref().is_some_and(|s| item <= *s) {
                continue;
            }
            let mut entry = DirInfo::<255>::new();
            entry.set_name(&item)?;
            *entry.file_info_mut() = if dir {
                directory()
            } else {
                let path = if name.is_empty() {
                    item
                } else {
                    format!("{name}/{item}")
                };
                match self.info(&path) {
                    Ok(v) => v,
                    Err(
                        FspError::WIN32(ERROR_FILE_NOT_FOUND)
                        | FspError::IO(io::ErrorKind::NotFound),
                    ) => continue,
                    Err(e) => return Err(e),
                }
            };
            if !entry.append_to_buffer(buffer, &mut cursor) {
                return Ok(cursor);
            }
        }
        DirInfo::<255>::finalize_buffer(buffer, &mut cursor);
        Ok(cursor)
    }
    fn rename(&self, h: &Handle, from: &U16CStr, to: &U16CStr, overwrite: bool) -> FspResult<()> {
        let from = relative(from)?;
        let to = relative(to)?;
        if published(&from) || published(&to) {
            return Err(FspError::WIN32(ERROR_ACCESS_DENIED));
        }
        let _guard = self.hub.lock();
        let target = self.stage.join(&to);
        if !overwrite && target.exists() {
            return Err(FspError::IO(io::ErrorKind::AlreadyExists));
        }
        fs::rename(self.stage.join(from), target)?;
        *h.name.lock() = to;
        Ok(())
    }
    fn set_delete(&self, h: &Handle, name: &U16CStr, delete: bool) -> FspResult<()> {
        if delete && h.file.is_none() {
            let path = relative(name)?;
            if published(&path) {
                return Err(FspError::WIN32(ERROR_ACCESS_DENIED));
            }
            if fs::read_dir(self.stage.join(path))?.next().is_some() {
                return Err(FspError::WIN32(145));
            }
        }
        Ok(())
    }
    fn cleanup(&self, h: &Handle, name: Option<&U16CStr>, flags: u32) {
        if flags & 1 != 0 {
            let name = name
                .and_then(|n| relative(n).ok())
                .unwrap_or_else(|| h.name.lock().clone());
            if let Err(e) = self.remove(&name, h.file.is_none()) {
                eprintln!("C4 WinFsp delete: {e}");
            }
        }
    }
}

#[derive(serde::Deserialize)]
struct Installer {
    url: String,
    sha256: String,
}

pub(super) fn installer(package: &Path) -> io::Result<(PathBuf, File)> {
    use sha2::{Digest, Sha256};
    let spec: Installer = serde_json::from_str(include_str!("../../../../ci/winfsp.json"))?;
    let path = package.join(spec.url.rsplit('/').next().unwrap());
    // Keep the exact verified MSI open without write/delete sharing through elevation.
    let mut file = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(&path)
        .map_err(|e| {
            io::Error::new(
                e.kind(),
                format!(
                    "C4 WinFsp installer {}: {e}. Use the complete Windows distribution.",
                    path.display()
                ),
            )
        })?;
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash)?;
    if format!("{:x}", hash.finalize()) != spec.sha256 {
        return Err(io::Error::other(
            "C4 WinFsp MSI does not match the signed release. Installation cancelled.",
        ));
    }
    Ok((path, file))
}

fn install(msi: &Path) -> io::Result<()> {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject},
        UI::Shell::{
            SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
        },
    };
    let mut system = [0u16; 260];
    // The Windows Installer executable comes from the OS system directory.
    let len = unsafe {
        windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW(
            system.as_mut_ptr(),
            system.len() as u32,
        )
    } as usize;
    if len == 0 || len >= system.len() {
        return Err(io::Error::last_os_error());
    }
    let msiexec = winfsp::U16CString::from_str(format!(
        r"{}\msiexec.exe",
        String::from_utf16_lossy(&system[..len])
    ))
    .map_err(io::Error::other)?;
    let args = winfsp::U16CString::from_str(format!(
        r#"/i "{}" /passive /norestart"#,
        dunce::simplified(msi).display()
    ))
    .map_err(io::Error::other)?;
    let mut exec = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: windows_sys::w!("runas"),
        lpFile: msiexec.as_ptr(),
        lpParameters: args.as_ptr(),
        nShow: 1,
        ..Default::default()
    };
    let mut code = 0;
    // The elevated process is Windows Installer only. All referenced buffers
    // live through ShellExecuteExW. The returned process handle belongs to us.
    unsafe {
        if ShellExecuteExW(&mut exec) == 0 {
            return Err(io::Error::other(format!(
                "C4 WinFsp requires administrator approval: {}",
                io::Error::last_os_error()
            )));
        }
        let status = WaitForSingleObject(exec.hProcess, INFINITE);
        let result = if status != 0 || GetExitCodeProcess(exec.hProcess, &mut code) == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        };
        CloseHandle(exec.hProcess);
        result?;
    }
    match code {
        0 => Ok(()),
        3010 => Err(io::Error::other(
            "WinFsp installed. Restart Windows and repeat --init.",
        )),
        _ => Err(io::Error::other(format!(
            "C4 WinFsp installation failed, MSI exit code {code}"
        ))),
    }
}

pub(super) fn initialize_dependency() -> io::Result<()> {
    if installed().is_none() {
        let exe = std::env::current_exe()?;
        let (path, _verified) = installer(exe.parent().unwrap())?;
        install(&path)?;
        println!("C4 WinFsp installed.");
    } else {
        println!("C4 using installed WinFsp.");
    }
    Ok(())
}
