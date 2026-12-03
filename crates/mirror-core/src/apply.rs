use anyhow::{bail, Result};
use std::ffi::CString;
use std::fs::{self, File};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::Path;

pub fn open_dir_root(path: &Path) -> Result<File> {
    let cpath = path_to_cstring(path)?;
    let fd = unsafe {
        libc::open(
            cpath.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

pub fn open_dir_at(root_fd: RawFd, rel: &str, create: bool) -> Result<File> {
    let dup_fd = unsafe { libc::fcntl(root_fd, libc::F_DUPFD_CLOEXEC, 0) };
    if dup_fd < 0 {
        return Err(io::Error::last_os_error().into());
    }
    let mut current = unsafe { File::from_raw_fd(dup_fd) };
    if rel.is_empty() || rel == "." {
        return Ok(current);
    }
    for part in rel.split('/') {
        let cpart = str_to_cstring(part)?;
        let mut next = unsafe {
            libc::openat(
                current.as_raw_fd(),
                cpart.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if next < 0 && create && io::Error::last_os_error().raw_os_error() == Some(libc::ENOENT) {
            let mk = unsafe { libc::mkdirat(current.as_raw_fd(), cpart.as_ptr(), 0o755) };
            if mk == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EEXIST) {
                current.sync_all()?;
                next = unsafe {
                    libc::openat(
                        current.as_raw_fd(),
                        cpart.as_ptr(),
                        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                    )
                };
            }
        }
        if next < 0 {
            return Err(io::Error::last_os_error().into());
        }
        current = unsafe { File::from_raw_fd(next) };
    }
    Ok(current)
}

pub fn open_regular_at(parent_fd: RawFd, base: &str) -> Result<File> {
    let cbase = str_to_cstring(base)?;
    let fd = unsafe {
        libc::openat(
            parent_fd,
            cbase.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error().into());
    }
    let file = unsafe { File::from_raw_fd(fd) };
    let meta = file.metadata()?;
    if !meta.is_file() {
        bail!("not a regular file");
    }
    Ok(file)
}

pub fn open_regular_in_root(root_fd: RawFd, rel: &str) -> Result<File> {
    let (parent_rel, base) = split_parent(rel);
    let parent = open_dir_at(root_fd, parent_rel, false)?;
    open_regular_at(parent.as_raw_fd(), base)
}

pub fn lstat_in_root(root_fd: RawFd, rel: &str) -> io::Result<libc::stat> {
    let (parent_rel, base) = split_parent(rel);
    let parent = open_dir_at(root_fd, parent_rel, false).map_err(|e| {
        e.downcast::<io::Error>()
            .unwrap_or_else(|e| io::Error::other(e.to_string()))
    })?;
    lstat_at(parent.as_raw_fd(), base)
}

pub fn lstat_at(parent_fd: RawFd, base: &str) -> io::Result<libc::stat> {
    let cbase = CString::new(base).map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::fstatat(parent_fd, cbase.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(st)
}

pub fn fstat_fd(fd: RawFd) -> io::Result<libc::stat> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::fstat(fd, &mut st) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(st)
}

pub fn rename_at(old_dir: RawFd, old_name: &str, new_dir: RawFd, new_name: &str) -> io::Result<()> {
    let c_old = CString::new(old_name).map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
    let c_new = CString::new(new_name).map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
    let rc = unsafe { libc::renameat(old_dir, c_old.as_ptr(), new_dir, c_new.as_ptr()) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn link_at(old_dir: RawFd, old_name: &str, new_dir: RawFd, new_name: &str) -> io::Result<()> {
    let c_old = CString::new(old_name).map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
    let c_new = CString::new(new_name).map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
    let rc = unsafe { libc::linkat(old_dir, c_old.as_ptr(), new_dir, c_new.as_ptr(), 0) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn link_path_to_at(src_path: &Path, new_dir: RawFd, new_name: &str) -> io::Result<()> {
    let c_src = CString::new(src_path.as_os_str().as_encoded_bytes())
        .map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
    let c_new = CString::new(new_name).map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
    let rc = unsafe { libc::linkat(libc::AT_FDCWD, c_src.as_ptr(), new_dir, c_new.as_ptr(), 0) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn prune_empty_dirs(root_fd: RawFd, rel_dir: &str) {
    let mut current = rel_dir.to_string();
    while !current.is_empty() && current != "." && current != "/" {
        let (parent_rel, base) = split_parent(&current);
        let Ok(parent) = open_dir_at(root_fd, parent_rel, false) else {
            return;
        };
        let Ok(cbase) = CString::new(base) else {
            return;
        };
        let rc = unsafe { libc::unlinkat(parent.as_raw_fd(), cbase.as_ptr(), libc::AT_REMOVEDIR) };
        if rc == 0 {
            let _ = parent.sync_all();
            current = parent_rel.to_string();
        } else {
            return;
        }
    }
}

pub fn flock_exclusive_nonblocking(file: &File) -> io::Result<()> {
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn split_parent(rel: &str) -> (&str, &str) {
    match rel.rfind('/') {
        Some(idx) => (&rel[..idx], &rel[idx + 1..]),
        None => (".", rel),
    }
}

pub fn is_regular(st: &libc::stat) -> bool {
    (st.st_mode & libc::S_IFMT) == libc::S_IFREG
}

pub fn is_dir(st: &libc::stat) -> bool {
    (st.st_mode & libc::S_IFMT) == libc::S_IFDIR
}

pub fn same_stat(a: &libc::stat, b: &libc::stat) -> bool {
    a.st_dev == b.st_dev
        && a.st_ino == b.st_ino
        && a.st_size == b.st_size
        && a.st_mode == b.st_mode
        && a.st_mtime == b.st_mtime
        && a.st_mtime_nsec == b.st_mtime_nsec
}

pub fn same_inode(a: &libc::stat, b: &libc::stat) -> bool {
    a.st_dev == b.st_dev && a.st_ino == b.st_ino
}

pub fn stat_path(path: &Path) -> io::Result<libc::stat> {
    let meta = fs::metadata(path)?;
    use std::os::unix::fs::MetadataExt;
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    st.st_dev = meta.dev() as _;
    st.st_ino = meta.ino() as _;
    Ok(st)
}

fn str_to_cstring(s: &str) -> Result<CString> {
    Ok(CString::new(s)?)
}

fn path_to_cstring(p: &Path) -> Result<CString> {
    Ok(CString::new(p.as_os_str().as_encoded_bytes())?)
}

#[allow(dead_code)]
pub fn _keep_owned_fd(_: OwnedFd) {}
