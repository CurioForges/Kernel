//! Linux C4 namespace. No mirrored directory/index of committed objects.
//! Each lookup pins the version it saw. Never cache positive or negative
//! path results beyond that lookup: put replaces a stable physical pathname.
use super::*;
use fuser::*;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::File;
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::time::{Duration, SystemTime};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Auto,
    Ordinary,
    Passthrough,
}

impl Mode {
    pub(super) fn parse(value: Option<&str>) -> io::Result<Self> {
        match value {
            None | Some("auto") => Ok(Self::Auto),
            Some("ordinary") => Ok(Self::Ordinary),
            Some("passthrough") => Ok(Self::Passthrough),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "ATELIER_C4_MODE must be auto, ordinary or passthrough on Linux",
            )),
        }
    }
}

pub(super) fn mount(
    hub: &Arc<Mutex<ObjectHub>>,
    stage: &Path,
    point: &Path,
    mode: Mode,
) -> io::Result<BackgroundSession> {
    let mut cfg = Config::default();
    cfg.mount_options = vec![
        MountOption::FSName("atelier-c4".into()),
        MountOption::NoDev,
        MountOption::NoSuid,
        MountOption::NoExec,
    ];
    let mut nodes = Nodes::default();
    nodes.insert(PathBuf::new(), None);
    fuser::spawn_mount(
        C4 {
            hub: Arc::downgrade(hub),
            stage: stage.to_owned(),
            mode,
            direct: false,
            nodes: Mutex::new(nodes),
            #[cfg(test)]
            counts: Default::default(),
        },
        point,
        &cfg,
    )
}

// Normal unmount and lazy namespace detach have different completion
// semantics. In particular fuser's unprivileged fallback lazily detaches and
// reports success, but umount_and_join then waits for every open descriptor.
fn unmount_path(point: &Path, lazy: bool) -> io::Result<()> {
    let path = std::ffi::CString::new(point.as_os_str().as_bytes())?;
    let flags = if lazy { libc::MNT_DETACH } else { 0 };
    if unsafe { libc::umount2(path.as_ptr(), flags) } == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(libc::EPERM) {
        return Err(error);
    }
    // Nonprivileged Linux mounts already require the system FUSE helper.
    // Check its actual exit status rather than fuser's lossy fallback result.
    let helper = std::env::var_os("FUSERMOUNT_PATH").unwrap_or_else(|| "fusermount3".into());
    let mut command = std::process::Command::new(helper);
    command.arg("-u");
    if lazy {
        command.arg("-z");
    }
    let output = command.arg("--").arg(point).output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("FUSE unmount {}: {}", output.status,
            String::from_utf8_lossy(&output.stderr).trim())))
    }
}

pub(super) fn unmount(
    mount: BackgroundSession,
    point: &Path,
) -> io::Result<Option<std::thread::JoinHandle<io::Result<()>>>> {
    match unmount_path(point, false) {
        Ok(()) => {
            // A normal unmount succeeded, so no open descriptor pins it.
            mount.join()?;
            Ok(None)
        }
        Err(normal) => {
            // A retired generation must release its name even if an old
            // descriptor pins the mount. Keep the existing FUSE worker alive
            // until Linux releases the last reference; waiting here would
            // deadlock the caller that can only close that descriptor later.
            unmount_path(point, true).map_err(|lazy| io::Error::other(format!(
                "normal FUSE unmount: {normal}; lazy detach: {lazy}"
            )))?;
            // The remaining session fields drop here; the generation owns no
            // additional worker, queue or state. Dropping this join handle
            // detaches the existing worker, not the filesystem namespace.
            Ok(Some(mount.guard))
        }
    }
}

struct C4 {
    hub: std::sync::Weak<Mutex<ObjectHub>>,
    stage: PathBuf,
    mode: Mode,
    direct: bool,
    nodes: Mutex<Nodes>,
    #[cfg(test)]
    counts: Mutex<[u64; 2]>,
}

