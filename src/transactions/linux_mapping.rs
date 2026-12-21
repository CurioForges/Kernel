use super::{AtomicU64, MappingError, Uuid, size_of};
use rustix::fs::{MemfdFlags, ftruncate, memfd_create};
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};

const SIZE: usize = size_of::<AtomicU64>();

pub(super) struct Mapping {
    address: *mut u8,
    publisher_fd: Option<OwnedFd>,
}

impl Mapping {
    pub(super) fn as_ptr(&self) -> *mut u8 {
        self.address
    }

    pub(super) fn descriptor(&self) -> Option<BorrowedFd<'_>> {
        self.publisher_fd.as_ref().map(AsFd::as_fd)
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: This is the view created by map() and owned by self.
        unsafe { libc::munmap(self.address.cast(), SIZE) };
    }
}

pub(super) fn create() -> Result<(Uuid, Mapping), MappingError> {
    let session = Uuid::new_v4();
    let fd = memfd_create(
        format!("atelier-tx-{}", session.simple()).as_str(),
        MemfdFlags::CLOEXEC,
    )
    .map_err(io::Error::from)?;
    ftruncate(&fd, SIZE as u64).map_err(io::Error::from)?;
    let address = map(&fd, libc::PROT_READ | libc::PROT_WRITE)?;
    Ok((
        session,
        Mapping {
            address,
            publisher_fd: Some(fd),
        },
    ))
}

pub(super) fn open(fd: OwnedFd) -> Result<Mapping, MappingError> {
    let address = map(&fd, libc::PROT_READ)?;
    // The view retains the anonymous object. Only the publisher retains a
    // descriptor to hand out to later participants.
    Ok(Mapping {
        address,
        publisher_fd: None,
    })
}

fn map(fd: &OwnedFd, protection: libc::c_int) -> io::Result<*mut u8> {
    // SAFETY: The publisher sizes the memfd before sharing it and never
    // resizes it. Both sides map the same fixed range at offset zero.
    let address = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            SIZE,
            protection,
            libc::MAP_SHARED,
            fd.as_raw_fd(),
            0,
        )
    };
    if address == libc::MAP_FAILED {
        return Err(io::Error::last_os_error());
    }
    Ok(address.cast())
}
