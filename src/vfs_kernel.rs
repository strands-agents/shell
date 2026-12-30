use std::collections::HashMap;
use std::io;
#[cfg(unix)]
use std::io::{Read as _, Write as _};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::Mutex;

#[cfg(unix)]
use crate::host_beneath::{self, Pin, Target};
use crate::os::*;
use crate::vfs::{self, InodeData, LASH_GID, LASH_UID, Vfs};
use crate::vfs_config::{CredKind, ResolvedCred, UrlAccess};

/// A Kernel backed entirely by the in-memory VFS.
///
/// Build it with [`VfsKernel::new`] and set the public fields; new fields may
/// be added in a minor release.
#[non_exhaustive]
pub struct VfsKernel {
    pub vfs: Arc<Mutex<Vfs>>,
    pub creds: Vec<ResolvedCred>,
    pub allowed_url_prefixes: Vec<String>,
    /// What `curl` may reach beyond `allowed_url_prefixes`.
    pub default_url_access: UrlAccess,
    /// The host object each direct bind granted, held open, by host source and whether it is a
    /// directory.
    #[cfg(unix)]
    pins: std::sync::Mutex<HashMap<(String, bool), Arc<Pin>>>,
}

/// The direct bind a VFS path is at or below.
struct HostBind {
    source: String,
    dir: bool,
    readonly: bool,
    /// The components below the bind point.
    rest: Vec<String>,
}

impl VfsKernel {
    /// Build a kernel over `vfs`. Each direct bind in it is pinned now, so that a later rename or
    /// replacement of its host source does not change what the bind grants.
    pub fn new(vfs: Vfs, creds: Vec<ResolvedCred>) -> Self {
        #[cfg(unix)]
        let pins = std::sync::Mutex::new(Self::pin_binds(&vfs));
        Self {
            vfs: Arc::new(Mutex::new(vfs)),
            creds,
            allowed_url_prefixes: Vec::new(),
            default_url_access: UrlAccess::default(),
            #[cfg(unix)]
            pins,
        }
    }

    /// Pin every direct bind in `vfs` whose host source exists. Any other is pinned on first use.
    #[cfg(unix)]
    fn pin_binds(vfs: &Vfs) -> HashMap<(String, bool), Arc<Pin>> {
        let mut pins = HashMap::new();
        for inode in vfs.inodes.values() {
            let (source, dir) = match &inode.data {
                InodeData::HostDir(source, _) => (source, true),
                InodeData::HostFile(source, _) => (source, false),
                _ => continue,
            };
            let pinned = if dir {
                Pin::dir(source)
            } else {
                Pin::file(source)
            };
            if let Ok(pin) = pinned {
                pins.insert((source.clone(), dir), Arc::new(pin));
            }
        }
        pins
    }

    /// The pin for a bind's host source, pinning it now if it is not pinned yet.
    #[cfg(unix)]
    fn pin(&self, source: &str, dir: bool) -> io::Result<Arc<Pin>> {
        let mut pins = self
            .pins
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let key = (source.to_string(), dir);
        if let Some(pin) = pins.get(&key) {
            return Ok(pin.clone());
        }
        let pin = Arc::new(if dir {
            Pin::dir(source)?
        } else {
            Pin::file(source)?
        });
        pins.insert(key, pin.clone());
        Ok(pin)
    }

    /// Walk to `bind` from its pinned host object.
    #[cfg(unix)]
    fn host_target(&self, bind: &HostBind, follow: bool) -> io::Result<Target> {
        self.pin(&bind.source, bind.dir)?.locate(&bind.rest, follow)
    }

    /// The direct bind `abs_path` is, or the `HostDir` it is below. Only the VFS is consulted.
    fn host_bind(vfs: &Vfs, abs_path: &str) -> Option<HostBind> {
        if let Ok(ino) = vfs.resolve(abs_path, true)
            && let Ok(inode) = vfs.get(ino)
        {
            match &inode.data {
                InodeData::HostFile(source, readonly) | InodeData::HostDir(source, readonly) => {
                    return Some(HostBind {
                        source: source.clone(),
                        dir: matches!(inode.data, InodeData::HostDir(..)),
                        readonly: *readonly,
                        rest: Vec::new(),
                    });
                }
                _ => {}
            }
        }
        let (source, readonly, rest) = Self::host_dir_ancestor(vfs, abs_path)?;
        Some(HostBind {
            source,
            dir: true,
            readonly,
            rest,
        })
    }

    /// The direct bind of `abs_path` with its last component kept as a name below its parent, so
    /// that the effect acts on that entry rather than on what a symbolic link there names.
    fn host_bind_leaf(vfs: &Vfs, abs_path: &str) -> Option<HostBind> {
        let (parent, name) = Self::parent_and_leaf(abs_path)?;
        let mut bind = Self::host_bind(vfs, parent)?;
        bind.rest.push(name.to_string());
        Some(bind)
    }

    /// The parent of `abs_path` and its last component, when that component is a plain name.
    fn parent_and_leaf(abs_path: &str) -> Option<(&str, &str)> {
        let (parent, name) = match abs_path.rfind('/') {
            Some(i) if i + 1 < abs_path.len() => (&abs_path[..i.max(1)], &abs_path[i + 1..]),
            _ => return None,
        };
        let mut components = Path::new(name).components();
        let (Some(Component::Normal(leaf)), None) = (components.next(), components.next()) else {
            return None;
        };
        if leaf != name {
            return None;
        }
        Some((parent, name))
    }

    /// The longest `HostDir` ancestor of `abs_path`: its host source, its read-only flag, and the
    /// components below it.
    fn host_dir_ancestor(vfs: &Vfs, abs_path: &str) -> Option<(String, bool, Vec<String>)> {
        // Nothing resolves past a HostDir, and a prefix of a normalized path resolves whenever a
        // longer one does, so only the longest prefix that resolves can be the HostDir ancestor.
        let normalized = vfs::normalize(abs_path);
        let components: Vec<&str> = normalized.split('/').filter(|c| !c.is_empty()).collect();
        let resolves = |length: usize| {
            vfs.resolve(&format!("/{}", components[..length].join("/")), true)
                .ok()
        };
        let (mut low, mut high) = (0, components.len());
        while low < high {
            let middle = low + (high - low).div_ceil(2);
            if resolves(middle).is_some() {
                low = middle;
            } else {
                high = middle - 1;
            }
        }
        if low == 0 {
            return None;
        }
        let inode = vfs.get(resolves(low)?).ok()?;
        let InodeData::HostDir(host_base, readonly) = &inode.data else {
            return None;
        };
        let rest = components[low..].iter().map(|c| (*c).to_string()).collect();
        Some((host_base.clone(), *readonly, rest))
    }

    /// Whether a request to `url`, which already passed `check_url`, should
    /// filter the addresses its hostnames resolve to (`SafeResolver`).
    /// `all` never filters. Otherwise the filter is skipped only when the
    /// URL's literal host is blocked, which means an `allowed_urls` entry
    /// granted it. The host comes from the parsed URL, the one the client
    /// connects to, so spellings such as `HTTP://` or `http:\\host` decide
    /// the same way as `http://`.
    #[cfg(not(target_arch = "wasm32"))]
    fn filters_resolved_addresses(&self, url: &str) -> bool {
        if self.default_url_access == UrlAccess::All {
            return false;
        }
        let Ok(parsed) = url::Url::parse(url) else {
            return true;
        };
        match parsed.host() {
            Some(url::Host::Ipv4(v4)) => !is_ip_blocked(std::net::IpAddr::V4(v4)),
            Some(url::Host::Ipv6(v6)) => !is_ip_blocked(std::net::IpAddr::V6(v6)),
            Some(url::Host::Domain(d)) => !is_blocked_name(d),
            None => true,
        }
    }

