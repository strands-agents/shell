//! Host file access beneath a direct bind, by file descriptor.
//!
//! The kernel pins each direct bind once: a `HostDir` keeps an open descriptor for its directory,
//! and a `HostFile` keeps one for the directory that holds it. Every access then walks from that
//! descriptor one component at a time with `O_NOFOLLOW`. A symbolic link is followed only by
//! reading it and resolving its target against the walk so far, so `..` never climbs above the
//! bind and an absolute target must name a path inside it. The effect is the `*at` call on the
//! descriptor the walk reached, never a path looked up again later.
//!
//! Renaming or replacing the bind source, a directory below it, or the file itself after the
//! check therefore cannot move an access outside the bind.

use std::collections::VecDeque;
use std::ffi::{CString, OsStr, OsString};
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd, RawFd};
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::os::{DirEntry, FileStat};

/// The most symbolic links one walk follows, as `MAXSYMLINKS` on Linux.
const MAX_SYMLINK_HOPS: usize = 40;

/// The host object a direct bind granted, held open.
pub(crate) enum Pin {
    /// A bound directory, and the spellings an absolute symbolic link below it may use.
    Dir {
        root: OwnedFd,
        prefixes: Vec<PathBuf>,
    },
    /// A bound file, by the directory that holds it and its name there.
    File { parent: OwnedFd, name: CString },
}

impl Pin {
    /// Pin the directory `source` names now.
    pub(crate) fn dir(source: &str) -> io::Result<Pin> {
        let canonical = std::fs::canonicalize(source)?;
        let root = open_dir(libc::AT_FDCWD, &c_name(canonical.as_os_str())?, false)?;
        let mut prefixes = vec![canonical];
        if Path::new(source).is_absolute() && prefixes[0] != Path::new(source) {
            prefixes.push(PathBuf::from(source));
        }
        Ok(Pin::Dir { root, prefixes })
    }

    /// Pin the file `source` names now, by its parent directory.
    pub(crate) fn file(source: &str) -> io::Result<Pin> {
        let canonical = std::fs::canonicalize(source)?;
        let (Some(parent), Some(name)) = (canonical.parent(), canonical.file_name()) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "bind source has no parent directory",
            ));
        };
        let parent = open_dir(libc::AT_FDCWD, &c_name(parent.as_os_str())?, false)?;
        Ok(Pin::File {
            parent,
            name: c_name(name)?,
        })
    }

    /// Find `rest`, the components below the bind, following a symbolic link at the last one
    /// only when `follow` is set.
    ///
    /// A source removed and made again on the host is a different object, which this bind does
    /// not grant. On Linux, where a removed directory has no links, every access through such a
    /// bind is refused with an error that says so. Elsewhere the bind keeps the removed, empty
    /// directory.
    pub(crate) fn locate(&self, rest: &[String], follow: bool) -> io::Result<Target> {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            let held = match self {
                Pin::Dir { root, .. } => root,
                Pin::File { parent, .. } => parent,
            };
            if stat(&Target::Dir(held.try_clone()?))?.st_nlink == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "bind source was removed on the host; build a new shell to bind what replaced it",
                ));
            }
        }
        match self {
            Pin::File { parent, name } => {
                if !rest.is_empty() {
                    return Err(io::Error::new(
                        io::ErrorKind::NotADirectory,
                        "Not a directory",
                    ));
                }
                Ok(Target::Entry {
                    parent: parent.try_clone()?,
                    name: name.clone(),
                })
            }
            Pin::Dir { root, prefixes } => walk(root, prefixes, rest, follow),
        }
    }
}

/// Where a walk ended.
pub(crate) enum Target {
    /// A directory the walk holds open: the bind root, or one reached through `..`.
    Dir(OwnedFd),
    /// The entry `name` in the directory `parent`. With `follow`, it was not a symbolic link when
    /// the walk looked, and every effect below refuses one that appears there afterwards.
    Entry { parent: OwnedFd, name: CString },
}

