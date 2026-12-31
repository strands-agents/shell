//! An outside consumer that supplies its own [`Kernel`].
//!
//! `MemKernel` is a small in-memory backend written only against the public
//! API. It does not wrap `VfsKernel`. It implements every required trait
//! method with `&str` paths and leaves the network methods at their defaults.
//! The tests drive it through `Shell::with_kernel` and check the results on
//! the backend itself.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use bytes::Bytes;
use strands_shell::os::{
    DirEntry, Fd, FdKind, FileStat, HttpRequest, HttpResponse, Kernel, OpenFlags, Process,
    SystemInfo, pipe,
};
use strands_shell::parser::{self, CommandLine, Connector, Item, Redirect, WordPart};
use strands_shell::vfs;
use strands_shell::{
    BindInfo, CredInfo, CredKind, FileInfo, FileOpErrorKind, LimitsInfo, Output, Shell, ShellConfig,
};

#[derive(Default)]
struct Tree {
    files: BTreeMap<String, Vec<u8>>,
    dirs: BTreeSet<String>,
}

/// An in-memory backend. Paths under `/ro` refuse writes. Paths under
/// `/work/sealed` refuse lookups and writes, and paths under `/work/blind`
/// refuse lookups only. `/closed` refuses a lookup of itself, not of what is
/// below it, and `/alias` is a symlink to it. `/closed/home/self` is a symlink
/// to its folder that refuses each lookup of the link itself.
struct MemKernel {
    tree: Arc<Mutex<Tree>>,
}

impl MemKernel {
    fn new() -> Arc<Self> {
        let mut tree = Tree::default();
        for dir in ["/", "/work", "/ro"] {
            tree.dirs.insert(dir.to_string());
        }
        tree.files
            .insert("/work/notes.txt".into(), b"alpha\nbeta\n".to_vec());
        tree.files
            .insert("/ro/fixed.txt".into(), b"fixed\n".to_vec());
        Arc::new(Self {
            tree: Arc::new(Mutex::new(tree)),
        })
    }

    fn file(&self, path: &str) -> Option<Vec<u8>> {
        self.tree.lock().unwrap().files.get(path).cloned()
    }

    fn has_dir(&self, path: &str) -> bool {
        self.tree.lock().unwrap().dirs.contains(path)
    }
}

fn parent(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) => "/",
        Some(i) => &path[..i],
        None => "/",
    }
}

fn not_found() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, "no such file or directory")
}

fn under(path: &str, root: &str) -> bool {
    path == root || path.starts_with(&format!("{root}/"))
}

fn lookup_refused(path: &str) -> bool {
    path == "/closed"
        || ["/work/sealed", "/work/blind", "/t/sealed"]
            .iter()
            .any(|root| under(path, root))
}

/// Whether `path` is a symlink that the kernel follows, but does not let anyone read.
fn hides_its_target(path: &str) -> bool {
    ["/self", "/own", "/far", "/twice", "/veiled"]
        .iter()
        .any(|name| path.ends_with(name))
}

/// The absolute path that `path` names, with `/alias` followed.
fn located(proc: &Process, path: &str) -> io::Result<String> {
    let mut abs = vfs::absolute(&proc.cwd, path)?;
    for (link, target) in [
        ("/closed/home/self", "/closed/home"),
        ("/closed/home/own", "/closed/home/a.txt"),
        ("/closed/home/far", "/work/deep/dir"),
        ("/closed/home/twice", "/work/veiled"),
    ] {
        abs = abs.replacen(link, target, 1);
    }
    if under(&abs, "/alias") {
        return Ok(abs.replacen("/alias", "/closed", 1));
    }
    Ok(abs)
}

fn refused(path: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, format!("refused '{path}'"))
}

fn refuse_read_only(path: &str) -> io::Result<()> {
    if path == "/ro" || path.starts_with("/ro/") {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "read-only backend path",
        ));
    }
    Ok(())
}

#[async_trait]
impl Kernel for MemKernel {
    fn new_process(&self) -> Process {
        let mut env = HashMap::new();
        env.insert("HOME".to_string(), "/work".to_string());
        env.insert("PWD".to_string(), "/work".to_string());
        env.insert("PATH".to_string(), "/bin".to_string());
        env.insert("GREETING".to_string(), "from-kernel".to_string());
        Process::new(PathBuf::from("/work"), env)
    }

    async fn open(&self, proc: &mut Process, path: &str, flags: OpenFlags) -> io::Result<Fd> {
        let abs = vfs::absolute(&proc.cwd, path)?;
        if flags.write {
            refuse_read_only(&abs)?;
            {
                let mut tree = self.tree.lock().unwrap();
                if !tree.dirs.contains(parent(&abs)) {
                    return Err(not_found());
                }
                if tree.dirs.contains(&abs) {
                    return Err(io::Error::other("is a directory"));
                }
                let entry = tree.files.entry(abs.clone()).or_default();
                if flags.truncate && !flags.append {
                    entry.clear();
                }
            }
            let (tx, mut rx) = pipe(64);
            let fd = proc.alloc_fd(FdKind::ChannelWriter {
                tx,
                error_flag: None,
            })?;
            let tree = self.tree.clone();
            tokio::task::spawn_local(async move {
                while let Some(chunk) = rx.recv().await {
                    if let Some(file) = tree.lock().unwrap().files.get_mut(&abs) {
                        file.extend_from_slice(&chunk);
                    }
                }
            });
            return Ok(fd);
        }
        let data = self.file(&abs).ok_or_else(not_found)?;
        let (tx, rx) = pipe(data.len().max(1));
        let _ = tx.send(Bytes::from(data)).await;
        drop(tx);
        proc.alloc_fd(FdKind::ChannelReader {
            rx,
            buf: Bytes::new(),
        })
    }