    /// Check that the user has write permission on the parent directory of `abs_path`.
    fn check_parent_write(vfs: &Vfs, abs_path: &str) -> io::Result<()> {
        let parent = match abs_path.rfind('/') {
            Some(0) | None => "/".to_string(),
            Some(i) => abs_path[..i].to_string(),
        };
        if let Ok(parent_ino) = vfs.resolve(&parent, true)
            && !vfs.check_permission(parent_ino, LASH_UID, LASH_GID, 2)
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "permission denied",
            ));
        }
        Ok(())
    }

    /// Check if a VFS path resolves to a host-backed inode (HostFile or HostDir).
    /// If the exact path is a HostFile/HostDir, returns the host path and readonly flag.
    /// If an ancestor is a HostDir, returns the host path with remaining components appended.
    /// For HostDir children, the resolved host path is canonicalized and verified
    /// to remain within the bind mount base to prevent symlink traversal escapes.
    /// Returns (host_path, readonly, canon_base) where canon_base is the
    /// canonicalized bind mount root (used by open_host for fd verification).
    ///
    /// On unix hosts every effect walks from the pinned bind instead (`host_target`).
    #[cfg(not(unix))]
    fn resolve_host(vfs: &Vfs, abs_path: &str) -> Option<(PathBuf, bool, PathBuf)> {
        // First try exact match
        if let Ok(ino) = vfs.resolve(abs_path, true)
            && let Ok(inode) = vfs.get(ino)
        {
            match &inode.data {
                InodeData::HostFile(p, ro) | InodeData::HostDir(p, ro) => {
                    let pb = PathBuf::from(p);
                    let base = std::fs::canonicalize(&pb).unwrap_or_else(|_| pb.clone());
                    return Some((pb, *ro, base));
                }
                _ => {}
            }
        }
        if let Some((host_base, ro, rest)) = Self::host_dir_ancestor(vfs, abs_path) {
            let mut host = PathBuf::from(&host_base);
            for c in &rest {
                host.push(c);
            }
            // Canonicalize and verify the path stays within the bind mount
            let canon_base =
                std::fs::canonicalize(&host_base).unwrap_or_else(|_| PathBuf::from(&host_base));
            if let Ok(canon_host) = std::fs::canonicalize(&host) {
                if !canon_host.starts_with(&canon_base) {
                    return None; // symlink escape — block access
                }
                return Some((canon_host, ro, canon_base));
            }
            // canonicalize failed — check if path is a dangling symlink
            if host.symlink_metadata().is_ok() {
                return None; // dangling symlink pointing outside mount
            }
            // Path truly doesn't exist — verify parent is safe
            if let Some(parent) = host.parent()
                && let Ok(canon_parent) = std::fs::canonicalize(parent)
                && !canon_parent.starts_with(&canon_base)
            {
                return None;
            }
            return Some((host, ro, canon_base));
        }
        None
    }

    /// Resolve the host path of `abs_path` without following its last component.
    #[cfg(not(unix))]
    fn resolve_host_nofollow(vfs: &Vfs, abs_path: &str) -> Option<(PathBuf, bool)> {
        let (parent, leaf) = Self::parent_and_leaf(abs_path)?;
        let (host_parent, ro, _) = Self::resolve_host(vfs, parent)?;
        Some((host_parent.join(leaf), ro))
    }

    /// The host path and metadata of an existing `abs_path`, without following its last
    /// component. For anything but a symlink this is the path `resolve_host` gives.
    #[cfg(not(unix))]
    fn resolve_host_leaf(vfs: &Vfs, abs_path: &str) -> Option<(PathBuf, bool, std::fs::Metadata)> {
        let (host_path, ro) = Self::resolve_host_nofollow(vfs, abs_path)?;
        let meta = std::fs::symlink_metadata(&host_path).ok()?;
        Some((host_path, ro, meta))
    }

    /// The host path that removing `abs_path` acts on: a symlink itself, not its target.
    #[cfg(not(unix))]
    fn resolve_host_unlink(vfs: &Vfs, abs_path: &str) -> Option<(PathBuf, bool)> {
        Self::resolve_host_leaf(vfs, abs_path)
            .map(|(host_path, ro, _)| (host_path, ro))
            .or_else(|| Self::resolve_host(vfs, abs_path).map(|(host_path, ro, _)| (host_path, ro)))
    }

    /// What removing `abs_path` acts on: the entry itself, not what a symbolic link there names,
    /// or the bind itself when `abs_path` is a bind point.
    #[cfg(unix)]
    fn host_target_unlink(&self, vfs: &Vfs, abs_path: &str) -> Option<(io::Result<Target>, bool)> {
        if let Some(bind) = Self::host_bind_leaf(vfs, abs_path) {
            return Some((self.host_target(&bind, false), bind.readonly));
        }
        let bind = Self::host_bind(vfs, abs_path)?;
        Some((self.host_target(&bind, true), bind.readonly))
    }

    /// The `FileStat` of `bind`, or the default one when it cannot be reached.
    #[cfg(unix)]
    fn bind_stat(&self, bind: &HostBind, follow: bool) -> FileStat {
        self.host_target(bind, follow)
            .and_then(|target| host_beneath::stat(&target))
            .map_or_else(
                |_| FileStat::default(),
                |status| host_beneath::file_stat(&status),
            )
    }

    /// Open a host file reached by a walk from its pinned bind. A write keeps the directory the
    /// walk reached and opens its entry there when the writer closes, never by a path looked up
    /// again. A write that cannot reach or open its file fails when the writer settles, as a
    /// failed host write always has, and writes nothing.
    #[cfg(unix)]
    async fn open_host(
        &self,
        proc: &mut Process,
        virtual_path: &str,
        target: io::Result<Target>,
        flags: &OpenFlags,
    ) -> io::Result<Fd> {
        if flags.read && !flags.write {
            let mut file = host_beneath::open_read(&target?)?;
            let mut data = Vec::new();
            file.read_to_end(&mut data)?;
            let (tx, rx) = crate::os::pipe(data.len().max(64));
            let _ = tx.send(bytes::Bytes::from(data)).await;
            drop(tx);
            proc.alloc_fd(FdKind::ChannelReader {
                rx,
                buf: bytes::Bytes::new(),
            })
        } else if flags.write {
            let append = flags.append;
            // The size an append starts from. Only a regular file has one.
            let existing = match (&target, append) {
                (Ok(target), true) => host_beneath::stat(target)
                    .ok()
                    .filter(|status| status.st_mode & libc::S_IFMT == libc::S_IFREG)
                    .map_or(0, |status| status.st_size as usize),
                _ => 0,
            };
            let (tx, rx) = crate::os::pipe(8192);
            let writers = tx.downgrade();
            let size_error = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let fd = proc.alloc_fd(FdKind::ChannelWriter {
                tx,
                error_flag: Some(size_error.clone()),
            })?;
            let max_file_size = self.vfs.lock().await.max_file_size;
            let drain = tokio::task::spawn_local(async move {
                let mut rx = rx;
                let mut buf = Vec::new();
                while let Some(chunk) = rx.recv().await {
                    if max_file_size > 0 && existing + buf.len() + chunk.len() > max_file_size {
                        size_error.store(true, std::sync::atomic::Ordering::Relaxed);
                        break;
                    }
                    buf.extend_from_slice(&chunk);
                }
                // The entry is opened now, in the directory the walk reached when the redirect
                // was opened, so a later swap of that directory or of an ancestor cannot move
                // the write. Opening a FIFO waits for a reader, so it runs off the shell's thread.
                tokio::task::spawn_blocking(move || {
                    host_beneath::open_write(&target?, append)?.write_all(&buf)
                })
                .await
                .map_err(io::Error::other)?
            });
            proc.track_host_write(virtual_path.to_string(), writers, drain);
            Ok(fd)
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid open flags",
            ))
        }
    }

    #[cfg(all(not(unix), not(target_arch = "wasm32")))]
    async fn open_host(
        &self,
        proc: &mut Process,
        virtual_path: &str,
        host_path: &std::path::Path,
        flags: &OpenFlags,
        canon_base: &std::path::Path,
    ) -> io::Result<Fd> {
        if flags.read && !flags.write {
            let file = std::fs::File::open(host_path)?;

            // Defense-in-depth TOCTOU re-check (Linux-only): /proc/self/fd has
            // no portable equivalent, and the canonical-path check above is the
            // primary guard, so this extra layer is simply skipped elsewhere.
            #[cfg(target_os = "linux")]
            {
                use std::os::unix::io::AsRawFd;
                let fd_path = format!("/proc/self/fd/{}", file.as_raw_fd());
                if let Ok(real) = std::fs::read_link(&fd_path)
                    && !real.starts_with(canon_base)
                {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "access denied: path escaped bind mount",
                    ));
                }
            }
            #[cfg(not(target_os = "linux"))]
            let _ = canon_base; // only consumed by the Linux-only check above

            use std::io::Read;
            let mut data = Vec::new();
            let mut file = file;
            file.read_to_end(&mut data)?;
            let (tx, rx) = crate::os::pipe(data.len().max(64));
            let _ = tx.send(bytes::Bytes::from(data)).await;
            drop(tx);
            proc.alloc_fd(FdKind::ChannelReader {
                rx,
                buf: bytes::Bytes::new(),
            })
        } else if flags.write {
            let (tx, rx) = crate::os::pipe(8192);
            let writers = tx.downgrade();
            let size_error = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let fd = proc.alloc_fd(FdKind::ChannelWriter {
                tx,
                error_flag: Some(size_error.clone()),
            })?;
            let path = host_path.to_path_buf();
            let append = flags.append;
            let max_file_size = self.vfs.lock().await.max_file_size;
            let drain = tokio::task::spawn_local(async move {
                let mut rx = rx;
                let mut buf = if append {
                    tokio::fs::read(&path).await.unwrap_or_default()
                } else {
                    Vec::new()
                };
                while let Some(chunk) = rx.recv().await {
                    if max_file_size > 0 && buf.len() + chunk.len() > max_file_size {
                        size_error.store(true, std::sync::atomic::Ordering::Relaxed);
                        break;
                    }
                    buf.extend_from_slice(&chunk);
                }
                tokio::fs::write(&path, &buf).await
            });
            proc.track_host_write(virtual_path.to_string(), writers, drain);
            Ok(fd)
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid open flags",
            ))
        }
    }

    #[cfg(target_arch = "wasm32")]
    async fn open_host(
        &self,
        proc: &mut Process,
        virtual_path: &str,
        host_path: &std::path::Path,
        flags: &OpenFlags,
        _canon_base: &std::path::Path,
    ) -> io::Result<Fd> {
        if flags.read && !flags.write {
            use std::io::Read;
            let mut file = std::fs::File::open(host_path)?;
            let mut data = Vec::new();
            file.read_to_end(&mut data)?;
            let (tx, rx) = crate::os::pipe(data.len().max(64));
            let _ = tx.send(bytes::Bytes::from(data)).await;
            drop(tx);
            proc.alloc_fd(FdKind::ChannelReader {
                rx,
                buf: bytes::Bytes::new(),
            })
        } else if flags.write {
            let (tx, rx) = crate::os::pipe(8192);
            let writers = tx.downgrade();
            let size_error = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let fd = proc.alloc_fd(FdKind::ChannelWriter {
                tx,
                error_flag: Some(size_error.clone()),
            })?;
            let path = host_path.to_path_buf();
            let append = flags.append;
            let max_file_size = self.vfs.lock().await.max_file_size;
            let drain = tokio::task::spawn_local(async move {
                let mut rx = rx;
                let mut buf = if append {
                    std::fs::read(&path).unwrap_or_default()
                } else {
                    Vec::new()
                };
                while let Some(chunk) = rx.recv().await {
                    if max_file_size > 0 && buf.len() + chunk.len() > max_file_size {
                        size_error.store(true, std::sync::atomic::Ordering::Relaxed);
                        break;
                    }
                    buf.extend_from_slice(&chunk);
                }
                std::fs::write(&path, &buf)
            });
            proc.track_host_write(virtual_path.to_string(), writers, drain);
            Ok(fd)
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid open flags",
            ))
        }
    }
}

#[async_trait]
impl Kernel for VfsKernel {
    fn new_process(&self) -> Process {
        let cwd = PathBuf::from("/home/lash");
        let mut env = HashMap::new();
        env.insert("HOME".into(), "/home/lash".into());
        env.insert("PWD".into(), "/home/lash".into());
        env.insert("PATH".into(), "/usr/bin:/bin".into());
        env.insert("USER".into(), "lash".into());
        env.insert("SHELL".into(), "/bin/sh".into());
        Process::new(cwd, env)
    }

