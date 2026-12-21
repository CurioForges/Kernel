use super::{AtomicU64, MappingError, Uuid, size_of};
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
    OpenFileMappingW, PAGE_READWRITE, UnmapViewOfFile,
};

pub(super) struct Mapping {
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    _publisher_handle: Option<OwnedHandle>,
}

impl Mapping {
    pub(super) fn as_ptr(&self) -> *mut u8 {
        self.view.Value.cast()
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: This is the view returned by MapViewOfFile, owned by self.
        unsafe { UnmapViewOfFile(self.view) };
    }
}

fn name(session: Uuid) -> Vec<u16> {
    format!("atelier-tx-word-{}", session.simple())
        .encode_utf16()
        .chain([0])
        .collect()
}

pub(super) fn create() -> Result<(Uuid, Mapping), MappingError> {
    let session = Uuid::new_v4();
    let name = name(session);
    // SAFETY: The name is nul-terminated. INVALID_HANDLE_VALUE creates a
    // pagefile-backed section with the default security descriptor.
    let raw = unsafe {
        CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            std::ptr::null(),
            PAGE_READWRITE,
            0,
            size_of::<AtomicU64>() as u32,
            name.as_ptr(),
        )
    };
    let status = io::Error::last_os_error();
    if raw.is_null() {
        return Err(status.into());
    }
    // SAFETY: A successful creation returns a handle owned by this call.
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    if status.raw_os_error() == Some(ERROR_ALREADY_EXISTS as i32) {
        return Err(status.into());
    }
    let view = map(&handle, FILE_MAP_WRITE)?;
    Ok((
        session,
        Mapping {
            view,
            _publisher_handle: Some(handle),
        },
    ))
}

pub(super) fn open(session: Uuid) -> Result<Mapping, MappingError> {
    let name = name(session);
    // SAFETY: The name is nul-terminated.
    let raw = unsafe { OpenFileMappingW(FILE_MAP_READ, 0, name.as_ptr()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: A successful open returns a handle owned by this call.
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    let view = map(&handle, FILE_MAP_READ)?;
    // The view retains the pages. Keeping a handle would also keep the
    // name openable after the publisher exits.
    Ok(Mapping {
        view,
        _publisher_handle: None,
    })
}

fn map(handle: &OwnedHandle, access: u32) -> io::Result<MEMORY_MAPPED_VIEW_ADDRESS> {
    // SAFETY: The handle is live for the call. Windows keeps the view
    // accessible after the handle is closed.
    let view =
        unsafe { MapViewOfFile(handle.as_raw_handle(), access, 0, 0, size_of::<AtomicU64>()) };
    if view.Value.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(view)
}