fn walk(root: &OwnedFd, prefixes: &[PathBuf], rest: &[String], follow: bool) -> io::Result<Target> {
    let mut stack = vec![root.try_clone()?];
    let mut queue: VecDeque<OsString> = rest.iter().map(OsString::from).collect();
    let mut hops = 0;
    while let Some(component) = queue.pop_front() {
        if component.is_empty() || component == "." {
            continue;
        }
        if component == ".." {
            if stack.len() == 1 {
                return Err(escaped());
            }
            stack.pop();
            continue;
        }
        let name = c_name(&component)?;
        let last = queue.is_empty();
        let current = stack.last().map_or(-1, |fd| fd.as_raw_fd());
        if last && !follow {
            return Ok(entry(stack, name));
        }
        if last {
            match lstat_at(current, &name) {
                Ok(stat) if is_symlink(&stat) => {}
                _ => return Ok(entry(stack, name)),
            }
        } else {
            match open_dir(current, &name, true) {
                Ok(directory) => {
                    stack.push(directory);
                    continue;
                }
                Err(error) => match lstat_at(current, &name) {
                    Ok(stat) if is_symlink(&stat) => {}
                    _ => return Err(error),
                },
            }
        }
        hops += 1;
        if hops > MAX_SYMLINK_HOPS {
            return Err(io::Error::from_raw_os_error(libc::ELOOP));
        }
        let target = PathBuf::from(read_link_at(current, &name)?);
        let below = if target.is_absolute() {
            let inside = prefixes
                .iter()
                .find_map(|prefix| target.strip_prefix(prefix).ok())
                .ok_or_else(escaped)?;
            stack.truncate(1);
            inside.to_path_buf()
        } else {
            target
        };
        for part in below.components().rev() {
            match part {
                Component::Normal(part) => queue.push_front(part.to_os_string()),
                Component::ParentDir => queue.push_front(OsString::from("..")),
                Component::CurDir | Component::RootDir | Component::Prefix(_) => {}
            }
        }
    }
    Ok(Target::Dir(stack.pop().ok_or_else(escaped)?))
}

fn entry(mut stack: Vec<OwnedFd>, name: CString) -> Target {
    let parent = stack.pop().expect("a walk always holds the bind root");
    Target::Entry { parent, name }
}

/// Open the target for reading.
pub(crate) fn open_read(target: &Target) -> io::Result<File> {
    match target {
        Target::Dir(_) => Err(is_a_directory()),
        Target::Entry { parent, name } => open_at(
            parent.as_raw_fd(),
            name,
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0,
        ),
    }
}

/// Open the target for writing, creating it, and either append to it or truncate it. A FIFO or
/// device ignores the truncation, as with `>` in any shell.
pub(crate) fn open_write(target: &Target, append: bool) -> io::Result<File> {
    let position = if append {
        libc::O_APPEND
    } else {
        libc::O_TRUNC
    };
    match target {
        Target::Dir(_) => Err(is_a_directory()),
        Target::Entry { parent, name } => open_at(
            parent.as_raw_fd(),
            name,
            libc::O_WRONLY | position | libc::O_CREAT | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o666,
        ),
    }
}