    async fn open(&self, proc: &mut Process, path: &str, flags: OpenFlags) -> io::Result<Fd> {
        let abs = vfs::absolute(&proc.cwd, path)?;

        // Check for host-backed path (bind_direct passthrough)
        {
            let vfs = self.vfs.lock().await;
            #[cfg(unix)]
            if let Some(bind) = Self::host_bind(&vfs, &abs) {
                drop(vfs);
                if bind.readonly && (flags.write || flags.create || flags.truncate) {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "read-only bind mount",
                    ));
                }
                let target = self.host_target(&bind, true);
                return self.open_host(proc, path, target, &flags).await;
            }
            #[cfg(not(unix))]
            if let Some((host_path, ro, canon_base)) = Self::resolve_host(&vfs, &abs) {
                drop(vfs);
                if ro && (flags.write || flags.create || flags.truncate) {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "read-only bind mount",
                    ));
                }
                return self
                    .open_host(proc, path, &host_path, &flags, &canon_base)
                    .await;
            }
        }

        let mut vfs = self.vfs.lock().await;

        let ino = if flags.create {
            match vfs.resolve(&abs, true) {
                Ok(ino) => {
                    // File exists — check write permission on the file for truncate
                    if (flags.write || flags.truncate)
                        && !vfs.check_permission(ino, LASH_UID, LASH_GID, 2)
                    {
                        return Err(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            "permission denied",
                        ));
                    }
                    if flags.truncate && matches!(vfs.get(ino)?.data, InodeData::File(_)) {
                        vfs.write_file(ino, Vec::new())?;
                    }
                    ino
                }
                Err(_) => {
                    // Create new file — need write permission on parent directory
                    Self::check_parent_write(&vfs, &abs)?;
                    vfs.create_file(&abs, 0o644, LASH_UID, LASH_GID)?
                }
            }
        } else {
            let ino = vfs.resolve(&abs, true)?;
            if flags.write && !vfs.check_permission(ino, LASH_UID, LASH_GID, 2) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "permission denied",
                ));
            }
            ino
        };

        // For device nodes, return special readers/writers
        let inode = vfs.get(ino)?;
        match &inode.data {
            InodeData::CharDevice(1, 3) => {
                // /dev/null
                drop(vfs);
                return make_dev_null_fd(proc, &flags);
            }
            InodeData::CharDevice(1, 5) => {
                // /dev/zero
                drop(vfs);
                return make_dev_zero_fd(proc, &flags);
            }
            InodeData::CharDevice(1, 8) | InodeData::CharDevice(1, 9) => {
                // /dev/random, /dev/urandom
                drop(vfs);
                return make_dev_urandom_fd(proc, &flags);
            }
            _ => {}
        }

        // For regular files, create a channel-based fd backed by the file data
        let data = match &inode.data {
            InodeData::File(d) => d.clone(),
            InodeData::Dir(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "is a directory",
                ));
            }
            _ => Vec::new(),
        };

        drop(vfs);

        if flags.read && !flags.write {
            let (tx, rx) = crate::os::pipe(data.len().max(64));
            let _ = tx.send(bytes::Bytes::from(data)).await;
            drop(tx);
            proc.alloc_fd(FdKind::ChannelReader {
                rx,
                buf: bytes::Bytes::new(),
            })
        } else if flags.read && flags.write {
            // Read-write (<>): provide existing data as a reader.
            // The channel model doesn't support true read-write on one fd,
            // so we give a reader seeded with the current contents.
            let (tx, rx) = crate::os::pipe(data.len().max(64));
            let _ = tx.send(bytes::Bytes::from(data)).await;
            drop(tx);
            proc.alloc_fd(FdKind::ChannelReader {
                rx,
                buf: bytes::Bytes::new(),
            })
        } else if flags.write {
            // For writes, we use a channel that collects data and flushes to VFS
            let vfs_ref = self.vfs.clone();
            let max_file_size = self.vfs.lock().await.max_file_size;
            // Check if file already exceeds limit (catches append loops)
            if flags.append && max_file_size > 0 && data.len() >= max_file_size {
                return Err(io::Error::other("file size limit exceeded"));
            }
            let (tx, rx) = crate::os::pipe(8192);
            let writers = tx.downgrade();
            let size_error = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let fd = proc.alloc_fd(FdKind::ChannelWriter {
                tx,
                error_flag: Some(size_error.clone()),
            })?;
            let append = flags.append;
            // Write each chunk at this fd's own offset, or at the end for append, so that
            // several fds open on one file (`>> f 2>> f`) don't overwrite each other.
            let drain = tokio::task::spawn_local(async move {
                let mut rx = rx;
                let mut offset = 0;
                while let Some(chunk) = rx.recv().await {
                    let mut v = vfs_ref.lock().await;
                    if append {
                        offset = v.read_file(ino).map_or(0, <[u8]>::len);
                    }
                    if max_file_size > 0 && offset + chunk.len() > max_file_size {
                        size_error.store(true, std::sync::atomic::Ordering::Relaxed);
                        break;
                    }
                    let _ = v.write_at(ino, offset, &chunk);
                    offset += chunk.len();
                }
                Ok(())
            });
            // Tracked so that a command can wait for the content, as for a host write. The drain
            // ignores a failed VFS write, so settling it reports no error.
            proc.track_host_write(abs.clone(), writers, drain);
            Ok(fd)
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid open flags",
            ))
        }
    }

    async fn list_dir(&self, proc: &Process, path: &str) -> io::Result<Vec<DirEntry>> {
        let abs = vfs::absolute(&proc.cwd, path)?;
        let vfs = self.vfs.lock().await;

        #[cfg(unix)]
        if let Some(bind) = Self::host_bind(&vfs, &abs) {
            drop(vfs);
            let entries = host_beneath::list(self.host_target(&bind, true)?)?;
            return Ok(entries
                .into_iter()
                .map(|(name, is_dir)| DirEntry { name, is_dir })
                .collect());
        }
        #[cfg(not(unix))]
        if let Some((host_path, _ro, _)) = Self::resolve_host(&vfs, &abs) {
            drop(vfs);
            let mut entries = Vec::new();
            for entry in std::fs::read_dir(&host_path)? {
                let entry = entry?;
                let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
                entries.push(DirEntry {
                    name: entry.file_name().to_string_lossy().into_owned(),
                    is_dir,
                });
            }
            return Ok(entries);
        }

        let ino = vfs.resolve(&abs, true)?;
        let entries = vfs.read_dir(ino)?;
        Ok(entries
            .into_iter()
            .map(|(name, child_ino)| {
                let is_dir = vfs
                    .get(child_ino)
                    .map(|i| matches!(i.data, InodeData::Dir(_)))
                    .unwrap_or(false);
                DirEntry { name, is_dir }
            })
            .collect())
    }

    async fn change_dir(&self, proc: &mut Process, path: &str) -> io::Result<()> {
        let abs = vfs::absolute(&proc.cwd, path)?;
        let vfs = self.vfs.lock().await;

        #[cfg(unix)]
        if let Some(bind) = Self::host_bind(&vfs, &abs) {
            drop(vfs);
            let status = host_beneath::stat(&self.host_target(&bind, true)?)?;
            if !host_beneath::is_dir(&status) {
                return Err(io::Error::new(
                    io::ErrorKind::NotADirectory,
                    "Not a directory",
                ));
            }
            proc.cwd = PathBuf::from(&abs);
            return Ok(());
        }
        #[cfg(not(unix))]
        if let Some((host_path, _ro, _)) = Self::resolve_host(&vfs, &abs) {
            drop(vfs);
            let meta = std::fs::metadata(&host_path)?;
            if !meta.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::NotADirectory,
                    "Not a directory",
                ));
            }
            proc.cwd = PathBuf::from(&abs);
            return Ok(());
        }

        let ino = vfs.resolve(&abs, true)?;
        let inode = vfs.get(ino)?;
        if !matches!(inode.data, InodeData::Dir(_)) {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                "Not a directory",
            ));
        }
        proc.cwd = PathBuf::from(&abs);
        Ok(())
    }

    async fn stat(&self, proc: &Process, path: &str) -> FileStat {
        let Ok(abs) = vfs::absolute(&proc.cwd, path) else {
            return FileStat::default();
        };
        let vfs = self.vfs.lock().await;

        #[cfg(unix)]
        if let Some(bind) = Self::host_bind(&vfs, &abs) {
            drop(vfs);
            return self.bind_stat(&bind, true);
        }
        #[cfg(not(unix))]
        if let Some((host_path, _ro, _)) = Self::resolve_host(&vfs, &abs) {
            drop(vfs);
            #[cfg(not(target_arch = "wasm32"))]
            return host_stat(&host_path).await;
            #[cfg(target_arch = "wasm32")]
            return host_stat_sync(&host_path);
        }

        match vfs.resolve(&abs, true) {
            Ok(ino) => vfs.inode_to_filestat(ino),
            Err(_) => FileStat::default(),
        }
    }

    async fn lstat(&self, proc: &Process, path: &str) -> FileStat {
        let Ok(abs) = vfs::absolute(&proc.cwd, path) else {
            return FileStat::default();
        };
        let vfs = self.vfs.lock().await;

        // `link/` and `link/.` name the directory a link points at, not the link.
        let names_leaf =
            !path.ends_with('/') && !matches!(path.rsplit('/').next(), Some("." | ".."));
        #[cfg(unix)]
        {
            if names_leaf
                && let Some(bind) = Self::host_bind_leaf(&vfs, &abs)
                && let Ok(target) = self.host_target(&bind, false)
                && let Ok(status) = host_beneath::stat(&target)
            {
                return host_beneath::file_stat(&status);
            }
            if let Some(bind) = Self::host_bind(&vfs, &abs) {
                drop(vfs);
                return self.bind_stat(&bind, true);
            }
        }
        #[cfg(not(unix))]
        if names_leaf && let Some((_, _, meta)) = Self::resolve_host_leaf(&vfs, &abs) {
            return host_meta_stat(&meta);
        }
        #[cfg(not(unix))]
        if let Some((host_path, _ro, _)) = Self::resolve_host(&vfs, &abs) {
            drop(vfs);
            #[cfg(not(target_arch = "wasm32"))]
            return host_stat(&host_path).await;
            #[cfg(target_arch = "wasm32")]
            return host_stat_sync(&host_path);
        }

        match vfs.resolve(&abs, false) {
            Ok(ino) => vfs.inode_to_filestat(ino),
            Err(_) => FileStat::default(),
        }
    }

    async fn access(&self, proc: &Process, path: &str, mode: i32) -> bool {
        let Ok(abs) = vfs::absolute(&proc.cwd, path) else {
            return false;
        };
        let vfs = self.vfs.lock().await;

        #[cfg(unix)]
        if let Some(bind) = Self::host_bind(&vfs, &abs) {
            drop(vfs);
            if bind.readonly && mode & ACCESS_W != 0 {
                return false;
            }
            let Ok(status) = self
                .host_target(&bind, true)
                .and_then(|target| host_beneath::stat(&target))
            else {
                return false;
            };
            #[allow(clippy::unnecessary_cast)]
            return mode & ACCESS_W == 0 || status.st_mode as u32 & 0o222 != 0;
        }
        #[cfg(not(unix))]
        if let Some((host_path, ro, _)) = Self::resolve_host(&vfs, &abs) {
            drop(vfs);
            if mode == 0 {
                return std::fs::metadata(&host_path).is_ok();
            }
            if ro && mode & ACCESS_W != 0 {
                return false;
            }
            let meta = match std::fs::metadata(&host_path) {
                Ok(m) => m,
                Err(_) => return false,
            };
            if mode & ACCESS_W != 0 && meta.permissions().readonly() {
                return false;
            }
            return true;
        }
        {
            let ino = match vfs.resolve(&abs, true) {
                Ok(i) => i,
                Err(_) => return false,
            };
            if mode == 0 {
                return true;
            }
            let want =
                ((mode & ACCESS_R) >> 2) << 2 | ((mode & ACCESS_W) >> 1) << 1 | (mode & ACCESS_X);
            vfs.check_permission(ino, LASH_UID, LASH_GID, want as u32)
        }
    }

    async fn canonicalize(&self, proc: &Process, path: &str) -> io::Result<PathBuf> {
        let abs = vfs::absolute(&proc.cwd, path)?;
        let vfs = self.vfs.lock().await;
        // Resolve to verify the path exists and follow symlinks
        let _ = vfs.resolve(&abs, true)?;
        Ok(PathBuf::from(vfs.canonicalize_path(&abs)?))
    }

    async fn is_executable(&self, proc: &Process, path: &str) -> bool {
        let Ok(abs) = vfs::absolute(&proc.cwd, path) else {
            return false;
        };
        let vfs = self.vfs.lock().await;

        #[cfg(unix)]
        if let Some(bind) = Self::host_bind(&vfs, &abs) {
            drop(vfs);
            let status = self.bind_stat(&bind, true);
            return status.is_file && status.mode & 0o111 != 0;
        }
        #[cfg(not(unix))]
        if let Some((_host_path, _ro, _)) = Self::resolve_host(&vfs, &abs) {
            drop(vfs);
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if let Ok(m) = std::fs::metadata(&_host_path) {
                    return m.is_file() && m.mode() & 0o111 != 0;
                }
            }
            return false;
        }

        match vfs.resolve(&abs, true) {
            Ok(ino) => {
                let inode = match vfs.get(ino) {
                    Ok(i) => i,
                    Err(_) => return false,
                };
                matches!(inode.data, InodeData::File(_)) && inode.mode & 0o111 != 0
            }
            Err(_) => false,
        }
    }

    /// Expand a glob pattern relative to the process cwd. Returns sorted matches.
    ///
    /// The list can be incomplete once a limit is reached, so call [`Process::check_limits`]
    /// before using the matches.
    async fn glob(&self, proc: &Process, pattern: &str) -> Vec<String> {
        let Ok(abs_pattern) = vfs::absolute(&proc.cwd, pattern) else {
            return Vec::new();
        };
        let vfs = self.vfs.lock().await;
        let mut results = Vec::new();
        glob_vfs(proc, &vfs, &abs_pattern, &mut results);
        // Convert back to relative if pattern was relative
        if !pattern.starts_with('/') {
            let cwd = format!("{}/", proc.cwd.display());
            results = results
                .into_iter()
                .map(|p| p.strip_prefix(&cwd).unwrap_or(&p).to_string())
                .collect();
        }
        results.sort();
        results
    }

    fn isatty(&self, _fd: i32) -> bool {
        false
    }

    async fn remove_file(&self, proc: &Process, path: &str) -> io::Result<()> {
        let abs = vfs::absolute(&proc.cwd, path)?;
        let vfs = self.vfs.lock().await;
        #[cfg(unix)]
        if let Some((target, ro)) = self.host_target_unlink(&vfs, &abs) {
            drop(vfs);
            if ro {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "read-only bind mount",
                ));
            }
            return host_beneath::remove(&target?, false);
        }
        #[cfg(not(unix))]
        if let Some((host_path, ro)) = Self::resolve_host_unlink(&vfs, &abs) {
            drop(vfs);
            if ro {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "read-only bind mount",
                ));
            }
            return std::fs::remove_file(&host_path);
        }
        Self::check_parent_write(&vfs, &abs)?;
        drop(vfs);
        self.vfs.lock().await.unlink(&abs)
    }

    async fn remove_dir(&self, proc: &Process, path: &str) -> io::Result<()> {
        let abs = vfs::absolute(&proc.cwd, path)?;
        let vfs = self.vfs.lock().await;
        #[cfg(unix)]
        if let Some((target, ro)) = self.host_target_unlink(&vfs, &abs) {
            drop(vfs);
            if ro {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "read-only bind mount",
                ));
            }
            return host_beneath::remove(&target?, true);
        }
        #[cfg(not(unix))]
        if let Some((host_path, ro)) = Self::resolve_host_unlink(&vfs, &abs) {
            drop(vfs);
            if ro {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "read-only bind mount",
                ));
            }
            return std::fs::remove_dir(&host_path);
        }
        Self::check_parent_write(&vfs, &abs)?;
        drop(vfs);
        self.vfs.lock().await.rmdir(&abs)
    }

    async fn create_dir(&self, proc: &Process, path: &str) -> io::Result<()> {
        let abs = vfs::absolute(&proc.cwd, path)?;
        let vfs = self.vfs.lock().await;
        #[cfg(unix)]
        if let Some(bind) = Self::host_bind(&vfs, &abs) {
            drop(vfs);
            if bind.readonly {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "read-only bind mount",
                ));
            }
            return host_beneath::create_dir(&self.host_target(&bind, false)?);
        }
        #[cfg(not(unix))]
        if let Some((host_path, ro, _)) = Self::resolve_host(&vfs, &abs) {
            drop(vfs);
            if ro {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "read-only bind mount",
                ));
            }
            return std::fs::create_dir(&host_path);
        }
        Self::check_parent_write(&vfs, &abs)?;
        drop(vfs);
        self.vfs
            .lock()
            .await
            .mkdir(&abs, 0o755, LASH_UID, LASH_GID)?;
        Ok(())
    }

    async fn rename(&self, proc: &Process, from: &str, to: &str) -> io::Result<()> {
        let abs_from = vfs::absolute(&proc.cwd, from)?;
        let abs_to = vfs::absolute(&proc.cwd, to)?;
        let vfs = self.vfs.lock().await;
        #[cfg(unix)]
        {
            let host_from = Self::host_bind(&vfs, &abs_from);
            let host_to = Self::host_bind(&vfs, &abs_to);
            if host_from.is_none() && host_to.is_none() {
                Self::check_parent_write(&vfs, &abs_from)?;
                Self::check_parent_write(&vfs, &abs_to)?;
            }
            drop(vfs);
            match (host_from, host_to) {
                (Some(HostBind { readonly: true, .. }), _)
                | (_, Some(HostBind { readonly: true, .. })) => Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "read-only bind mount",
                )),
                (Some(hf), Some(ht)) => host_beneath::rename(
                    &self.host_target(&hf, false)?,
                    &self.host_target(&ht, false)?,
                ),
                (None, None) => self.vfs.lock().await.rename(&abs_from, &abs_to),
                _ => Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "cannot rename between host and virtual filesystem",
                )),
            }
        }
        #[cfg(not(unix))]
        {
            let host_from = Self::resolve_host(&vfs, &abs_from);
            let host_to = Self::resolve_host(&vfs, &abs_to);
            if host_from.is_none() && host_to.is_none() {
                Self::check_parent_write(&vfs, &abs_from)?;
                Self::check_parent_write(&vfs, &abs_to)?;
            }
            drop(vfs);
            match (host_from, host_to) {
                (Some((_, true, _)), _) | (_, Some((_, true, _))) => Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "read-only bind mount",
                )),
                (Some((hf, _, _)), Some((ht, _, _))) => std::fs::rename(&hf, &ht),
                (None, None) => self.vfs.lock().await.rename(&abs_from, &abs_to),
                _ => Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "cannot rename between host and virtual filesystem",
                )),
            }
        }
    }

    async fn symlink(&self, proc: &Process, target: &str, link: &str) -> io::Result<()> {
        let abs_link = vfs::absolute(&proc.cwd, link)?;
        if target.is_empty() {
            // An empty target names no file, as in symlink(2).
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "no such file or directory: ''",
            ));
        }
        let mut vfs = self.vfs.lock().await;
        Self::check_parent_write(&vfs, &abs_link)?;
        vfs.symlink(&abs_link, target, LASH_UID, LASH_GID)?;
        Ok(())
    }

    async fn read_link(&self, proc: &Process, path: &str) -> io::Result<String> {
        let abs = vfs::absolute(&proc.cwd, path)?;
        let vfs = self.vfs.lock().await;
        #[cfg(unix)]
        if let Some(bind) = Self::host_bind_leaf(&vfs, &abs) {
            drop(vfs);
            return Ok(host_beneath::read_link(&self.host_target(&bind, false)?)?
                .to_string_lossy()
                .into_owned());
        }
        #[cfg(not(unix))]
        if let Some((host_path, _ro)) = Self::resolve_host_nofollow(&vfs, &abs) {
            drop(vfs);
            return Ok(std::fs::read_link(host_path)?
                .to_string_lossy()
                .into_owned());
        }
        let ino = vfs.resolve(&abs, false)?;
        match &vfs.get(ino)?.data {
            InodeData::Symlink(target) => Ok(target.clone()),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a symbolic link",
            )),
        }
    }

    async fn set_permissions(&self, proc: &Process, path: &str, mode: u32) -> io::Result<()> {
        let abs = vfs::absolute(&proc.cwd, path)?;
        let mut vfs = self.vfs.lock().await;
        #[cfg(unix)]
        if let Some(bind) = Self::host_bind(&vfs, &abs) {
            drop(vfs);
            if bind.readonly {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "read-only bind mount",
                ));
            }
            return host_beneath::set_permissions(&self.host_target(&bind, true)?, mode);
        }
        #[cfg(not(unix))]
        if let Some((host_path, ro, _)) = Self::resolve_host(&vfs, &abs) {
            drop(vfs);
            if ro {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "read-only bind mount",
                ));
            }
            return host_set_permissions(&host_path, mode);
        }
        let ino = vfs.resolve(&abs, true)?;
        let inode = vfs.get_mut(ino)?;
        // Only the file owner can chmod
        if inode.uid != LASH_UID && LASH_UID != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "permission denied",
            ));
        }
        // Preserve the file type bits, replace permission bits
        inode.mode = (inode.mode & 0o170000) | (mode & 0o7777);
        Ok(())
    }

    async fn set_times(&self, proc: &Process, path: &str, times: FileTimes) -> io::Result<()> {
        let abs = vfs::absolute(&proc.cwd, path)?;
        let mut vfs = self.vfs.lock().await;
        #[cfg(unix)]
        if let Some(bind) = Self::host_bind(&vfs, &abs) {
            drop(vfs);
            if bind.readonly {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "read-only bind mount",
                ));
            }
            let specification = [
                host_timespec(times.accessed)?,
                host_timespec(times.modified)?,
            ];
            // As `touch` does, a symbolic link is followed and its target gets the times.
            return host_beneath::set_times(&self.host_target(&bind, true)?, &specification);
        }
        #[cfg(not(unix))]
        if let Some((host_path, ro, _)) = Self::resolve_host(&vfs, &abs) {
            drop(vfs);
            if ro {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "read-only bind mount",
                ));
            }
            return host_set_times(&host_path, times);
        }
        let ino = vfs.resolve(&abs, true)?;
        // As `utimensat` does: the owner may set any time, and a writer may set the current time.
        let explicit = [times.accessed, times.modified]
            .iter()
            .any(|change| matches!(change, TimeChange::To(_)));
        let owner = vfs.get(ino)?.uid == LASH_UID || LASH_UID == 0;
        if !owner && (explicit || !vfs.check_permission(ino, LASH_UID, LASH_GID, 2)) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "permission denied",
            ));
        }
        let now = std::time::SystemTime::now();
        let inode = vfs.get_mut(ino)?;
        for (change, slot) in [
            (times.accessed, &mut inode.atime),
            (times.modified, &mut inode.mtime),
        ] {
            match change {
                TimeChange::Keep => {}
                TimeChange::Now => *slot = now,
                TimeChange::To(time) => *slot = time,
            }
        }
        Ok(())
    }

    fn now(&self) -> std::time::SystemTime {
        std::time::SystemTime::now()
    }

    fn check_url(&self, url: &str) -> io::Result<()> {
        // Match the allowlist on the *parsed* URL, not a raw string prefix.
        // String-prefix matching is fooled by userinfo injection: against an
        // allowlist of `http://127.0.0.1:1234`, the URL
        // `http://127.0.0.1:1234@169.254.169.254/` prefix-matches (the `:` is a
        // boundary char) yet its real host is 169.254.169.254 — a clean IMDS
        // escape. Comparing the parsed scheme/host/port closes that class.
        if let Ok(parsed) = url::Url::parse(url) {
            for prefix in &self.allowed_url_prefixes {
                if url_matches_prefix(&parsed, prefix) {
                    return Ok(());
                }
            }
        }
        match self.default_url_access {
            UrlAccess::Deny if self.allowed_url_prefixes.is_empty() => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "access denied: network access is disabled",
            )),
            UrlAccess::Deny => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "access denied: {} is not in allowed_urls",
                    without_query(url)
                ),
            )),
            UrlAccess::Public => check_url_safe(url),
            UrlAccess::All => check_url_scheme(url),
        }
    }

    fn resolve_credential(&self, url: &str, method: &str) -> Vec<(String, String)> {
        // Match on the parsed URL, which is the one reqwest sends. The parser
        // resolves `..`, `%2e%2e` and `\`, so `/alpha/../beta` is matched as
        // `/beta`. A raw string prefix matched it against a credential for
        // `/alpha/`, and the credential went to `/beta`. Parsed hosts also keep
        // a credential for `api.example.com` off `api.example.com.evil.com`.
        let Ok(parsed) = url::Url::parse(url) else {
            return Vec::new();
        };
        // The reply to TRACE or TRACK is the request itself, so a credential
        // on it reaches the caller. RFC 9110 9.3.8 forbids sending one.
        if crate::http_credentials::echoes_request(method) {
            return Vec::new();
        }
        let method_upper = method.to_uppercase();
        for cred in &self.creds {
            if !url_matches_prefix(&parsed, &cred.url) {
                continue;
            }
            if !cred.methods.is_empty() && !cred.methods.contains(&method_upper) {
                continue;
            }
            match &cred.kind {
                CredKind::Bearer => {
                    return vec![("Authorization".into(), format!("Bearer {}", cred.api_key))];
                }
                CredKind::Query => {
                    // Query params are handled by modifying the URL, not headers
                    // Return a special marker that curl command will interpret
                    if let Some(ref param) = cred.param {
                        return vec![(
                            "__query_param__".into(),
                            url::form_urlencoded::Serializer::new(String::new())
                                .append_pair(param, &cred.api_key)
                                .finish(),
                        )];
                    }
                }
            }
        }
        Vec::new()
    }

    async fn http_request(&self, req: HttpRequest) -> io::Result<HttpResponse> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            // 1. Check URL via self.check_url
            self.check_url(&req.url)?;
            check_host_header(&req)?;

            // 2. Build reqwest client
            let mut builder = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .danger_accept_invalid_certs(req.insecure);
            if crate::http_credentials::preserve_response_encoding() {
                // Preserve the server's Content-Encoding for curl's check, even if an
                // embedding application enables reqwest's optional decoders.
                builder = builder.no_gzip().no_brotli().no_zstd().no_deflate();
            }
            if self.filters_resolved_addresses(&req.url) {
                builder = builder.dns_resolver(std::sync::Arc::new(SafeResolver));
            }
            let client = builder
                .build()
                .map_err(|e| transport_error(io::ErrorKind::Other, e))?;

            // 4. Build the request
            let method: reqwest::Method = req.method.parse().map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("bad HTTP method: {}", req.method),
                )
            })?;
            let mut http_req = client.request(method, &req.url);

            // 5. Set headers (including injected credentials)
            for (name, value) in &req.headers {
                http_req = http_req.header(name.as_str(), value.as_str());
            }

            // 6. Set body
            if let Some(body) = req.body {
                http_req = http_req.body(body);
            }

            // 7. Send
            let mut resp = http_req
                .send()
                .await
                .map_err(|e| transport_error(io::ErrorKind::ConnectionRefused, e))?;

            // 8. Build response
            let status = resp.status().as_u16();
            let version = match resp.version() {
                reqwest::Version::HTTP_11 => "1.1",
                reqwest::Version::HTTP_2 => "2",
                _ => "1.0",
            }
            .to_string();
            let reason = resp.status().canonical_reason().unwrap_or("").to_string();
            let headers: Vec<(String, String)> = resp
                .headers()
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
                .collect();
            let body = if req.max_response > 0 {
                let mut buf = Vec::new();
                while let Some(chunk) = resp
                    .chunk()
                    .await
                    .map_err(|e| transport_error(io::ErrorKind::Other, e))?
                {
                    if buf.len() + chunk.len() > req.max_response {
                        return Err(io::Error::other("response body too large"));
                    }
                    buf.extend_from_slice(&chunk);
                }
                buf
            } else {
                resp.bytes()
                    .await
                    .map_err(|e| transport_error(io::ErrorKind::Other, e))?
                    .to_vec()
            };

            Ok(HttpResponse {
                status,
                headers,
                body,
                version,
                reason,
            })
        }

        #[cfg(target_arch = "wasm32")]
        {
            use wasi::http::outgoing_handler;
            use wasi::http::types::{
                Fields, IncomingBody, Method, OutgoingBody, OutgoingRequest, Scheme,
            };

            // 1. Check URL
            self.check_url(&req.url)?;
            check_host_header(&req)?;

            // 2. Parse URL
            let parsed = url::Url::parse(&req.url)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;

            // 3. Build method
            let method = match req.method.to_uppercase().as_str() {
                "GET" => Method::Get,
                "POST" => Method::Post,
                "PUT" => Method::Put,
                "DELETE" => Method::Delete,
                "PATCH" => Method::Patch,
                "HEAD" => Method::Head,
                other => Method::Other(other.to_string()),
            };

            // 4. Build headers
            let fields = Fields::new();
            for (name, value) in &req.headers {
                let _ = fields.append(&name.to_lowercase(), &value.as_bytes().to_vec());
            }

            // 5. Build scheme, authority, path
            let scheme = if parsed.scheme() == "https" {
                Some(&Scheme::Https)
            } else {
                Some(&Scheme::Http)
            };
            let authority = parsed.host_str().map(|h| {
                if let Some(port) = parsed.port() {
                    format!("{h}:{port}")
                } else {
                    h.to_string()
                }
            });
            let path_and_query = if let Some(q) = parsed.query() {
                format!("{}?{}", parsed.path(), q)
            } else {
                parsed.path().to_string()
            };

            // 6. Create outgoing request
            let out_req = OutgoingRequest::new(fields);
            out_req
                .set_method(&method)
                .map_err(|_| io::Error::new(io::ErrorKind::Other, "failed to set method"))?;
            out_req
                .set_scheme(scheme)
                .map_err(|_| io::Error::new(io::ErrorKind::Other, "failed to set scheme"))?;
            out_req
                .set_authority(authority.as_deref())
                .map_err(|_| io::Error::new(io::ErrorKind::Other, "failed to set authority"))?;
            out_req
                .set_path_with_query(Some(&path_and_query))
                .map_err(|_| io::Error::new(io::ErrorKind::Other, "failed to set path"))?;

            // 7. Write body if present
            if let Some(body_bytes) = &req.body {
                let out_body = out_req.body().map_err(|_| {
                    io::Error::new(io::ErrorKind::Other, "failed to get outgoing body")
                })?;
                let stream = out_body.write().map_err(|_| {
                    io::Error::new(io::ErrorKind::Other, "failed to get write stream")
                })?;
                stream.blocking_write_and_flush(body_bytes).map_err(|e| {
                    io::Error::new(io::ErrorKind::Other, format!("write body: {e:?}"))
                })?;
                drop(stream);
                OutgoingBody::finish(out_body, None)
                    .map_err(|_| io::Error::new(io::ErrorKind::Other, "failed to finish body"))?;
            } else {
                let out_body = out_req.body().map_err(|_| {
                    io::Error::new(io::ErrorKind::Other, "failed to get outgoing body")
                })?;
                OutgoingBody::finish(out_body, None)
                    .map_err(|_| io::Error::new(io::ErrorKind::Other, "failed to finish body"))?;
            }

            // 8. Send request
            let future_resp = outgoing_handler::handle(out_req, None).map_err(|e| {
                io::Error::new(io::ErrorKind::Other, format!("send request: {e:?}"))
            })?;

            // 9. Block until response is ready
            let incoming_resp = loop {
                if let Some(result) = future_resp.get() {
                    break result
                        .map_err(|_| io::Error::new(io::ErrorKind::Other, "response error"))?
                        .map_err(|e| {
                            io::Error::new(io::ErrorKind::Other, format!("HTTP error: {e:?}"))
                        })?;
                }
                // Yield to WASI event loop
                future_resp.subscribe().block();
            };

            // 10. Read response status and headers
            let status = incoming_resp.status();
            let resp_headers: Vec<(String, String)> = incoming_resp
                .headers()
                .entries()
                .into_iter()
                .map(|(k, v)| (k, String::from_utf8_lossy(&v).to_string()))
                .collect();

            // 11. Read response body
            let incoming_body = incoming_resp.consume().map_err(|_| {
                io::Error::new(io::ErrorKind::Other, "failed to consume response body")
            })?;
            let body_stream = incoming_body
                .stream()
                .map_err(|_| io::Error::new(io::ErrorKind::Other, "failed to get body stream"))?;
            let mut body = Vec::new();
            loop {
                match body_stream.read(65536) {
                    Ok(chunk) => {
                        if req.max_response > 0 && body.len() + chunk.len() > req.max_response {
                            return Err(io::Error::new(
                                io::ErrorKind::Other,
                                "response body too large",
                            ));
                        }
                        body.extend_from_slice(&chunk);
                    }
                    Err(wasi::io::streams::StreamError::Closed) => break,
                    Err(e) => {
                        return Err(io::Error::new(
                            io::ErrorKind::Other,
                            format!("read body: {e:?}"),
                        ));
                    }
                }
            }
            drop(body_stream);
            IncomingBody::finish(incoming_body);

            // 12. Map status to reason
            let reason = match status {
                200 => "OK",
                201 => "Created",
                204 => "No Content",
                301 => "Moved Permanently",
                302 => "Found",
                304 => "Not Modified",
                400 => "Bad Request",
                401 => "Unauthorized",
                403 => "Forbidden",
                404 => "Not Found",
                405 => "Method Not Allowed",
                409 => "Conflict",
                500 => "Internal Server Error",
                502 => "Bad Gateway",
                503 => "Service Unavailable",
                _ => "",
            }
            .to_string();

            Ok(HttpResponse {
                status,
                headers: resp_headers,
                body,
                version: "1.1".to_string(),
                reason,
            })
        }
    }
}