#[derive(Default)]
struct Nodes {
    last: u64,
    live: HashMap<INodeNo, Node>,
}
struct Node {
    path: PathBuf,
    file: Option<File>,
    opens: u64,
    lookups: u64,
    backing: Option<BackingId>,
}
impl Nodes {
    fn insert(&mut self, path: PathBuf, file: Option<File>) -> INodeNo {
        // Directory watches attach to the upper inode. Reuse that inode on
        // fresh lookups while the watch is live, even with zero dentry TTL.
        if file.is_none()
            && let Some((ino, node)) = self
                .live
                .iter_mut()
                .find(|(_, n)| n.file.is_none() && n.path == path)
        {
            node.lookups += 1;
            return *ino;
        }
        self.last += 1;
        let ino = INodeNo(self.last);
        self.live.insert(
            ino,
            Node {
                path,
                file,
                opens: 0,
                lookups: 1,
                backing: None,
            },
        );
        ino
    }
    fn get(&self, ino: INodeNo) -> Result<&Node, Errno> {
        self.live.get(&ino).ok_or(Errno::ESTALE)
    }
    fn child(&self, parent: INodeNo, name: &OsStr) -> Result<PathBuf, Errno> {
        let node = self.get(parent)?;
        if node.file.is_some() {
            return Err(Errno::ENOTDIR);
        }
        let name = Path::new(name);
        if name.file_name().map(Path::new) != Some(name) {
            return Err(Errno::EINVAL);
        }
        Ok(node.path.join(name))
    }
}
impl Node {
    fn attr(&self, ino: INodeNo) -> Result<FileAttr, Errno> {
        let meta = self.file.as_ref().map(File::metadata).transpose()?;
        let time = meta
            .as_ref()
            .and_then(|m| m.modified().ok())
            .unwrap_or(UNIX_EPOCH);
        let mut attr = FileAttr {
            ino,
            size: 0,
            blocks: 0,
            atime: time,
            mtime: time,
            ctime: time,
            crtime: time,
            kind: FileType::Directory,
            perm: 0o700,
            nlink: 2,
            uid: rustix::process::geteuid().as_raw(),
            gid: rustix::process::getegid().as_raw(),
            rdev: 0,
            blksize: 4096,
            flags: 0,
        };
        if let Some(m) = meta {
            attr.kind = FileType::RegularFile;
            attr.size = m.len();
            attr.blocks = m.blocks();
            attr.nlink = 1;
            attr.perm = 0o600;
        }
        Ok(attr)
    }

    fn open(
        &mut self,
        _flags: i32,
        direct: bool,
        mode: Mode,
        register: impl FnOnce(&File) -> io::Result<BackingId>,
    ) -> Result<Option<&BackingId>, Errno> {
        let file = self.file.as_ref().ok_or(Errno::EISDIR)?;
        if self.opens == 0 && !self.path.starts_with("objects") {
            file.lock_shared()?;
        }
        if direct && self.opens == 0 {
            match register(file) {
                Ok(id) => {
                    self.backing = Some(id);
                    #[cfg(test)]
                    eprintln!("C4 BACKING_OPEN {:?}", self.backing);
                }
                // A kernel can advertise the capability but deny backing registration
                // for these credentials or for this backing filesystem.
                Err(e)
                    if mode == Mode::Auto
                        && matches!(
                            e.raw_os_error(),
                            Some(
                                libc::EPERM
                                    | libc::EACCES
                                    | libc::ELOOP
                                    | libc::EOPNOTSUPP
                                    | libc::ENOTTY
                            )
                        ) => {}
                Err(e) => {
                    if !self.path.starts_with("objects") {
                        let _ = file.unlock();
                    }
                    return Err(e.into());
                }
            }
        }
        self.opens += 1;
        Ok(self.backing.as_ref())
    }
}

impl C4 {
    fn hub(&self) -> Result<Arc<Mutex<ObjectHub>>, Errno> {
        self.hub.upgrade().ok_or(Errno::EIO)
    }

    fn staged(&self, parent: INodeNo, name: &OsStr) -> Result<PathBuf, Errno> {
        let path = self.nodes.lock().child(parent, name)?;
        if path.starts_with("objects") {
            return Err(Errno::EROFS);
        }
        Ok(self.stage.join(path))
    }

