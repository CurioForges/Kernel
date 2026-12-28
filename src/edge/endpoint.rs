//! 命名端点传输：Windows 命名管道 / Unix domain socket。
//!
//! 内核是服务端：创建端点 → spawn 域 → accept → 拆成读/写两半供两个线程使用。
//! 字节流的分帧由 wire 处理。

use std::io;

/// 由域 ID 与随机后缀生成端点路径。
///
/// Unix 的 `sun_path` 上限很小（macOS 约 104 字节），而 macOS 默认 temp 目录
/// （`/var/folders/...`）本身就很长，所以 socket 固定放 `/tmp` 且名字保持紧凑。
pub fn endpoint_path(domain: &str, nonce: &str) -> String {
    let safe: String = domain
        .chars()
        .take(12)
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    #[cfg(windows)]
    {
        format!(r"\\.\pipe\atelier-{safe}-{nonce}")
    }
    #[cfg(unix)]
    {
        format!("/tmp/atl-{safe}-{nonce}.sock")
    }
}

/// 绑定一个端点，等待域连接。
pub fn bind(path: &str) -> io::Result<EndpointListener> {
    imp::bind(path)
}

pub use imp::{EndpointListener, EndpointReader, EndpointStream, EndpointWriter};
#[cfg(windows)]
pub(crate) use imp::server_process_id;
pub(crate) use imp::{bind_local, connect};
pub(crate) use imp::{ControlListener, ControlStream};

const CONTROL_IO_WAIT: std::time::Duration = std::time::Duration::from_millis(50);

