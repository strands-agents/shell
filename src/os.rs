use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use bytes::Bytes;
use serde::Deserialize;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::mpsc;

pub use crate::command_fallback::{CommandContext, CommandFallback, CommandInput, CommandOutput};

/// Monotonic counter for virtual PIDs.
static NEXT_PID: AtomicU32 = AtomicU32::new(1);

type TaskList = std::sync::Mutex<Vec<tokio::task::AbortHandle>>;

/// Tasks that abort when this value drops.
#[derive(Default)]
pub(crate) struct Tasks(Arc<TaskList>);

impl Tasks {
    pub(crate) fn new(handles: Vec<tokio::task::AbortHandle>) -> Self {
        Self(Arc::new(std::sync::Mutex::new(handles)))
    }
}

impl Drop for Tasks {
    fn drop(&mut self) {
        for task in self.0.lock().unwrap_or_else(|e| e.into_inner()).iter() {
            task.abort();
        }
    }
}

/// Metadata about a directory entry.
pub struct DirEntry {
    pub name: String,
    pub is_dir: bool,
    /// Whether the entry is known to be a regular file, not a link to one. A wildcard such as
    /// `*/x` skips it, and tries to list every other entry. For one that is not a directory,
    /// [`Kernel::list_dir`] should fail with an error other than
    /// [`io::ErrorKind::PermissionDenied`], or the shell can count it in its "left out" line as a
    /// folder it may not list. The shell's own kernel refuses a link that leads out of a direct
    /// bind, so such a link is counted there too.
    pub is_file: bool,
}

/// File metadata returned by Kernel::stat().
#[derive(Default)]
pub struct FileStat {
    pub exists: bool,
    pub is_file: bool,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub len: u64,
    pub is_socket: bool,
    pub is_fifo: bool,
    pub is_block_device: bool,
    pub is_char_device: bool,
    /// Unix mode bits (permissions + setuid/setgid/sticky).
    pub mode: u32,
    /// Device ID (for -ef same-file check).
    pub dev: u64,
    /// Inode number (for -ef same-file check).
    pub ino: u64,
    /// Modification time as duration since epoch.
    pub modified: Option<std::time::SystemTime>,
    /// Access time, where the backing store records one.
    pub accessed: Option<std::time::SystemTime>,
}

/// One time that [`Kernel::set_times`] sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeChange {
    /// Keep the current time.
    Keep,
    /// Set the time to the current time, with the permission a write needs.
    Now,
    /// Set the time to this value, with the permission the owner has.
    To(std::time::SystemTime),
}

/// The access and modification times that [`Kernel::set_times`] sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileTimes {
    /// The access time.
    pub accessed: TimeChange,
    /// The modification time.
    pub modified: TimeChange,
}

/// The `uname` fields that a kernel reports, returned by [`Kernel::uname`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemInfo {
    /// The kernel name, for `uname -s`.
    pub kernel_name: String,
    /// The node name, for `uname -n` when `$HOSTNAME` is unset or empty.
    pub node_name: String,
    /// The kernel release, for `uname -r`.
    pub kernel_release: String,
    /// The kernel version, for `uname -v`.
    pub kernel_version: String,
    /// The machine hardware name, for `uname -m`.
    pub machine: String,
    /// The operating system, for `uname -o`.
    pub operating_system: String,
}

impl Default for SystemInfo {
    /// The virtual system, which never shows the host: `Linux` on `localhost`, with the Strands
    /// Shell version as its release and the architecture Shell was built for as its machine.
    fn default() -> Self {
        Self {
            kernel_name: "Linux".into(),
            node_name: "localhost".into(),
            kernel_release: env!("CARGO_PKG_VERSION").into(),
            kernel_version: "#1".into(),
            machine: std::env::consts::ARCH.into(),
            operating_system: "Linux".into(),
        }
    }
}

/// Access permission modes for Kernel::access().
pub const ACCESS_R: i32 = 4;
pub const ACCESS_W: i32 = 2;
pub const ACCESS_X: i32 = 1;

/// File descriptor index.
pub type Fd = u32;

pub const STDIN: Fd = 0;
pub const STDOUT: Fd = 1;
pub const STDERR: Fd = 2;

/// Open flags for the open() syscall.
#[derive(Debug, Clone, Copy)]
pub struct OpenFlags {
    pub read: bool,
    pub write: bool,
    pub create: bool,
    pub append: bool,
    pub truncate: bool,
}

impl OpenFlags {
    pub fn read() -> Self {
        Self {
            read: true,
            write: false,
            create: false,
            append: false,
            truncate: false,
        }
    }
    pub fn write() -> Self {
        Self {
            read: false,
            write: true,
            create: true,
            append: false,
            truncate: true,
        }
    }
    pub fn append() -> Self {
        Self {
            read: false,
            write: true,
            create: true,
            append: true,
            truncate: false,
        }
    }
}

/// The error a channel's sending side ends its input with, shared with the reader.
///
/// The writer side of a channel has `error_flag`; this is the reader's counterpart. Without it a
/// sender whose read fails partway can only close the channel, which the command reads as the end
/// of its input and may treat as success.
#[derive(Clone, Default)]
pub struct ChannelEnd(Arc<std::sync::Mutex<Option<io::Error>>>);

impl ChannelEnd {
    /// End the input with `error`: a read that would otherwise reach end of file fails with it, as
    /// a failed read of a real file does. Drop the channel's sender afterwards.
    pub fn fail(&self, error: io::Error) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(error);
    }

    /// The error the input ended with, if it ended with one.
    fn error(&self) -> Option<io::Error> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|e| io::Error::new(e.kind(), e.to_string()))
    }
}

/// The backing storage for a file descriptor.
pub enum FdKind {
    ChannelReader {
        rx: mpsc::Receiver<Bytes>,
        /// Bytes received but not read yet. A `Bytes`, so taking from the front is cheap.
        buf: Bytes,
        /// Set by the sending side to end the input with a read error rather than end of file.
        end: Option<ChannelEnd>,
    },
    ChannelWriter {
        tx: mpsc::Sender<Bytes>,
        /// Set by the receiver to refuse the chunk it just took; with a flag, each write waits for that verdict.
        error_flag: Option<Arc<std::sync::atomic::AtomicBool>>,
    },
    #[cfg(not(target_arch = "wasm32"))]
    File(tokio::fs::File),
}

impl FdKind {
    async fn try_clone(&self) -> io::Result<FdKind> {
        match self {
            FdKind::ChannelWriter { tx, error_flag } => Ok(FdKind::ChannelWriter {
                tx: tx.clone(),
                error_flag: error_flag.clone(),
            }),
            #[cfg(not(target_arch = "wasm32"))]
            FdKind::File(f) => Ok(FdKind::File(f.try_clone().await?)),
            _ => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "cannot duplicate this fd",
            )),
        }
    }
}

const OUTPUT_LIMIT_MESSAGE: &str = "strands-shell: output size limit exceeded\n";

/// The variables one command's prefix assignments replaced, as in `local_scopes`.
#[derive(Default)]
struct PrefixScope {
    saved: HashMap<String, (Option<String>, bool)>,
    /// Whether the command is a function call rather than a builtin.
    function: bool,
    /// For a function call, the names `export` kept, which its callers keep too.
    kept: Vec<String>,
    /// How many local scopes existed when the prefix assignment started.
    locals: usize,
}

