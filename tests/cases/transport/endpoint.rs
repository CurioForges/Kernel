//! 端点传输往返：内核侧 `bind → accept → into_split` 与客户端能否双向通信。
//!
//! `EndpointReader` / `EndpointWriter` 的契约是**轮询式**的：`read` 无数据时返回
//! `WouldBlock`（由 supervisor 的 `pump_lines` 轮询 `stop`），并非阻塞语义，所以
//! 这里用带截止时间的轮询读，而不是直接 `read_exact`。
//!
//! 客户端打开方式按平台分流：Windows 命名管道支持文件 API；Unix domain socket
//! 是套接字文件，必须 `connect()`。

use atelier_kernel::edge::endpoint;
use std::io::{Read, Write};
use std::time::{Duration, Instant};

fn read_exact_polling(reader: &mut impl Read, len: usize) -> Vec<u8> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut buf = vec![0u8; len];
    let mut filled = 0;
    while filled < len {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => panic!("endpoint closed after {filled} of {len} bytes"),
            Ok(n) => filled += n,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(Instant::now() < deadline, "endpoint read timed out");
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => panic!("endpoint read failed: {error}"),
        }
    }
    buf
}

#[test]
fn endpoint_round_trip() {
    let path = endpoint::endpoint_path("test", &uuid::Uuid::new_v4().simple().to_string());
    let mut listener = endpoint::bind(&path).unwrap();

    let client_path = path.clone();
    let client = std::thread::spawn(move || {
        #[cfg(windows)]
        let mut stream = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&client_path)
            .unwrap();
        #[cfg(unix)]
        let mut stream = std::os::unix::net::UnixStream::connect(&client_path).unwrap();
        stream.write_all(b"hello\n").unwrap();
        stream.flush().unwrap();
        let mut reply = [0u8; 6];
        stream.read_exact(&mut reply).unwrap();
        reply
    });

    let stream = listener.accept().unwrap();
    let (mut reader, mut writer) = stream.into_split();

    let request = read_exact_polling(&mut reader, 6);
    writer.write_all(b"world\n").unwrap();
    writer.flush().unwrap();

    let reply = client.join().unwrap();
    assert_eq!(&request, b"hello\n");
    assert_eq!(&reply, b"world\n");
}


#[test]
fn endpoint_distinguishes_peer_close_from_an_empty_live_connection() {
    let path = endpoint::endpoint_path("peer-close", &uuid::Uuid::new_v4().simple().to_string());
    for close_peer in [true, false] {
        let mut listener = endpoint::bind(&path).unwrap();
        #[cfg(windows)]
        let mut peer = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        #[cfg(unix)]
        let mut peer = std::os::unix::net::UnixStream::connect(&path).unwrap();
        let (mut reader, mut writer) = listener.accept().unwrap().into_split();
        #[cfg(unix)]
        reader.set_nonblocking(true).unwrap();

        let mut byte = [0u8; 1];
        assert_eq!(reader.read(&mut byte).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
        peer.write_all(b"a").unwrap();
        assert_eq!(read_exact_polling(&mut reader, 1), b"a");
        writer.write_all(b"b").unwrap();
        peer.read_exact(&mut byte).unwrap();
        assert_eq!(&byte, b"b");

        if close_peer {
            drop(peer);
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                match reader.read(&mut byte) {
                    Ok(0) => break,
                    Err(error) if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted)
                        && Instant::now() < deadline =>
                    {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    other => panic!("expected EOF after ordinary peer close, got {other:?}"),
                }
            }
            let error = writer.write_all(b"c").unwrap_err();
            #[cfg(windows)]
            assert!(
                matches!(error.raw_os_error(), Some(109 | 232)),
                "unexpected named-pipe write error: {error:?}"
            );
            #[cfg(unix)]
            assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
            println!("closed peer produces EOF and write failure: {error:?}");
        }
    }
}

#[cfg(target_os = "linux")]
fn native_open_resources() -> usize {
    std::fs::read_dir("/proc/self/fd")
        .unwrap()
        .map(Result::unwrap)
        .count()
}