    fn resolve(&self, path: &Path) -> Result<Option<File>, Errno> {
        if path == Path::new("objects") {
            return Ok(None);
        }
        let mut opts = File::options();
        opts.read(true).write(true).custom_flags(libc::O_NOFOLLOW);
        if !path.starts_with("objects") {
            let target = self.stage.join(path);
            if target.symlink_metadata()?.is_dir() {
                return Ok(None);
            }
            return Ok(Some(opts.open(target)?));
        }
        let owner = self.hub()?;
        let hub = owner.lock();
        Ok(hub
            .published(path.to_str().ok_or(Errno::ENOENT)?)
            .map_err(|_| Errno::ENOENT)?
            .map(|p| opts.open(p))
            .transpose()?)
    }

    fn children(&self, dir: &Path) -> Result<BTreeMap<String, FileType>, Errno> {
        use FileType::*;
        let mut items = BTreeMap::new();
        if !dir.starts_with("objects") {
            if dir.as_os_str().is_empty() {
                items.insert("objects".into(), Directory);
            }
            for entry in fs::read_dir(self.stage.join(dir))? {
                let entry = entry?;
                let kind = entry.file_type()?;
                if kind.is_file() || kind.is_dir() {
                    items.insert(
                        entry.file_name().into_string().map_err(|_| Errno::EINVAL)?,
                        if kind.is_dir() {
                            Directory
                        } else {
                            RegularFile
                        },
                    );
                }
            }
        } else {
            for (name, directory) in self
                .hub()?
                .lock()
                .published_children(dir.to_str().ok_or(Errno::EINVAL)?)
            {
                items.insert(name, if directory { Directory } else { RegularFile });
            }
        }
        Ok(items)
    }

    fn file<T>(
        &self,
        ino: INodeNo,
        data: bool,
        op: impl FnOnce(&File) -> io::Result<T>,
    ) -> Result<T, Errno> {
        let nodes = self.nodes.lock();
        let node = nodes.get(ino)?;
        if data && node.backing.is_some() {
            return Err(Errno::EIO);
        }
        let file = node.file.as_ref().ok_or(Errno::EISDIR)?;
        Ok(op(file)?)
    }
}

macro_rules! attempt {
    ($reply:ident,$expr:expr) => {
        match $expr {
            Ok(value) => value,
            Err(e) => return $reply.error(Errno::from(e)),
        }
    };
}