/// Per-process state. Each shell/subshell gets its own.
pub struct Process {
    /// Virtual PID (not the real OS PID).
    pub pid: u32,
    pub cwd: PathBuf,
    pub env: Arc<HashMap<String, String>>,
    pub functions: Arc<HashMap<String, crate::parser::CommandLine>>,
    pub last_exit: i32,
    pub arg0: String,
    pub args: Vec<String>,
    /// Shell option flags.
    pub opt_errexit: bool,
    pub opt_nounset: bool,
    pub opt_xtrace: bool,
    /// `set -o pipefail`: a pipeline fails with its rightmost failing stage.
    pub opt_pipefail: bool,
    /// How many tested contexts (`!`, or the left of `&&`/`||`) enclose the current command,
    /// which `set -e` ignores.
    pub(crate) errexit_ignored: u32,
    /// Set when a nounset error occurs during expansion.
    pub nounset_error: bool,
    /// Set when the last pipeline stopped before dispatch because the deadline passed.
    pub(crate) deadline_stop: bool,
    /// Set when `exit` ran inside a function called by a single-command pipeline.
    pub(crate) pending_exit: bool,
    /// An unsupported array aborts its function without requesting a shell exit.
    pub(crate) refused_array: bool,
    /// The next pipeline runs its command without a shell function of that name, as `command` asks.
    pub(crate) skip_function: bool,
    /// Exit status of the last command substitution performed, for commands with no name.
    pub(crate) last_subst_status: Option<i32>,
    /// PID of last background job (for $!).
    pub last_bg_pid: Option<u32>,
    /// Background job handles.
    pub bg_jobs: Vec<tokio::task::JoinHandle<(i32, String, String)>>,
    /// Stack of local variable scopes (for shell functions).
    /// Each entry maps variable names to their previous value (None = was unset)
    /// and whether they were exported.
    local_scopes: Vec<HashMap<String, (Option<String>, bool)>>,
    /// The prefix assignments of each running command, innermost last.
    prefix_scopes: Vec<PrefixScope>,
    fds: HashMap<Fd, FdKind>,
    /// Fds that read input fed from outside the shell, which can stay open.
    outside_fds: std::collections::HashSet<Fd>,
    next_fd: Fd,
    pub bg_counter: u32,
    /// Offset within current arg for getopts combined flags (e.g. -abc).
    pub optoff: i32,
    /// Set of readonly variable names.
    pub readonly_vars: Arc<std::collections::HashSet<String>>,
    /// Names of the variables that programs the shell runs can see.
    exported: Arc<std::collections::HashSet<String>>,
    /// Shell aliases.
    pub aliases: Arc<HashMap<String, String>>,
    /// Shell options turned on with `shopt -s`.
    pub(crate) shopts: std::collections::BTreeSet<String>,
    /// Command hash table (name → full path).
    pub hash_table: Arc<HashMap<String, String>>,
    /// Optional stderr channel for sandboxed error output.
    err_tx: Option<mpsc::Sender<Bytes>>,
    /// Current recursion depth (incremented on function calls, subshells, eval, source, command substitution).
    pub depth: u32,
    /// Maximum allowed recursion depth (0 = unlimited).
    pub max_depth: u32,
    /// Deadline for script execution (None = no timeout).
    #[cfg(not(target_arch = "wasm32"))]
    pub deadline: Option<tokio::time::Instant>,
    #[cfg(target_arch = "wasm32")]
    pub deadline: Option<std::time::Instant>,
    /// Maximum bytes for any single string accumulation (0 = unlimited).
    pub max_output: usize,
    /// Maximum number of open file descriptors (0 = unlimited).
    pub max_fds: usize,
    /// Maximum number of background jobs (0 = unlimited).
    pub max_bg_jobs: usize,
    /// Maximum number of pipeline stages (0 = unlimited).
    pub max_pipeline: usize,
    /// Maximum input size for the parser in bytes (0 = unlimited).
    pub max_input: usize,
    /// When true, pipelines capture stdout instead of copying to real stdout.
    pub capture: bool,
    /// Captured stdout output (populated when capture=true).
    pub captured_output: String,
    /// Captured stderr output (populated when capture=true).
    pub captured_stderr: String,
    /// Trap handlers (signal name → command string).
    pub traps: HashMap<String, String>,
    /// File creation mask.
    pub umask: u32,
    /// Host writes that the shell waits for once their writers close.
    host_writes: HostWrites,
    /// The owner that aborts this process's background jobs, shared with its forks.
    pub(crate) background_owner: std::sync::Weak<TaskList>,
    /// Set in a background job, whose pipeline stages abort with it.
    pub(crate) in_background_job: bool,
    /// The generator behind `$RANDOM`, packed by [`RandomGen::pack`] so `$RANDOM` can expand
    /// through a shared reference.
    random: AtomicU64,
}

/// The generator behind `$RANDOM`, which gives bash's sequence for a given seed.
#[derive(Clone, Copy)]
struct RandomGen {
    seed: u32,
    /// The value last returned, which the next one never repeats.
    last: u32,
}

impl RandomGen {
    fn seeded(seed: u32) -> Self {
        Self { seed, last: 0 }
    }

    fn pack(self) -> u64 {
        u64::from(self.last) << 32 | u64::from(self.seed)
    }

    fn unpack(packed: u64) -> Self {
        Self {
            seed: packed as u32,
            last: (packed >> 32) as u32,
        }
    }

    /// A generator seeded from the clock and the host's hash keys, so unrelated shells differ.
    fn fresh() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        Self::seeded(RandomState::new().hash_one(nanos) as u32)
    }

    /// The next value, from 0 to 32767: bash's Park-Miller step, folded to 15 bits.
    fn next(&mut self) -> u32 {
        loop {
            let last = if self.seed == 0 { 123459876 } else { self.seed };
            let (h, l) = (i64::from(last / 127773), i64::from(last % 127773));
            let mut t = 16807 * l - 2836 * h;
            if t < 0 {
                t += 0x7fff_ffff;
            }
            self.seed = t as u32;
            let value = ((self.seed >> 16) ^ (self.seed & 0xffff)) & 0x7fff;
            if value != self.last {
                self.last = value;
                return value;
            }
        }
    }
}

/// A task that writes a host file after the last writer of its channel closes.
struct HostWrite {
    writers: mpsc::WeakSender<Bytes>,
    path: String,
    drain: tokio::task::JoinHandle<io::Result<()>>,
}

/// The host writes of one job, shared by the processes it forks.
#[derive(Clone, Default)]
pub(crate) struct HostWrites(Arc<std::sync::Mutex<Vec<HostWrite>>>);

impl HostWrites {
    /// Wait for each host write whose writers are closed, and return one message per failure.
    pub(crate) async fn settle(&self) -> Vec<String> {
        let closed: Vec<HostWrite> = {
            let mut pending = self.0.lock().unwrap_or_else(|e| e.into_inner());
            let (closed, open) = std::mem::take(&mut *pending)
                .into_iter()
                .partition(|w| w.writers.strong_count() == 0);
            *pending = open;
            closed
        };
        let mut failures = Vec::new();
        for write in closed {
            if let Ok(Err(e)) = write.drain.await {
                failures.push(format!("{}: {e}", write.path));
            }
        }
        failures
    }
}

/// Resource limits that can be extracted from a configured Process
/// and applied to fresh processes (e.g., MCP per-request processes).
#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct ProcessLimits {
    pub max_depth: u32,
    pub max_output: usize,
    pub max_fds: usize,
    pub max_bg_jobs: usize,
    pub max_pipeline: usize,
    pub max_input: usize,
    #[serde(default, deserialize_with = "deserialize_timeout")]
    pub timeout: Option<std::time::Duration>,
}

fn deserialize_timeout<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<std::time::Duration>, D::Error> {
    let secs: Option<u64> = Option::deserialize(d)?;
    Ok(secs.map(std::time::Duration::from_secs))
}

impl Default for ProcessLimits {
    fn default() -> Self {
        Self {
            max_depth: 64,
            max_output: 1024 * 1024,
            max_fds: 128,
            max_bg_jobs: 8,
            max_pipeline: 16,
            max_input: 1024 * 1024,
            timeout: Some(std::time::Duration::from_secs(30)),
        }
    }
}