    async fn list_dir(&self, proc: &Process, path: &str) -> io::Result<Vec<DirEntry>> {
        let abs = vfs::absolute(&proc.cwd, path)?;
        let tree = self.tree.lock().unwrap();
        if !tree.dirs.contains(&abs) {
            return Err(not_found());
        }
        let mut out: Vec<DirEntry> = Vec::new();
        for dir in tree.dirs.iter().filter(|d| *d != "/" && parent(d) == abs) {
            out.push(DirEntry {
                name: dir.rsplit('/').next().unwrap().to_string(),
                is_dir: true,
                is_file: false,
            });
        }
        for file in tree.files.keys().filter(|f| parent(f) == abs) {
            out.push(DirEntry {
                name: file.rsplit('/').next().unwrap().to_string(),
                is_dir: false,
                is_file: true,
            });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    async fn change_dir(&self, proc: &mut Process, path: &str) -> io::Result<()> {
        let abs = vfs::absolute(&proc.cwd, path)?;
        if !self.has_dir(&abs) {
            return Err(not_found());
        }
        proc.cwd = PathBuf::from(abs);
        Ok(())
    }

    async fn stat(&self, proc: &Process, path: &str) -> FileStat {
        let Ok(abs) = located(proc, path) else {
            return FileStat::default();
        };
        let tree = self.tree.lock().unwrap();
        if lookup_refused(&abs) {
            FileStat::default()
        } else if let Some(data) = tree.files.get(&abs) {
            FileStat {
                exists: true,
                is_file: true,
                len: data.len() as u64,
                mode: 0o100644,
                ..FileStat::default()
            }
        } else if tree.dirs.contains(&abs) {
            FileStat {
                exists: true,
                is_dir: true,
                mode: 0o040755,
                ..FileStat::default()
            }
        } else {
            FileStat::default()
        }
    }

    async fn lstat(&self, proc: &Process, path: &str) -> FileStat {
        if hides_its_target(path) {
            return FileStat {
                exists: path.ends_with("/veiled"),
                is_symlink: path.ends_with("/veiled"),
                ..FileStat::default()
            };
        }
        self.stat(proc, path).await
    }

    async fn access(&self, proc: &Process, path: &str, _mode: i32) -> bool {
        self.stat(proc, path).await.exists
    }

    async fn canonicalize(&self, proc: &Process, path: &str) -> io::Result<PathBuf> {
        let abs = located(proc, path)?;
        if lookup_refused(&abs) {
            Err(refused(&abs))
        } else if abs.ends_with("/veiled") {
            Ok(PathBuf::from(abs))
        } else if self.stat(proc, &abs).await.exists {
            Ok(PathBuf::from(abs))
        } else {
            Err(not_found())
        }
    }

    async fn is_executable(&self, _proc: &Process, _path: &str) -> bool {
        false
    }

    fn isatty(&self, _fd: i32) -> bool {
        false
    }

    async fn remove_file(&self, proc: &Process, path: &str) -> io::Result<()> {
        let abs = vfs::absolute(&proc.cwd, path)?;
        refuse_read_only(&abs)?;
        let mut tree = self.tree.lock().unwrap();
        tree.files.remove(&abs).map(|_| ()).ok_or_else(not_found)
    }

    async fn remove_dir(&self, proc: &Process, path: &str) -> io::Result<()> {
        let abs = vfs::absolute(&proc.cwd, path)?;
        refuse_read_only(&abs)?;
        let mut tree = self.tree.lock().unwrap();
        if tree.dirs.remove(&abs) {
            Ok(())
        } else {
            Err(not_found())
        }
    }

    async fn create_dir(&self, proc: &Process, path: &str) -> io::Result<()> {
        let abs = vfs::absolute(&proc.cwd, path)?;
        refuse_read_only(&abs)?;
        if under(&abs, "/work/sealed") {
            return Err(refused(&abs));
        }
        let mut tree = self.tree.lock().unwrap();
        if !tree.dirs.contains(parent(&abs)) {
            return Err(not_found());
        }
        if tree.dirs.contains(&abs) || tree.files.contains_key(&abs) {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, "file exists"));
        }
        tree.dirs.insert(abs);
        Ok(())
    }

    async fn rename(&self, proc: &Process, from: &str, to: &str) -> io::Result<()> {
        let (from, to) = (
            vfs::absolute(&proc.cwd, from)?,
            vfs::absolute(&proc.cwd, to)?,
        );
        refuse_read_only(&from)?;
        refuse_read_only(&to)?;
        let mut tree = self.tree.lock().unwrap();
        let data = tree.files.remove(&from).ok_or_else(not_found)?;
        tree.files.insert(to, data);
        Ok(())
    }

    async fn symlink(&self, _proc: &Process, _target: &str, _link: &str) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "no symlinks"))
    }

    async fn read_link(&self, proc: &Process, path: &str) -> io::Result<String> {
        match located(proc, path)?.as_str() {
            _ if hides_its_target(path) => Err(refused(path)),
            path if lookup_refused(path) => Err(refused(path)),
            "/closed/home/link" => Ok("a.txt".into()),
            "/closed/home/out" => Ok("/work/sealed/x".into()),
            "/closed/up" => Ok("/../work".into()),
            "/closed/near" => Ok("b.txt".into()),
            "/closed/home/top" => Ok("/work".into()),
            _ => Err(io::Error::new(io::ErrorKind::Unsupported, "no symlinks")),
        }
    }

    async fn set_permissions(&self, _proc: &Process, _path: &str, _mode: u32) -> io::Result<()> {
        Ok(())
    }

    fn now(&self) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000)
    }

    fn uname(&self) -> SystemInfo {
        SystemInfo {
            kernel_name: "Darwin".into(),
            node_name: "studio".into(),
            kernel_release: "24.6.0".into(),
            kernel_version: "Darwin Kernel Version 24.6.0".into(),
            machine: "arm64".into(),
            operating_system: "macOS".into(),
        }
    }
}

/// A `MemKernel` that records each path lookup and listing, answers [`Kernel::try_stat`]
/// with one lookup, and refuses to list each folder named `private*`. It looks up
/// `/work/vanished` as missing. Without `knows_files`, it lists no entry as a regular file. After
/// `reads_left` listings, lookups and opens it refuses the rest.
struct CountingKernel {
    inner: Arc<MemKernel>,
    lookups: Mutex<Vec<String>>,
    knows_files: bool,
    reads_left: Mutex<usize>,
}