/// The target's status, not following a symbolic link.
pub(crate) fn stat(target: &Target) -> io::Result<libc::stat> {
    let mut status = std::mem::MaybeUninit::<libc::stat>::uninit();
    let result = match target {
        // SAFETY: the descriptor is open and status is written before it is read.
        Target::Dir(directory) => unsafe {
            libc::fstat(directory.as_raw_fd(), status.as_mut_ptr())
        },
        // SAFETY: the descriptor is open, name is NUL-terminated, and status is written before it
        // is read.
        Target::Entry { parent, name } => unsafe {
            libc::fstatat(
                parent.as_raw_fd(),
                name.as_ptr(),
                status.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        },
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call returned 0, so status is initialized.
    Ok(unsafe { status.assume_init() })
}

/// The entries of the target directory, other than `.` and `..`, with whether each is a
/// directory.
pub(crate) fn list(target: Target) -> io::Result<Vec<DirEntry>> {
    // A fresh descriptor, because a duplicate of the pinned root shares its read offset.
    let directory = match target {
        Target::Dir(directory) => open_dir(directory.as_raw_fd(), &c_name(OsStr::new("."))?, true)?,
        Target::Entry { parent, name } => open_dir(parent.as_raw_fd(), &name, true)?,
    };
    let descriptor = directory.as_raw_fd();
    // SAFETY: fdopendir takes ownership of the descriptor on success, so it is released from the
    // OwnedFd only then.
    let stream = unsafe { libc::fdopendir(descriptor) };
    if stream.is_null() {
        return Err(io::Error::last_os_error());
    }
    std::mem::forget(directory);
    let mut entries = Vec::new();
    loop {
        // SAFETY: stream is a valid directory stream until closedir below.
        let next = unsafe { libc::readdir(stream) };
        if next.is_null() {
            break;
        }
        // SAFETY: readdir returned a valid entry whose d_name is NUL-terminated.
        let (name, kind) = unsafe {
            let entry = &*next;
            (
                std::ffi::CStr::from_ptr(entry.d_name.as_ptr()).to_owned(),
                entry.d_type,
            )
        };
        if name.as_bytes() == b"." || name.as_bytes() == b".." {
            continue;
        }
        let is_dir = match kind {
            libc::DT_DIR => true,
            libc::DT_UNKNOWN => lstat_at(descriptor, &name).is_ok_and(|stat| is_dir(&stat)),
            _ => false,
        };
        entries.push(DirEntry {
            name: String::from_utf8_lossy(name.as_bytes()).into_owned(),
            is_dir,
            is_file: kind == libc::DT_REG,
        });
    }
    // SAFETY: stream came from fdopendir and is closed once.
    unsafe { libc::closedir(stream) };
    Ok(entries)
}

/// Remove the target entry, a directory when `directory` is set.
pub(crate) fn remove(target: &Target, directory: bool) -> io::Result<()> {
    let Target::Entry { parent, name } = target else {
        return Err(io::Error::from_raw_os_error(libc::EBUSY));
    };
    let flags = if directory { libc::AT_REMOVEDIR } else { 0 };
    // SAFETY: the descriptor is open and name is NUL-terminated.
    check(unsafe { libc::unlinkat(parent.as_raw_fd(), name.as_ptr(), flags) })
}

/// Create the target directory.
pub(crate) fn create_dir(target: &Target) -> io::Result<()> {
    let Target::Entry { parent, name } = target else {
        return Err(io::Error::from_raw_os_error(libc::EEXIST));
    };
    // SAFETY: the descriptor is open and name is NUL-terminated.
    check(unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o777) })
}

/// Rename one entry to another.
pub(crate) fn rename(from: &Target, to: &Target) -> io::Result<()> {
    let (
        Target::Entry {
            parent: from_parent,
            name: from_name,
        },
        Target::Entry {
            parent: to_parent,
            name: to_name,
        },
    ) = (from, to)
    else {
        return Err(io::Error::from_raw_os_error(libc::EBUSY));
    };
    // SAFETY: both descriptors are open and both names are NUL-terminated.
    check(unsafe {
        libc::renameat(
            from_parent.as_raw_fd(),
            from_name.as_ptr(),
            to_parent.as_raw_fd(),
            to_name.as_ptr(),
        )
    })
}

/// The target of the symbolic link the target entry is.
pub(crate) fn read_link(target: &Target) -> io::Result<OsString> {
    let Target::Entry { parent, name } = target else {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    };
    read_link_at(parent.as_raw_fd(), name)
}

/// Set the target's permission bits, refusing a symbolic link that appeared after the walk.
pub(crate) fn set_permissions(target: &Target, mode: u32) -> io::Result<()> {
    let mode = (mode & 0o7777) as libc::mode_t;
    match target {
        // SAFETY: the descriptor is open.
        Target::Dir(directory) => check(unsafe { libc::fchmod(directory.as_raw_fd(), mode) }),
        Target::Entry { parent, name } => chmod_entry(parent.as_raw_fd(), name, mode),
    }
}