impl Process {
    /// Extract the configured resource limits from this process.
    pub fn limits(&self) -> ProcessLimits {
        ProcessLimits {
            max_depth: self.max_depth,
            max_output: self.max_output,
            max_fds: self.max_fds,
            max_bg_jobs: self.max_bg_jobs,
            max_pipeline: self.max_pipeline,
            max_input: self.max_input,
            timeout: {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    self.deadline
                        .map(|dl| dl.duration_since(tokio::time::Instant::now()))
                }
                #[cfg(target_arch = "wasm32")]
                {
                    self.deadline
                        .and_then(|dl| dl.checked_duration_since(std::time::Instant::now()))
                }
            },
        }
    }

    /// Apply resource limits to this process.
    pub fn apply_limits(&mut self, limits: &ProcessLimits) {
        self.max_depth = limits.max_depth;
        self.max_output = limits.max_output;
        self.max_fds = limits.max_fds;
        self.max_bg_jobs = limits.max_bg_jobs;
        self.max_pipeline = limits.max_pipeline;
        self.max_input = limits.max_input;
        if let Some(dur) = limits.timeout {
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.deadline = Some(tokio::time::Instant::now() + dur);
            }
            #[cfg(target_arch = "wasm32")]
            {
                self.deadline = Some(std::time::Instant::now() + dur);
            }
        }
    }
    /// Every variable in `env` is exported.
    pub fn new(cwd: PathBuf, env: HashMap<String, String>) -> Self {
        let exported = Arc::new(env.keys().cloned().collect());
        Self {
            pid: NEXT_PID.fetch_add(1, Ordering::Relaxed),
            cwd,
            env: Arc::new(env),
            functions: Arc::new(HashMap::new()),
            last_exit: 0,
            arg0: "lash".into(),
            args: Vec::new(),
            opt_errexit: false,
            opt_nounset: false,
            opt_xtrace: false,
            opt_pipefail: false,
            errexit_ignored: 0,
            nounset_error: false,
            deadline_stop: false,
            pending_exit: false,
            refused_array: false,
            skip_function: false,
            last_subst_status: None,
            last_bg_pid: None,
            bg_jobs: Vec::new(),
            local_scopes: Vec::new(),
            prefix_scopes: Vec::new(),
            fds: HashMap::new(),
            outside_fds: std::collections::HashSet::new(),
            next_fd: 3,
            bg_counter: 0,
            optoff: -1,
            readonly_vars: Arc::new(std::collections::HashSet::new()),
            exported,
            aliases: Arc::new(HashMap::new()),
            shopts: std::collections::BTreeSet::new(),
            hash_table: Arc::new(HashMap::new()),
            err_tx: None,
            depth: 0,
            max_depth: 0,
            deadline: None,
            max_output: 0,
            max_fds: 0,
            max_bg_jobs: 0,
            max_pipeline: 0,
            max_input: 0,
            capture: false,
            captured_output: String::new(),
            captured_stderr: String::new(),
            traps: HashMap::new(),
            umask: 0o022,
            host_writes: Default::default(),
            background_owner: std::sync::Weak::new(),
            in_background_job: false,
            random: AtomicU64::new(RandomGen::fresh().pack()),
        }
    }

    /// Create a placeholder empty process (used for temporary swaps).
    pub fn empty() -> Self {
        Self {
            pid: 0,
            cwd: PathBuf::new(),
            env: Arc::new(HashMap::new()),
            functions: Arc::new(HashMap::new()),
            last_exit: 0,
            arg0: String::new(),
            args: Vec::new(),
            opt_errexit: false,
            opt_nounset: false,
            opt_xtrace: false,
            opt_pipefail: false,
            errexit_ignored: 0,
            nounset_error: false,
            deadline_stop: false,
            pending_exit: false,
            refused_array: false,
            skip_function: false,
            last_subst_status: None,
            last_bg_pid: None,
            bg_jobs: Vec::new(),
            local_scopes: Vec::new(),
            prefix_scopes: Vec::new(),
            fds: HashMap::new(),
            outside_fds: std::collections::HashSet::new(),
            next_fd: 3,
            bg_counter: 0,
            optoff: -1,
            readonly_vars: Arc::new(std::collections::HashSet::new()),
            exported: Arc::new(std::collections::HashSet::new()),
            aliases: Arc::new(HashMap::new()),
            shopts: std::collections::BTreeSet::new(),
            hash_table: Arc::new(HashMap::new()),
            err_tx: None,
            depth: 0,
            max_depth: 0,
            deadline: None,
            max_output: 0,
            max_fds: 0,
            max_bg_jobs: 0,
            max_pipeline: 0,
            max_input: 0,
            capture: false,
            captured_output: String::new(),
            captured_stderr: String::new(),
            traps: HashMap::new(),
            umask: 0o022,
            host_writes: Default::default(),
            background_owner: std::sync::Weak::new(),
            in_background_job: false,
            random: AtomicU64::new(RandomGen::fresh().pack()),
        }
    }

    /// Make the returned value abort the background jobs of this process and its forks when it drops.
    pub(crate) fn own_background_jobs(&mut self) -> Tasks {
        let owner = Tasks::default();
        self.background_owner = Arc::downgrade(&owner.0);
        owner
    }

    /// Keep a background job for `wait`, and give it to the owner of this process's jobs.
    pub(crate) fn add_background_job(
        &mut self,
        job: tokio::task::JoinHandle<(i32, String, String)>,
    ) {
        if let Some(owner) = self.background_owner.upgrade() {
            let mut tasks = owner.lock().unwrap_or_else(|e| e.into_inner());
            tasks.retain(|task| !task.is_finished());
            tasks.push(job.abort_handle());
        }
        self.bg_jobs.push(job);
    }

    /// Track a host write so that [`Process::settle_host_writes`] waits for it.
    pub(crate) fn track_host_write(
        &self,
        path: String,
        writers: mpsc::WeakSender<Bytes>,
        drain: tokio::task::JoinHandle<io::Result<()>>,
    ) {
        let write = HostWrite {
            writers,
            path,
            drain,
        };
        self.host_writes
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(write);
    }

    /// Wait for each host write whose writers are closed, and return one message per failure.
    pub(crate) async fn settle_host_writes(&self) -> Vec<String> {
        self.host_writes.settle().await
    }

    /// Give this process and its forks their own host writes, and return them.
    pub(crate) fn isolate_host_writes(&mut self) -> HostWrites {
        self.host_writes = HostWrites::default();
        self.host_writes.clone()
    }

    pub fn alloc_fd(&mut self, kind: FdKind) -> io::Result<Fd> {
        if self.max_fds > 0 && self.fds.len() >= self.max_fds {
            return Err(io::Error::other("too many open file descriptors"));
        }
        let fd = self.next_fd;
        self.next_fd += 1;
        self.fds.insert(fd, kind);
        Ok(fd)
    }

    /// Fork this process — child inherits cwd and env but gets empty fd table.
    pub fn fork(&self) -> Process {
        Process {
            pid: self.pid,
            cwd: self.cwd.clone(),
            env: self.env.clone(),
            functions: self.functions.clone(),
            last_exit: self.last_exit,
            arg0: self.arg0.clone(),
            args: self.args.clone(),
            opt_errexit: self.opt_errexit,
            opt_nounset: self.opt_nounset,
            opt_xtrace: self.opt_xtrace,
            opt_pipefail: self.opt_pipefail,
            errexit_ignored: self.errexit_ignored,
            nounset_error: false,
            deadline_stop: false,
            pending_exit: false,
            refused_array: false,
            skip_function: false,
            last_subst_status: None,
            last_bg_pid: None,
            bg_jobs: Vec::new(),
            local_scopes: Vec::new(),
            prefix_scopes: Vec::new(),
            fds: HashMap::new(),
            outside_fds: std::collections::HashSet::new(),
            next_fd: 3,
            bg_counter: 0,
            optoff: self.optoff,
            readonly_vars: self.readonly_vars.clone(),
            exported: self.exported.clone(),
            aliases: self.aliases.clone(),
            shopts: self.shopts.clone(),
            hash_table: self.hash_table.clone(),
            err_tx: self.err_tx.clone(),
            depth: self.depth,
            max_depth: self.max_depth,
            deadline: self.deadline,
            max_output: self.max_output,
            max_fds: self.max_fds,
            max_bg_jobs: self.max_bg_jobs,
            max_pipeline: self.max_pipeline,
            max_input: self.max_input,
            capture: self.capture,
            captured_output: String::new(),
            captured_stderr: String::new(),
            traps: self.traps.clone(),
            umask: self.umask,
            host_writes: self.host_writes.clone(),
            background_owner: self.background_owner.clone(),
            in_background_job: self.in_background_job,
            // A subshell draws its own values, as in bash, rather than repeating its parent's.
            random: AtomicU64::new(RandomGen::fresh().pack()),
        }
    }

    /// Install a pipe: writer on `self[writer_fd]`, reader on returned Process-less FdReader.
    /// Use `set_channel_writer` / `set_channel_reader` for cross-process pipes.
    pub fn set_channel_reader(&mut self, fd: Fd, rx: mpsc::Receiver<Bytes>) {
        self.set_channel_reader_end(fd, rx, None);
    }

    /// Like [`Self::set_channel_reader`], for a channel whose sender can end the input with a read
    /// error instead of end of file.
    pub fn set_channel_reader_with_end(
        &mut self,
        fd: Fd,
        rx: mpsc::Receiver<Bytes>,
        end: ChannelEnd,
    ) {
        self.set_channel_reader_end(fd, rx, Some(end));
    }

    fn set_channel_reader_end(
        &mut self,
        fd: Fd,
        rx: mpsc::Receiver<Bytes>,
        end: Option<ChannelEnd>,
    ) {
        self.outside_fds.remove(&fd);
        self.fds.insert(
            fd,
            FdKind::ChannelReader {
                rx,
                buf: Bytes::new(),
                end,
            },
        );
    }

    /// Like [`Self::set_channel_reader`], for input fed from outside the shell that can stay open.
    /// A command that reads its whole input before it runs, such as `lua -e`, reads it as empty.
    pub fn set_outside_reader(&mut self, fd: Fd, rx: mpsc::Receiver<Bytes>) {
        self.set_outside_reader_end(fd, rx, None);
    }

    /// Like [`Self::set_outside_reader`], for a channel whose sender can end the input with a read
    /// error instead of end of file.
    pub fn set_outside_reader_with_end(
        &mut self,
        fd: Fd,
        rx: mpsc::Receiver<Bytes>,
        end: ChannelEnd,
    ) {
        self.set_outside_reader_end(fd, rx, Some(end));
    }

    fn set_outside_reader_end(
        &mut self,
        fd: Fd,
        rx: mpsc::Receiver<Bytes>,
        end: Option<ChannelEnd>,
    ) {
        self.set_channel_reader_end(fd, rx, end);
        self.outside_fds.insert(fd);
    }

    /// Whether `fd` reads input set with [`Self::set_outside_reader`].
    pub(crate) fn reads_outside_input(&self, fd: Fd) -> bool {
        self.outside_fds.contains(&fd) && self.fds.contains_key(&fd)
    }

    pub fn set_channel_writer(&mut self, fd: Fd, tx: mpsc::Sender<Bytes>) {
        self.outside_fds.remove(&fd);
        self.fds.insert(
            fd,
            FdKind::ChannelWriter {
                tx,
                error_flag: None,
            },
        );
    }

    /// Copy the channel writer on `fd` into `target`. Returns `false` when `fd` holds no channel writer.
    pub(crate) fn inherit_channel_writer(&self, fd: Fd, target: &mut Process) -> bool {
        match self.fds.get(&fd) {
            Some(FdKind::ChannelWriter { tx, error_flag }) => {
                target.outside_fds.remove(&fd);
                target.fds.insert(
                    fd,
                    FdKind::ChannelWriter {
                        tx: tx.clone(),
                        error_flag: error_flag.clone(),
                    },
                );
                true
            }
            _ => false,
        }
    }

    /// Remove an fd from this process and install it in another.
    /// Used to pass stdin across fork boundaries (e.g. CompoundPipeline).
    pub fn transfer_fd(&mut self, fd: Fd, target: &mut Process) {
        if let Some(kind) = self.fds.remove(&fd) {
            if self.outside_fds.remove(&fd) {
                target.outside_fds.insert(fd);
            } else {
                target.outside_fds.remove(&fd);
            }
            target.fds.insert(fd, kind);
        }
    }

    pub fn dup2(&mut self, from: Fd, to: Fd) -> io::Result<()> {
        let kind = self
            .fds
            .remove(&from)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("bad fd {from}")))?;
        if self.outside_fds.remove(&from) {
            self.outside_fds.insert(to);
        } else {
            self.outside_fds.remove(&to);
        }
        self.fds.insert(to, kind);
        Ok(())
    }

    /// Duplicate an fd (keeping the source open) by cloning its channel.
    pub async fn dup_fd(&mut self, src: Fd, dst: Fd) -> io::Result<()> {
        let kind = self
            .fds
            .get(&src)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("bad fd {src}")))?
            .try_clone()
            .await?;
        self.outside_fds.remove(&dst);
        self.fds.insert(dst, kind);
        Ok(())
    }

    /// Take the reader half out of an fd, removing it from the table.
    pub fn take_reader(&mut self, fd: Fd) -> io::Result<FdReader> {
        match self.fds.remove(&fd) {
            Some(kind) => Ok(FdReader {
                kind,
                done: false,
                #[cfg(not(target_arch = "wasm32"))]
                deadline: None,
            }),
            None => Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("bad fd {fd}"),
            )),
        }
    }

    /// Take the writer half out of an fd, removing it from the table.
    pub fn take_writer(&mut self, fd: Fd) -> io::Result<FdWriter> {
        match self.fds.remove(&fd) {
            Some(kind) => Ok(FdWriter {
                kind,
                unconfirmed: None,
            }),
            None => Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("bad fd {fd}"),
            )),
        }
    }

    pub fn close(&mut self, fd: Fd) {
        self.outside_fds.remove(&fd);
        self.fds.remove(&fd);
    }

    /// Check whether an fd exists in this process.
    pub fn has_fd(&self, fd: Fd) -> bool {
        self.fds.contains_key(&fd)
    }

    /// Restore a previously taken fd (e.g. after `take_reader`).
    pub fn restore_fd(&mut self, fd: Fd, kind: FdKind) {
        self.fds.insert(fd, kind);
    }

    /// Take `fd` out of the table, to put back with [`Self::put_fd`].
    pub(crate) fn take_fd(&mut self, fd: Fd) -> Option<TakenFd> {
        let kind = self.fds.remove(&fd)?;
        let outside = self.outside_fds.remove(&fd);
        Some(TakenFd { kind, outside })
    }

    /// Put back an fd taken with [`Self::take_fd`], as input from outside the shell if it was.
    pub(crate) fn put_fd(&mut self, fd: Fd, taken: TakenFd) {
        if taken.outside {
            self.outside_fds.insert(fd);
        } else {
            self.outside_fds.remove(&fd);
        }
        self.fds.insert(fd, taken.kind);
    }

    /// Set the stderr channel for sandboxed error output.
    pub fn set_err_tx(&mut self, tx: mpsc::Sender<Bytes>) {
        self.err_tx = Some(tx);
    }

    /// The channel behind fd 2, or a closed channel when fd 2 cannot be written.
    pub(crate) fn stderr_channel(&self) -> Option<mpsc::Sender<Bytes>> {
        match self.fds.get(&STDERR) {
            Some(FdKind::ChannelWriter { tx, .. }) => Some(tx.clone()),
            #[cfg(not(target_arch = "wasm32"))]
            Some(FdKind::File(_)) => None,
            Some(FdKind::ChannelReader { .. }) | None => Some(mpsc::channel(1).0),
        }
    }

    /// Check execution limits (deadline and recursion depth).
    /// Returns an error message if a limit is exceeded.
    pub fn check_limits(&self) -> Option<&'static str> {
        if let Some(dl) = self.deadline {
            #[cfg(not(target_arch = "wasm32"))]
            let expired = tokio::time::Instant::now() >= dl;
            #[cfg(target_arch = "wasm32")]
            let expired = std::time::Instant::now() >= dl;
            if expired {
                return Some("strands-shell: execution timeout exceeded");
            }
        }
        if self.max_depth > 0 && self.depth >= self.max_depth {
            return Some("strands-shell: maximum recursion depth exceeded");
        }
        None
    }

    /// Clear the stderr channel (allows the channel to close).
    pub fn clear_err_tx(&mut self) {
        self.err_tx = None;
    }

    /// Write an error message to the process stderr channel, or real stderr as fallback.
    pub fn err_msg(&mut self, msg: &str) {
        self.write_stderr(&format!("{msg}\n"));
    }

    /// Write text to stderr as [`err_msg`](Self::err_msg) does, without adding a newline.
    pub(crate) fn write_stderr(&mut self, text: &str) {
        if let Some(tx) = &self.err_tx {
            let _ = tx.try_send(Bytes::from(text.to_string()));
        } else if self.capture {
            self.captured_stderr.push_str(text);
        } else {
            eprint!("{text}");
        }
    }

    /// Whether the last captured stderr line already reports the output limit.
    pub(crate) fn output_limit_reported(&self) -> bool {
        self.capture && self.captured_stderr.ends_with(OUTPUT_LIMIT_MESSAGE)
    }

    /// Remove the stderr channel and return it.
    pub(crate) fn take_err_tx(&mut self) -> Option<mpsc::Sender<Bytes>> {
        self.err_tx.take()
    }

    /// The stderr channel, when one is set.
    pub(crate) fn err_channel(&self) -> Option<mpsc::Sender<Bytes>> {
        self.err_tx.clone()
    }

    /// The sender of the channel writer on `fd`, if `fd` holds one.
    pub(crate) fn channel_writer(&self, fd: Fd) -> Option<mpsc::Sender<Bytes>> {
        match self.fds.get(&fd) {
            Some(FdKind::ChannelWriter { tx, .. }) => Some(tx.clone()),
            _ => None,
        }
    }

    /// Write a message to stdout (fd 1 channel if available, else real stdout).
    pub fn out_msg(&mut self, msg: &str) {
        if let Some(FdKind::ChannelWriter { tx, .. }) = self.fds.get(&STDOUT) {
            let _ = tx.try_send(Bytes::from(format!("{msg}\n")));
        } else if self.capture {
            if self.max_output > 0 && self.captured_output.len() + msg.len() > self.max_output {
                if !self.output_limit_reported() {
                    self.captured_stderr.push_str(OUTPUT_LIMIT_MESSAGE);
                }
                self.last_exit = 1;
                return;
            }
            self.captured_output.push_str(msg);
            self.captured_output.push('\n');
        } else {
            println!("{msg}");
        }
    }

    /// Write text to stdout by the route [`out_msg`](Self::out_msg) takes, without adding a newline.
    pub(crate) fn write_stdout(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if let Some(FdKind::ChannelWriter { tx, .. }) = self.fds.get(&STDOUT) {
            let _ = tx.try_send(Bytes::from(text.to_string()));
        } else if self.capture {
            if self.max_output > 0 && self.captured_output.len() + text.len() > self.max_output {
                self.captured_stderr
                    .push_str("strands-shell: output size limit exceeded\n");
                self.last_exit = 1;
                return;
            }
            self.captured_output.push_str(text);
        } else {
            use std::io::Write;
            let mut out = std::io::stdout();
            let _ = out.write_all(text.as_bytes());
            let _ = out.flush();
        }
    }

    /// Set a shell variable (COW — clones map on first write if shared). It stays
    /// unexported unless it already is; see [`Self::set_exported`].
    /// Returns false if the variable is readonly.
    pub fn set_env(&mut self, key: impl Into<String>, value: impl Into<String>) -> bool {
        let key = key.into();
        if self.readonly_vars.contains(&key) {
            self.err_msg(&format!("strands-shell: {key}: readonly variable"));
            return false;
        }
        if key == "RANDOM" {
            self.seed_random(&value.into());
            return true;
        }
        Arc::make_mut(&mut self.env).insert(key, value.into());
        true
    }

    /// Like [`Self::set_env`], but `RANDOM` is stored as a plain value instead of
    /// seeding the generator, as for a builtin's prefix assignment.
    pub(crate) fn set_plain_env(&mut self, key: &str, value: &str) -> bool {
        if self.readonly_vars.contains(key) {
            self.err_msg(&format!("strands-shell: {key}: readonly variable"));
            return false;
        }
        Arc::make_mut(&mut self.env).insert(key.to_string(), value.to_string());
        true
    }

    /// The next value of `$RANDOM`, from 0 to 32767.
    pub(crate) fn next_random(&self) -> u32 {
        let mut random = RandomGen::unpack(self.random.load(Ordering::Relaxed));
        let value = random.next();
        self.random.store(random.pack(), Ordering::Relaxed);
        value
    }

    /// Seed `$RANDOM` from an assigned value, where anything but an integer seeds 0.
    fn seed_random(&mut self, value: &str) {
        let seed = value.trim().parse::<i64>().unwrap_or(0);
        *self.random.get_mut() = RandomGen::seeded(seed as u32).pack();
    }

    /// Remove an environment variable and its export. Returns false if readonly.
    pub fn unset_env(&mut self, key: &str) -> bool {
        if self.readonly_vars.contains(key) {
            self.err_msg(&format!("strands-shell: {key}: readonly variable"));
            return false;
        }
        Arc::make_mut(&mut self.env).remove(key);
        self.set_exported(key, false);
        true
    }

    /// Whether programs the shell runs see the variable `key`.
    pub(crate) fn is_exported(&self, key: &str) -> bool {
        self.exported.contains(key)
    }

    /// Set whether programs the shell runs see the variable `key`.
    pub fn set_exported(&mut self, key: &str, exported: bool) {
        if self.exported.contains(key) != exported {
            let names = Arc::make_mut(&mut self.exported);
            if exported {
                names.insert(key.to_string());
            } else {
                names.remove(key);
            }
        }
    }

    /// Keep only the variables that are both set and exported, the environment
    /// a program the shell runs receives.
    pub(crate) fn keep_exported_only(&mut self) {
        if self.env.keys().any(|key| !self.exported.contains(key)) {
            // Clone only the exported entries, not the whole shared map.
            let env = self
                .env
                .iter()
                .filter(|(key, _)| self.exported.contains(*key));
            self.env = Arc::new(env.map(|(k, v)| (k.clone(), v.clone())).collect());
        }
        if self.exported.len() != self.env.len() {
            let env = &self.env;
            Arc::make_mut(&mut self.exported).retain(|key| env.contains_key(key));
        }
    }

    /// Mark a variable as readonly.
    pub fn mark_readonly(&mut self, key: impl Into<String>) {
        Arc::make_mut(&mut self.readonly_vars).insert(key.into());
    }

    /// Define a shell function.
    pub fn set_function(&mut self, name: impl Into<String>, body: crate::parser::CommandLine) {
        Arc::make_mut(&mut self.functions).insert(name.into(), body);
    }

    /// Look up a shell function.
    pub fn get_function(&self, name: &str) -> Option<&crate::parser::CommandLine> {
        self.functions.get(name)
    }

    /// Remove a shell function.
    pub fn unset_function(&mut self, name: &str) {
        Arc::make_mut(&mut self.functions).remove(name);
    }

    /// Set a shell alias.
    pub fn set_alias(&mut self, name: impl Into<String>, value: impl Into<String>) {
        Arc::make_mut(&mut self.aliases).insert(name.into(), value.into());
    }

    /// Remove a shell alias.
    pub fn unset_alias(&mut self, name: &str) -> bool {
        let map = Arc::make_mut(&mut self.aliases);
        map.remove(name).is_some()
    }

    /// Remove all aliases.
    pub fn clear_aliases(&mut self) {
        Arc::make_mut(&mut self.aliases).clear();
    }

    /// Look up an environment variable.
    pub fn get_env(&self, key: &str) -> Option<&str> {
        self.env.get(key).map(|s| s.as_str())
    }

    /// Apply a command's prefix assignments, exported, until [`Self::pop_prefix_scope`].
    pub(crate) fn push_prefix_scope(&mut self, env: &[(String, String)], function: bool) {
        let mut saved = HashMap::new();
        for (key, value) in env {
            let prev = (self.get_env(key).map(str::to_string), self.is_exported(key));
            // A plain set, so `RANDOM=` passes through instead of reseeding the shell.
            if self.set_plain_env(key, value) {
                self.set_exported(key, true);
                saved.entry(key.clone()).or_insert(prev);
            }
        }
        let locals = self.local_scopes.len();
        self.prefix_scopes.push(PrefixScope {
            saved,
            function,
            kept: Vec::new(),
            locals,
        });
    }

    /// Put back the variables the innermost prefix assignments replaced, except readonly ones.
    pub(crate) fn pop_prefix_scope(&mut self) {
        let scope = self.prefix_scopes.pop().unwrap_or_default();
        for (key, (value, exported)) in scope.saved {
            if self.readonly_vars.contains(&key) {
                continue;
            }
            match value {
                Some(value) => self.set_plain_env(&key, &value),
                None => self.unset_env(&key),
            };
            self.set_exported(&key, exported);
        }
        for key in scope.kept {
            self.keep_prefix_value(&key);
        }
    }

    /// Keep `key`'s current value when the innermost prefix assignment to it ends, as bash
    /// does once `export` names it. `readonly` names are skipped in `pop_prefix_scope` instead.
    pub(crate) fn keep_prefix_value(&mut self, key: &str) {
        let mut scopes = self.prefix_scopes.iter_mut().rev();
        if let Some(scope) = scopes.find(|s| s.saved.contains_key(key)) {
            // A local declared during the call shadows its prefix value.
            let inner = &self.local_scopes[scope.locals.min(self.local_scopes.len())..];
            if scope.function && inner.iter().any(|s| s.contains_key(key)) {
                return;
            }
            scope.saved.remove(key);
            if scope.function {
                scope.kept.push(key.to_string());
            }
        }
    }

    /// Push a new local variable scope (called when entering a function).
    pub fn push_local_scope(&mut self) {
        self.local_scopes.push(HashMap::new());
    }

    /// Pop the top local scope, restoring all localized variables.
    pub fn pop_local_scope(&mut self) {
        if let Some(scope) = self.local_scopes.pop() {
            for (name, (prev, exported)) in scope {
                match prev {
                    Some(val) => {
                        self.set_env(&name, &val);
                    }
                    None => {
                        self.unset_env(&name);
                    }
                }
                self.set_exported(&name, exported);
            }
        }
    }

    /// Declare a variable as local: save its current value in the top scope,
    /// then set the new value. If already saved in this scope, just set.
    pub fn set_local(&mut self, name: &str, value: &str) {
        if let Some(scope) = self.local_scopes.last_mut() {
            scope
                .entry(name.to_string())
                .or_insert_with(|| (self.env.get(name).cloned(), self.exported.contains(name)));
        }
        self.set_env(name, value);
    }

    /// Declare a variable as local without assigning (preserve or set empty).
    pub fn declare_local(&mut self, name: &str) {
        if let Some(scope) = self.local_scopes.last_mut() {
            scope
                .entry(name.to_string())
                .or_insert_with(|| (self.env.get(name).cloned(), self.exported.contains(name)));
        }
    }
}

