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

pub(super) fn mount(
    hub: Arc<Mutex<ObjectHub>>,
    stage: &Path,
    point: &Path,
    direct: bool,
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
            hub,
            stage: stage.to_owned(),
            direct,
            nodes: Mutex::new(nodes),
            #[cfg(test)]
            counts: Default::default(),
        },
        point,
        &cfg,
    )
}

struct C4 {
    hub: Arc<Mutex<ObjectHub>>,
    stage: PathBuf,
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
    forgotten: bool,
    backing: Option<BackingId>,
}
impl Nodes {
    fn insert(&mut self, path: PathBuf, file: Option<File>) -> INodeNo {
        self.last += 1;
        let ino = INodeNo(self.last);
        self.live.insert(
            ino,
            Node {
                path,
                file,
                opens: 0,
                forgotten: false,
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
            perm: if self.path == Path::new("stage") {
                0o700
            } else {
                0o500
            },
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
            attr.perm = if self.path.starts_with("stage") {
                0o600
            } else {
                0o400
            };
        }
        Ok(attr)
    }

    fn open(
        &mut self,
        flags: i32,
        direct: bool,
        register: impl FnOnce(&File) -> io::Result<BackingId>,
    ) -> Result<Option<&BackingId>, Errno> {
        let file = self.file.as_ref().ok_or(Errno::EISDIR)?;
        if !self.path.starts_with("stage") && flags & (libc::O_ACCMODE | libc::O_TRUNC) != 0 {
            return Err(Errno::EROFS);
        }
        if direct && self.backing.is_none() {
            self.backing = Some(register(file)?);
            #[cfg(test)]
            eprintln!("C4 BACKING_OPEN {:?}", self.backing);
        }
        self.opens += 1;
        Ok(self.backing.as_ref())
    }
}

impl C4 {
    fn staged(&self, parent: INodeNo, name: &OsStr) -> Result<PathBuf, Errno> {
        let path = self.nodes.lock().child(parent, name)?;
        if path.parent() != Some(Path::new("stage")) {
            return Err(Errno::EROFS);
        }
        Ok(self.stage.join(name))
    }

    fn resolve(&self, path: &Path) -> Result<Option<File>, Errno> {
        if path == Path::new("objects") || path == Path::new("stage") {
            return Ok(None);
        }
        let mut opts = File::options();
        opts.read(true).custom_flags(libc::O_NOFOLLOW);
        if path.parent() == Some(Path::new("stage")) {
            return Ok(Some(
                opts.write(true)
                    .open(self.stage.join(path.file_name().unwrap()))?,
            ));
        }
        let mut parts = path
            .strip_prefix("objects")
            .map_err(|_| Errno::ENOENT)?
            .iter();
        let owner = parts.next().and_then(OsStr::to_str).ok_or(Errno::ENOENT)?;
        let logical = parts.as_path().to_str().ok_or(Errno::ENOENT)?;
        let hub = self.hub.lock();
        let key = (owner.to_owned(), logical.to_owned());
        if !logical.is_empty()
            && let Some(id) = hub.by_path.get(&key)
        {
            return Ok(Some(opts.open(&hub.objects[id].physical_path)?));
        }
        let prefix = if logical.is_empty() {
            String::new()
        } else {
            format!("{logical}/")
        };
        if hub
            .by_path
            .range((owner.to_owned(), prefix.clone())..)
            .next()
            .is_some_and(|((o, p), _)| o == owner && p.starts_with(&prefix))
        {
            return Ok(None);
        }
        Err(Errno::ENOENT)
    }

    fn children(&self, dir: &Path) -> Result<BTreeMap<String, FileType>, Errno> {
        use FileType::*;
        let mut items = BTreeMap::new();
        if dir.as_os_str().is_empty() {
            items.insert("objects".into(), Directory);
            items.insert("stage".into(), Directory);
        } else if dir == Path::new("stage") {
            for entry in fs::read_dir(&self.stage)? {
                let entry = entry?;
                if entry.file_type()?.is_file() {
                    items.insert(
                        entry.file_name().into_string().map_err(|_| Errno::EINVAL)?,
                        RegularFile,
                    );
                }
            }
        } else {
            let parts = dir.strip_prefix("objects").map_err(|_| Errno::ENOTDIR)?;
            let hub = self.hub.lock();
            if parts.as_os_str().is_empty() {
                for (owner, _) in hub.by_path.keys() {
                    items.insert(owner.clone(), Directory);
                }
            } else {
                let mut parts = parts.iter();
                let owner = parts.next().unwrap().to_str().ok_or(Errno::EINVAL)?;
                let mut prefix = parts.as_path().to_string_lossy().into_owned();
                if !prefix.is_empty() {
                    prefix.push('/')
                }
                for ((o, path), _) in hub.by_path.range((owner.to_owned(), prefix.clone())..) {
                    if o != owner || !path.starts_with(&prefix) {
                        break;
                    }
                    let tail = &path[prefix.len()..];
                    let (name, kind) = tail
                        .split_once('/')
                        .map_or((tail, RegularFile), |(name, _)| (name, Directory));
                    if !matches!(name, "" | "." | "..") && !name.contains('\0') {
                        items.entry(name.to_owned()).or_insert(kind);
                    }
                }
            }
        }
        Ok(items)
    }

    fn file<T>(&self, ino: INodeNo, op: impl FnOnce(&File) -> io::Result<T>) -> Result<T, Errno> {
        let nodes = self.nodes.lock();
        let file = nodes.get(ino)?.file.as_ref().ok_or(Errno::EISDIR)?;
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
    fn forget(&self, _: &Request, ino: INodeNo, _: u64) {
        let mut nodes = self.nodes.lock();
        if let Some(node) = nodes.live.get_mut(&ino) {
            node.forgotten = true;
            if node.opens == 0 {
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
        if !node.path.starts_with("stage") || mode.is_some() || uid.is_some() || gid.is_some() {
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
        let mut nodes = self.nodes.lock();
        let Some(node) = nodes.live.get_mut(&ino) else {
            return reply.error(Errno::ESTALE);
        };
        let backing = attempt!(
            reply,
            node.open(flags.0, self.direct, |f| reply.open_backing(f))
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
        let ino = nodes.insert(Path::new("stage").join(name), Some(file));
        let node = nodes.live.get_mut(&ino).unwrap();
        let attr = attempt!(reply, node.attr(ino));
        match node.open(flags, self.direct, |f| reply.open_backing(f)) {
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
                if node.forgotten {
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
        if self.direct {
            return reply.error(Errno::EIO);
        }
        let mut buf = vec![0; size as usize];
        let n = attempt!(reply, self.file(ino, |f| f.read_at(&mut buf, offset)));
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
        if self.direct {
            return reply.error(Errno::EIO);
        }
        let n = attempt!(reply, self.file(ino, |f| f.write_at(data, offset)));
        reply.written(n as u32)
    }
    fn fsync(&self, _: &Request, ino: INodeNo, _: FileHandle, datasync: bool, reply: ReplyEmpty) {
        attempt!(
            reply,
            self.file(ino, |f| if datasync {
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
        let path = attempt!(reply, self.staged(parent, name));
        attempt!(reply, fs::remove_file(path));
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
