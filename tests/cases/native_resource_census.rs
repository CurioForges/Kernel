#[cfg(target_os = "linux")]
pub fn native_open_resources() -> usize {
    std::fs::read_dir("/proc/self/fd")
        .unwrap()
        .map(Result::unwrap)
        .count()
}

#[cfg(windows)]
pub fn native_open_resources() -> usize {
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

// PROC_PIDLISTFDS returns bytes, not the number of descriptors. A full buffer
// may be truncated; grow until the complete snapshot fits.
#[cfg(target_os = "macos")]
pub fn native_open_resources() -> usize {
    use std::mem::{MaybeUninit, size_of};
    let mut capacity = 128;
    loop {
        let mut rows = Vec::<MaybeUninit<libc::proc_fdinfo>>::with_capacity(capacity);
        let bytes = capacity * size_of::<libc::proc_fdinfo>();
        let used = unsafe {
            libc::proc_pidinfo(
                std::process::id() as libc::c_int,
                libc::PROC_PIDLISTFDS,
                0,
                rows.as_mut_ptr().cast(),
                bytes.try_into().unwrap(),
            )
        };
        assert!(
            used > 0,
            "proc_pidinfo failed: {}",
            std::io::Error::last_os_error()
        );
        let used = used as usize;
        assert!(used <= bytes && used % size_of::<libc::proc_fdinfo>() == 0);
        if used < bytes {
            return used / size_of::<libc::proc_fdinfo>();
        }
        capacity *= 2;
    }
}