/// Read from an async reader into a String, enforcing an optional size limit.
/// Returns Err if the limit is exceeded.
pub async fn read_to_string_limited<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
    limit: usize,
) -> io::Result<String> {
    let buf = read_to_end_limited(reader, limit).await?;
    String::from_utf8(buf).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Like [`read_to_string_limited`], but replaces invalid UTF-8 with U+FFFD
/// instead of failing. Still returns Err if the limit is exceeded.
pub async fn read_to_string_lossy_limited<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
    limit: usize,
) -> io::Result<String> {
    let buf = read_to_end_limited(reader, limit).await?;
    Ok(String::from_utf8(buf)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
}

/// Return the largest char boundary in `s` at or below `index`.
pub(crate) fn floor_char_boundary(s: &str, index: usize) -> usize {
    if index >= s.len() {
        return s.len();
    }
    let mut i = index;
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Read from an async reader into a byte vector, enforcing an optional size
/// limit. Returns Err if the limit is exceeded. A `limit` of 0 means no cap.
pub async fn read_to_end_limited<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
    limit: usize,
) -> io::Result<Vec<u8>> {
    if limit == 0 {
        let mut buf = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(reader, &mut buf).await?;
        return Ok(buf);
    }
    let mut buf = Vec::new();
    let mut tmp = [0u8; 8192];
    loop {
        let n = tokio::io::AsyncReadExt::read(reader, &mut tmp).await?;
        if n == 0 {
            break;
        }
        if buf.len() + n > limit {
            return Err(io::Error::other("output size limit exceeded"));
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    Ok(buf)
}

/// Standard base64 encoder (RFC 4648). Self-contained — no external dep.
pub fn base64_encode(input: &[u8]) -> String {
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut result = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        result.push(CHARS[((triple >> 18) & 0x3F) as usize] as char);
        result.push(CHARS[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            result.push(CHARS[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            result.push('=');
        }
        if chunk.len() > 2 {
            result.push(CHARS[(triple & 0x3F) as usize] as char);
        } else {
            result.push('=');
        }
    }
    result
}

/// Create a bounded channel pair for use as a pipe.
pub fn pipe(buffer: usize) -> (mpsc::Sender<Bytes>, mpsc::Receiver<Bytes>) {
    mpsc::channel(buffer)
}

/// [`pipe`], with the handle that lets the sending side end the input with a read error rather
/// than end of file. Give the receiver to [`Process::set_channel_reader_with_end`] or
/// [`Process::set_outside_reader_with_end`].
pub fn pipe_with_end(buffer: usize) -> (mpsc::Sender<Bytes>, mpsc::Receiver<Bytes>, ChannelEnd) {
    let (tx, rx) = pipe(buffer);
    (tx, rx, ChannelEnd::default())
}

/// An fd taken out of a process with [`Process::take_fd`].
pub(crate) struct TakenFd {
    kind: FdKind,
    outside: bool,
}

/// Owned async reader extracted from a Process fd.
pub struct FdReader {
    kind: FdKind,
    done: bool,
    /// When a channel read stops waiting and fails with a timeout.
    #[cfg(not(target_arch = "wasm32"))]
    deadline: Option<std::panic::AssertUnwindSafe<Pin<Box<tokio::time::Sleep>>>>,
}

impl FdReader {
    /// Create an FdReader directly from a channel receiver.
    pub fn from_receiver(rx: mpsc::Receiver<Bytes>) -> Self {
        Self {
            kind: FdKind::ChannelReader {
                rx,
                buf: Bytes::new(),
                end: None,
            },
            done: false,
            #[cfg(not(target_arch = "wasm32"))]
            deadline: None,
        }
    }

    /// Make a channel read fail with a timeout once `deadline` passes, unless every sender is gone.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn until(mut self, deadline: Option<tokio::time::Instant>) -> Self {
        self.deadline =
            deadline.map(|at| std::panic::AssertUnwindSafe(Box::pin(tokio::time::sleep_until(at))));
        self
    }

    /// Consume this reader and return the underlying FdKind.
    pub fn into_fd_kind(self) -> FdKind {
        self.kind
    }
}

impl AsyncRead for FdReader {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.done {
            return Poll::Ready(Ok(()));
        }
        match &mut this.kind {
            FdKind::ChannelReader {
                rx,
                buf: remainder,
                end,
            } => {
                // A source that has sent everything it will, such as an opened file, reads to its
                // end; the deadline stops only one that may send more, such as a pipe or
                // `/dev/zero`.
                #[cfg(not(target_arch = "wasm32"))]
                if !rx.is_closed()
                    && let Some(deadline) = &mut this.deadline
                    && deadline.as_mut().poll(cx).is_ready()
                {
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "execution timeout exceeded",
                    )));
                }
                if !remainder.is_empty() {
                    let n = remainder.len().min(buf.remaining());
                    buf.put_slice(&remainder.split_to(n));
                    return Poll::Ready(Ok(()));
                }
                match rx.poll_recv(cx) {
                    Poll::Ready(Some(bytes)) => {
                        let n = bytes.len().min(buf.remaining());
                        buf.put_slice(&bytes[..n]);
                        if n < bytes.len() {
                            *remainder = bytes.slice(n..);
                        }
                        Poll::Ready(Ok(()))
                    }
                    // A sender that failed to read ends the input with its error, which fails
                    // every read that would reach end of file, as a failed read of a real file
                    // does, so the command cannot take a shorter input for the whole.
                    Poll::Ready(None) => match end.as_ref().and_then(ChannelEnd::error) {
                        Some(error) => Poll::Ready(Err(error)),
                        None => {
                            this.done = true;
                            Poll::Ready(Ok(()))
                        }
                    },
                    Poll::Pending => Poll::Pending,
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            FdKind::File(f) => Pin::new(f).poll_read(cx, buf),
            FdKind::ChannelWriter { .. } => Poll::Ready(Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "fd not readable",
            ))),
        }
    }
}

