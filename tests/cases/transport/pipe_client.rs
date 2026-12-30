//! 诊断：Python 能否用 `open()` 直接连接内核的命名管道端点。
//!
//! 这是 Windows 独有语义——命名管道可以用文件 API 打开；Unix domain socket
//! 只能 `socket.connect()`，`open()` 必然失败，所以在非 Windows 上不编译此测试。

#[cfg(windows)]
use atelier_kernel::edge::endpoint;

#[cfg(windows)]
#[test]
fn python_opens_named_pipe() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::process::{Child, Command, Stdio};
    use std::time::Instant;

    struct Client(Child);
    impl Drop for Client {
        fn drop(&mut self) {
            if !matches!(self.0.try_wait(), Ok(Some(_))) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
    }

    let started = Instant::now();
    let path = endpoint::endpoint_path("pytest", &uuid::Uuid::new_v4().simple().to_string());
    let mut listener = endpoint::bind(&path).unwrap();

    // Windows permits a client to open the bound pipe before ConnectNamedPipe.
    // Keep the client connected until the server reads its bytes and replies;
    // merely spawning an accept thread does not establish that ordering.
    let script = format!(
        r#"with open(r'{path}', 'r+b', buffering=0) as f:
    if f.write(b'hello\n') != 6:
        raise RuntimeError('short pipe write')
    f.flush()
    print('written', flush=True)
    if f.read(1) != b'K':
        raise RuntimeError('missing pipe acknowledgement')
"#
    );
    let mut child = Client(
        Command::new("python")
            .args(["-c", &script])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );

    // The readiness marker is emitted only after the actual pipe write. If
    // Python fails to open or write, stdout closes instead of blocking accept.
    let mut ready = String::new();
    BufReader::new(child.0.stdout.take().unwrap())
        .read_line(&mut ready)
        .expect("read Python pipe readiness");
    assert_eq!(ready.trim(), "written", "Python did not write the pipe");

    let mut stream = listener.accept().expect("kernel accept failed");
    let mut buf = [0u8; 6];
    stream.read_exact(&mut buf).unwrap();
    assert_eq!(&buf, b"hello\n");
    stream.write_all(b"K").unwrap();
    stream.flush().unwrap();

    // Keep both pipe handles alive through the real acknowledgement. The
    // Python client exits successfully only if it received that reply.
    let status = child.0.wait().unwrap();
    assert!(status.success(), "Python client failed: {status}");
    drop(stream);
    eprintln!("python_opens_named_pipe elapsed: {:?}", started.elapsed());
}
