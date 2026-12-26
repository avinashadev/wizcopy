//! Thin wrappers over the macOS calls that std does not expose.
use std::ffi::CString;
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

fn cstr(p: &Path) -> io::Result<CString> {
    CString::new(p.as_os_str().as_bytes()).map_err(|_| io::ErrorKind::InvalidInput.into())
}

fn check(rc: libc::c_int) -> io::Result<()> {
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Bypass the page cache and turn off kernel read-ahead: we do our own queueing.
pub fn set_uncached(f: &File) {
    // Best effort: a filesystem that refuses still copies correctly, just slower.
    unsafe {
        libc::fcntl(f.as_raw_fd(), libc::F_NOCACHE, 1);
        libc::fcntl(f.as_raw_fd(), libc::F_RDAHEAD, 0);
    }
}

/// Reserve space up front so parallel writes land in few extents. Best effort.
pub fn preallocate(f: &File, len: u64) {
    let mut st = libc::fstore_t {
        fst_flags: libc::F_ALLOCATEALL,
        fst_posmode: libc::F_PEOFPOSMODE,
        fst_offset: 0,
        fst_length: len as libc::off_t,
        fst_bytesalloc: 0,
    };
    unsafe { libc::fcntl(f.as_raw_fd(), libc::F_PREALLOCATE, &mut st) };
}

/// Copy permissions, timestamps, flags, ACLs and extended attributes (Finder tags etc).
pub fn copy_metadata(src: &File, dst: &File) -> io::Result<()> {
    let flags = libc::COPYFILE_ACL | libc::COPYFILE_STAT | libc::COPYFILE_XATTR;
    let copied = check(unsafe {
        libc::fcopyfile(src.as_raw_fd(), dst.as_raw_fd(), std::ptr::null_mut(), flags)
    });
    // A drive must not be able to plant setuid programs owned by whoever copies them.
    // Done before looking at the result: a failed call may still have set the mode.
    let mode = dst.metadata()?.mode();
    if mode & 0o6000 != 0 {
        check(unsafe { libc::fchmod(dst.as_raw_fd(), (mode & 0o1777) as libc::mode_t) })?;
    }
    copied?;
    // copyfile leaves the creation date alone; Finder preserves it, so do the same.
    if let Ok(t) = src.metadata()?.created() {
        if let Ok(d) = t.duration_since(std::time::UNIX_EPOCH) {
            let mut ts = libc::timespec {
                tv_sec: d.as_secs() as libc::time_t,
                tv_nsec: d.subsec_nanos() as libc::c_long,
            };
            let mut al: libc::attrlist = unsafe { std::mem::zeroed() };
            al.bitmapcount = libc::ATTR_BIT_MAP_COUNT;
            al.commonattr = libc::ATTR_CMN_CRTIME;
            unsafe {
                libc::fsetattrlist(
                    dst.as_raw_fd(),
                    &mut al as *mut _ as *mut libc::c_void,
                    &mut ts as *mut _ as *mut libc::c_void,
                    std::mem::size_of::<libc::timespec>(),
                    0,
                );
            }
        }
    }
    Ok(())
}

/// Make sure the data reaches the disk before anything written after this call.
/// Much cheaper than a full flush, and enough to order the data before a rename.
pub fn write_barrier(f: &File) -> io::Result<()> {
    match check(unsafe { libc::fcntl(f.as_raw_fd(), libc::F_BARRIERFSYNC) }) {
        Ok(()) => Ok(()),
        // Not every filesystem has barriers.
        Err(_) => f.sync_all(),
    }
}

/// Rename that fails, atomically, if the target already exists.
pub fn rename_excl(from: &Path, to: &Path) -> io::Result<()> {
    let (a, b) = (cstr(from)?, cstr(to)?);
    check(unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_EXCL) })
}

pub fn free_space(p: &Path) -> io::Result<u64> {
    let c = cstr(p)?;
    let mut s: libc::statfs = unsafe { std::mem::zeroed() };
    check(unsafe { libc::statfs(c.as_ptr(), &mut s) })?;
    Ok(s.f_bavail * s.f_bsize as u64)
}

/// Page-aligned buffer, required for the kernel to do true direct I/O.
pub struct AlignedBuf(*mut u8, std::alloc::Layout);

impl AlignedBuf {
    pub fn new(len: usize) -> Self {
        let layout = std::alloc::Layout::from_size_align(len, 16384).expect("valid layout");
        let p = unsafe { std::alloc::alloc_zeroed(layout) };
        if p.is_null() {
            std::alloc::handle_alloc_error(layout);
        }
        AlignedBuf(p, layout)
    }
    pub fn slice(&mut self, len: usize) -> &mut [u8] {
        assert!(len <= self.1.size());
        unsafe { std::slice::from_raw_parts_mut(self.0, len) }
    }
}

impl Drop for AlignedBuf {
    fn drop(&mut self) {
        unsafe { std::alloc::dealloc(self.0, self.1) }
    }
}