#[cfg(unix)]
mod imp {
    use std::io;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};

    pub struct EndpointListener {
        listener: UnixListener,
        path: String,
    }

    // 命名管道由内核对象自动回收；Unix socket 是真实文件，必须显式 unlink。
    impl Drop for EndpointListener {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    pub struct EndpointStream(UnixStream);

    pub struct EndpointReader(UnixStream);

    pub struct EndpointWriter(UnixStream);

    impl AsRawFd for EndpointReader {
        fn as_raw_fd(&self) -> std::os::fd::RawFd { self.0.as_raw_fd() }
    }
    impl AsRawFd for EndpointWriter {
        fn as_raw_fd(&self) -> std::os::fd::RawFd { self.0.as_raw_fd() }
    }

    pub fn bind(path: &str) -> io::Result<EndpointListener> {
        let _ = std::fs::remove_file(path);
        let listener = UnixListener::bind(path)?;
        // 身份由"哪条端点"决定（宪法 M2），所以端点本身必须只有创建者可连：
        // /tmp 下的 socket 若沿用默认 umask，本机其他用户就能连上进行身份冒充。
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        Ok(EndpointListener { listener, path: path.to_string() })
    }

    pub fn bind_local(path: &str) -> io::Result<EndpointListener> {
        bind(path)
    }

    pub fn connect(path: &str) -> io::Result<UnixStream> {
        UnixStream::connect(path)
    }

    impl EndpointListener {
        /// Unix 上 accept 必须可轮询：域在连接前退出时，阻塞 accept 会卡死终止流程。
        pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
            self.listener.set_nonblocking(nonblocking)
        }
        pub fn accept(&mut self) -> io::Result<EndpointStream> {
            Ok(EndpointStream(self.listener.accept()?.0))
        }
    }

    impl EndpointStream {
        pub(crate) fn flush_response(&mut self) -> io::Result<()> {
            io::Write::flush(self)
        }

        pub fn into_split(self) -> (EndpointReader, EndpointWriter) {
            let writer = self.0.try_clone().expect("clone unix stream");
            (EndpointReader(self.0), EndpointWriter(writer))
        }

        pub(crate) fn invocation_reader(&self) -> io::Result<EndpointReader> {
            let input = self.0.try_clone()?;
            input.set_read_timeout(Some(std::time::Duration::from_millis(50)))?;
            Ok(EndpointReader(input))
        }
    }

    impl io::Read for EndpointStream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read(buf)
        }
    }

    impl io::Write for EndpointStream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.write(buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.0.flush()
        }
    }

    impl io::Read for EndpointReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read(buf)
        }
    }

    impl EndpointReader {
        pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
            self.0.set_nonblocking(nonblocking)
        }
    }

    impl EndpointWriter {
        pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
            self.0.set_nonblocking(nonblocking)
        }
    }

    impl io::Write for EndpointWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.write(buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.0.flush()
        }
    }

    pub(crate) struct ControlListener(EndpointListener);
    pub(crate) struct ControlStream(UnixStream);

    impl ControlListener {
        pub(crate) fn bind(path: &str) -> io::Result<Self> {
            let listener = bind(path)?;
            listener.set_nonblocking(true)?;
            Ok(Self(listener))
        }

        pub(crate) fn accept(&mut self, stopping: &dyn Fn() -> bool) -> io::Result<ControlStream> {
            let listener = &mut self.0;
            let mut ready = libc::pollfd {
                fd: listener.listener.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            while !stopping() {
                match listener.accept() {
                    Ok(EndpointStream(stream)) => {
                        stream.set_nonblocking(false)?;
                        stream.set_read_timeout(Some(super::CONTROL_IO_WAIT))?;
                        stream.set_write_timeout(Some(super::CONTROL_IO_WAIT))?;
                        return Ok(ControlStream(stream));
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        let result = unsafe {
                            libc::poll(&mut ready, 1, super::CONTROL_IO_WAIT.as_millis() as i32)
                        };
                        if result < 0 {
                            let error = io::Error::last_os_error();
                            if error.kind() != io::ErrorKind::Interrupted {
                                return Err(error);
                            }
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(e) => return Err(e),
                }
            }
            Err(io::ErrorKind::ConnectionAborted.into())
        }
    }

    impl ControlStream {
        pub(crate) fn read(
            &mut self,
            buf: &mut [u8],
            stopping: &dyn Fn() -> bool,
        ) -> io::Result<usize> {
            retry_socket_io(stopping, || io::Read::read(&mut self.0, buf))
        }

        pub(crate) fn write(
            &mut self,
            buf: &[u8],
            stopping: &dyn Fn() -> bool,
        ) -> io::Result<usize> {
            retry_socket_io(stopping, || io::Write::write(&mut self.0, buf))
        }
    }

    fn retry_socket_io(
        stopping: &dyn Fn() -> bool,
        mut io: impl FnMut() -> io::Result<usize>,
    ) -> io::Result<usize> {
        while !stopping() {
            match io() {
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) => {}
                result => return result,
            }
        }
        Err(io::ErrorKind::ConnectionAborted.into())
    }
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::fs::{File, OpenOptions};
    use std::io::{self, Read, Write};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::{
        Foundation::{ERROR_IO_PENDING, WAIT_TIMEOUT},
        Storage::FileSystem::FILE_FLAG_OVERLAPPED,
        System::{
            IO::{CancelIoEx, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED},
            Threading::CreateEventW,
        },
    };

    const PIPE_ACCESS_DUPLEX: u32 = 0x0000_0003;
    const PIPE_TYPE_BYTE: u32 = 0x0000_0000;
    const PIPE_READMODE_BYTE: u32 = 0x0000_0000;
    const PIPE_WAIT: u32 = 0x0000_0000;
    const PIPE_REJECT_REMOTE_CLIENTS: u32 = 0x0000_0008;
    const PIPE_UNLIMITED_INSTANCES: u32 = 255;
    const ERROR_PIPE_BUSY: i32 = 231;
    const ERROR_PIPE_CONNECTED: u32 = 535;
    const BUFFER_SIZE: u32 = 65_536;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateNamedPipeW(
            name: *const u16,
            open_mode: u32,
            pipe_mode: u32,
            max_instances: u32,
            out_buffer: u32,
            in_buffer: u32,
            default_timeout: u32,
            security: *const c_void,
        ) -> *mut c_void;
        fn ConnectNamedPipe(handle: *mut c_void, overlapped: *mut c_void) -> i32;
        fn GetNamedPipeServerProcessId(handle: *mut c_void, pid: *mut u32) -> i32;
        fn WaitNamedPipeW(name: *const u16, timeout: u32) -> i32;
        fn FlushFileBuffers(handle: *mut c_void) -> i32;
        fn ReadFile(handle: *mut c_void, buf: *mut u8, len: u32, read: *mut u32, overlapped: *mut c_void) -> i32;
        fn WriteFile(handle: *mut c_void, buf: *const u8, len: u32, written: *mut u32, overlapped: *mut c_void) -> i32;
        fn PeekNamedPipe(
            handle: *mut c_void,
            buffer: *mut c_void,
            size: u32,
            read: *mut u32,
            avail: *mut u32,
            left: *mut u32,
        ) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
        fn GetLastError() -> u32;
    }

    pub struct EndpointListener {
        handle: *mut c_void,
    }

    // accept 在独立线程里进行，句柄本身由内核独占。
    unsafe impl Send for EndpointListener {}

    pub struct EndpointStream {
        shared: Arc<SharedHandle>,
    }

    pub struct EndpointReader(Arc<SharedHandle>);

    pub struct EndpointWriter(Arc<SharedHandle>);

    struct SharedHandle(*mut c_void);

    unsafe impl Send for SharedHandle {}
    unsafe impl Sync for SharedHandle {}

    impl Drop for SharedHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    pub fn bind(path: &str) -> io::Result<EndpointListener> {
        bind_pipe(path, 0, PIPE_WAIT, 1)
    }

    pub fn bind_local(path: &str) -> io::Result<EndpointListener> {
        bind_pipe(path, 0, PIPE_REJECT_REMOTE_CLIENTS, PIPE_UNLIMITED_INSTANCES)
    }

    fn bind_pipe(path: &str, flags: u32, mode: u32, instances: u32) -> io::Result<EndpointListener> {
        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        let handle = unsafe {
            CreateNamedPipeW(
                wide.as_ptr(),
                PIPE_ACCESS_DUPLEX | flags,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | mode,
                instances,
                BUFFER_SIZE,
                BUFFER_SIZE,
                0,
                std::ptr::null(),
            )
        };
        if handle == (-1_isize) as *mut c_void {
            return Err(io::Error::last_os_error());
        }
        Ok(EndpointListener { handle })
    }

    pub(crate) struct ControlListener {
        path: String,
        pending: Option<ControlStream>,
    }

    pub(crate) struct ControlStream {
        pipe: EndpointListener,
        event: OwnedHandle,
    }

    impl ControlListener {
        pub(crate) fn bind(path: &str) -> io::Result<Self> {
            let mut listener = Self {
                path: path.into(),
                pending: None,
            };
            listener.replenish()?;
            Ok(listener)
        }

        fn replenish(&mut self) -> io::Result<()> {
            if self.pending.is_none() {
                let pipe = bind_pipe(&self.path, FILE_FLAG_OVERLAPPED, PIPE_WAIT, PIPE_UNLIMITED_INSTANCES)?;
                let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
                if event.is_null() {
                    return Err(io::Error::last_os_error());
                }
                self.pending = Some(ControlStream {
                    pipe,
                    event: unsafe { OwnedHandle::from_raw_handle(event) },
                });
            }
            Ok(())
        }

        pub(crate) fn accept(&mut self, stopping: &dyn Fn() -> bool) -> io::Result<ControlStream> {
            self.replenish()?;
            let mut stream = self.pending.take().expect("control listener replenished");
            let result = stream.perform(stopping, |handle, operation| unsafe {
                ConnectNamedPipe(handle, operation.cast())
            });
            if !stopping() {
                // Publish the next listener while this pipe handle still keeps the name alive.
                self.replenish()?;
            }
            match result {
                Ok(_) => Ok(stream),
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_CONNECTED as i32) => Ok(stream),
                Err(e) => Err(e),
            }
        }
    }

    impl ControlStream {
        pub(crate) fn read(
            &mut self,
            buf: &mut [u8],
            stopping: &dyn Fn() -> bool,
        ) -> io::Result<usize> {
            self.perform(stopping, |handle, operation| unsafe {
                ReadFile(
                    handle,
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    std::ptr::null_mut(),
                    operation.cast(),
                )
            })
        }

        pub(crate) fn write(
            &mut self,
            buf: &[u8],
            stopping: &dyn Fn() -> bool,
        ) -> io::Result<usize> {
            self.perform(stopping, |handle, operation| unsafe {
                WriteFile(
                    handle,
                    buf.as_ptr(),
                    buf.len() as u32,
                    std::ptr::null_mut(),
                    operation.cast(),
                )
            })
        }

        fn perform(
            &mut self,
            stopping: &dyn Fn() -> bool,
            start: impl FnOnce(*mut c_void, *mut OVERLAPPED) -> i32,
        ) -> io::Result<usize> {
            if stopping() {
                return Err(io::ErrorKind::ConnectionAborted.into());
            }
            let handle = self.pipe.handle;
            let mut operation = OVERLAPPED {
                hEvent: self.event.as_raw_handle(),
                ..Default::default()
            };
            let mut bytes = 0;
            if start(handle, &mut operation) != 0 {
                let ok = unsafe { GetOverlappedResult(handle, &operation, &mut bytes, 0) };
                return if ok != 0 {
                    Ok(bytes as usize)
                } else {
                    Err(io::Error::last_os_error())
                };
            }
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                return Err(error);
            }
            let wait_error = loop {
                if stopping() {
                    break io::ErrorKind::ConnectionAborted.into();
                }
                let ok = unsafe {
                    GetOverlappedResultEx(
                        handle,
                        &operation,
                        &mut bytes,
                        super::CONTROL_IO_WAIT.as_millis() as u32,
                        0,
                    )
                };
                if ok != 0 {
                    return Ok(bytes as usize);
                }
                let error = io::Error::last_os_error();
                if error.raw_os_error() != Some(WAIT_TIMEOUT as i32) {
                    break error;
                }
            };
            // Cancellation is asynchronous. Wait for completion before releasing the operation
            // or its I/O buffer, including when the operation completed just before cancellation.
            unsafe {
                CancelIoEx(handle, &operation);
                GetOverlappedResult(handle, &operation, &mut bytes, 1);
            }
            Err(wait_error)
        }
    }

    pub(crate) fn server_process_id(pipe: &File) -> io::Result<u32> {
        let mut pid = 0;
        if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(pid)
    }

    pub fn connect(path: &str) -> io::Result<File> {
        let mut options = OpenOptions::new();
        options.read(true).write(true);
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut wide = Vec::new();
        loop {
            match options.open(path) {
                Err(err) if err.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(err);
                    }
                    if wide.is_empty() {
                        wide.extend(path.encode_utf16().chain(Some(0)));
                    }
                    if unsafe { WaitNamedPipeW(wide.as_ptr(), remaining.as_millis().max(1) as u32) } == 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
                result => return result,
            }
        }
    }

    impl EndpointListener {
        pub fn accept(&mut self) -> io::Result<EndpointStream> {
            let connected = unsafe { ConnectNamedPipe(self.handle, std::ptr::null_mut()) };
            if connected == 0 {
                let code = unsafe { GetLastError() };
                if code != ERROR_PIPE_CONNECTED {
                    return Err(io::Error::from_raw_os_error(code as i32));
                }
            }
            let handle = self.handle;
            self.handle = std::ptr::null_mut();
            Ok(EndpointStream {
                shared: Arc::new(SharedHandle(handle)),
            })
        }
    }

    impl EndpointStream {
        pub(crate) fn flush_response(&mut self) -> io::Result<()> {
            if unsafe { FlushFileBuffers(self.shared.0) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        pub fn into_split(self) -> (EndpointReader, EndpointWriter) {
            (EndpointReader(self.shared.clone()), EndpointWriter(self.shared))
        }

        pub(crate) fn invocation_reader(&self) -> io::Result<EndpointReader> {
            Ok(EndpointReader(self.shared.clone()))
        }
    }

    impl Read for EndpointStream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            read_handle(self.shared.0, buf)
        }
    }

    impl Write for EndpointStream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            write_handle(self.shared.0, buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl EndpointReader {
        /// 是否有可读数据（等价于旧实现里的 PeekNamedPipe 轮询）。
        pub fn has_data(&self) -> io::Result<bool> {
            let mut avail = 0u32;
            let ok = unsafe {
                PeekNamedPipe(self.0.0, std::ptr::null_mut(), 0, std::ptr::null_mut(), &mut avail, std::ptr::null_mut())
            };
            if ok == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(avail > 0)
            }
        }
    }

    impl Read for EndpointReader {
        /// 与旧 `ipc_reader` 一致：无数据返回 `WouldBlock`，由上层轮询 `stop`。
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            let mut available = 0u32;
            let ok = unsafe {
                PeekNamedPipe(self.0.0, std::ptr::null_mut(), 0, std::ptr::null_mut(), &mut available, std::ptr::null_mut())
            };
            if ok == 0 {
                let error = io::Error::last_os_error();
                return if matches!(error.raw_os_error(), Some(109 | 232)) {
                    Ok(0)
                } else {
                    Err(error)
                };
            }
            if available == 0 {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            let count = buf.len().min(available as usize);
            read_handle(self.0.0, &mut buf[..count])
        }
    }

    impl Write for EndpointWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            write_handle(self.0.0, buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn read_handle(handle: *mut c_void, buf: &mut [u8]) -> io::Result<usize> {
        let mut read = 0u32;
        let ok = unsafe { ReadFile(handle, buf.as_mut_ptr(), buf.len() as u32, &mut read, std::ptr::null_mut()) };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(read as usize)
        }
    }

    fn write_handle(handle: *mut c_void, buf: &[u8]) -> io::Result<usize> {
        let mut written = 0u32;
        let ok = unsafe { WriteFile(handle, buf.as_ptr(), buf.len().min(u32::MAX as usize) as u32, &mut written, std::ptr::null_mut()) };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(written as usize)
        }
    }

    impl AsRawHandle for EndpointStream {
        fn as_raw_handle(&self) -> std::os::windows::io::RawHandle {
            self.shared.0 as std::os::windows::io::RawHandle
        }
    }

    impl Drop for EndpointListener {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe {
                    CloseHandle(self.handle);
                }
            }
        }
    }
}