#[cfg(windows)]
fn native_open_resources() -> usize {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};
    let mut count = 0;
    assert_ne!(
        unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut count) },
        0,
        "{}",
        std::io::Error::last_os_error()
    );
    count as usize
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn split_endpoint_releases_native_resources() {
    const CHILD: &str = "ATELIER_TEST_ENDPOINT_RESOURCE_CHILD";
    let Some(witness) = std::env::var_os(CHILD) else {
        // Keep unrelated test and application threads out of the OS census.
        let scratch = tempfile::tempdir().unwrap();
        let witness = scratch.path().join("census-complete");
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "endpoint::split_endpoint_releases_native_resources",
                "--nocapture",
            ])
            .env(CHILD, &witness)
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("native endpoint resource census timed out");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(status.success(), "resource census subprocess: {status}");
        assert_eq!(std::fs::read_to_string(witness).unwrap(), "32");
        return;
    };

    let baseline = native_open_resources();
    for lane in 0..32u8 {
        let path = endpoint::endpoint_path("resource", &uuid::Uuid::new_v4().simple().to_string());
        let mut listener = endpoint::bind(&path).unwrap();
        #[cfg(windows)]
        let mut client = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        #[cfg(target_os = "linux")]
        let mut client = std::os::unix::net::UnixStream::connect(&path).unwrap();

        let (mut reader, mut writer) = listener.accept().unwrap().into_split();
        assert!(
            native_open_resources() > baseline,
            "active endpoints invisible to census"
        );
        client.write_all(&[lane]).unwrap();
        assert_eq!(read_exact_polling(&mut reader, 1), [lane]);

        drop(listener);
        drop(reader);
        writer.write_all(&[!lane]).unwrap();
        let mut response = [0];
        client.read_exact(&mut response).unwrap();
        assert_eq!(
            response,
            [!lane],
            "dropping the reader closed the remaining writer"
        );

        drop(writer);
        drop(client);
        #[cfg(target_os = "linux")]
        assert!(
            !std::path::Path::new(&path).exists(),
            "socket pathname leaked"
        );
        assert_eq!(
            native_open_resources(),
            baseline,
            "resources leaked in round {lane}"
        );
    }
    std::fs::write(witness, "32").unwrap();
    println!("32 endpoint lifetimes returned to native baseline {baseline}");
}

#[cfg(target_os = "linux")]
#[test]
fn endpoint_bind_reports_descriptor_exhaustion_and_recovers() {
    use std::os::unix::net::UnixStream;
    use std::process::Command;

    const CHILD: &str = "ATELIER_TEST_ENDPOINT_FD_LIMIT_CHILD";
    let Some(root) = std::env::var_os(CHILD) else {
        let scratch = tempfile::tempdir().unwrap();
        let mut worker = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "endpoint::endpoint_bind_reports_descriptor_exhaustion_and_recovers",
                "--nocapture",
            ])
            .env(CHILD, scratch.path())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(status) = worker.try_wait().unwrap() {
                assert!(status.success(), "isolated descriptor limit worker: {status}");
                break;
            }
            if Instant::now() >= deadline {
                let _ = worker.kill();
                let _ = worker.wait();
                panic!("isolated descriptor limit worker timed out");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(std::fs::read(scratch.path().join("result")).unwrap(), b"EMFILE/recovered");
        return;
    };

    let root = std::path::PathBuf::from(root);
    let socket = root.join("isolated.sock");
    let socket_name = socket.to_str().unwrap();
    // Change only this dedicated process's soft limit. Never change the host
    // limit or open unbounded descriptors on a shared runner.
    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) }, 0);
    limit.rlim_cur = limit.rlim_cur.min(32);
    let baseline = native_open_resources();
    assert!(baseline + 3 < limit.rlim_cur as usize, "fixture has no descriptor headroom");
    assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) }, 0);

    drop(endpoint::bind(socket_name).unwrap());
    assert!(!socket.exists());

    let mut occupied = Vec::new();
    for _ in 0..=limit.rlim_cur {
        match std::fs::File::open("/dev/null") {
            Ok(file) => occupied.push(file),
            Err(error) => {
                assert_eq!(error.raw_os_error(), Some(libc::EMFILE));
                break;
            }
        }
    }
    assert!(!occupied.is_empty() && occupied.len() < limit.rlim_cur as usize);
    let refused = match endpoint::bind(socket_name) {
        Ok(_) => panic!("bind succeeded after real process descriptor exhaustion"),
        Err(error) => error,
    };
    assert_eq!(refused.raw_os_error(), Some(libc::EMFILE));

    drop(occupied);
    assert!(!socket.exists(), "refused bind left a socket behind");
    {
        let mut listener = endpoint::bind(socket_name).unwrap();
        let mut client = UnixStream::connect(&socket).unwrap();
        let (mut reader, mut writer) = listener.accept().unwrap().into_split();
        client.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        client.write_all(b"ping").unwrap();
        assert_eq!(read_exact_polling(&mut reader, 4), b"ping");
        writer.write_all(b"pong").unwrap();
        let mut observed = [0; 4];
        client.read_exact(&mut observed).unwrap();
        assert_eq!(&observed, b"pong");
    }
    assert!(!socket.exists());
    assert_eq!(native_open_resources(), baseline);
    std::fs::write(root.join("result"), b"EMFILE/recovered").unwrap();
    println!("native descriptor limit {}: bind EMFILE, same path recovered", limit.rlim_cur);
}

#[cfg(unix)]
fn native_endpoint_limit() -> usize {
    // A pathname must fit the platform's sun_path including its terminating NUL.
    std::mem::size_of::<libc::sockaddr_un>() - std::mem::offset_of!(libc::sockaddr_un, sun_path) - 1
}

#[cfg(windows)]
fn native_endpoint_limit() -> usize {
    // CreateNamedPipeW's documented full name length. Use ASCII so UTF-16
    // units and character count agree.
    256
}

