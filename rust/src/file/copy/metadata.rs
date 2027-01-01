//! Only explicitly selected attributes cross the staging boundary. Never copy
//! arbitrary xattrs (in particular executable capability or quarantine flags).
#[cfg(not(unix))]
use super::Path;
use super::{CopyOptions, File, fs, io};

impl CopyOptions {
    pub(super) fn copies_security(self) -> bool {
        self.preserve_acl || self.preserve_owner
    }

    pub(super) fn restore(
        self,
        source: &File,
        meta: &fs::Metadata,
        target: &File,
    ) -> io::Result<()> {
        if self.preserve_times {
            target.set_times(
                fs::FileTimes::new()
                    .set_accessed(meta.accessed()?)
                    .set_modified(meta.modified()?),
            )?;
        }
        if self.copies_security() {
            security(source, meta, target, self)?;
        }
        Ok(())
    }
}

#[cfg(unix)]
fn security(
    source: &File,
    meta: &fs::Metadata,
    target: &File,
    options: CopyOptions,
) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt, fchown};
    if options.preserve_acl {
        acl(source, target, meta.is_dir())?;
    }
    if options.preserve_owner {
        let current = target.metadata()?;
        let uid = (current.uid() != meta.uid()).then_some(meta.uid());
        let gid = (current.gid() != meta.gid()).then_some(meta.gid());
        if uid.is_some() || gid.is_some() {
            fchown(target, uid, gid)?;
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn acl(source: &File, target: &File, _: bool) -> io::Result<()> {
    use std::ffi::{c_int, c_void};
    use std::os::fd::AsRawFd;

    // Darwin <sys/acl.h>. fcopyfile can retain inherited permissions on
    // the destination. Replace its ACL even when the source has no entries.
    unsafe extern "C" {
        fn acl_get_fd(fd: c_int) -> *mut c_void;
        fn acl_init(count: c_int) -> *mut c_void;
        fn acl_set_fd(fd: c_int, acl: *mut c_void) -> c_int;
        fn acl_free(acl: *mut c_void) -> c_int;
    }
    // SAFETY: the descriptor stays open. Darwin reports an absent ACL on
    // the open descriptor as an absent FILESEC_ACL property (ENOENT).
    let mut list = unsafe { acl_get_fd(source.as_raw_fd()) };
    if list.is_null() {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::ENOENT) {
            return Err(error);
        }
        // SAFETY: zero is a valid entry count for an empty access list.
        list = unsafe { acl_init(0) };
        if list.is_null() {
            return Err(io::Error::last_os_error());
        }
    }
    // SAFETY: both functions above return an owned ACL. The setter borrows
    // it for this call and the target descriptor remains open.
    let result = unsafe { acl_set_fd(target.as_raw_fd(), list) };
    let error = (result != 0).then(io::Error::last_os_error);
    // SAFETY: release our one owned ACL after capturing any setter error.
    unsafe { acl_free(list) };
    error.map_or(Ok(()), Err)
}

#[cfg(target_os = "linux")]
fn acl(source: &File, target: &File, directory: bool) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    // Linux limits a single xattr to 64 KiB. Remove an inherited ACL if the
    // source has none. Default ACLs exist only on directories.
    let mut bytes = vec![0u8; 65536];
    for key in [c"system.posix_acl_access", c"system.posix_acl_default"]
        .into_iter()
        .take(if directory { 2 } else { 1 })
    {
        // SAFETY: key is NUL-terminated, descriptors are borrowed for this call
        // and the entire buffer is writable.
        let len = unsafe {
            libc::fgetxattr(
                source.as_raw_fd(),
                key.as_ptr(),
                bytes.as_mut_ptr().cast(),
                bytes.len(),
            )
        };
        if len < 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ENODATA) {
                return Err(error);
            }
            // SAFETY: same borrowed descriptor and C string as above.
            if unsafe { libc::fremovexattr(target.as_raw_fd(), key.as_ptr()) } != 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() != Some(libc::ENODATA) {
                    return Err(error);
                }
            }
        } else {
            // SAFETY: a successful fgetxattr filled the first len bytes.
            if unsafe {
                libc::fsetxattr(
                    target.as_raw_fd(),
                    key.as_ptr(),
                    bytes.as_ptr().cast(),
                    len as usize,
                    0,
                )
            } != 0
            {
                return Err(io::Error::last_os_error());
            }
        }
    }
    Ok(())
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
fn acl(_: &File, _: &File, _: bool) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(windows)]
pub(super) fn directory(
    source: &Path,
    target: &Path,
    options: CopyOptions,
    snapshot: Option<&fs::Metadata>,
) -> io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, FILE_WRITE_ATTRIBUTES, READ_CONTROL,
    };
    let open = |path: &Path, access| {
        fs::OpenOptions::new()
            .access_mode(access)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
    };
    let security = if options.copies_security() {
        READ_CONTROL
    } else {
        0
    };
    let attributes = if options.preserve_times {
        FILE_WRITE_ATTRIBUTES
    } else {
        0
    };
    let source = open(source, security | FILE_READ_ATTRIBUTES)?;
    let target = open(target, security | attributes)?;
    match snapshot {
        Some(original) => options.restore(&source, original, &target),
        None => options.restore(&source, &source.metadata()?, &target),
    }
}