impl CountingKernel {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: MemKernel::new(),
            lookups: Mutex::new(Vec::new()),
            knows_files: true,
            reads_left: Mutex::new(usize::MAX),
        })
    }

    fn spend_read(&self, abs: &str) -> io::Result<()> {
        let mut left = self.reads_left.lock().unwrap();
        *left = left.checked_sub(1).ok_or_else(|| refused(abs))?;
        Ok(())
    }

    fn record(&self, proc: &Process, path: &str) {
        if let Ok(abs) = vfs::absolute(&proc.cwd, path) {
            self.lookups.lock().unwrap().push(abs);
        }
    }

    fn lookups_of(&self, path: &str) -> usize {
        self.lookups
            .lock()
            .unwrap()
            .iter()
            .filter(|p| *p == path)
            .count()
    }
}

#[async_trait]
impl Kernel for CountingKernel {
    fn new_process(&self) -> Process {
        self.inner.new_process()
    }

    async fn open(&self, proc: &mut Process, path: &str, flags: OpenFlags) -> io::Result<Fd> {
        let abs = vfs::absolute(&proc.cwd, path)?;
        if flags.read {
            self.spend_read(&abs)?;
            if lookup_refused(&abs) {
                return Err(refused(&abs));
            }
        }
        self.inner.open(proc, path, flags).await
    }

    async fn list_dir(&self, proc: &Process, path: &str) -> io::Result<Vec<DirEntry>> {
        let abs = vfs::absolute(&proc.cwd, path)?;
        self.lookups.lock().unwrap().push(format!("list {abs}"));
        self.spend_read(&abs)?;
        if abs.contains("/private") {
            return Err(refused(&abs));
        }
        let mut entries = self.inner.list_dir(proc, path).await?;
        for entry in &mut entries {
            entry.is_file &= self.knows_files;
        }
        Ok(entries)
    }

    async fn change_dir(&self, proc: &mut Process, path: &str) -> io::Result<()> {
        self.inner.change_dir(proc, path).await
    }

    async fn stat(&self, proc: &Process, path: &str) -> FileStat {
        self.record(proc, path);
        self.inner.stat(proc, path).await
    }

    async fn lstat(&self, proc: &Process, path: &str) -> FileStat {
        self.record(proc, path);
        self.inner.lstat(proc, path).await
    }

    async fn access(&self, proc: &Process, path: &str, mode: i32) -> bool {
        self.record(proc, path);
        self.inner.access(proc, path, mode).await
    }

    async fn canonicalize(&self, proc: &Process, path: &str) -> io::Result<PathBuf> {
        self.record(proc, path);
        self.inner.canonicalize(proc, path).await
    }

    async fn try_stat(&self, proc: &Process, path: &str) -> io::Result<FileStat> {
        self.record(proc, path);
        let abs = vfs::absolute(&proc.cwd, path)?;
        self.spend_read(&abs)?;
        if lookup_refused(&abs) {
            return Err(refused(&abs));
        }
        if abs == "/work/vanished" {
            return Err(not_found());
        }
        let stat = self.inner.stat(proc, &abs).await;
        if stat.exists {
            Ok(stat)
        } else {
            Err(not_found())
        }
    }

    async fn is_executable(&self, proc: &Process, path: &str) -> bool {
        self.inner.is_executable(proc, path).await
    }

    fn isatty(&self, fd: i32) -> bool {
        self.inner.isatty(fd)
    }

    async fn remove_file(&self, proc: &Process, path: &str) -> io::Result<()> {
        self.inner.remove_file(proc, path).await
    }

    async fn remove_dir(&self, proc: &Process, path: &str) -> io::Result<()> {
        self.inner.remove_dir(proc, path).await
    }

    async fn create_dir(&self, proc: &Process, path: &str) -> io::Result<()> {
        self.inner.create_dir(proc, path).await
    }

    async fn rename(&self, proc: &Process, from: &str, to: &str) -> io::Result<()> {
        self.inner.rename(proc, from, to).await
    }

    async fn symlink(&self, proc: &Process, target: &str, link: &str) -> io::Result<()> {
        self.inner.symlink(proc, target, link).await
    }

    async fn read_link(&self, proc: &Process, path: &str) -> io::Result<String> {
        self.inner.read_link(proc, path).await
    }

    async fn set_permissions(&self, proc: &Process, path: &str, mode: u32) -> io::Result<()> {
        self.inner.set_permissions(proc, path, mode).await
    }

    fn now(&self) -> SystemTime {
        self.inner.now()
    }
}

/// A backend that offers a header credential and a query credential for every
/// request, whatever its method, and records each credential lookup and each
/// request `curl` hands it.
struct CredentialKernel {
    inner: Arc<MemKernel>,
    lookups: Mutex<Vec<(String, String)>>,
    sent: Mutex<Vec<SentRequest>>,
}

/// A request's method, URL and headers, as `curl` handed them to the kernel.
type SentRequest = (String, String, Vec<(String, String)>);

#[async_trait]
impl Kernel for CredentialKernel {
    fn new_process(&self) -> Process {
        self.inner.new_process()
    }

    async fn open(&self, proc: &mut Process, path: &str, flags: OpenFlags) -> io::Result<Fd> {
        self.inner.open(proc, path, flags).await
    }

    async fn list_dir(&self, proc: &Process, path: &str) -> io::Result<Vec<DirEntry>> {
        self.inner.list_dir(proc, path).await
    }

    async fn change_dir(&self, proc: &mut Process, path: &str) -> io::Result<()> {
        self.inner.change_dir(proc, path).await
    }

    async fn stat(&self, proc: &Process, path: &str) -> FileStat {
        self.inner.stat(proc, path).await
    }

    async fn lstat(&self, proc: &Process, path: &str) -> FileStat {
        self.inner.lstat(proc, path).await
    }

    async fn access(&self, proc: &Process, path: &str, mode: i32) -> bool {
        self.inner.access(proc, path, mode).await
    }

    async fn canonicalize(&self, proc: &Process, path: &str) -> io::Result<PathBuf> {
        self.inner.canonicalize(proc, path).await
    }

    async fn try_stat(&self, proc: &Process, path: &str) -> io::Result<FileStat> {
        self.inner.try_stat(proc, path).await
    }

    async fn is_executable(&self, proc: &Process, path: &str) -> bool {
        self.inner.is_executable(proc, path).await
    }

    fn isatty(&self, fd: i32) -> bool {
        self.inner.isatty(fd)
    }

