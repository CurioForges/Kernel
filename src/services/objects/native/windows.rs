use super::*;
use std::fs::File;
use std::os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle};
use windows_sys::Win32::Storage::FileSystem::*;

pub(super) fn expire(path: &Path, cutoff: std::time::SystemTime) -> io::Result<()> {
    let file = match File::options()
        .access_mode(DELETE | FILE_READ_ATTRIBUTES)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if matches!(e.raw_os_error(), Some(32 | 2)) => return Ok(()),
        Err(e) => return Err(e),
    };
    let meta = file.metadata()?;
    if meta.is_file() && super::tmp::last_use(&meta)? <= cutoff {
        let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
        // Mark this specific exclusively opened file for deletion on close.
        let ok = unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileDispositionInfo,
                std::ptr::from_ref(&disposition).cast(),
                size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

// FILE_RENAME_FLAG_REPLACE_IF_EXISTS | FILE_RENAME_FLAG_POSIX_SEMANTICS.
// The destination may still be open by readers of the previous version.
pub(super) fn replace(stage: &Path, target: &Path) -> io::Result<()> {
    let file = File::options().access_mode(DELETE).open(stage)?;
    let name: Vec<u16> = std::path::absolute(target)?
        .as_os_str()
        .encode_wide()
        .collect();
    let bytes = name.len() * 2;
    let len = size_of::<FILE_RENAME_INFO>() + bytes;
    let mut storage = vec![0usize; len.div_ceil(size_of::<usize>())];
    let info = storage.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // SAFETY: the zeroed buffer is pointer-aligned, includes space for the
    // entire UTF-16 name and lives through this synchronous Windows call.
    let ok = unsafe {
        (*info).Anonymous.Flags = 3;
        (*info).FileNameLength = bytes as u32;
        std::ptr::copy_nonoverlapping(
            name.as_ptr(),
            std::ptr::addr_of_mut!((*info).FileName).cast(),
            name.len(),
        );
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileRenameInfoEx,
            info.cast(),
            len as u32,
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