/// Owned async writer extracted from a Process fd.
pub struct FdWriter {
    kind: FdKind,
    /// Length of a chunk sent on a flagged channel that its receiver has not yet taken.
    unconfirmed: Option<usize>,
}

impl AsyncWrite for FdWriter {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let FdWriter { kind, unconfirmed } = self.get_mut();
        match kind {
            FdKind::ChannelWriter { tx, error_flag } => {
                if let Some(len) = *unconfirmed {
                    if tx.capacity() < tx.max_capacity() && !tx.is_closed() {
                        cx.waker().wake_by_ref();
                        return Poll::Pending;
                    }
                    *unconfirmed = None;
                    if error_flag
                        .as_ref()
                        .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed))
                    {
                        return Poll::Ready(Err(io::Error::other("file size limit exceeded")));
                    }
                    return Poll::Ready(Ok(len.min(buf.len())));
                }
                if let Some(flag) = error_flag
                    && flag.load(std::sync::atomic::Ordering::Relaxed)
                {
                    return Poll::Ready(Err(io::Error::other("file size limit exceeded")));
                }
                let bytes = Bytes::copy_from_slice(buf);
                let len = bytes.len();
                match tx.try_send(bytes) {
                    Ok(()) if error_flag.is_some() => {
                        // Wait for the receiver to take the chunk, so its verdict decides this write.
                        *unconfirmed = Some(len);
                        cx.waker().wake_by_ref();
                        Poll::Pending
                    }
                    Ok(()) => Poll::Ready(Ok(len)),
                    Err(mpsc::error::TrySendError::Full(_)) => {
                        // Channel full — we need to wait. Store bytes and poll again.
                        // For simplicity, use a waker-based approach via try_send retry.
                        cx.waker().wake_by_ref();
                        Poll::Pending
                    }
                    Err(mpsc::error::TrySendError::Closed(_)) => Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "pipe closed",
                    ))),
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            FdKind::File(f) => Pin::new(f).poll_write(cx, buf),
            FdKind::ChannelReader { .. } => Poll::Ready(Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "fd not writable",
            ))),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut self.get_mut().kind {
            #[cfg(not(target_arch = "wasm32"))]
            FdKind::File(f) => Pin::new(f).poll_flush(cx),
            _ => Poll::Ready(Ok(())),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut self.get_mut().kind {
            #[cfg(not(target_arch = "wasm32"))]
            FdKind::File(f) => Pin::new(f).poll_shutdown(cx),
            _ => Poll::Ready(Ok(())),
        }
    }
}