    async fn remove_file(&self, proc: &Process, path: &str) -> io::Result<()> {
        self.inner.remove_file(proc, path).await
    }

    async fn remove_dir(&self, proc: &Process, path: &str) -> io::Result<()> {
        self.inner.remove_dir(proc, path).await
    }

    async fn create_dir(&self, proc: &Process, path: &str) -> io::Result<()> {
        self.inner.create_dir(proc, path).await
    }

    async fn rename(&self, proc: &Process, from: &str, to: &str) -> io::Result<()> {
        self.inner.rename(proc, from, to).await
    }

    async fn symlink(&self, proc: &Process, target: &str, link: &str) -> io::Result<()> {
        self.inner.symlink(proc, target, link).await
    }

    async fn read_link(&self, proc: &Process, path: &str) -> io::Result<String> {
        self.inner.read_link(proc, path).await
    }

    async fn set_permissions(&self, proc: &Process, path: &str, mode: u32) -> io::Result<()> {
        self.inner.set_permissions(proc, path, mode).await
    }

    fn resolve_credential(&self, url: &str, method: &str) -> Vec<(String, String)> {
        self.lookups
            .lock()
            .unwrap()
            .push((url.to_string(), method.to_string()));
        vec![
            ("Authorization".into(), "Bearer edition-2026".into()),
            ("__query_param__".into(), "api_key=fake-query-value".into()),
        ]
    }

    async fn http_request(&self, req: HttpRequest) -> io::Result<HttpResponse> {
        self.sent
            .lock()
            .unwrap()
            .push((req.method.clone(), req.url.clone(), req.headers.clone()));
        Ok(HttpResponse {
            status: 200,
            headers: Vec::new(),
            body: b"ok".to_vec(),
            version: "1.1".into(),
            reason: "OK".into(),
        })
    }

    fn now(&self) -> SystemTime {
        self.inner.now()
    }
}

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    tokio::task::LocalSet::new().block_on(&rt, future)
}

/// Yield until the backend's write task commits `path`, or give up.
async fn committed(kernel: &MemKernel, path: &str, expected: &[u8]) -> Option<Vec<u8>> {
    for _ in 0..1024 {
        if kernel.file(path).as_deref() == Some(expected) {
            break;
        }
        tokio::task::yield_now().await;
    }
    kernel.file(path)
}

fn shell_over(kernel: &Arc<MemKernel>) -> Shell {
    let dyn_kernel: Arc<dyn Kernel> = kernel.clone();
    Shell::with_kernel(dyn_kernel)
}

#[test]
fn shell_starts_with_the_kernel_process() {
    let kernel = MemKernel::new();
    let mut shell = shell_over(&kernel);
    assert_eq!(shell.get_env("GREETING"), Some("from-kernel"));
    block_on(async {
        let out: Output = shell.run("pwd; echo \"$GREETING\" \"$HOME\"").await;
        assert_eq!(out.status, 0);
        assert_eq!(out.stdout, "/work\nfrom-kernel /work\n");
        assert_eq!(out.stderr, "");
    });
}

#[test]
fn uname_describes_the_kernel_system() {
    let kernel = MemKernel::new();
    let mut shell = shell_over(&kernel);
    block_on(async {
        let out = shell.run("uname -a").await;
        assert_eq!(
            out.stdout,
            "Darwin studio 24.6.0 Darwin Kernel Version 24.6.0 arm64 macOS\n"
        );
    });
}

#[test]
fn hostname_falls_back_to_the_kernel_node_name() {
    let kernel = MemKernel::new();
    let mut shell = shell_over(&kernel);
    block_on(async {
        let out = shell.run("uname -n; hostname").await;
        assert_eq!(out.stdout, "studio\nstudio\n");
    });
}

#[test]
fn commands_read_backend_bytes() {
    let kernel = MemKernel::new();
    let mut shell = shell_over(&kernel);
    block_on(async {
        let out = shell.run("cat notes.txt | wc -l").await;
        assert_eq!(
            (out.status, out.stdout.trim(), out.stderr.as_str()),
            (0, "2", "")
        );

        let out = shell.run("grep beta /work/notes.txt").await;
        assert_eq!((out.status, out.stdout.as_str()), (0, "beta\n"));

        let out = shell.run("cat /ro/fixed.txt").await;
        assert_eq!((out.status, out.stdout.as_str()), (0, "fixed\n"));
    });
}

#[test]
fn redirects_and_directory_changes_reach_the_backend() {
    let kernel = MemKernel::new();
    let mut shell = shell_over(&kernel);
    block_on(async {
        let out = shell.run("echo one > out.txt; echo two >> out.txt").await;
        assert_eq!((out.status, out.stdout.as_str()), (0, ""));
        assert_eq!(
            committed(&kernel, "/work/out.txt", b"one\ntwo\n").await,
            Some(b"one\ntwo\n".to_vec())
        );

        let out = shell.run("mkdir sub && cd sub && pwd").await;
        assert_eq!((out.status, out.stdout.as_str()), (0, "/work/sub\n"));
        assert!(kernel.has_dir("/work/sub"));

        let out = shell
            .run("mv ../out.txt moved.txt && rm ../notes.txt")
            .await;
        assert_eq!(out.status, 0, "stderr: {}", out.stderr);
        assert_eq!(kernel.file("/work/out.txt"), None);
        assert_eq!(kernel.file("/work/notes.txt"), None);
        assert_eq!(
            kernel.file("/work/sub/moved.txt"),
            Some(b"one\ntwo\n".to_vec())
        );
    });
}

#[test]
fn mkdir_p_below_a_refused_ancestor_names_the_target() {
    let kernel = MemKernel::new();
    let mut shell = shell_over(&kernel);
    block_on(async {
        let out = shell.run("mkdir -p /work/sealed/x").await;
        assert_ne!(out.status, 0);
        assert!(out.stderr.contains("'/work/sealed/x'"), "{}", out.stderr);
        assert!(!out.stderr.contains("'/work/sealed'"), "{}", out.stderr);
        assert!(!kernel.has_dir("/work/sealed"));
        assert!(!kernel.has_dir("/work/sealed/x"));
    });
}