impl Filesystem for C4 {
    fn init(&mut self, _: &Request, cfg: &mut KernelConfig) -> io::Result<()> {
        self.direct =
            self.mode != Mode::Ordinary && cfg.capabilities().contains(InitFlags::FUSE_PASSTHROUGH);
        if self.mode == Mode::Passthrough && !self.direct {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "C4 FUSE_PASSTHROUGH unavailable",
            ));
        }
        if self.direct {
            cfg.add_capabilities(InitFlags::FUSE_PASSTHROUGH)
                .map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::Unsupported,
                        "C4 FUSE_PASSTHROUGH unavailable",
                    )
                })?;
            cfg.set_max_stack_depth(1)
                .map_err(|_| io::Error::other("C4 stack depth"))?;
        }
        #[cfg(test)]
        eprintln!(
            "C4 INIT capable={:?} passthrough={}",
            cfg.capabilities(),
            self.direct
        );
        Ok(())
    }
    fn lookup(&self, _: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        let path = attempt!(reply, self.nodes.lock().child(parent, name));
        let file = attempt!(reply, self.resolve(&path));
        let mut nodes = self.nodes.lock();
        let ino = nodes.insert(path, file);
        let attr = attempt!(reply, nodes.live[&ino].attr(ino));
        reply.entry(&Duration::ZERO, &attr, Generation(0));
    }
    fn forget(&self, _: &Request, ino: INodeNo, count: u64) {
        let mut nodes = self.nodes.lock();
        if let Some(node) = nodes.live.get_mut(&ino) {
            node.lookups = node.lookups.saturating_sub(count);
            if node.lookups == 0 && node.opens == 0 {
                nodes.live.remove(&ino);
            }
        }
    }
    fn getattr(&self, _: &Request, ino: INodeNo, _: Option<FileHandle>, reply: ReplyAttr) {
        let attr = attempt!(
            reply,
            self.nodes.lock().get(ino).and_then(|node| node.attr(ino))
        );
        reply.attr(&Duration::ZERO, &attr)
    }
    fn setattr(
        &self,
        _: &Request,
        ino: INodeNo,
        mode: Option<u32>,
        uid: Option<u32>,
        gid: Option<u32>,
        size: Option<u64>,
        _: Option<TimeOrNow>,
        _: Option<TimeOrNow>,
        _: Option<SystemTime>,
        _: Option<FileHandle>,
        _: Option<SystemTime>,
        _: Option<SystemTime>,
        _: Option<SystemTime>,
        _: Option<BsdFileFlags>,
        reply: ReplyAttr,
    ) {
        let nodes = self.nodes.lock();
        let node = attempt!(reply, nodes.get(ino));
        if mode.is_some() || uid.is_some() || gid.is_some() {
            return reply.error(Errno::EPERM);
        }
        let (Some(file), Some(size)) = (&node.file, size) else {
            return reply.error(Errno::ENOSYS);
        };
        attempt!(reply, file.set_len(size));
        let attr = attempt!(reply, node.attr(ino));
        reply.attr(&Duration::ZERO, &attr)
    }
    fn open(&self, _: &Request, ino: INodeNo, flags: OpenFlags, reply: ReplyOpen) {
        let hub = attempt!(reply, self.hub());
        let _guard = hub.lock();
        let mut nodes = self.nodes.lock();
        let Some(node) = nodes.live.get_mut(&ino) else {
            return reply.error(Errno::ESTALE);
        };
        let backing = attempt!(
            reply,
            node.open(flags.0, self.direct, self.mode, |f| reply.open_backing(f))
        );
        if let Some(id) = backing {
            reply.opened_passthrough(FileHandle(ino.0), FopenFlags::empty(), id)
        } else {
            reply.opened(FileHandle(ino.0), FopenFlags::FOPEN_DIRECT_IO)
        }
    }
    fn create(
        &self,
        _: &Request,
        parent: INodeNo,
        name: &OsStr,
        _: u32,
        _: u32,
        flags: i32,
        reply: ReplyCreate,
    ) {
        let hub = attempt!(reply, self.hub());
        let _guard = hub.lock();
        let path = attempt!(reply, self.staged(parent, name));
        let file = attempt!(
            reply,
            File::options()
                .read(true)
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)
        );
        let mut nodes = self.nodes.lock();
        let ino = nodes.insert(
            path.strip_prefix(&self.stage).unwrap().to_owned(),
            Some(file),
        );
        let node = nodes.live.get_mut(&ino).unwrap();
        let attr = attempt!(reply, node.attr(ino));
        match node.open(flags, self.direct, self.mode, |f| reply.open_backing(f)) {
            Ok(Some(id)) => reply.created_passthrough(
                &Duration::ZERO,
                &attr,
                Generation(0),
                FileHandle(ino.0),
                FopenFlags::empty(),
                id,
            ),
            Ok(None) => reply.created(
                &Duration::ZERO,
                &attr,
                Generation(0),
                FileHandle(ino.0),
                FopenFlags::FOPEN_DIRECT_IO,
            ),
            Err(e) => {
                nodes.live.remove(&ino);
                let _ = fs::remove_file(path);
                reply.error(e)
            }
        }
    }
    fn release(
        &self,
        _: &Request,
        ino: INodeNo,
        _: FileHandle,
        _: OpenFlags,
        _: Option<LockOwner>,
        _: bool,
        reply: ReplyEmpty,
    ) {
        let mut nodes = self.nodes.lock();
        if let Some(node) = nodes.live.get_mut(&ino) {
            node.opens -= 1;
            if node.opens == 0 {
                #[cfg(test)]
                if node.backing.is_some() {
                    eprintln!("C4 BACKING_DROP {:?}", node.backing);
                }
                node.backing = None;
                if !node.path.starts_with("objects")
                    && let Some(file) = &node.file
                {
                    let _ = file.unlock();
                }
                if node.lookups == 0 {
                    nodes.live.remove(&ino);
                }
            }
        }
        reply.ok()
    }
    fn read(
        &self,
        _: &Request,
        ino: INodeNo,
        _: FileHandle,
        offset: u64,
        size: u32,
        _: OpenFlags,
        _: Option<LockOwner>,
        reply: ReplyData,
    ) {
        #[cfg(test)]
        {
            self.counts.lock()[0] += 1;
        }
        let mut buf = vec![0; size as usize];
        let n = attempt!(reply, self.file(ino, true, |f| f.read_at(&mut buf, offset)));
        reply.data(&buf[..n]);
    }
    fn write(
        &self,
        _: &Request,
        ino: INodeNo,
        _: FileHandle,
        offset: u64,
        data: &[u8],
        _: WriteFlags,
        _: OpenFlags,
        _: Option<LockOwner>,
        reply: ReplyWrite,
    ) {
        #[cfg(test)]
        {
            self.counts.lock()[1] += 1;
        }
        let n = attempt!(reply, self.file(ino, true, |f| f.write_at(data, offset)));
        reply.written(n as u32)
    }
    fn fsync(&self, _: &Request, ino: INodeNo, _: FileHandle, datasync: bool, reply: ReplyEmpty) {
        attempt!(
            reply,
            self.file(ino, false, |f| if datasync {
                f.sync_data()
            } else {
                f.sync_all()
            })
        );
        reply.ok()
    }
    fn rename(
        &self,
        _: &Request,
        parent: INodeNo,
        name: &OsStr,
        to: INodeNo,
        new: &OsStr,
        flags: RenameFlags,
        reply: ReplyEmpty,
    ) {
        let hub = attempt!(reply, self.hub());
        let _guard = hub.lock();
        let src = attempt!(reply, self.staged(parent, name));
        let dest = attempt!(reply, self.staged(to, new));
        attempt!(
            reply,
            rustix::fs::renameat_with(
                rustix::fs::CWD,
                src,
                rustix::fs::CWD,
                dest,
                rustix::fs::RenameFlags::from_bits_retain(flags.bits())
            )
            .map_err(io::Error::from)
        );
        reply.ok()
    }
    fn unlink(&self, _: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        let path = attempt!(reply, self.nodes.lock().child(parent, name));
        if let Ok(name) = path.strip_prefix("objects") {
            let Some((owner, name)) = name.to_str().and_then(|p| p.split_once('/')) else {
                return reply.error(Errno::EISDIR);
            };
            let hub = attempt!(reply, self.hub());
            match hub.lock().delete(owner, name) {
                DeleteOutcome::Deleted => return reply.ok(),
                DeleteOutcome::Unknown => return reply.error(Errno::ENOENT),
                _ => return reply.error(Errno::EIO),
            }
        }
        let hub = attempt!(reply, self.hub());
        let _guard = hub.lock();
        attempt!(reply, fs::remove_file(self.stage.join(path)));
        reply.ok()
    }
    fn mkdir(&self, _: &Request, parent: INodeNo, name: &OsStr, _: u32, _: u32, reply: ReplyEntry) {
        let path = attempt!(reply, self.staged(parent, name));
        attempt!(reply, fs::create_dir(&path));
        let mut nodes = self.nodes.lock();
        let ino = nodes.insert(path.strip_prefix(&self.stage).unwrap().into(), None);
        let attr = attempt!(reply, nodes.live[&ino].attr(ino));
        reply.entry(&Duration::ZERO, &attr, Generation(0));
    }
    fn rmdir(&self, _: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        let path = attempt!(reply, self.staged(parent, name));
        attempt!(reply, fs::remove_dir(path));
        reply.ok()
    }
    fn readdir(
        &self,
        _: &Request,
        ino: INodeNo,
        _: FileHandle,
        offset: u64,
        mut reply: ReplyDirectory,
    ) {
        let dir = attempt!(reply, self.nodes.lock().get(ino).map(|n| n.path.clone()));
        let items = attempt!(reply, self.children(&dir));
        for (i, (name, kind)) in items.into_iter().enumerate().skip(offset as usize) {
            if reply.add(INodeNo(u64::MAX), i as u64 + 1, kind, name) {
                break;
            }
        }
        reply.ok()
    }
    #[cfg(test)]
    fn destroy(&mut self) {
        let c = self.counts.lock();
        eprintln!(
            "C4 destroy direct={} READ={} WRITE={}",
            self.direct, c[0], c[1]
        );
    }
}