#[cfg(not(unix))]
fn host_set_times(_path: &std::path::Path, _times: FileTimes) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "touch cannot set times on this host",
    ))
}

/// The `utimensat` value for one time change.
#[cfg(unix)]
fn host_timespec(change: TimeChange) -> io::Result<libc::timespec> {
    let out_of_range = || io::Error::new(io::ErrorKind::InvalidInput, "time is out of range");
    let (seconds, nanoseconds): (libc::time_t, libc::c_long) = match change {
        TimeChange::Keep => (0, libc::UTIME_OMIT),
        TimeChange::Now => (0, libc::UTIME_NOW),
        TimeChange::To(time) => match time.duration_since(std::time::UNIX_EPOCH) {
            Ok(after) => (
                libc::time_t::try_from(after.as_secs()).map_err(|_| out_of_range())?,
                libc::c_long::from(after.subsec_nanos() as i32),
            ),
            Err(before) => {
                let before = before.duration();
                let seconds =
                    libc::time_t::try_from(before.as_secs()).map_err(|_| out_of_range())?;
                match before.subsec_nanos() {
                    0 => (-seconds, 0),
                    nanoseconds => (
                        -seconds - 1,
                        libc::c_long::from(1_000_000_000 - nanoseconds as i32),
                    ),
                }
            }
        },
    };
    // SAFETY: timespec is a plain C struct, and every field is set below.
    let mut spec: libc::timespec = unsafe { std::mem::zeroed() };
    spec.tv_sec = seconds;
    spec.tv_nsec = nanoseconds;
    Ok(spec)
}

