//! Headless-host stop signal. Business domains remain supervised by the kernel.
#[cfg(unix)]
pub use unix::ShutdownEvent;
#[cfg(windows)]
pub use windows::ShutdownEvent;

#[cfg(windows)]
mod windows {
    use std::{io, ptr};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0},
        System::Threading::{CreateEventW, INFINITE, WaitForSingleObject},
    };

    pub struct ShutdownEvent(HANDLE);

    impl ShutdownEvent {
        pub fn new() -> io::Result<Self> {
            let name: Vec<u16> = format!("Local\\AtelierKernelShutdown-{}", std::process::id())
                .encode_utf16()
                .chain(Some(0))
                .collect();
            let handle = unsafe { CreateEventW(ptr::null(), 1, 0, name.as_ptr()) };
            if handle.is_null() {
                Err(io::Error::last_os_error())
            } else {
                Ok(Self(handle))
            }
        }

        pub fn wait(&self) -> io::Result<()> {
            if unsafe { WaitForSingleObject(self.0, INFINITE) } == WAIT_OBJECT_0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        }
    }

    impl Drop for ShutdownEvent {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

#[cfg(unix)]
mod unix {
    use std::io;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::Duration;

    static STOPPING: AtomicBool = AtomicBool::new(false);

    extern "C" fn request_shutdown(_: libc::c_int) {
        STOPPING.store(true, Ordering::Relaxed);
    }

    pub struct ShutdownEvent;

    impl ShutdownEvent {
        pub fn new() -> io::Result<Self> {
            // Only the control host installs this handler. It communicates with
            // the host thread through a lock-free flag.
            let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
            action.sa_sigaction = request_shutdown as *const () as libc::sighandler_t;
            action.sa_flags = libc::SA_RESTART;
            unsafe {
                libc::sigemptyset(&mut action.sa_mask);
                for signal in [libc::SIGINT, libc::SIGTERM] {
                    if libc::sigaction(signal, &action, std::ptr::null_mut()) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
            }
            Ok(Self)
        }

        pub fn wait(&self) -> io::Result<()> {
            while !STOPPING.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(50));
            }
            Ok(())
        }
    }
}