/// HTTP request passed to [`Kernel::http_request`].
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    /// Allow invalid TLS certificates (curl -k).
    pub insecure: bool,
    /// Maximum response body size in bytes (0 = unlimited).
    pub max_response: usize,
}

/// HTTP response returned by [`Kernel::http_request`].
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// HTTP version string (e.g. "1.1", "2").
    pub version: String,
    /// Canonical reason phrase (e.g. "OK", "Not Found").
    pub reason: String,
}

/// One command, as [`Kernel::check_command`] or [`Kernel::check_fallback`] sees it.
#[derive(Debug)]
pub struct CommandRequest {
    program: String,
    args: Vec<String>,
    cwd: PathBuf,
    tool_call: bool,
}

impl CommandRequest {
    pub(crate) fn new(program: &str, args: &[String], cwd: &Path) -> Self {
        Self {
            program: program.to_string(),
            args: args.to_vec(),
            cwd: cwd.to_path_buf(),
            tool_call: false,
        }
    }

    /// A Lua call to a tool of the `[[mcp]]` server whose Lua module is `module`, with
    /// the tool name and the arguments as JSON for `args`.
    pub(crate) fn new_tool_call(module: &str, args: &[String], cwd: &Path) -> Self {
        Self {
            tool_call: true,
            ..Self::new(module, args, cwd)
        }
    }