#[test]
fn mkdir_p_does_not_create_an_ancestor_it_cannot_look_up() {
    let kernel = MemKernel::new();
    let mut shell = shell_over(&kernel);
    block_on(async {
        let out = shell.run("mkdir -p /work/blind/x/y").await;
        assert_ne!(out.status, 0);
        assert!(!kernel.has_dir("/work/blind"));
        assert!(!kernel.has_dir("/work/blind/x"));
        assert!(!kernel.has_dir("/work/blind/x/y"));
    });
}

#[test]
fn mkdir_p_without_refusals_is_unchanged() {
    let kernel = MemKernel::new();
    let mut shell = shell_over(&kernel);
    block_on(async {
        let out = shell.run("mkdir -p /work/a/b/c rel/one/").await;
        assert_eq!((out.status, out.stderr.as_str()), (0, ""));
        for dir in [
            "/work/a",
            "/work/a/b",
            "/work/a/b/c",
            "/work/rel",
            "/work/rel/one",
        ] {
            assert!(kernel.has_dir(dir), "{dir}");
        }

        let out = shell.run("mkdir -p /work /work/a/b").await;
        assert_eq!((out.status, out.stderr.as_str()), (0, ""));

        let out = shell.run("mkdir -p /work/notes.txt").await;
        assert_eq!(out.status, 1);
        assert!(!out.stderr.is_empty());

        let out = shell.run("mkdir -p /work/notes.txt/x/y").await;
        assert_eq!(out.status, 1);
        assert!(!kernel.has_dir("/work/notes.txt/x"));
        assert_eq!(
            kernel.file("/work/notes.txt"),
            Some(b"alpha\nbeta\n".to_vec())
        );

        let out = shell.run("mkdir -p /ro/new").await;
        assert_eq!(out.status, 1);
        assert!(
            out.stderr.contains("read-only backend path"),
            "{}",
            out.stderr
        );
        assert!(!kernel.has_dir("/ro/new"));
    });
}

#[test]
fn mkdir_p_looks_up_each_ancestor_once() {
    let kernel = CountingKernel::new();
    let dyn_kernel: Arc<dyn Kernel> = kernel.clone();
    let mut shell = Shell::with_kernel(dyn_kernel);
    block_on(async {
        let out = shell.run("mkdir -p /work/a/b/c").await;
        assert_eq!((out.status, out.stderr.as_str()), (0, ""));
        assert!(kernel.inner.has_dir("/work/a/b/c"));

        let out = shell.run("mkdir -p /work/blind/x/y").await;
        assert_ne!(out.status, 0);
        assert!(!kernel.inner.has_dir("/work/blind"));
        assert!(!kernel.inner.has_dir("/work/blind/x"));
    });
    for (path, kind) in [
        ("/work/a", "missing"),
        ("/work/a/b", "missing"),
        ("/work/a/b/c", "target"),
        ("/work/blind", "refused"),
        ("/work/blind/x", "refused"),
        ("/work/blind/x/y", "target"),
    ] {
        assert_eq!(kernel.lookups_of(path), 1, "{kind} {path}");
    }
    assert_eq!(kernel.lookups_of("/work"), 2, "existing /work");
}

/// A kernel has no method of its own for wildcards.
#[test]
fn wildcards_expand_on_a_custom_kernel() {
    let mut shell = shell_over(&MemKernel::new());
    let out = block_on(shell.run("echo *.txt /work/n*"));
    assert_eq!(out.stdout, "notes.txt /work/notes.txt\n");
    assert_eq!(out.stderr, "");
}

/// Run `command` over a tree with files the kernel refuses to look up and a folder it refuses
/// to list. Returns the output, and each lookup and listing the command caused.
fn run_with_wildcards(command: &str) -> (Output, Vec<String>) {
    run_with_wildcards_on(CountingKernel::new(), command)
}

fn run_with_wildcards_on(kernel: Arc<CountingKernel>, command: &str) -> (Output, Vec<String>) {
    let dyn_kernel: Arc<dyn Kernel> = kernel.clone();
    {
        let mut tree = kernel.inner.tree.lock().unwrap();
        tree.files.clear();
        for dir in ["private", "public"] {
            tree.dirs.insert(format!("/work/{dir}"));
        }
        tree.dirs.insert("/t".into());
        for file in [
            "a.txt",
            "b.txt",
            "blind",
            "sealed",
            "private/key",
            "public/key",
        ] {
            tree.files.insert(format!("/work/{file}"), file.into());
        }
        for dir in [
            "open", "sealed", "private1", "private2", "private3", "private4",
        ] {
            tree.dirs.insert(format!("/t/{dir}"));
            for file in 1..=5 {
                tree.files.insert(format!("/t/{dir}/{file}"), Vec::new());
            }
        }
    }
    let mut shell = Shell::with_kernel(dyn_kernel);
    let out = block_on(shell.run(command));
    let lookups = std::mem::take(&mut *kernel.lookups.lock().unwrap());
    (out, lookups)
}

#[test]
fn a_wildcard_does_not_pass_through_a_folder_that_may_not_be_listed() {
    for (command, stdout) in [
        ("echo pub*/key", "public/key\n"),
        ("cat pub*/key", "public/key"),
        // With no match at all, the refused folders are not reported.
        ("echo /t/pri*/1 p*/none", "/t/pri*/1 p*/none\n"),
        (
            "echo pri*/key pri*/* pri*/../a.txt",
            "pri*/key pri*/* pri*/../a.txt\n",
        ),
        // A path with no wildcard before the folder needs no listing.
        ("cat private/key", "private/key"),
    ] {
        let (out, _) = run_with_wildcards(command);
        assert_eq!(
            (out.stdout.as_str(), out.stderr.as_str()),
            (stdout, ""),
            "{command}"
        );
    }
}

/// A match the kernel refuses reaches the command, which reports the refusal as it does for a typed
/// name.
#[test]
fn a_refused_match_is_left_to_the_command() {
    for (command, status, stdout, stderr) in [
        ("for f in b*; do echo $f; done", 0, "b.txt\nblind\n", ""),
        ("echo s*", 0, "sealed\n", ""),
        (
            "cat [ab]*",
            1,
            "a.txtb.txt",
            "strands-shell: cat: refused '/work/blind'\n",
        ),
        (
            "cat /t/sealed/[12]",
            1,
            "",
            "strands-shell: cat: refused '/t/sealed/1'\nstrands-shell: cat: refused '/t/sealed/2'\n",
        ),
    ] {
        let (out, _) = run_with_wildcards(command);
        assert_eq!(
            (out.status, out.stdout.as_str(), out.stderr.as_str()),
            (status, stdout, stderr),
            "{command}"
        );
    }
}