// Watch the upper namespace. Passthrough reads bypass Filesystem::read,
// and relatime does not update a second read on the same handle.
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::{ffi::OsStrExt, net::UnixStream};

pub(super) struct Activity {
    stop: UnixStream,
    worker: Option<std::thread::JoinHandle<io::Result<()>>>,
}

impl Activity {
    fn watch(fd: &File, path: &Path) -> io::Result<i32> {
        let name = std::ffi::CString::new(path.as_os_str().as_bytes())?;
        let mask = libc::IN_ACCESS
            | libc::IN_MODIFY
            | libc::IN_CREATE
            | libc::IN_MOVED_TO
            | libc::IN_ONLYDIR
            | libc::IN_DONT_FOLLOW;
        // The path is NUL terminated and fd is live throughout the call.
        let wd = unsafe { libc::inotify_add_watch(fd.as_raw_fd(), name.as_ptr(), mask) };
        if wd < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(wd)
        }
    }
    pub(super) fn start(upper: &Path, backing: &Path) -> io::Result<Self> {
        let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // The fresh descriptor now has one owning File.
        let mut fd = unsafe { File::from_raw_fd(fd) };
        let mut dirs = HashMap::from([(Self::watch(&fd, upper)?, PathBuf::new())]);
        let upper = upper.to_owned();
        let backing = backing.to_owned();
        let (stop, signal) = UnixStream::pair()?;
        let worker = std::thread::Builder::new()
            .name("c4-use".into())
            .spawn(move || {
                use std::io::Read;
                let mut fds = [fd.as_raw_fd(), signal.as_raw_fd()].map(|fd| libc::pollfd {
                    fd,
                    events: libc::POLLIN,
                    revents: 0,
                });
                let mut buf = [0u8; 16384];
                loop {
                    // poll borrows the two live descriptors only for this call.
                    if unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) } < 0 {
                        let e = io::Error::last_os_error();
                        if e.kind() == io::ErrorKind::Interrupted {
                            continue;
                        }
                        return Err(e);
                    }
                    if fds[0].revents == 0 {
                        return Ok(());
                    }
                    let n = fd.read(&mut buf)?;
                    let mut bytes = &buf[..n];
                    let mut touched = std::collections::HashSet::new();
                    while bytes.len() >= size_of::<libc::inotify_event>() {
                        // inotify returns whole records, but the byte buffer need not be aligned.
                        let ev = unsafe {
                            bytes
                                .as_ptr()
                                .cast::<libc::inotify_event>()
                                .read_unaligned()
                        };
                        bytes = &bytes[size_of::<libc::inotify_event>()..];
                        let (name, tail) = bytes.split_at(ev.len as usize);
                        bytes = tail;
                        if ev.mask & libc::IN_Q_OVERFLOW != 0 {
                            return Err(io::Error::other("C4 activity queue overflow"));
                        }
                        if ev.mask & libc::IN_IGNORED != 0 {
                            dirs.remove(&ev.wd);
                            continue;
                        }
                        let Some(dir) = dirs.get(&ev.wd) else {
                            continue;
                        };
                        let name = OsStr::from_bytes(name.split(|b| *b == 0).next().unwrap());
                        if name.is_empty() {
                            continue;
                        }
                        let path = dir.join(name);
                        if path.starts_with("objects") {
                            continue;
                        }
                        if ev.mask & libc::IN_ISDIR != 0 {
                            if ev.mask & (libc::IN_CREATE | libc::IN_MOVED_TO) != 0
                                && let Ok(wd) = Self::watch(&fd, &upper.join(&path))
                            {
                                dirs.insert(wd, path);
                            }
                        } else if ev.mask & libc::IN_ACCESS != 0 {
                            touched.insert(path);
                        }
                    }
                    // Writes already advance mtime. Persist every observed read
                    // batch without moving file data or updating a SQLite row.
                    for path in touched {
                        let path = backing.join(path);
                        if let Ok(file) = File::options()
                            .read(true)
                            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                            .open(path)
                        {
                            file.set_times(fs::FileTimes::new().set_accessed(SystemTime::now()))?;
                        }
                    }
                }
            })?;
        Ok(Self {
            stop,
            worker: Some(worker),
        })
    }
}
impl Drop for Activity {
    fn drop(&mut self) {
        let _ = self.stop.shutdown(std::net::Shutdown::Both);
        if let Some(worker) = self.worker.take()
            && let Ok(Err(e)) = worker.join()
        {
            eprintln!("C4 activity: {e}");
        }
    }
}