#[cfg(unix)]
fn native_bind_error(path: &str) -> Option<(std::io::ErrorKind, Option<i32>)> {
    match std::os::unix::net::UnixListener::bind(path) {
        Ok(listener) => {
            drop(listener);
            std::fs::remove_file(path).unwrap();
            None
        }
        Err(error) => Some((error.kind(), error.raw_os_error())),
    }
}

#[cfg(windows)]
fn native_bind_error(path: &str) -> Option<(std::io::ErrorKind, Option<i32>)> {
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateNamedPipeW(
            name: *const u16,
            open_mode: u32,
            pipe_mode: u32,
            max_instances: u32,
            output_size: u32,
            input_size: u32,
            default_timeout_ms: u32,
            security: *const std::ffi::c_void,
        ) -> HANDLE;
    }
    const PIPE_ACCESS_DUPLEX: u32 = 3;
    const PIPE_TYPE_BYTE: u32 = 0;
    let name: Vec<u16> = path.encode_utf16().chain([0]).collect();
    let handle = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE,
            1,
            4096,
            4096,
            0,
            std::ptr::null(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        let error = std::io::Error::last_os_error();
        Some((error.kind(), error.raw_os_error()))
    } else {
        assert_ne!(unsafe { CloseHandle(handle) }, 0);
        None
    }
}

#[test]
fn endpoint_address_length_matches_native_bind() {
    #[cfg(unix)]
    let scratch = tempfile::Builder::new()
        .prefix("atl-addr-")
        .tempdir_in("/tmp")
        .unwrap();
    #[cfg(unix)]
    let base = format!("{}/", scratch.path().to_str().unwrap());
    #[cfg(windows)]
    let base = format!(r"\\.\pipe\atl-addr-{}-", uuid::Uuid::new_v4().simple());

    let limit = native_endpoint_limit();
    for len in [limit - 1, limit, limit + 1] {
        let path = format!("{base}{}", "a".repeat(len - base.len()));
        assert_eq!(path.len(), len);
        // The direct native listener is closed before the application listener
        // binds the identical address, so an allocator collision cannot pass.
        let native_error = native_bind_error(&path);
        let bound = endpoint::bind(&path);
        println!("address length {len}: direct native bind {native_error:?}");
        match (native_error, bound) {
            (Some(expected), Err(error)) => {
                assert_eq!((error.kind(), error.raw_os_error()), expected)
            }
            (None, Ok(mut listener)) => {
                #[cfg(windows)]
                let mut client = std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&path)
                    .unwrap();
                #[cfg(unix)]
                let mut client = std::os::unix::net::UnixStream::connect(&path).unwrap();
                let (mut reader, mut writer) = listener.accept().unwrap().into_split();
                client.write_all(b"length\n").unwrap();
                assert_eq!(read_exact_polling(&mut reader, 7), b"length\n");
                writer.write_all(b"ok\n").unwrap();
                let mut reply = [0; 3];
                client.read_exact(&mut reply).unwrap();
                assert_eq!(&reply, b"ok\n");
                drop(listener);
                #[cfg(unix)]
                assert!(!std::path::Path::new(&path).exists());
            }
            (native, _) => {
                panic!("kernel endpoint disagrees with native bind for {len} bytes: {native:?}")
            }
        }
        if len == limit - 1 {
            assert!(
                native_error.is_none(),
                "the below-limit positive control must bind"
            );
        }
        #[cfg(unix)]
        assert_eq!(native_error.is_none(), len <= limit);
    }
}

#[test]
fn endpoint_is_connectable_after_bind_before_accept() {
    #[cfg(unix)]
    fn open(path: &str) -> std::io::Result<impl Read + Write> {
        let socket = std::os::unix::net::UnixStream::connect(path)?;
        socket.set_read_timeout(Some(Duration::from_secs(5)))?;
        Ok(socket)
    }
    #[cfg(windows)]
    fn open(path: &str) -> std::io::Result<impl Read + Write> {
        std::fs::OpenOptions::new().read(true).write(true).open(path)
    }

    let path = endpoint::endpoint_path("ready", &uuid::Uuid::new_v4().simple().to_string());
    // Two lifetimes at the same address also verify readiness when rebinding.
    for marker in [b'A', b'B'] {
        assert!(open(&path).is_err(), "connected before a listener existed");
        let mut listener = endpoint::bind(&path).expect("bind native listener");
        // No accept thread exists yet; success is evidence of listening, not a retry.
        let mut client = open(&path).expect("bind must publish a connectable listener");
        client.write_all(&[marker]).unwrap();
        let (mut reader, mut writer) = listener.accept().unwrap().into_split();
        #[cfg(unix)]
        reader.set_nonblocking(true).unwrap();
        assert_eq!(read_exact_polling(&mut reader, 1), [marker]);
        writer.write_all(&[marker + 1]).unwrap();
        let mut reply = [0];
        client.read_exact(&mut reply).unwrap();
        assert_eq!(reply, [marker + 1]);
    }
}