#[test]
fn a_wildcard_names_more_files_than_the_kernel_allows_reads() {
    let mut kernel = CountingKernel::new();
    Arc::get_mut(&mut kernel).unwrap().reads_left = Mutex::new(3);
    let (out, _) = run_with_wildcards_on(kernel, "echo /t/open/*");
    assert_eq!(
        (out.stdout.as_str(), out.stderr.as_str()),
        ("/t/open/1 /t/open/2 /t/open/3 /t/open/4 /t/open/5\n", "")
    );
}

#[test]
fn a_refused_folder_is_left_out_and_reported() {
    for (command, stdout, stderr) in [
        (
            "echo p*/key",
            "public/key\n",
            "strands-shell: p*/key: 1 path left out, permission denied (private/)\n",
        ),
        (
            "echo */*",
            "public/key\n",
            "strands-shell: */*: 1 path left out, permission denied (private/)\n",
        ),
        (
            "cat */key",
            "public/key",
            "strands-shell: */key: 1 path left out, permission denied (private/)\n",
        ),
        // The line counts every folder and names the first three.
        (
            "for f in /t/[op]*/1; do echo $f; done",
            "/t/open/1\n",
            "strands-shell: /t/[op]*/1: 4 paths left out, permission denied \
             (/t/private1/, /t/private2/, /t/private3/)\n",
        ),
        // A pattern that ends in `/` asks about each match, and a refused one counts too.
        (
            "echo /t/[os]*/",
            "/t/open/\n",
            "strands-shell: /t/[os]*/: 1 path left out, permission denied (/t/sealed/)\n",
        ),
        // With every match refused, the command gets the pattern.
        (
            "echo /t/s*/",
            "/t/s*/\n",
            "strands-shell: /t/s*/: 1 path left out, permission denied (/t/sealed/)\n",
        ),
    ] {
        let (out, _) = run_with_wildcards(command);
        assert_eq!(
            (out.status, out.stdout.as_str(), out.stderr.as_str()),
            (0, stdout, stderr),
            "{command}"
        );
    }
}

/// A name that is listed but missing when looked up stays, as nothing looks it up. Only a pattern
/// that ends in `/` does, and leaves it out.
#[test]
fn a_listed_match_that_is_missing_keeps_its_name() {
    let kernel = CountingKernel::new();
    let dir = "/work/vanished".to_string();
    kernel.inner.tree.lock().unwrap().dirs.insert(dir.clone());
    let (out, lookups) = run_with_wildcards_on(kernel, "echo van*; echo van*/");
    assert_eq!(
        (out.stdout.as_str(), out.stderr.as_str()),
        ("vanished\nvan*/\n", "")
    );
    assert_eq!(lookups, ["list /work", "list /work", &dir]);
}

/// A kernel that cannot tell which entries are files is asked to list them, and its answer for a
/// file does not count as a refusal.
#[test]
fn a_wildcard_tries_to_list_entries_that_may_be_folders() {
    let mut kernel = CountingKernel::new();
    Arc::get_mut(&mut kernel).unwrap().knows_files = false;
    let (out, lookups) = run_with_wildcards_on(kernel, "echo */key");
    assert_eq!(
        (out.stdout.as_str(), out.stderr.as_str()),
        (
            "public/key\n",
            "strands-shell: */key: 1 path left out, permission denied (private/)\n"
        )
    );
    assert!(lookups.contains(&"list /work/a.txt".to_string()));
}

#[test]
fn a_wildcard_asks_only_for_each_folder() {
    for (command, expected) in [
        ("echo *.txt", &["list /work"][..]),
        // No plain file is listed or looked up on the way to `key`.
        (
            "echo */key",
            &["list /work", "list /work/private", "list /work/public"],
        ),
        // A typed part is looked up in the listing too.
        (
            "echo /*/public/k*",
            &[
                "list /",
                "list /ro",
                "list /t",
                "list /work",
                "list /work/public",
            ],
        ),
        // Only a pattern that ends in `/` asks about its matches.
        (
            "echo a*/ pub*/",
            &["list /work", "list /work", "/work/public"],
        ),
        ("echo '*' [ \\*", &[]),
    ] {
        let (_, mut lookups) = run_with_wildcards(command);
        lookups.sort();
        let mut expected = expected.to_vec();
        expected.sort();
        assert_eq!(lookups, expected, "{command}");
    }
}