// --- host stat helper ---

#[cfg(not(unix))]
fn host_set_permissions(_path: &std::path::Path, _mode: u32) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "chmod is not supported on this host",
    ))
}

/// The `FileStat` for host metadata.
#[cfg(not(unix))]
fn host_meta_stat(meta: &std::fs::Metadata) -> FileStat {
    FileStat {
        exists: true,
        is_file: meta.is_file(),
        is_dir: meta.is_dir(),
        is_symlink: meta.is_symlink(),
        len: meta.len(),
        is_socket: false,
        is_fifo: false,
        is_block_device: false,
        is_char_device: false,
        mode: {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                meta.mode()
            }
            #[cfg(not(unix))]
            {
                if meta.is_symlink() {
                    0o120777
                } else if meta.is_dir() {
                    0o040755
                } else {
                    0o100644
                }
            }
        },
        #[cfg(unix)]
        dev: std::os::unix::fs::MetadataExt::dev(meta),
        #[cfg(unix)]
        ino: std::os::unix::fs::MetadataExt::ino(meta),
        #[cfg(not(unix))]
        dev: 0,
        #[cfg(not(unix))]
        ino: 0,
        modified: meta.modified().ok(),
        accessed: meta.accessed().ok(),
    }
}

#[cfg(all(not(unix), not(target_arch = "wasm32")))]
async fn host_stat(path: &std::path::Path) -> FileStat {
    match tokio::fs::metadata(path).await {
        Ok(meta) => host_meta_stat(&meta),
        Err(_) => FileStat::default(),
    }
}

#[cfg(target_arch = "wasm32")]
fn host_stat_sync(path: &std::path::Path) -> FileStat {
    match std::fs::metadata(path) {
        Ok(meta) => host_meta_stat(&meta),
        Err(_) => FileStat::default(),
    }
}

// --- device fd helpers ---

fn make_dev_null_fd(proc: &mut Process, flags: &OpenFlags) -> io::Result<Fd> {
    if flags.read {
        let (_tx, rx) = crate::os::pipe(1);
        // tx dropped immediately → reader gets EOF
        proc.alloc_fd(FdKind::ChannelReader {
            rx,
            buf: bytes::Bytes::new(),
        })
    } else {
        let (tx, _rx) = crate::os::pipe(8192);
        // Spawn a drain task
        tokio::task::spawn_local(async move {
            let mut _rx = _rx;
            while _rx.recv().await.is_some() {}
        });
        proc.alloc_fd(FdKind::ChannelWriter {
            tx,
            error_flag: None,
        })
    }
}

fn make_dev_zero_fd(proc: &mut Process, flags: &OpenFlags) -> io::Result<Fd> {
    if flags.write {
        return make_dev_null_fd(proc, flags);
    }
    // Infinite stream of zeros
    let (tx, rx) = crate::os::pipe(1);
    tokio::task::spawn_local(async move {
        let zeros = bytes::Bytes::from(vec![0u8; 4096]);
        while tx.send(zeros.clone()).await.is_ok() {}
    });
    proc.alloc_fd(FdKind::ChannelReader {
        rx,
        buf: bytes::Bytes::new(),
    })
}

fn make_dev_urandom_fd(proc: &mut Process, flags: &OpenFlags) -> io::Result<Fd> {
    if flags.write {
        return make_dev_null_fd(proc, flags);
    }
    // Generate pseudo-random data
    let (tx, rx) = crate::os::pipe(1);
    #[cfg(not(target_arch = "wasm32"))]
    tokio::task::spawn_local(async move {
        use tokio::io::AsyncReadExt;
        if let Ok(mut f) = tokio::fs::File::open("/dev/urandom").await {
            let mut buf = vec![0u8; 4096];
            while let Ok(n) = f.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                if tx
                    .send(bytes::Bytes::copy_from_slice(&buf[..n]))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        }
    });
    #[cfg(target_arch = "wasm32")]
    tokio::task::spawn_local(async move {
        // Simple PRNG fallback for WASM — produce pseudo-random bytes
        // using a basic xorshift seeded from the system time.
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(42);
        let mut state = seed;
        let mut buf = vec![0u8; 4096];
        loop {
            for byte in buf.iter_mut() {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                *byte = state as u8;
            }
            if tx.send(bytes::Bytes::copy_from_slice(&buf)).await.is_err() {
                break;
            }
        }
    });
    proc.alloc_fd(FdKind::ChannelReader {
        rx,
        buf: bytes::Bytes::new(),
    })
}

// --- glob matching for VFS ---

fn glob_vfs(proc: &Process, vfs: &Vfs, pattern: &str, results: &mut Vec<String>) {
    let parts: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
    glob_recurse(proc, vfs, vfs::Ino::from(1u64), "/", &parts, 0, results);
}

fn glob_recurse(
    proc: &Process,
    vfs: &Vfs,
    dir_ino: vfs::Ino,
    dir_path: &str,
    parts: &[&str],
    idx: usize,
    results: &mut Vec<String>,
) {
    if idx >= parts.len() {
        results.push(dir_path.to_string());
        return;
    }
    let pat = parts[idx];
    let is_last = idx == parts.len() - 1;

    let entries = match vfs.read_dir(dir_ino) {
        Ok(e) => e,
        Err(_) => return,
    };

    for (name, child_ino) in &entries {
        // The executor checks the limits again before it uses the results.
        if proc.check_limits().is_some() {
            return;
        }
        if !glob_match_simple(proc, pat, name) {
            continue;
        }
        let child_path = if dir_path == "/" {
            format!("/{name}")
        } else {
            format!("{dir_path}/{name}")
        };
        if is_last {
            results.push(child_path);
        } else {
            // Must be a directory to continue
            if let Ok(inode) = vfs.get(*child_ino)
                && matches!(inode.data, InodeData::Dir(_))
            {
                glob_recurse(proc, vfs, *child_ino, &child_path, parts, idx + 1, results);
            }
        }
    }
}

/// Simple glob matching (supports * and ?). A long match returns false once a limit is reached.
fn glob_match_simple(proc: &Process, pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    glob_match_chars(proc, &p, &t)
}