/// Linux `fchmodat` cannot refuse a symbolic link, so the entry is changed with `fchmodat2`
/// and `AT_SYMLINK_NOFOLLOW` (Linux 6.6). On an older kernel, or where a sandbox refuses that
/// call, it is opened with
/// `O_PATH | O_NOFOLLOW`, checked, and changed through its `/proc/self/fd` link, which names that
/// exact inode; that needs `/proc` mounted, and the error says so when it is not.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn chmod_entry(parent: RawFd, name: &CString, mode: libc::mode_t) -> io::Result<()> {
    match fchmodat2(parent, name, mode) {
        // A seccomp filter that does not list `fchmodat2` can answer `EPERM`. The fallback still
        // refuses a symbolic link, and a real permission failure gets `EPERM` from `chmod` again.
        Err(error) if matches!(error.raw_os_error(), Some(libc::ENOSYS | libc::EPERM)) => {}
        result => return result,
    }
    // SAFETY: parent is open and name is NUL-terminated. The descriptor is checked.
    let descriptor = unsafe {
        libc::openat(
            parent,
            name.as_ptr(),
            libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if descriptor < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned this descriptor, and OwnedFd closes it once.
    let handle = unsafe { OwnedFd::from_raw_fd(descriptor) };
    let status = stat(&Target::Dir(handle.try_clone()?))?;
    if is_symlink(&status) {
        return Err(io::Error::from_raw_os_error(libc::ELOOP));
    }
    if !Path::new("/proc/self/fd").is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "chmod on a direct bind needs Linux 6.6 or a mounted /proc",
        ));
    }
    let link = c_name(OsStr::new(&format!("/proc/self/fd/{}", handle.as_raw_fd())))?;
    // SAFETY: link is NUL-terminated.
    check(unsafe { libc::chmod(link.as_ptr(), mode) })
}

/// `fchmodat2(parent, name, mode, AT_SYMLINK_NOFOLLOW)`, or `ENOSYS` where it does not exist.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn fchmodat2(parent: RawFd, name: &CString, mode: libc::mode_t) -> io::Result<()> {
    // The number is 452 in the shared syscall table these architectures use.
    #[cfg(any(
        all(target_arch = "x86_64", target_pointer_width = "64"),
        target_arch = "x86",
        target_arch = "aarch64",
        target_arch = "arm",
        target_arch = "riscv64",
        target_arch = "loongarch64",
        target_arch = "powerpc64",
        target_arch = "s390x",
    ))]
    {
        // SAFETY: parent is open, name is NUL-terminated, and the call takes plain integers.
        check(unsafe {
            libc::syscall(
                452,
                parent,
                name.as_ptr(),
                mode as libc::c_uint,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } as libc::c_int)
    }
    #[cfg(not(any(
        all(target_arch = "x86_64", target_pointer_width = "64"),
        target_arch = "x86",
        target_arch = "aarch64",
        target_arch = "arm",
        target_arch = "riscv64",
        target_arch = "loongarch64",
        target_arch = "powerpc64",
        target_arch = "s390x",
    )))]
    {
        let _ = (parent, name, mode);
        Err(io::Error::from_raw_os_error(libc::ENOSYS))
    }
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn chmod_entry(parent: RawFd, name: &CString, mode: libc::mode_t) -> io::Result<()> {
    // SAFETY: parent is open and name is NUL-terminated.
    check(unsafe { libc::fchmodat(parent, name.as_ptr(), mode, libc::AT_SYMLINK_NOFOLLOW) })
}