#[test]
fn a_refused_parent_is_not_a_missing_one() {
    let kernel = MemKernel::new();
    {
        let mut tree = kernel.tree.lock().unwrap();
        for dir in ["/closed", "/closed/home", "/work/deep", "/work/deep/dir"] {
            tree.dirs.insert(dir.into());
        }
        for file in ["/closed/home/a.txt", "/closed/b.txt"] {
            tree.files.insert(file.into(), Vec::new());
        }
    }
    let mut shell = shell_over(&kernel);
    let refused = "Permission denied";
    let missing = "No such file or directory";
    block_on(async {
        for (args, printed) in [
            ("a.txt", Ok("/closed/home/a.txt")),
            ("-e link", Ok("/closed/home/a.txt")),
            ("-m link/x", Ok("/closed/home/a.txt/x")),
            ("../home/new", Ok("/closed/home/new")),
            ("-e new", Err(missing)),
            ("new/x", Err(missing)),
            // the real path of a refused parent that is a symlink
            ("/alias/home/a.txt", Ok("/closed/home/a.txt")),
            ("-s /alias/home/link", Ok("/alias/home/link")),
            // a symlink to a refused path
            ("link out", Err(refused)),
            ("/closed/up", Ok("/work")),
            ("-s out", Ok("/closed/home/out")),
            ("-s -e out", Err(refused)),
            ("/closed/near", Err(refused)),
            // a symlink that nobody may read
            ("self/a.txt", Ok("/closed/home/a.txt")),
            ("self/../home/self", Ok("/closed/home")),
            ("own", Ok("/closed/home/a.txt")),
            ("own/x", Err("Not a directory")),
            ("/work/veiled", Err(refused)),
            ("/work/veiled/../a.txt", Err(refused)),
            ("twice", Err(refused)),
            ("far/..", Ok("/work/deep")),
            ("top", Ok("/work")),
            // the way up from a real path can lead through a symlink
            (".", Ok("/closed/home")),
            ("..", Err(refused)),
            ("../..", Err(refused)),
            ("--relative-to=.. a.txt", Err(refused)),
            ("--relative-to=. a.txt", Ok("a.txt")),
            (
                "--relative-to=. /work",
                Err("realpath: .: Permission denied"),
            ),
            ("--relative-to=far /work/a.txt", Ok("../../a.txt")),
            ("-m --relative-to=. /work", Ok("../../work")),
            ("--relative-to=/work .", Ok("../closed/home")),
            // what follows a refused parent decides, and `..` needs its real path
            ("/work/sealed", Err(refused)),
            ("-e /work/sealed", Err(refused)),
            ("-m /work/sealed", Ok("/work/sealed")),
            ("-s /work/sealed/.", Err(refused)),
            ("/work/sealed/x/y", Err(refused)),
            ("-s /work/sealed/x/y", Ok("/work/sealed/x/y")),
            ("/closed/../work", Err(refused)),
            ("/closed/b.txt", Err(refused)),
            ("/closed/new", Err(refused)),
            ("-s /closed/b.txt", Ok("/closed/b.txt")),
            ("-m /closed/../work", Ok("/work")),
            ("-s /closed/../work", Err(refused)),
            ("-s /closed/home/../b.txt", Ok("/closed/b.txt")),
        ] {
            let out = shell
                .run(&format!("cd /closed/home && realpath {args}"))
                .await;
            match printed {
                Ok(path) => assert_eq!(
                    (out.status, out.stdout.trim_end(), out.stderr.as_str()),
                    (0, path, ""),
                    "{args}"
                ),
                Err(why) => {
                    assert_eq!(out.status, 1, "{args}");
                    assert!(out.stderr.contains(why), "{args}: {}", out.stderr);
                }
            }
        }

        let out = shell
            .run("cd /closed/home && cd \"$(dirname \"$(readlink -f /alias/home/a.txt)\")\" && pwd")
            .await;
        assert_eq!((out.status, out.stdout.as_str()), (0, "/closed/home\n"));
    });
}

#[test]
fn failed_redirects_return_status_one_and_leave_the_backend_unchanged() {
    let kernel = MemKernel::new();
    let mut shell = shell_over(&kernel);
    block_on(async {
        let out = shell.run("echo hi > /missing/x").await;
        assert_eq!((out.status, out.stdout.as_str()), (1, ""));
        assert_eq!(kernel.file("/missing/x"), None);

        let out = shell.run("echo hi > /ro/fixed.txt").await;
        assert_eq!((out.status, out.stdout.as_str()), (1, ""));
        assert_eq!(kernel.file("/ro/fixed.txt"), Some(b"fixed\n".to_vec()));
    });
}

#[test]
fn file_api_uses_the_backend_and_propagates_its_errors() {
    let kernel = MemKernel::new();
    let mut shell = shell_over(&kernel);
    block_on(async {
        let bytes: Vec<u8> = shell.read_file("/work/notes.txt").await.unwrap();
        assert_eq!(bytes, b"alpha\nbeta\n");

        shell
            .write_file("/work/new.bin", b"\x00\xffdata")
            .await
            .unwrap();
        assert_eq!(kernel.file("/work/new.bin"), Some(b"\x00\xffdata".to_vec()));

        let listing: Vec<FileInfo> = shell.list_files("/work").await.unwrap();
        let listing: Vec<(String, Option<bool>, Option<u64>)> = listing
            .into_iter()
            .map(|f| (f.name, f.is_dir, f.size))
            .collect();
        assert_eq!(
            listing,
            vec![
                ("new.bin".to_string(), Some(false), Some(6)),
                ("notes.txt".to_string(), Some(false), Some(11)),
            ]
        );

        shell.remove_file("/work/new.bin").await.unwrap();
        assert_eq!(kernel.file("/work/new.bin"), None);

        let err = shell.read_file("/work/absent").await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert_eq!(FileOpErrorKind::classify(&err), FileOpErrorKind::NotFound);
        assert_eq!(err.to_string(), "/work/absent: no such file or directory");

        let err = shell.write_file("/ro/fixed.txt", b"x").await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(
            FileOpErrorKind::classify(&err),
            FileOpErrorKind::PermissionDenied
        );
        assert_eq!(err.to_string(), "/ro/fixed.txt: read-only backend path");
        assert_eq!(kernel.file("/ro/fixed.txt"), Some(b"fixed\n".to_vec()));

        let err = shell.remove_file("/ro/fixed.txt").await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

        let err = shell.list_files("/absent").await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    });
}

#[test]
fn kernel_accessor_returns_the_supplied_trait_object() {
    let kernel = MemKernel::new();
    let shell = shell_over(&kernel);
    let accessed: &Arc<dyn Kernel> = shell.kernel();
    assert!(std::ptr::addr_eq(
        Arc::as_ptr(accessed),
        Arc::as_ptr(&kernel)
    ));

    let proc = accessed.new_process();
    assert_eq!(proc.cwd, PathBuf::from("/work"));
    assert_eq!(proc.get_env("GREETING"), Some("from-kernel"));
    assert_eq!(accessed.now(), kernel.now());
}

#[test]
fn touch_on_a_kernel_without_set_times_creates_but_does_not_claim_success() {
    let kernel = MemKernel::new();
    let mut shell = shell_over(&kernel);
    block_on(async {
        let out = shell.run("touch new.txt").await;
        assert_eq!(out.status, 0, "stderr: {}", out.stderr);
        assert_eq!(
            committed(&kernel, "/work/new.txt", b"").await,
            Some(Vec::new())
        );

        let out = shell.run("touch notes.txt").await;
        assert_eq!(out.status, 1);
        assert!(
            out.stderr.contains("this kernel cannot set file times"),
            "stderr: {}",
            out.stderr
        );
    });
}