    /// The program name after expansion and multicall or shebang resolution.
    pub fn program(&self) -> &str {
        &self.program
    }

    /// The expanded arguments, without the program name.
    pub fn args(&self) -> &[String] {
        &self.args
    }

    /// The virtual working directory.
    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    /// Whether this is a Lua call to a tool of an `[[mcp]]` server rather than a command.
    ///
    /// For a tool call, [`program`](Self::program) is the server's Lua module and
    /// [`args`](Self::args) are the tool name and the arguments as JSON. A command with
    /// the module's name has the same program, so a rule that is meant for only one of
    /// the two checks this.
    pub fn is_tool_call(&self) -> bool {
        self.tool_call
    }
}

/// The core kernel abstraction. All methods take &self — the kernel is shared.
///
/// A path that is empty names no file, as in POSIX, so a method given one treats it as missing
/// instead of acting on the cwd. [`crate::vfs::absolute`] applies that rule.
#[async_trait]
pub trait Kernel: Send + Sync {
    fn new_process(&self) -> Process;
    async fn open(&self, proc: &mut Process, path: &str, flags: OpenFlags) -> io::Result<Fd>;
    /// List the entries of a directory, without `.` and `..`.
    ///
    /// A wildcard in a command lists every folder from its first wildcard on. Refusing one with
    /// [`io::ErrorKind::PermissionDenied`] keeps its paths out of the matches. If the word has
    /// another match or a refused one, the shell counts the folder in its "left out" line on stderr.
    /// Any other error keeps its paths out too, and the shell prints nothing about it. Any name in a
    /// listing can reach the command as a match, without another question to the kernel unless the
    /// pattern ends in `/`.
    async fn list_dir(&self, proc: &Process, path: &str) -> io::Result<Vec<DirEntry>>;
    async fn change_dir(&self, proc: &mut Process, path: &str) -> io::Result<()>;
    /// Stat a file (follows symlinks). Returns default (exists=false) on error.
    async fn stat(&self, proc: &Process, path: &str) -> FileStat;
    /// Stat a file (does not follow symlinks).
    async fn lstat(&self, proc: &Process, path: &str) -> FileStat;
    /// Check access permissions (ACCESS_R, ACCESS_W, ACCESS_X).
    async fn access(&self, proc: &Process, path: &str, mode: i32) -> bool;
    /// Canonicalize a path (resolve symlinks).
    ///
    /// The default [`Kernel::try_stat`] reports a missing path as refused when this fails with
    /// [`io::ErrorKind::PermissionDenied`].
    ///
    /// `rm -r` relies on this returning `/` for the root, and treats an error as "not root".
    async fn canonicalize(&self, proc: &Process, path: &str) -> io::Result<PathBuf>;
    /// Stat a path, following symlinks. `Ok` means the path exists,
    /// `Err(PermissionDenied)` means the kernel refuses to look it up, and any other error
    /// means it is missing.
    ///
    /// `mkdir -p` makes this one lookup for each ancestor and does not create a refused one.
    /// A wildcard in a command makes it only when the pattern ends in `/`, once for each match, to
    /// keep the directories. An error leaves the match out, and the shell counts a refused one
    /// in its "left out" line on stderr. A kernel that hides a path as missing must also leave it
    /// out of [`Kernel::list_dir`].
    ///
    /// The default calls [`Kernel::stat`], then [`Kernel::canonicalize`] for a missing path, so
    /// refusing in `canonicalize` still works. A kernel that wraps another must forward this.
    async fn try_stat(&self, proc: &Process, path: &str) -> io::Result<FileStat> {
        let stat = self.stat(proc, path).await;
        if stat.exists {
            return Ok(stat);
        }
        match self.canonicalize(proc, path).await {
            Ok(_) => Err(io::ErrorKind::NotFound.into()),
            Err(err) => Err(err),
        }
    }
    /// Check if a path is an executable file.
    async fn is_executable(&self, proc: &Process, path: &str) -> bool;
    /// Check if a file descriptor refers to a terminal.
    fn isatty(&self, fd: i32) -> bool;
    /// Remove a file.
    async fn remove_file(&self, proc: &Process, path: &str) -> io::Result<()>;
    /// Remove an empty directory.
    async fn remove_dir(&self, proc: &Process, path: &str) -> io::Result<()>;
    /// Create a directory.
    async fn create_dir(&self, proc: &Process, path: &str) -> io::Result<()>;
    /// Rename (move) a file or directory.
    async fn rename(&self, proc: &Process, from: &str, to: &str) -> io::Result<()>;
    /// Create a symbolic link at `link` pointing to `target`.
    async fn symlink(&self, proc: &Process, target: &str, link: &str) -> io::Result<()>;
    /// Read the target of a symbolic link.
    async fn read_link(&self, proc: &Process, path: &str) -> io::Result<String>;
    /// Set Unix permission mode bits on a path.
    async fn set_permissions(&self, proc: &Process, path: &str, mode: u32) -> io::Result<()>;
    /// Set the access and modification times of the file a path names, following a symlink as
    /// [`Kernel::stat`] does.
    ///
    /// Permission follows `utimensat`: [`TimeChange::Now`] needs write access, [`TimeChange::To`]
    /// needs ownership, and [`TimeChange::Keep`] leaves that time alone. A kernel that wraps
    /// another must forward this. The default refuses with `Unsupported`, so a kernel that
    /// predates this method still builds; `touch` of an existing file then fails on it.
    async fn set_times(&self, _proc: &Process, _path: &str, _times: FileTimes) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this kernel cannot set file times",
        ))
    }
    /// Return the current wall-clock time.
    fn now(&self) -> std::time::SystemTime;
    /// Return the `uname` fields that this kernel reports. The default is [`SystemInfo::default`].
    fn uname(&self) -> SystemInfo {
        SystemInfo::default()
    }
    /// Check whether a URL is allowed for network access.
    /// Returns Ok(()) if allowed, Err with a message if blocked.
    fn check_url(&self, _url: &str) -> io::Result<()> {
        Ok(())
    }
    /// Look up credentials for a URL and HTTP method.
    /// Returns a list of HTTP headers to inject.
    ///
    /// `curl` never asks for `TRACE` or `TRACK` and never sends a credential with them,
    /// because their reply repeats the request. For such a request it instead calls this
    /// method once for each of `GET`, `HEAD`, `POST`, `PUT`, `PATCH`, `DELETE` and `OPTIONS`.
    /// It uses those values only to mask them in the reply, which may repeat a credential the
    /// server kept from an earlier request, and does not send them. A kernel that mints a token
    /// per call or audits lookups therefore sees these calls with no matching request. `curl`
    /// does not look up a credential that the kernel returns only for another method, so it
    /// does not mask that credential in a `TRACE` or `TRACK` reply.
    fn resolve_credential(&self, _url: &str, _method: &str) -> Vec<(String, String)> {
        Vec::new()
    }
    /// Send an HTTP request. The kernel handles SSRF protection,
    /// credential injection, and the actual network transport.
    async fn http_request(&self, _req: HttpRequest) -> io::Result<HttpResponse> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "HTTP not available",
        ))
    }
    /// Return the handler for commands that Shell does not implement.
    ///
    /// The default is `None`, which keeps `command not found` and status 127.
    /// Keep the answer stable for the kernel's lifetime. A handler also makes
    /// pipelines drain stderr concurrently and abort foreground tasks when
    /// their execution is dropped.
    fn command_fallback(&self) -> Option<&dyn CommandFallback> {
        None
    }
    /// Decide whether a command that Shell implements may run.
    ///
    /// Shell calls this for each pipeline stage that names a builtin,
    /// function, registered command, or script, after expansion and
    /// resolution, and before any stage starts. For `builtin NAME`, where
    /// `NAME` is a builtin, Shell asks about `NAME`. Commands that `eval`,
    /// `source`, traps, `find -exec`, `xargs`, and Lua run come here too, but
    /// `eval`, `source`, `.`, `exec`, `command`, `exit`, `return`, `break`,
    /// and `continue` themselves do not.
    /// A Lua call to a tool of an `[[mcp]]` server comes here as a command
    /// named after the server's Lua module, with the tool name and the
    /// arguments as JSON for args, so a rule for a command of that name also
    /// decides the server's tools unless it looks at
    /// [`CommandRequest::is_tool_call`], which is true only for a tool call.
    /// The tool name is the text the server
    /// listed for it, passed unchanged. An `Err` makes that Lua call fail without
    /// reaching the server. Shell reports the call's result to
    /// [`Kernel::command_finished`] as status 0, or 1 for an error, or to
    /// [`Kernel::command_dropped`] if Lua abandons the call.
    /// Commands for [`Kernel::command_fallback`] go to
    /// [`Kernel::check_fallback`] instead. An `Err` stops the pipeline: Shell
    /// writes the error to stderr and returns 126. The default allows every
    /// command.
    async fn check_command(&self, _request: &CommandRequest) -> io::Result<()> {
        Ok(())
    }
    /// Decide whether a command for [`Kernel::command_fallback`] may run.
    ///
    /// Shell calls this for each pipeline stage that goes to the fallback,
    /// after expansion and resolution, and before any stage starts, in the
    /// same pass as [`Kernel::check_command`]. Shell does not call it when
    /// [`Kernel::command_fallback`] returns `None`. An `Err` stops the
    /// pipeline: Shell writes the error to stderr, returns 126, and reports
    /// each command that [`Kernel::check_command`] allowed to
    /// [`Kernel::command_dropped`]. Shell reports a command for the fallback
    /// to neither [`Kernel::command_finished`] nor [`Kernel::command_dropped`].
    /// It also sees names the fallback would decline with `Ok(None)`; refusing
    /// one stops the pipeline with 126 rather than 127 `command not found`.
    /// The default allows every command.
    async fn check_fallback(&self, _request: &CommandRequest) -> io::Result<()> {
        Ok(())
    }
    /// Report the status of a command that [`Kernel::check_command`] allowed
    /// and Shell ran.
    ///
    /// `request` has the same program, args, cwd, and
    /// [`is_tool_call`](CommandRequest::is_tool_call) that Shell passed to
    /// [`Kernel::check_command`].
    /// `status` is the stage's own status, before Shell adjusts the pipeline
    /// status for a failed host write or the output limit. A command that was
    /// allowed but ended with no status is reported to
    /// [`Kernel::command_dropped`] instead. An `Err` cannot undo the command:
    /// Shell writes the error to stderr and the stage's status becomes 125.
    /// For a Lua call to a tool of an `[[mcp]]` server, an `Err` makes that
    /// Lua call fail with `<module>.<tool>: <error>` although the server has
    /// run the tool, and the script does not get the tool's result.
    /// The default does nothing.
    async fn command_finished(&self, _request: &CommandRequest, _status: i32) -> io::Result<()> {
        Ok(())
    }
    /// Report that a command [`Kernel::check_command`] allowed ended with no
    /// status.
    ///
    /// Shell calls this instead of [`Kernel::command_finished`] when an
    /// allowed command never started, because a redirect failed or another
    /// stage of its pipeline was refused, and when Shell stopped waiting for
    /// it, because its task failed or the pipeline was cancelled. The command
    /// may or may not have had an effect. After a cancel it may still be
    /// running, and calling the kernel, unless the kernel has a
    /// [`Kernel::command_fallback`]. Shell may call this while dropping a
    /// future, so it must not block. `request` has the same program,
    /// args, and cwd that Shell passed to [`Kernel::check_command`]. Shell
    /// calls this at most once for each allowed command, and never for one
    /// it reported to [`Kernel::command_finished`]. The default does nothing.
    fn command_dropped(&self, _request: &CommandRequest) {}
}