fn glob_match_chars(proc: &Process, p: &[char], t: &[char]) -> bool {
    let (mut pi, mut ti) = (0, 0);
    let mut steps = 0_usize;
    // Pattern index after the last `*`, and the text index where its run ends.
    let mut star = None;
    while ti < t.len() {
        steps += 1;
        if steps.is_multiple_of(4096) && proc.check_limits().is_some() {
            return false;
        }
        match p.get(pi) {
            Some('*') => {
                pi += 1;
                star = Some((pi, ti));
            }
            Some(&c) if c == '?' || c == t[ti] => {
                pi += 1;
                ti += 1;
            }
            _ => {
                // Let the last `*` take one more character and try again from there.
                let Some((after, end)) = star else {
                    return false;
                };
                pi = after;
                ti = end + 1;
                star = Some((pi, ti));
            }
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

/// Whether a parsed request URL is covered by a `prefix` entry: an allowlist
/// URL or the URL a credential is bound to.
///
/// Matches on parsed components (scheme + host + port + a path-segment prefix),
/// never raw string prefixes — string matching is defeated by userinfo
/// injection (`http://allowed:port@attacker/`). A prefix that fails to parse
/// never matches.
fn url_matches_prefix(url: &url::Url, prefix: &str) -> bool {
    let Ok(p) = url::Url::parse(prefix) else {
        return false;
    };
    if url.scheme() != p.scheme() || url.host() != p.host() {
        return false;
    }
    if url.port_or_known_default() != p.port_or_known_default() {
        return false;
    }
    // Path: the prefix path must cover the request path on a segment boundary,
    // so `/v1` matches `/v1/x` but not `/v10`. An empty/`"/"` prefix path (the
    // common host-only allowlist entry) covers every path.
    let (req, pre) = (url.path(), p.path());
    if pre == "/" || pre.is_empty() {
        return true;
    }
    let boundary = pre.strip_suffix('/').unwrap_or(pre);
    let inside = req == pre
        || (req.starts_with(boundary) && req.as_bytes().get(boundary.len()) == Some(&b'/'));
    inside && !leaves_path_scope(req)
}

/// Check each decoding stage because intermediaries can decode a path more than
/// once. Inspect bytes so non-UTF-8 filenames retain their original boundaries.
fn leaves_path_scope(path: &str) -> bool {
    use std::borrow::Cow;

    let mut bytes = Cow::Borrowed(path.as_bytes());
    // Bound work on deeply nested escapes. Ordinary encoded filenames stabilize
    // after one or two passes, including filenames containing a literal percent.
    for _ in 0..8 {
        if bytes
            .split(|&b| matches!(b, b'/' | b'\\'))
            .any(|segment| segment.split(|&b| b == b';').next() == Some(b".."))
        {
            return true;
        }
        match Cow::from(percent_encoding::percent_decode(&bytes)) {
            Cow::Borrowed(_) => return false,
            Cow::Owned(decoded) => bytes = Cow::Owned(decoded),
        }
    }
    true
}

/// Check if an IP address is private/loopback/link-local/IMDS.
fn is_ip_blocked(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.octets()[..2] == [169, 254]
                // 0.0.0.0/8 ("this network") is reserved and not globally reachable,
                // so curl refuses it by default; allowed_urls can still permit it.
                || v4.octets()[0] == 0
                // Platform metadata endpoints outside the ranges above.
                || v4 == std::net::Ipv4Addr::new(168, 63, 129, 16) // Azure WireServer
                || v4 == std::net::Ipv4Addr::new(100, 100, 100, 200) // Alibaba Cloud metadata
        }
        std::net::IpAddr::V6(v6) => {
            // Loopback (::1)
            if v6.is_loopback() {
                return true;
            }
            // Unspecified (::)
            if v6.is_unspecified() {
                return true;
            }
            // IPv4-mapped (::ffff:x.x.x.x) and IPv4-compatible (::x.x.x.x)
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_ip_blocked(std::net::IpAddr::V4(v4));
            }
            let segs = v6.segments();
            // IPv4-compatible addresses (deprecated but still routable)
            if segs[..6] == [0, 0, 0, 0, 0, 0] && (segs[6] != 0 || segs[7] > 1) {
                let o = v6.octets();
                let v4 = std::net::Ipv4Addr::new(o[12], o[13], o[14], o[15]);
                return is_ip_blocked(std::net::IpAddr::V4(v4));
            }
            // ULA (fc00::/7)
            if segs[0] & 0xfe00 == 0xfc00 {
                return true;
            }
            // Link-local (fe80::/10)
            if segs[0] & 0xffc0 == 0xfe80 {
                return true;
            }
            // IPv4-translated / SIIT (::ffff:0:0:0/96) — check embedded IPv4
            if segs[..6] == [0, 0, 0, 0, 0xffff, 0] {
                let o = v6.octets();
                let v4 = std::net::Ipv4Addr::new(o[12], o[13], o[14], o[15]);
                return is_ip_blocked(std::net::IpAddr::V4(v4));
            }
            // NAT64 well-known prefix (64:ff9b::/96, RFC 6052) — check embedded IPv4
            if segs[..6] == [0x0064, 0xff9b, 0, 0, 0, 0] {
                let o = v6.octets();
                let v4 = std::net::Ipv4Addr::new(o[12], o[13], o[14], o[15]);
                return is_ip_blocked(std::net::IpAddr::V4(v4));
            }
            // NAT64 local-use prefix (64:ff9b:1::/48, RFC 8215) — never globally
            // routed and its embedding offset is operator-chosen, so block it all.
            if segs[0] == 0x0064 && segs[1] == 0xff9b && segs[2] == 0x0001 {
                return true;
            }
            // 6to4 (2002::/16) — check embedded IPv4
            if segs[0] == 0x2002 {
                let v4 = std::net::Ipv4Addr::new(
                    (segs[1] >> 8) as u8,
                    segs[1] as u8,
                    (segs[2] >> 8) as u8,
                    segs[2] as u8,
                );
                return is_ip_blocked(std::net::IpAddr::V4(v4));
            }
            // Teredo (2001:0000::/32) — check embedded IPv4 (bitwise NOT of last 32 bits)
            if segs[0] == 0x2001 && segs[1] == 0x0000 {
                let o = v6.octets();
                let v4 = std::net::Ipv4Addr::new(!o[12], !o[13], !o[14], !o[15]);
                return is_ip_blocked(std::net::IpAddr::V4(v4));
            }
            false
        }
    }
}

/// Whether a host name is refused by name alone (`localhost` and its
/// subdomains), before any resolution.
fn is_blocked_name(name: &str) -> bool {
    let name = name.strip_suffix('.').unwrap_or(name);
    name == "localhost" || name.ends_with(".localhost")
}

/// Check that a URL is `http://` or `https://` and has a host. This is the
/// only check `UrlAccess::All` applies.
fn check_url_scheme(url: &str) -> io::Result<()> {
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "access denied: unsupported scheme in {}",
                without_query(url)
            ),
        ));
    }
    match url::Url::parse(url) {
        Ok(parsed) if parsed.host().is_some() => Ok(()),
        _ => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "access denied: cannot parse host from {}",
                without_query(url)
            ),
        )),
    }
}

/// Check a URL for blocked schemes, hostnames, and IP literals.
/// Does NOT resolve DNS — use `SafeResolver` on the reqwest client for
/// connect-time DNS filtering.
pub fn check_url_safe(url: &str) -> io::Result<()> {
    // Scheme whitelist
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "access denied: unsupported scheme in {}",
                without_query(url)
            ),
        ));
    }
    // Match on the parsed `url::Host` rather than `host_str()` + string parse.
    // `host_str()` keeps IPv6 literals bracketed (`[::1]`), which made the
    // `parse::<IpAddr>()` below fail silently and skip `is_ip_blocked` entirely
    // — a full IPv6 SSRF bypass (incl. IMDS via `[::ffff:169.254.169.254]`).
    // The `Host` enum gives us a real `Ipv4Addr`/`Ipv6Addr` with no brackets.
    let parsed = url::Url::parse(url).map_err(|_| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "access denied: cannot parse host from {}",
                without_query(url)
            ),
        )
    })?;
    match parsed.host() {
        Some(url::Host::Ipv4(v4)) => {
            if is_ip_blocked(std::net::IpAddr::V4(v4)) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("access denied: {v4}"),
                ));
            }
        }
        Some(url::Host::Ipv6(v6)) => {
            if is_ip_blocked(std::net::IpAddr::V6(v6)) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("access denied: {v6}"),
                ));
            }
        }
        Some(url::Host::Domain(d)) => {
            if is_blocked_name(d) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("access denied: {d}"),
                ));
            }
        }
        None => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "access denied: cannot parse host from {}",
                    without_query(url)
                ),
            ));
        }
    }
    Ok(())
}

/// `url` without its query or fragment, for an error message. A `kind = "query"`
/// credential rides in the query, and the agent reads every error message.
fn without_query(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or(url)
}

/// Check `Host`, each `X-Forwarded-Host` entry, and each actual `host` parameter
/// in `Forwarded` against the URL. URL-based access and credential checks do not
/// inspect this proxy metadata. `Forwarded` parameter boundaries and quoted
/// values follow RFC 7239; extension names and text inside quoted values are not
/// host parameters. This check does not model nonstandard interpretations in
/// downstream frameworks or other headers a server may use to select a site.
fn check_host_header(req: &HttpRequest) -> io::Result<()> {
    let refused = |reason: String| io::Error::new(io::ErrorKind::PermissionDenied, reason);
    let url = url::Url::parse(&req.url).map_err(|_| {
        refused(format!(
            "access denied: cannot parse host from {}",
            without_query(&req.url)
        ))
    })?;
    for (name, value) in &req.headers {
        let matches = if name.eq_ignore_ascii_case("host") {
            names_host(&url, value)
        } else if name.eq_ignore_ascii_case("x-forwarded-host") {
            value.split(',').all(|host| names_host(&url, host))
        } else if name.eq_ignore_ascii_case("forwarded") {
            let hosts = forwarded_hosts(value)
                .ok_or_else(|| refused("access denied: malformed Forwarded header".into()))?;
            hosts.iter().all(|host| names_host(&url, host))
        } else {
            continue;
        };
        if !matches {
            return Err(refused(format!(
                "access denied: {name} header {value:?} does not name the host of the URL"
            )));
        }
    }
    Ok(())
}

/// Read actual `host` parameters in a `Forwarded` header, decoding quoted pairs.
/// Delimiters inside quoted strings belong to the value, not the parameter list.
/// Reject unparseable syntax rather than skip a possible host parameter.
fn forwarded_hosts(mut rest: &str) -> Option<Vec<String>> {
    let is_token = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
    let mut hosts = Vec::new();
    loop {
        rest = rest.trim_start_matches([' ', '\t']);
        if rest.is_empty() {
            return Some(hosts);
        }
        // RFC 7239 permits empty pairs, and HTTP lists permit empty elements.
        if rest.starts_with([',', ';']) {
            rest = &rest[1..];
            continue;
        }
        let key_end = rest.bytes().take_while(|b| is_token(*b)).count();
        if key_end == 0 {
            return None;
        }
        let is_host = rest[..key_end].eq_ignore_ascii_case("host");
        rest = rest[key_end..].trim_start_matches([' ', '\t']);
        rest = rest.strip_prefix('=')?.trim_start_matches([' ', '\t']);
        let value = if let Some(quoted) = rest.strip_prefix('"') {
            let mut decoded = String::new();
            let mut chars = quoted.char_indices();
            loop {
                let (i, mut c) = chars.next()?;
                if c == '"' {
                    rest = &quoted[i + 1..];
                    break;
                }
                if c == '\\' {
                    c = chars.next()?.1;
                }
                if c.is_ascii_control() && c != '\t' {
                    return None;
                }
                decoded.push(c);
            }
            decoded
        } else {
            // Keep accepting unquoted `ip:port` and `[v6]` values for every
            // parameter. RFC 7239 wants them quoted, but clients often send
            // `for=192.0.2.43:47011`, and none of these bytes can end a pair.
            let end = rest
                .bytes()
                .take_while(|b| is_token(*b) || matches!(*b, b':' | b'[' | b']'))
                .count();
            if end == 0 {
                return None;
            }
            let value = rest[..end].to_string();
            rest = &rest[end..];
            value
        };
        rest = rest.trim_start_matches([' ', '\t']);
        if !rest.is_empty() && !rest.starts_with([',', ';']) {
            return None;
        }
        if is_host {
            hosts.push(value);
        }
    }
}

/// Whether a `Host` header `value` names `url`'s host, and its port when it gives one.
fn names_host(url: &url::Url, value: &str) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let value = value.trim();
    // An IPv6 literal holds colons, so a port follows only the closing bracket.
    let (name, port) = match value.rsplit_once(':') {
        Some((name, port)) if !port.contains(']') => (name, Some(port)),
        _ => (value, None),
    };
    name.eq_ignore_ascii_case(host)
        && port.is_none_or(|port| port.parse::<u16>().ok() == url.port_or_known_default())
}

/// A reqwest error as an `io::Error`, without the URL reqwest puts in its text.
/// That URL carries a `kind = "query"` credential, and the agent reads every
/// error message.
#[cfg(not(target_arch = "wasm32"))]
fn transport_error(kind: io::ErrorKind, error: reqwest::Error) -> io::Error {
    io::Error::new(kind, error.without_url().to_string())
}

/// A DNS resolver that filters out blocked IPs at resolution time,
/// eliminating TOCTOU between DNS check and connection.
#[cfg(not(target_arch = "wasm32"))]
pub struct SafeResolver;