#[test]
fn network_methods_keep_their_defaults() {
    let kernel = MemKernel::new();
    let mut shell = shell_over(&kernel);
    let accessed = shell.kernel().clone();
    assert!(accessed.check_url("https://example.com/").is_ok());
    assert!(
        accessed
            .resolve_credential("https://example.com/", "GET")
            .is_empty()
    );
    block_on(async {
        let request = HttpRequest {
            method: "GET".into(),
            url: "https://example.com/".into(),
            headers: Vec::new(),
            body: None,
            insecure: false,
            max_response: 0,
        };
        let err = accessed.http_request(request).await.err().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::Unsupported);

        let out = shell.run("curl -s https://example.com/").await;
        assert_eq!((out.status, out.stdout.as_str()), (6, ""));
    });
}

#[test]
fn config_snapshot_types_stay_public() {
    let shell = shell_over(&MemKernel::new());
    let cfg: &ShellConfig = shell.config();
    let binds: &Vec<BindInfo> = &cfg.binds;
    let credentials: &Vec<CredInfo> = &cfg.credentials;
    let limits: &LimitsInfo = &cfg.limits;
    assert!(binds.is_empty());
    assert!(credentials.is_empty());
    assert!(cfg.allowed_urls.is_empty());
    assert!(cfg.env.is_empty());
    assert_eq!(cfg.umask, 0o022);
    assert_eq!(cfg.timeout_secs, None);
    assert_eq!(limits.max_depth, LimitsInfo::default().max_depth);

    let built = Shell::builder()
        .credential("https://api.example.com/*", CredKind::Bearer, "secret")
        .build()
        .unwrap();
    let cred: &CredInfo = &built.config().credentials[0];
    let url: &String = &cred.url;
    let kind: &'static str = cred.kind;
    let methods: &Vec<String> = &cred.methods;
    let param: &Option<String> = &cred.param;
    let env_var: &Option<String> = &cred.env_var;
    let from_literal: bool = cred.from_literal;
    assert_eq!(url, "https://api.example.com/*");
    assert_eq!(kind, CredKind::Bearer.as_str());
    assert!(methods.is_empty());
    assert_eq!((param, env_var, from_literal), (&None, &None, true));

    let host = std::env::temp_dir().to_string_lossy().into_owned();
    let built = Shell::builder()
        .bind_direct_readonly(&host, "/work")
        .build()
        .unwrap();
    let bind: &BindInfo = &built.config().binds[0];
    let source: &String = &bind.source;
    let destination: &String = &bind.destination;
    let mode: &'static str = bind.mode;
    let readonly: bool = bind.readonly;
    assert_eq!((source, destination.as_str()), (&host, "/work"));
    assert_eq!((mode, readonly), ("direct", true));
}

#[test]
fn parser_results_stay_public() {
    let line: CommandLine = parser::parse("echo hi > out.txt && cat out.txt").unwrap();
    assert_eq!(line.len(), 2);

    let (Item::Pipeline(first, false), Some(Connector::And)) = &line[0] else {
        panic!("unexpected first item: {:?}", line[0]);
    };
    assert_eq!(first.len(), 1);
    assert_eq!(
        first[0].args,
        vec![
            vec![WordPart::Literal("echo".into())],
            vec![WordPart::Literal("hi".into())],
        ]
    );
    assert_eq!(
        first[0].redirects,
        vec![Redirect::Write(
            1,
            vec![WordPart::Literal("out.txt".into())]
        )]
    );

    let (Item::Pipeline(second, false), None) = &line[1] else {
        panic!("unexpected second item: {:?}", line[1]);
    };
    assert_eq!(second[0].args[0], vec![WordPart::Literal("cat".into())]);

    let err: String = parser::parse("echo 'unterminated").unwrap_err();
    assert!(!err.is_empty());
}

#[test]
fn curl_adds_no_kernel_credential_to_trace_or_track() {
    let kernel = Arc::new(CredentialKernel {
        inner: MemKernel::new(),
        lookups: Mutex::new(Vec::new()),
        sent: Mutex::new(Vec::new()),
    });
    let dyn_kernel: Arc<dyn Kernel> = kernel.clone();
    let mut shell = Shell::with_kernel(dyn_kernel);
    block_on(async {
        for method in ["TRACE", "trace", "TRACK", "GET"] {
            let out = shell
                .run(&format!("curl -sS -X {method} https://example.com/"))
                .await;
            assert_eq!(out.status, 0, "{method}: {}", out.stderr);
        }
    });
    let sent = kernel.sent.lock().unwrap();
    let with_credential: Vec<_> = sent
        .iter()
        .map(|(method, url, headers)| {
            // Check every header, so the credential fails under any name.
            let has = headers.iter().any(|(name, value)| {
                name.contains("edition-2026") || value.contains("edition-2026")
            });
            (method.as_str(), url.as_str(), has)
        })
        .collect();
    // The URL is compared whole, so the query credential fails in any place.
    assert_eq!(
        with_credential,
        [
            ("TRACE", "https://example.com/", false),
            ("trace", "https://example.com/", false),
            ("TRACK", "https://example.com/", false),
            ("GET", "https://example.com/?api_key=fake-query-value", true)
        ]
    );
}

/// Pins the credential lookups `curl` makes: one for each method in the list
/// the `Kernel::resolve_credential` docs give for a `TRACE` request, and one
/// for the request's own method otherwise.
#[test]
fn curl_looks_up_the_documented_methods_for_trace_and_one_for_get() {
    let kernel = Arc::new(CredentialKernel {
        inner: MemKernel::new(),
        lookups: Mutex::new(Vec::new()),
        sent: Mutex::new(Vec::new()),
    });
    let dyn_kernel: Arc<dyn Kernel> = kernel.clone();
    let mut shell = Shell::with_kernel(dyn_kernel);
    let mut lookups = |method: &str| {
        let out = block_on(shell.run(&format!("curl -sS -X {method} https://example.com/")));
        assert_eq!(out.status, 0, "{method}: {}", out.stderr);
        std::mem::take(&mut *kernel.lookups.lock().unwrap())
    };
    let url = "https://example.com/";
    assert_eq!(
        lookups("TRACE"),
        ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"]
            .map(|method| (url.to_string(), method.to_string()))
    );
    assert_eq!(lookups("GET"), [(url.to_string(), "GET".to_string())]);
}
