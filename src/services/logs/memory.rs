//! Estimates additional memory for the Logger. These snapshots do not reserve OS memory.

#[cfg(windows)]
pub(super) fn available() -> Option<usize> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: status is writable and dwLength is the required structure size.
    if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 {
        return None;
    }
    let bytes = status
        .ullAvailPhys
        .min(status.ullAvailPageFile)
        .min(status.ullAvailVirtual);
    Some(usize::try_from(bytes).unwrap_or(usize::MAX))
}

#[cfg(target_os = "linux")]
pub(super) fn available() -> Option<usize> {
    use std::fs;

    let mut bytes = proc_kib(&fs::read_to_string("/proc/meminfo").ok()?, "MemAvailable:")?;
    let mut address_limit = std::mem::MaybeUninit::<libc::rlimit>::uninit();
    // SAFETY: getrlimit writes the rlimit when it returns success.
    if unsafe { libc::getrlimit(libc::RLIMIT_AS, address_limit.as_mut_ptr()) } != 0 {
        return None;
    }
    let address_limit = unsafe { address_limit.assume_init() }.rlim_cur;
    if address_limit != libc::RLIM_INFINITY {
        let used = proc_kib(&fs::read_to_string("/proc/self/status").ok()?, "VmSize:")?;
        bytes = bytes.min((address_limit as usize).saturating_sub(used));
    }
    Some(cgroup_headroom(bytes))
}

#[cfg(target_os = "linux")]
fn proc_kib(contents: &str, key: &str) -> Option<usize> {
    let line = contents.lines().find_map(|line| line.strip_prefix(key))?;
    let mut fields = line.split_whitespace();
    let kib = fields.next()?.parse::<usize>().ok()?;
    (fields.next()? == "kB").then(|| kib.saturating_mul(1024))
}

#[cfg(target_os = "linux")]
fn cgroup_headroom(mut bytes: usize) -> usize {
    use std::{
        fs,
        path::{Component, Path},
    };

    let Ok(membership) = fs::read_to_string("/proc/self/cgroup") else {
        return bytes;
    };
    let Some(path) = membership
        .lines()
        .find_map(|line| line.strip_prefix("0::/"))
    else {
        return bytes;
    };
    let path = Path::new(path);
    if path
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
    {
        return bytes;
    }
    // The conventional unified cgroup mount exposes the leaf and ancestor hard limits.
    for group in path.ancestors() {
        let group = Path::new("/sys/fs/cgroup").join(group);
        let Ok(limit) = fs::read_to_string(group.join("memory.max")) else {
            continue;
        };
        let Ok(limit) = limit.trim().parse::<usize>() else {
            continue;
        };
        if let Some(used) = fs::read_to_string(group.join("memory.current"))
            .ok()
            .and_then(|used| used.trim().parse::<usize>().ok())
        {
            bytes = bytes.min(limit.saturating_sub(used));
        }
    }
    bytes
}

#[cfg(target_os = "macos")]
pub(super) fn available() -> Option<usize> {
    use libc::{HOST_VM_INFO64, HOST_VM_INFO64_COUNT, KERN_SUCCESS, mach_port_t, vm_statistics64};

    unsafe extern "C" {
        fn mach_port_deallocate(task: mach_port_t, name: mach_port_t) -> libc::kern_return_t;
    }

    let mut stats = std::mem::MaybeUninit::<vm_statistics64>::zeroed();
    let mut count = HOST_VM_INFO64_COUNT;
    // SAFETY: the aligned buffer holds HOST_VM_INFO64_COUNT words. Release the host send right.
    let result = unsafe {
        let host = libc::mach_host_self();
        let result =
            libc::host_statistics64(host, HOST_VM_INFO64, stats.as_mut_ptr().cast(), &mut count);
        mach_port_deallocate(libc::mach_task_self(), host);
        result
    };
    if result != KERN_SUCCESS || count == 0 {
        return None;
    }
    // SAFETY: sysconf has no pointer arguments. The successful call above populated free_count.
    let page_size = usize::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).ok()?;
    Some((unsafe { stats.assume_init() }.free_count as usize).saturating_mul(page_size))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub(super) fn available() -> Option<usize> {
    None
}

#[cfg(all(test, any(windows, target_os = "linux", target_os = "macos")))]
#[test]
fn native_logger_memory_probe_reports_headroom() {
    let bytes = available().expect("native memory headroom must be readable on this test host");
    eprintln!("Logger memory headroom sample: {bytes} bytes");
}