#[cfg(not(target_arch = "wasm32"))]
impl reqwest::dns::Resolve for SafeResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async move {
            let host = name.as_str();
            let host_port = format!("{host}:0");
            let addrs: Vec<std::net::SocketAddr> = tokio::net::lookup_host(&host_port)
                .await
                .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { Box::new(e) })?
                .collect();
            let safe: Vec<std::net::SocketAddr> = addrs
                .into_iter()
                .filter(|a| !is_ip_blocked(a.ip()))
                .collect();
            if safe.is_empty() {
                return Err(format!("access denied: {host} resolves to blocked address").into());
            }
            Ok(Box::new(safe.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

#[cfg(test)]
mod url_safety_tests {
    use super::{
        check_host_header, check_url_safe, forwarded_hosts, names_host, url_matches_prefix,
    };
    use crate::os::HttpRequest;

    // A1: IPv6 literals (incl. IPv4-mapped IMDS) must be blocked by
    // `check_url_safe` ITSELF — not merely by the SafeResolver/connection
    // backstop. Asserting on the function return value (rather than a curl exit
    // code) is what proves the fix: against the old `host_str()` code these all
    // returned Ok(()) because the bracketed literal failed to parse as an IP.
    #[test]
    fn check_url_safe_blocks_ipv6_literals() {
        for u in [
            "http://[::1]/",                    // loopback
            "http://[::ffff:169.254.169.254]/", // IPv4-mapped IMDS
            "http://[fe80::1]/",                // link-local
            "http://[fc00::1]/",                // ULA
            "http://[::]/",                     // unspecified
        ] {
            assert!(check_url_safe(u).is_err(), "{u} should be blocked");
        }
    }

    #[test]
    fn check_url_safe_blocks_ipv4_and_localhost() {
        for u in [
            "http://169.254.169.254/", // IMDS
            "http://127.0.0.1/",       // loopback
            "http://10.0.0.1/",        // private
            "http://localhost/",       // localhost domain
            "http://x.localhost/",     // .localhost subdomain
            "http://localhost./",      // root-dotted localhost
            "http://LOCALHOST./",      // mixed case, root-dotted
            "http://a.localhost./",    // root-dotted .localhost subdomain
            "ftp://example.com/",      // non-http scheme
        ] {
            assert!(check_url_safe(u).is_err(), "{u} should be blocked");
        }
    }

    #[test]
    fn check_url_safe_blocks_translated_and_platform_metadata_addresses() {
        for u in [
            "http://[64:ff9b::a9fe:a9fe]/", // NAT64 -> 169.254.169.254
            "http://[64:ff9b::169.254.169.254]/",
            "http://[64:ff9b::7f00:1]/",      // NAT64 -> 127.0.0.1
            "http://[64:ff9b::a00:1]/",       // NAT64 -> 10.0.0.1
            "http://[64:ff9b:1::a9fe:a9fe]/", // RFC 8215 local-use NAT64
            "http://[::ffff:0:a9fe:a9fe]/",   // SIIT IPv4-translated
            "http://168.63.129.16/",          // Azure WireServer
            "http://100.100.100.200/",        // Alibaba Cloud metadata
            "http://0.1.2.3/",                // 0.0.0.0/8
        ] {
            assert!(check_url_safe(u).is_err(), "{u} should be blocked");
        }
    }

    #[test]
    fn check_url_safe_allows_public_destinations_behind_nat64_and_shared_space() {
        for u in [
            "http://[64:ff9b::808:808]/", // NAT64 -> 8.8.8.8 stays reachable
            "http://100.64.0.1/",         // RFC 6598 shared space is not metadata
            "http://100.100.100.201/",    // neighbour of the Alibaba endpoint
        ] {
            assert!(check_url_safe(u).is_ok(), "{u} should be allowed");
        }
    }

    // A `kind = "query"` credential rides in the query, so a refusal that
    // names the URL must leave the query out.
    #[test]
    fn check_url_safe_refusals_leave_out_the_query() {
        for u in [
            "ftp://example.com/x?api_key=secret",
            "http://[::1/?api_key=secret",
        ] {
            let err = check_url_safe(u).unwrap_err().to_string();
            assert!(err.starts_with("access denied: "), "{u}: {err}");
            assert!(!err.contains("secret"), "{u}: {err}");
        }
    }

    #[test]
    fn host_header_must_name_the_host_of_the_url() {
        let url = |u: &str| url::Url::parse(u).unwrap();
        let https = url("https://api.example.com/x");
        for value in [
            "api.example.com",
            "API.example.com",
            "api.example.com:443",
            " api.example.com ",
        ] {
            assert!(names_host(&https, value), "{value:?}");
        }
        for value in [
            "",
            "other.example.com",
            "api.example.com.evil.com",
            "api.example.com:8443",
            "api.example.com:x",
        ] {
            assert!(!names_host(&https, value), "{value:?}");
        }
        let port = url("http://127.0.0.1:8080/");
        assert!(names_host(&port, "127.0.0.1:8080"));
        assert!(names_host(&port, "127.0.0.1"));
        assert!(!names_host(&port, "127.0.0.1:80"));
        let v6 = url("http://[::1]:8080/");
        assert!(names_host(&v6, "[::1]:8080"));
        assert!(names_host(&v6, "[::1]"));
        assert!(!names_host(&v6, "[::2]:8080"));
    }

    #[test]
    fn forwarded_hosts_reads_every_host_pair() {
        assert_eq!(forwarded_hosts("host=a.example").unwrap(), ["a.example"]);
        assert_eq!(
            forwarded_hosts(r#"for=192.0.2.1;Host="a.example:8080";proto=https"#).unwrap(),
            ["a.example:8080"]
        );
        assert_eq!(
            forwarded_hosts("host=a.example, for=192.0.2.1;host=b.example").unwrap(),
            ["a.example", "b.example"]
        );
        assert_eq!(
            forwarded_hosts("host=a.example;host=b.example").unwrap(),
            ["a.example", "b.example"]
        );
        assert_eq!(
            forwarded_hosts("host=127.0.0.1:8080,host=[2001:db8::1]:8080").unwrap(),
            ["127.0.0.1:8080", "[2001:db8::1]:8080"]
        );
    }

    #[test]
    fn forwarded_hosts_preserves_quoted_values() {
        for (field, expected) in [
            (
                r#"ext="hello;host=other.example";host=a.example"#,
                "a.example",
            ),
            (
                r#"ext="hello,host=other.example";host=a.example"#,
                "a.example",
            ),
            (
                r#"ext="hello\";host=other.example";host=a.example"#,
                "a.example",
            ),
            (r#"ext="hello\\";host=a.example"#, "a.example"),
            (r#"host="a.ex\ample.com""#, "a.example.com"),
        ] {
            assert_eq!(forwarded_hosts(field).unwrap(), [expected], "{field}");
        }
        for field in [
            "for=192.0.2.1;proto=https",
            r#"ext="hello;host=other.example""#,
            r#"ext="hello,host=other.example""#,
            r#"ext="""#,
            " , ; for=unknown; , ",
        ] {
            assert!(forwarded_hosts(field).unwrap().is_empty(), "{field}");
        }
    }

    #[test]
    fn forwarded_hosts_accepts_unquoted_addresses() {
        for field in [
            "for=192.0.2.43:47011",
            "for=[2001:db8::1]",
            "for=[2001:db8::1]:4711;proto=https",
        ] {
            assert_eq!(forwarded_hosts(field), Some(vec![]), "{field:?}");
        }
        assert_eq!(
            forwarded_hosts("for=192.0.2.43:47011;host=other.example"),
            Some(vec!["other.example".to_string()])
        );
    }

    #[test]
    fn forwarded_hosts_rejects_malformed_fields() {
        for field in [
            "host",
            "host=",
            "=a.example",
            "host=a.example host=other.example",
            r#"host="a.example"host=other.example"#,
            r#"ext="unterminated;host=other.example"#,
            "ext=\"trailing\\",
            r#"ext=bare"quote;host=other.example"#,
            "ext=bad\\escape;host=other.example",
            "ext=bad/value;host=other.example",
            "höst=a.example",
            "ext=\"line\rbreak\";host=a.example",
            "ext=\"line\nbreak\";host=a.example",
            "ext=\"escaped\\\nbreak\";host=a.example",
        ] {
            assert!(forwarded_hosts(field).is_none(), "{field:?}");
        }
    }

    #[test]
    fn host_header_checks_every_forwarded_host() {
        let request = |value: &str| HttpRequest {
            method: "GET".into(),
            url: "https://api.example.com/x".into(),
            headers: vec![("Forwarded".into(), value.into())],
            body: None,
            insecure: false,
            max_response: 0,
        };
        for value in [
            "host=api.example.com",
            r#"host="api.exam\ple.com""#,
            r#"ext="hello;host=other.example";host=api.example.com"#,
            r#"ext="hello,host=other.example""#,
            "for=192.0.2.1;proto=https",
            r#"host=api.example.com,for=192.0.2.2;host="api.example.com:443""#,
        ] {
            assert!(check_host_header(&request(value)).is_ok(), "{value}");
        }
        for value in [
            "host=other.example",
            "host=api.example.com,host=other.example",
            "host=api.example.com;host=other.example",
            r#"ext="hello;host=api.example.com";host=other.example"#,
            r#"host="other\.example""#,
            r#"ext="unterminated;host=api.example.com"#,
        ] {
            let err = check_host_header(&request(value)).unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied, "{value}");
        }
    }

    #[test]
    fn check_url_safe_allows_public_hosts() {
        for u in [
            "http://example.com/",
            "https://example.com/path",
            "http://example.com./",           // root-dotted public host
            "http://[2606:4700:4700::1111]/", // public IPv6 (Cloudflare DNS)
        ] {
            assert!(check_url_safe(u).is_ok(), "{u} should be allowed");
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn safe_resolver_refuses_a_name_that_resolves_to_loopback() {
        use reqwest::dns::Resolve;
        use std::str::FromStr;
        let name = reqwest::dns::Name::from_str("localhost").unwrap();
        assert!(super::SafeResolver.resolve(name).await.is_err());
    }

    fn matches(url: &str, prefix: &str) -> bool {
        url_matches_prefix(&url::Url::parse(url).unwrap(), prefix)
    }

    // A2: userinfo injection must not let an allowlist entry cover a different
    // real host. The `:port@` form is the one the old string-prefix code missed
    // (`:` was a boundary char), reaching IMDS.
    #[test]
    fn allowlist_rejects_userinfo_injection() {
        assert!(!matches(
            "http://127.0.0.1:1234@169.254.169.254/",
            "http://127.0.0.1:1234"
        ));
        assert!(!matches(
            "http://good.example.com@169.254.169.254/",
            "http://good.example.com"
        ));
    }

    #[test]
    fn allowlist_matches_legitimate_urls() {
        // Host-only prefix covers any path.
        assert!(matches("http://h.example.com/a/b", "http://h.example.com"));
        assert!(matches("http://h.example.com/a/b", "http://h.example.com/"));
        // Default-port equivalence (http=80, https=443).
        assert!(matches("http://h.example.com:80/x", "http://h.example.com"));
        assert!(matches(
            "https://h.example.com/x",
            "https://h.example.com:443"
        ));
        // Path-prefix on a segment boundary.
        assert!(matches(
            "http://h.example.com/v1/x",
            "http://h.example.com/v1"
        ));
        assert!(matches(
            "http://h.example.com/v1",
            "http://h.example.com/v1"
        ));
    }

    #[test]
    fn no_credential_for_a_method_that_repeats_the_request() {
        use crate::os::Kernel;
        use crate::vfs_config::{CredKind, ResolvedCred};

        let credential = |methods: Vec<String>| ResolvedCred {
            url: "http://127.0.0.1/".into(),
            methods,
            kind: CredKind::Bearer,
            api_key: "test-value".into(),
            param: None,
        };
        // A credential listed for TRACE is withheld as well.
        for methods in [Vec::new(), vec!["TRACE".into(), "TRACK".into()]] {
            let kernel = super::VfsKernel::new(super::Vfs::new(), vec![credential(methods)]);
            let url = "http://127.0.0.1/v1/";
            for method in ["TRACE", "trace", "Trace", "TRACK", "track", " TRACE "] {
                assert!(
                    kernel.resolve_credential(url, method).is_empty(),
                    "{method}"
                );
            }
        }
        let kernel = super::VfsKernel::new(super::Vfs::new(), vec![credential(Vec::new())]);
        for method in ["GET", "POST", "OPTIONS", "TRACES"] {
            assert!(
                !kernel
                    .resolve_credential("http://127.0.0.1/v1/", method)
                    .is_empty(),
                "{method}"
            );
        }
    }

    #[test]
    fn path_grants_check_decoded_segments() {
        use crate::os::Kernel;
        use crate::vfs_config::{CredKind, ResolvedCred};

        let prefix = "http://127.0.0.1/catalog";
        let credential = ResolvedCred {
            url: prefix.into(),
            methods: vec!["GET".into()],
            kind: CredKind::Bearer,
            api_key: "test-value".into(),
            param: None,
        };
        let mut kernel = super::VfsKernel::new(super::Vfs::new(), vec![credential]);
        kernel.allowed_url_prefixes.push(prefix.into());
        // An ordinary space encoded beyond the inspection limit.
        let deeply_encoded = format!("/catalog/book%{}20list", "25".repeat(8));
        for (path, granted) in [
            ("/catalog", true),
            ("/catalog/book%20list%3Bedition?discount=10%25", true),
            ("/catalogue", false),
            ("/catalog/discount%2520name", true),
            ("/catalog/50%25", true),
            // Both paths stay inside the fixture directory. Only an exact
            // parent segment, visible after two decoding passes, denies a grant.
            ("/catalog/shelf/%252e%252e", false),
            ("/catalog/shelf/%252e%252ebook", true),
            // A decoded backslash also separates the final parent segment.
            ("/catalog/shelf%5C..", false),
            (deeply_encoded.as_str(), false),
        ] {
            let url = format!("http://127.0.0.1{path}");
            assert_eq!(kernel.check_url(&url).is_ok(), granted, "{path}");
            assert_eq!(
                !kernel.resolve_credential(&url, "GET").is_empty(),
                granted,
                "{path}"
            );
            assert!(kernel.resolve_credential(&url, "POST").is_empty());
        }
        let host = "http://127.0.0.1";
        kernel.allowed_url_prefixes = vec![host.into()];
        kernel.creds[0].url = host.into();
        let url = format!("{host}{deeply_encoded}");
        assert!(kernel.check_url(&url).is_ok());
        assert!(!kernel.resolve_credential(&url, "GET").is_empty());
    }

    #[test]
    fn allowlist_rejects_near_misses() {
        // Path prefix must not match across a non-boundary (`/v1` vs `/v10`).
        assert!(!matches(
            "http://h.example.com/v10",
            "http://h.example.com/v1"
        ));
        // Different port.
        assert!(!matches(
            "http://h.example.com:8080/",
            "http://h.example.com:9090"
        ));
        // Different scheme.
        assert!(!matches("http://h.example.com/", "https://h.example.com"));
        // Different host.
        assert!(!matches("http://evil.example.com/", "http://h.example.com"));
    }
}

#[cfg(all(test, unix))]
mod resolve_host_tests {
    use std::io;
    use std::os::unix::ffi::OsStrExt as _;
    use std::os::unix::fs::MetadataExt as _;
    use std::path::{Path, PathBuf};

    use super::VfsKernel;
    use crate::host_beneath::{self, Target};
    use crate::vfs::{InodeData, LASH_GID, LASH_UID, Vfs};

    struct Fixture {
        kernel: VfsKernel,
        vfs: Vfs,
        workspace: PathBuf,
        canonical: PathBuf,
    }

    // A bind at /mnt/deep/ws, reached directly, through /alias, and through /chain -> alias.
    fn fixture(name: &str) -> Fixture {
        let base = std::env::temp_dir().join(format!("resolve-host-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let workspace = base.join("ws");
        let outside = base.join("outside");
        std::fs::create_dir_all(workspace.join("sub")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(workspace.join("real.txt"), "in mount").unwrap();
        std::os::unix::fs::symlink(base.join("absent"), workspace.join("dangle")).unwrap();
        std::os::unix::fs::symlink(&outside, workspace.join("escape")).unwrap();

        let build = || {
            let mut vfs = Vfs::new();
            vfs.mkdir_p("/mnt/deep", 0o755, LASH_UID, LASH_GID).unwrap();
            let source = workspace.to_str().unwrap().to_string();
            vfs.mknod(
                "/mnt/deep/ws",
                InodeData::HostDir(source, false),
                0o100644,
                LASH_UID,
                LASH_GID,
            )
            .unwrap();
            vfs.symlink("/alias", "/mnt/deep/ws", LASH_UID, LASH_GID)
                .unwrap();
            vfs.symlink("/chain", "alias", LASH_UID, LASH_GID).unwrap();
            vfs
        };
        let canonical = std::fs::canonicalize(&workspace).unwrap();
        Fixture {
            kernel: VfsKernel::new(build(), Vec::new()),
            vfs: build(),
            workspace,
            canonical,
        }
    }

    /// Walk to `path` from its pinned bind, following a final symbolic link.
    fn walk(fixture: &Fixture, path: &str) -> Option<io::Result<Target>> {
        let bind = VfsKernel::host_bind(&fixture.vfs, path)?;
        Some(fixture.kernel.host_target(&bind, true))
    }

    /// Whether the walk to `path` reached the host path `expected`, by device and inode.
    #[allow(clippy::unnecessary_cast)]
    fn reaches(fixture: &Fixture, path: &str, expected: &Path) -> bool {
        let same = |status: &libc::stat, at: &Path| {
            std::fs::metadata(at).is_ok_and(|meta| {
                meta.ino() == status.st_ino as u64 && meta.dev() == status.st_dev as u64
            })
        };
        match walk(fixture, path) {
            Some(Ok(target @ Target::Dir(_))) => {
                host_beneath::stat(&target).is_ok_and(|status| same(&status, expected))
            }
            Some(Ok(Target::Entry { parent, name })) => {
                let parent = Target::Dir(parent);
                expected.file_name().map(|leaf| leaf.as_bytes()) == Some(name.as_bytes())
                    && host_beneath::stat(&parent)
                        .is_ok_and(|status| same(&status, expected.parent().unwrap()))
            }
            _ => false,
        }
    }

    fn refused(fixture: &Fixture, path: &str, kind: io::ErrorKind) -> bool {
        matches!(walk(fixture, path), Some(Err(error)) if error.kind() == kind)
    }

    #[test]
    fn existing_and_missing_paths_under_a_bind() {
        let f = fixture("under");
        assert!(reaches(&f, "/mnt/deep/ws", &f.workspace));
        assert!(reaches(
            &f,
            "/mnt/deep/ws/real.txt",
            &f.canonical.join("real.txt")
        ));
        assert!(refused(&f, "/mnt/deep/ws/a/b/c", io::ErrorKind::NotFound));
        assert!(reaches(
            &f,
            "/mnt/deep/ws/sub/missing",
            &f.workspace.join("sub/missing")
        ));
    }

    #[test]
    fn dot_dot_across_a_missing_component() {
        let f = fixture("dotdot");
        assert!(reaches(
            &f,
            "/mnt/deep/ws/missing/../real.txt",
            &f.canonical.join("real.txt")
        ));
        assert!(reaches(
            &f,
            "/mnt/deep/absent/../ws/real.txt",
            &f.canonical.join("real.txt")
        ));
        assert!(walk(&f, "/mnt/deep/ws/missing/../../x").is_none());
    }

    #[test]
    fn symlinks_before_a_missing_tail() {
        let f = fixture("symlinked");
        assert!(reaches(
            &f,
            "/alias/real.txt",
            &f.canonical.join("real.txt")
        ));
        assert!(reaches(&f, "/alias/sub/x", &f.workspace.join("sub/x")));
        assert!(refused(&f, "/chain/a/b", io::ErrorKind::NotFound));
    }

    #[test]
    fn host_symlinks_that_dangle_or_leave_the_bind_are_refused() {
        let f = fixture("refused");
        assert!(refused(
            &f,
            "/mnt/deep/ws/dangle",
            io::ErrorKind::PermissionDenied
        ));
        assert!(refused(
            &f,
            "/mnt/deep/ws/escape",
            io::ErrorKind::PermissionDenied
        ));
        assert!(refused(
            &f,
            "/mnt/deep/ws/escape/f",
            io::ErrorKind::PermissionDenied
        ));
    }

    #[test]
    fn paths_without_a_bind_ancestor_have_no_host_path() {
        let f = fixture("virtual");
        assert!(walk(&f, "/").is_none());
        assert!(walk(&f, "/mnt/deep").is_none());
        assert!(walk(&f, "/mnt/deep/x/y").is_none());
        assert!(walk(&f, "/absent/ws/real.txt").is_none());
    }

    #[test]
    fn a_renamed_bind_source_is_still_the_bind() {
        let f = fixture("renamed");
        let moved = f.workspace.with_file_name("ws.moved");
        std::fs::rename(&f.workspace, &moved).unwrap();
        std::os::unix::fs::symlink(f.workspace.with_file_name("outside"), &f.workspace).unwrap();
        assert!(reaches(
            &f,
            "/mnt/deep/ws/real.txt",
            &moved.join("real.txt")
        ));
    }
}

#[cfg(test)]
mod url_access_tests {
    use super::{Vfs, VfsKernel};
    use crate::os::Kernel;
    use crate::vfs_config::UrlAccess;

    fn kernel(access: UrlAccess, allowed: &[&str]) -> VfsKernel {
        let mut kernel = VfsKernel::new(Vfs::new(), Vec::new());
        kernel.default_url_access = access;
        kernel.allowed_url_prefixes = allowed.iter().map(|s| s.to_string()).collect();
        kernel
    }

    #[test]
    fn each_mode_decides_unlisted_urls() {
        // `deny` and `public` get one allowlisted prefix; `all` must have none.
        let listed = ["http://10.0.0.5:8080/"];
        // (url, deny, public, all)
        let cases = [
            ("http://10.0.0.5:8080/api", true, true, true),
            ("http://10.0.0.6/", false, false, true),
            (
                "http://169.254.169.254/latest/meta-data/",
                false,
                false,
                true,
            ),
            ("http://[::1]/", false, false, true),
            ("http://localhost/", false, false, true),
            ("https://example.com/", false, true, true),
            ("ftp://example.com/", false, false, false),
            ("file:///etc/passwd", false, false, false),
        ];
        for (url, deny, public, all) in cases {
            for (access, allowed, expected) in [
                (UrlAccess::Deny, &listed[..], deny),
                (UrlAccess::Public, &listed[..], public),
                (UrlAccess::All, &[][..], all),
            ] {
                let got = kernel(access, allowed).check_url(url).is_ok();
                assert_eq!(got, expected, "{url} under {access:?}");
            }
        }
    }

    #[test]
    fn only_all_skips_the_resolver_for_a_public_hostname() {
        let url = "https://example.com/";
        assert!(kernel(UrlAccess::Deny, &[url]).filters_resolved_addresses(url));
        assert!(kernel(UrlAccess::Public, &[]).filters_resolved_addresses(url));
        assert!(!kernel(UrlAccess::All, &[]).filters_resolved_addresses(url));
        // The scheme's spelling doesn't change the decision.
        let named = "http://api.example.com/";
        for spelling in [
            "HTTP://api.example.com/",
            "Http://api.example.com/",
            "http:\\\\api.example.com/",
            "http:api.example.com/",
            "http:/api.example.com/",
        ] {
            assert!(
                kernel(UrlAccess::Deny, &[named]).filters_resolved_addresses(spelling),
                "{spelling}"
            );
        }
        // An allowlisted IP literal that the guard would block skips it in
        // every mode, as before.
        let private = "http://10.0.0.5/";
        assert!(!kernel(UrlAccess::Deny, &[private]).filters_resolved_addresses(private));
        assert!(!kernel(UrlAccess::Public, &[private]).filters_resolved_addresses(private));
    }

    #[test]
    fn deny_with_no_allowed_urls_says_the_network_is_off() {
        let err = kernel(UrlAccess::Deny, &[])
            .check_url("https://example.com/x?api_key=secret")
            .unwrap_err();
        assert_eq!(err.to_string(), "access denied: network access is disabled");
    }

    #[test]
    fn deny_names_the_url_without_its_query() {
        let err = kernel(UrlAccess::Deny, &["https://api.example.com/"])
            .check_url("https://example.com/x?api_key=secret")
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "access denied: https://example.com/x is not in allowed_urls"
        );
    }

    #[test]
    fn parses_only_the_three_names() {
        for access in [UrlAccess::Deny, UrlAccess::Public, UrlAccess::All] {
            assert_eq!(access.as_str().parse::<UrlAccess>().unwrap(), access);
        }
        for bad in ["off", "open", "guarded", "Deny", ""] {
            assert!(bad.parse::<UrlAccess>().is_err(), "{bad}");
        }
    }
}

#[cfg(test)]
mod glob_tests {
    use super::{Vfs, VfsKernel, glob_match_simple};
    use crate::os::{Kernel, Process};
    use crate::vfs::{ROOT_GID, ROOT_UID};
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    fn process() -> Process {
        Process::new(PathBuf::from("/"), HashMap::new())
    }

    #[test]
    fn glob_many_stars_without_a_match_is_fast() {
        let pattern = format!("{}b", "*?".repeat(20));
        // On its own thread, so that a slow matcher fails the test instead of holding it up.
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || tx.send(glob_match_simple(&process(), &pattern, &"a".repeat(64))));
        assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Ok(false));
    }

    #[test]
    fn glob_matching_rules() {
        // (pattern, name, matches)
        let cases = [
            ("", "", true),
            ("", "a", false),
            ("*", "", true),
            ("?", "", false),
            ("*ab", "ababab", true),
            ("*ab", "ababa", false),
            ("*a?c", "abababc", true),
            ("a*b*c", "a-b-b-c", true),
            ("a*b*c", "a-c-b", false),
            ("ab**", "ab", true),
            ("ab**?", "ab", false),
            ("*", ".hidden", true),
            ("[ab]1", "[ab]1", true),
            ("[ab]1", "a1", false),
            (r"\*", r"\x", true),
            (r"\*", "*", false),
            ("A*", "abc", false),
            ("?", "é", true),
            ("??", "é", false),
        ];
        for (pattern, name, expected) in cases {
            assert_eq!(
                glob_match_simple(&process(), pattern, name),
                expected,
                "{pattern} {name}"
            );
        }
    }

    #[test]
    fn glob_long_run_of_stars_matches() {
        assert!(glob_match_simple(&process(), &"*".repeat(100_000), "a"));
    }

    #[tokio::test]
    async fn glob_stops_at_the_deadline() {
        let mut vfs = Vfs::new();
        for path in ["/b.txt", "/a.txt", "/c.log"] {
            vfs.create_file(path, 0o644, ROOT_UID, ROOT_GID).unwrap();
        }
        let kernel = VfsKernel::new(vfs, Vec::new());
        let mut proc = process();
        assert_eq!(kernel.glob(&proc, "/*.txt").await, ["/a.txt", "/b.txt"]);

        proc.deadline = Some(tokio::time::Instant::now());
        assert!(kernel.glob(&proc, "/*.txt").await.is_empty());
    }

    #[test]
    fn glob_long_match_stops_at_the_deadline() {
        let name = "a".repeat(10_000);
        let mut proc = process();
        assert!(glob_match_simple(&proc, "*", &name));

        proc.deadline = Some(tokio::time::Instant::now());
        assert!(!glob_match_simple(&proc, "*", &name));
    }
}