/// Set the target's times. A symbolic link that appeared after the walk gets the times itself.
pub(crate) fn set_times(target: &Target, times: &[libc::timespec; 2]) -> io::Result<()> {
    match target {
        // SAFETY: the descriptor is open and times holds two timespec values.
        Target::Dir(directory) => {
            check(unsafe { libc::futimens(directory.as_raw_fd(), times.as_ptr()) })
        }
        // SAFETY: the descriptor is open, name is NUL-terminated, and times holds two values.
        Target::Entry { parent, name } => check(unsafe {
            libc::utimensat(
                parent.as_raw_fd(),
                name.as_ptr(),
                times.as_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        }),
    }
}

/// The `FileStat` for a host `stat`.
#[allow(clippy::unnecessary_cast)]
pub(crate) fn file_stat(status: &libc::stat) -> FileStat {
    FileStat {
        exists: true,
        is_file: status.st_mode as u32 & libc::S_IFMT as u32 == libc::S_IFREG as u32,
        is_dir: is_dir(status),
        is_symlink: is_symlink(status),
        len: status.st_size as u64,
        is_socket: false,
        is_fifo: false,
        is_block_device: false,
        is_char_device: false,
        mode: status.st_mode as u32,
        dev: 0,
        ino: 0,
        modified: Some(time(status.st_mtime as i64, status.st_mtime_nsec as i64)),
        accessed: Some(time(status.st_atime as i64, status.st_atime_nsec as i64)),
    }
}

#[allow(clippy::unnecessary_cast)]
pub(crate) fn is_dir(status: &libc::stat) -> bool {
    status.st_mode as u32 & libc::S_IFMT as u32 == libc::S_IFDIR as u32
}

#[allow(clippy::unnecessary_cast)]
fn is_symlink(status: &libc::stat) -> bool {
    status.st_mode as u32 & libc::S_IFMT as u32 == libc::S_IFLNK as u32
}

fn time(seconds: i64, nanoseconds: i64) -> SystemTime {
    let nanoseconds = Duration::from_nanos(nanoseconds.clamp(0, 999_999_999) as u64);
    let whole = if seconds >= 0 {
        UNIX_EPOCH.checked_add(Duration::from_secs(seconds as u64))
    } else {
        UNIX_EPOCH.checked_sub(Duration::from_secs(seconds.unsigned_abs()))
    };
    whole
        .and_then(|time| time.checked_add(nanoseconds))
        .unwrap_or(UNIX_EPOCH)
}

fn open_dir(directory: RawFd, name: &CString, no_follow: bool) -> io::Result<OwnedFd> {
    let mut flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC;
    if no_follow {
        flags |= libc::O_NOFOLLOW;
    }
    open_at(directory, name, flags, 0).map(OwnedFd::from)
}

fn open_at(
    directory: RawFd,
    name: &CString,
    flags: libc::c_int,
    mode: libc::c_uint,
) -> io::Result<File> {
    // SAFETY: directory is open (or AT_FDCWD) and name is NUL-terminated. The descriptor is
    // checked.
    let open = || unsafe { libc::openat(directory, name.as_ptr(), flags, mode) };
    let mut descriptor = open();
    // macOS: ENOENT when another thread creates the same file at that moment. Then it exists.
    if descriptor < 0
        && flags & libc::O_CREAT != 0
        && io::Error::last_os_error().kind() == io::ErrorKind::NotFound
    {
        descriptor = open();
    }
    if descriptor < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned this descriptor, and File closes it once.
    Ok(unsafe { File::from_raw_fd(descriptor) })
}

fn lstat_at(directory: RawFd, name: &CString) -> io::Result<libc::stat> {
    let mut status = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: directory is open, name is NUL-terminated, and status is written before it is read.
    let result = unsafe {
        libc::fstatat(
            directory,
            name.as_ptr(),
            status.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fstatat returned 0, so status is initialized.
    Ok(unsafe { status.assume_init() })
}

fn read_link_at(directory: RawFd, name: &CString) -> io::Result<OsString> {
    let mut buffer = vec![0u8; 256];
    loop {
        // SAFETY: directory is open, name is NUL-terminated, and buffer has buffer.len() bytes.
        let length = unsafe {
            libc::readlinkat(
                directory,
                name.as_ptr(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
            )
        };
        if length < 0 {
            return Err(io::Error::last_os_error());
        }
        let length = length as usize;
        if length < buffer.len() {
            buffer.truncate(length);
            return Ok(OsString::from_vec(buffer));
        }
        buffer.resize(buffer.len() * 2, 0);
    }
}

fn c_name(name: &OsStr) -> io::Result<CString> {
    CString::new(name.as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL byte"))
}

fn check(result: libc::c_int) -> io::Result<()> {
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn escaped() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "access denied: path escaped bind mount",
    )
}

fn is_a_directory() -> io::Error {
    io::Error::new(io::ErrorKind::IsADirectory, "is a directory")
}