#[cfg(windows)]
fn security(
    source: &File,
    _: &fs::Metadata,
    target: &File,
    options: CopyOptions,
) -> io::Result<()> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use std::ptr::null_mut;
    use windows_sys::Win32::{
        Foundation::{INVALID_HANDLE_VALUE, LocalFree},
        Security::{
            ACL,
            Authorization::{GetSecurityInfo, SE_FILE_OBJECT, SetSecurityInfo},
            DACL_SECURITY_INFORMATION, EqualSid, GROUP_SECURITY_INFORMATION,
            OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSID,
        },
        Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
            ReOpenFile, WRITE_DAC, WRITE_OWNER,
        },
    };
    struct Descriptor {
        owner: PSID,
        group: PSID,
        acl: *mut ACL,
        buffer: *mut std::ffi::c_void,
    }
    impl Drop for Descriptor {
        fn drop(&mut self) {
            // SAFETY: only GetSecurityInfo initializes buffer, exactly once.
            if !self.buffer.is_null() {
                unsafe {
                    LocalFree(self.buffer);
                }
            }
        }
    }
    let check = |code: u32| {
        if code == 0 {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(code as i32))
        }
    };
    let owner = OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION;
    let descriptor = |file: &File, flags| -> io::Result<Descriptor> {
        let mut sd = Descriptor {
            owner: null_mut(),
            group: null_mut(),
            acl: null_mut(),
            buffer: null_mut(),
        };
        // SAFETY: all outputs are writable and refer to the returned descriptor.
        check(unsafe {
            GetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                flags,
                &mut sd.owner,
                &mut sd.group,
                &mut sd.acl,
                null_mut(),
                &mut sd.buffer,
            )
        })?;
        Ok(sd)
    };
    let source = descriptor(
        source,
        owner
            | if options.preserve_acl {
                DACL_SECURITY_INFORMATION
            } else {
                0
            },
    )?;
    let mut flags = 0;
    let mut access = 0;
    if options.preserve_owner {
        let dest = descriptor(target, owner)?;
        for (a, b, part) in [
            (source.owner, dest.owner, OWNER_SECURITY_INFORMATION),
            (source.group, dest.group, GROUP_SECURITY_INFORMATION),
        ] {
            if a.is_null() || b.is_null() {
                return Err(io::ErrorKind::Unsupported.into());
            }
            // SAFETY: the descriptors owning both SIDs remain live.
            if unsafe { EqualSid(a, b) } == 0 {
                flags |= part;
                access |= WRITE_OWNER;
            }
        }
    }
    if options.preserve_acl {
        flags |= DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION;
        access |= WRITE_DAC;
    }
    if flags == 0 {
        return Ok(());
    }
    // SAFETY: reopen the staged file itself, never resolve a name a second time.
    let h = unsafe {
        ReOpenFile(
            target.as_raw_handle(),
            access,
            FILE_SHARE_DELETE | FILE_SHARE_READ | FILE_SHARE_WRITE,
            FILE_FLAG_BACKUP_SEMANTICS,
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: ReOpenFile returned a new owned file handle.
    let secured = unsafe { File::from_raw_handle(h) };
    // SAFETY: all requested pointers belong to the live source descriptor.
    check(unsafe {
        SetSecurityInfo(
            secured.as_raw_handle(),
            SE_FILE_OBJECT,
            flags,
            source.owner,
            source.group,
            source.acl,
            null_mut(),
        )
    })
}

#[cfg(not(any(unix, windows)))]
fn security(_: &File, _: &fs::Metadata, _: &File, _: CopyOptions) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(not(any(unix, windows)))]
pub(super) fn directory(
    _: &Path,
    _: &Path,
    _: CopyOptions,
    _: Option<&fs::Metadata>,
) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}
