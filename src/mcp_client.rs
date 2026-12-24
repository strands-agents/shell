use std::collections::HashMap;
use std::io;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot, watch};
use tokio::task::JoinHandle;

/// A tool discovered from an MCP server.
#[derive(Clone, Debug)]
pub struct McpTool {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

/// How many bytes of request lines the queue for the writer task holds, counting the line
/// being written. A call whose line does not fit waits for room before it is queued. A
/// line longer than this waits for an empty queue and then holds it alone.
const QUEUED_BYTES: usize = 1 << 20;

/// How many answers to server requests can wait for the writer task. They have their own
/// queue, written before any queued request, so they wait only for the line being written.
/// An answer that finds this queue full is dropped.
const QUEUED_ANSWERS: usize = 16;

/// How many bytes one line from the server may hold, counting its newline. A longer line
/// ends the connection.
const LINE_BYTES: usize = 64 << 20;

/// How many bytes the `id` of a server request may hold, when it is a string, for the
/// request to get an answer. An answer repeats the `id`, so this bounds what the waiting
/// answers hold.
const ANSWERED_ID_BYTES: usize = 256;

/// One line for the writer task.
struct Line {
    bytes: Vec<u8>,
    /// The request's id, when its caller waits for a reply: the line is skipped once that
    /// caller has stopped waiting.
    id: Option<u64>,
    /// The line's room in the queue, given back once it is written or dropped.
    _room: Option<OwnedSemaphorePermit>,
}

/// A running MCP server connection.
///
/// Starting a client spawns two tasks on the current tokio runtime: one writes requests to
/// the server's stdin, and one reads its stdout and hands each reply to the call with the
/// same `id`. Calls to one server can therefore be in flight at the same time, and each may
/// be dropped at any point.
///
/// Requests are written one after another. Queued request lines, with the one being
/// written, hold at most 1 MiB; a call whose line does not fit waits, holding only its own
/// request, until room frees, and a line longer than 1 MiB waits for an empty queue. A
/// server that reads its input slowly therefore delays every request queued after the one
/// it is reading, and later calls wait. A call that fails or is dropped before the writer
/// starts its line sends nothing: the writer skips the line of a caller that no longer
/// waits. Once the writer has started a line it writes it whole, so a call that fails or
/// is dropped meanwhile may still have its request run by the server, and its reply, if
/// one comes, is discarded; the client does not send `notifications/cancelled` for it.
/// When the connection ends, every waiting call fails, including calls waiting for room,
/// the line being written is cut off, and queued lines are dropped unwritten. A line from
/// the server that is not UTF-8 or not JSON fails every call waiting at that moment, not
/// only the one it was meant for, and their queued requests are then skipped. A line from
/// the server longer than 64 MiB ends the connection.
///
/// The client answers a server request whose `id` is a number or a string of at most 256
/// bytes: `ping` with an empty result, and anything else with JSON-RPC error -32601
/// (method not found). Up to 16 answers wait to be written, before any queued request;
/// when a server sends requests faster than it reads the answers, the answers beyond those
/// 16 are dropped, so reading goes on. A server request with a null or missing `id` is a
/// notification and gets no answer, and neither does one whose `id` is of any other type
/// or a longer string.
///
/// Dropping the client stops both tasks and closes the server's input at once, without
/// waiting for the runtime to run again, so the server reads end-of-input and can shut
/// down by itself. The drop does not wait for it: a background thread gives the server one
/// second to exit, then sends `SIGTERM`, and after one more second `SIGKILL`. On Unix the
/// server runs in its own process group and both signals go to the whole group, so a
/// server started by a launcher such as `npx` or `uvx` stops too, unless it moved itself to
/// another group; once the process the client started has exited, whatever is left of its
/// group is killed. Elsewhere there is no `SIGTERM` step, and only the process the client
/// started is killed, one second after its input ended. On Windows a server started
/// through a launcher is a child of that process (`npx`, for example, starts through
/// `cmd`), so it keeps running after the drop if it does not exit when its input ends, and
/// while it runs, dropping the tokio runtime that started the client waits for it, because
/// the read of the server's output is still pending. A process that exits within those
/// seconds ends the thread with it, so a server that does not exit when its input ends is
/// then left running.
///
/// Because the server leads its own process group, a Ctrl-C typed at the terminal is not
/// delivered to it. A process that ends through [`std::process::exit`] or a signal drops
/// nothing: its servers read end-of-input when the process is gone, and get no signal.
///
/// The tasks run only while the tokio runtime that started the client runs. Between calls
/// on a current-thread runtime, such as the shell's between commands, a `ping` from the
/// server is not read or answered until the runtime runs again.
pub struct McpClient {
    /// Request lines for the task that writes the server's input.
    requests: mpsc::UnboundedSender<Line>,
    /// Room in the request queue, in bytes (see [`QUEUED_BYTES`]).
    room: Arc<Semaphore>,
    /// Requests sent and not yet answered, filled by the task that reads the server's output.
    pending: Arc<std::sync::Mutex<Pending>>,
    _reader: AbortOnDrop,
    _writer: AbortOnDrop,
    _server: ServerProcess,
    next_id: AtomicU64,
    pub tools: Vec<McpTool>,
}

/// The requests waiting for a reply, by id.
#[derive(Default)]
struct Pending {
    waiting: HashMap<u64, oneshot::Sender<io::Result<Value>>>,
    /// The connection ended, so no reply will come.
    closed: bool,
}

/// Forgets a request's id when its caller stops waiting, so a late reply is discarded.
struct Waiting<'a> {
    pending: &'a std::sync::Mutex<Pending>,
    id: u64,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        if let Ok(mut pending) = self.pending.lock() {
            pending.waiting.remove(&self.id);
        }
    }
}

/// Stops a task when the client that owns it is dropped. Kept in a field rather than in a
/// `Drop` for [`McpClient`], so callers can still move the public `tools` out of a client.
struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The server's input, shared by the writer task and [`ServerProcess`]. It is closed when
/// either lets go of it: when the writer stops because the connection ended, as before,
/// and when the client is dropped, which closes it without the runtime. The lock is held
/// only within one poll.
#[derive(Clone)]
struct ServerInput(Arc<std::sync::Mutex<Option<ChildStdin>>>);

impl Drop for ServerInput {
    fn drop(&mut self) {
        self.close();
    }
}

impl ServerInput {
    /// Run `poll` on the input, or fail when it has been closed.
    fn poll_open<T>(
        &self,
        poll: impl FnOnce(Pin<&mut ChildStdin>) -> Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        let mut input = match self.0.lock() {
            Ok(input) => input,
            Err(poisoned) => poisoned.into_inner(),
        };
        match input.as_mut() {
            Some(stdin) => poll(Pin::new(stdin)),
            None => Poll::Ready(Err(io::ErrorKind::BrokenPipe.into())),
        }
    }

    /// Close the input, so the server reads end-of-input.
    fn close(&self) {
        let stdin = match self.0.lock() {
            Ok(mut input) => input.take(),
            Err(poisoned) => poisoned.into_inner().take(),
        };
        drop(stdin);
    }
}

impl AsyncWrite for ServerInput {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.poll_open(|stdin| stdin.poll_write(cx, buf))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_open(|stdin| stdin.poll_flush(cx))
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_open(|stdin| stdin.poll_shutdown(cx))
    }
}

/// How long a server whose client was dropped has to exit after its input ends, and then
/// again after it is asked to stop, before the next step is taken (see [`ServerProcess`]).
const STOP_GRACE: Duration = Duration::from_secs(1);

/// How often a stopping server is looked at within [`STOP_GRACE`].
const STOP_POLL: Duration = Duration::from_millis(10);

/// The server process and its input. Dropping it closes the input at once, without the
/// runtime, so the server reads end-of-input, and hands the process to a detached thread
/// that stops it if it does not exit by itself (see [`stop_server`]); the drop itself does
/// not wait. Kept in a field rather than in a `Drop` for [`McpClient`], like
/// [`AbortOnDrop`].
struct ServerProcess {
    child: Option<Child>,
    /// Closed when this is dropped (see [`ServerInput`]).
    _input: ServerInput,
}

impl Drop for ServerProcess {
    fn drop(&mut self) {
        let Some(child) = self.child.take() else {
            return;
        };
        // When the thread cannot be started the process is dropped here instead, and
        // `kill_on_drop` kills it at once.
        let _ = std::thread::Builder::new()
            .name("mcp-server-stop".to_string())
            .spawn(move || stop_server(child));
    }
}

/// Whether the server process has ended.
#[cfg(unix)]
enum ServerState {
    Running,
    /// It has exited and is not waited for yet, so its id is still its own.
    Exited,
    /// It cannot be looked at: something else in this process waited for it, so its id
    /// may by now belong to another process.
    Unknown,
}

/// Look at process `pid`, a child of this process, without waiting for it.
#[cfg(unix)]
fn server_state(pid: libc::pid_t) -> ServerState {
    // SAFETY: a zeroed `siginfo_t` is a valid one, and `waitid` only writes to it. With
    // `WNOWAIT` the child stays waitable, and with `WNOHANG` the call does not block.
    unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        let Ok(id) = libc::id_t::try_from(pid) else {
            return ServerState::Unknown;
        };
        let flags = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
        if libc::waitid(libc::P_PID, id, &mut info, flags) != 0 {
            ServerState::Unknown
        } else if info.si_pid() == 0 {
            ServerState::Running
        } else {
            ServerState::Exited
        }
    }
}

/// Wait up to [`STOP_GRACE`] for process `pid` to end.
#[cfg(unix)]
fn server_state_after_grace(pid: libc::pid_t) -> ServerState {
    let deadline = Instant::now() + STOP_GRACE;
    loop {
        match server_state(pid) {
            ServerState::Running if Instant::now() < deadline => std::thread::sleep(STOP_POLL),
            state => return state,
        }
    }
}

/// Stop a server whose input has been closed, on a thread of its own: give it
/// [`STOP_GRACE`] to exit by itself, then send `SIGTERM` to the process group it leads and
/// give it [`STOP_GRACE`] again, then send `SIGKILL` to the group and wait for the process.
/// The group gets `SIGKILL` also when the process exited in time, for what a launcher may
/// have left behind.
///
/// A signal is sent only while the process is running or has exited and is not waited for
/// yet. Until this thread waits for it, which it does last, the kernel keeps the process's
/// id, and so its group's, from being given to another process. The client never waits for
/// the process, and this thread owns it, so nothing else here does either. If something
/// else in this process has waited for it all the same, for example because the process
/// ignores `SIGCHLD`, no signal is sent.
#[cfg(unix)]
fn stop_server(mut child: Child) {
    let Some(pid) = child.id().and_then(|pid| libc::pid_t::try_from(pid).ok()) else {
        return;
    };
    let signal_group = |signal| {
        // SAFETY: killpg only sends a signal; the group is the one the server leads.
        unsafe {
            libc::killpg(pid, signal);
        }
    };
    let mut state = server_state_after_grace(pid);
    if let ServerState::Running = state {
        signal_group(libc::SIGTERM);
        state = server_state_after_grace(pid);
    }
    if let ServerState::Unknown = state {
        // Not dropped: `kill_on_drop` would send a signal to the id.
        std::mem::forget(child);
        return;
    }
    signal_group(libc::SIGKILL);
    loop {
        match child.try_wait() {
            Ok(None) => std::thread::sleep(STOP_POLL),
            Ok(Some(_)) => return,
            Err(_) => return std::mem::forget(child),
        }
    }
}

/// Stop a server whose input has been closed, on a thread of its own: give it
/// [`STOP_GRACE`] to exit by itself, then kill it.
#[cfg(not(unix))]
fn stop_server(mut child: Child) {
    let deadline = Instant::now() + STOP_GRACE;
    while let Ok(None) = child.try_wait() {
        if Instant::now() >= deadline {
            let _ = child.start_kill();
            return;
        }
        std::thread::sleep(STOP_POLL);
    }
}

fn server_closed() -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, "MCP server closed")
}

/// Ends the connection when the task holding it stops, however it stops: every waiting
/// request fails with `error`, and so does every later one, including calls waiting for
/// room in the queue, and the writer stops.
struct CloseOnExit {
    pending: Arc<std::sync::Mutex<Pending>>,
    room: Arc<Semaphore>,
    closed: Arc<watch::Sender<bool>>,
    error: Option<io::Error>,
}

impl Drop for CloseOnExit {
    fn drop(&mut self) {
        let error = self.error.take().unwrap_or_else(server_closed);
        let mut pending = match self.pending.lock() {
            Ok(pending) => pending,
            Err(poisoned) => poisoned.into_inner(),
        };
        pending.closed = true;
        for (_, waiter) in pending.waiting.drain() {
            let _ = waiter.send(Err(io::Error::new(error.kind(), error.to_string())));
        }
        drop(pending);
        self.room.close();
        self.closed.send_replace(true);
    }
}

/// Write each line to the server's input, whole and in order, answers to server requests
/// before requests. Callers only queue lines, so a caller that stops waiting cannot leave
/// half a line behind. A request whose caller no longer waits is skipped. Once the
/// connection has ended, the line being written is cut off and the queued ones are dropped,
/// since their callers have already failed. When a write fails, every waiting and later
/// request fails with that error.
async fn write_lines(
    mut stdin: ServerInput,
    mut requests: mpsc::UnboundedReceiver<Line>,
    mut answers: mpsc::Receiver<Line>,
    mut close: CloseOnExit,
) {
    let mut closed = close.closed.subscribe();
    loop {
        let line = tokio::select! {
            biased;
            _ = closed.wait_for(|closed| *closed) => return,
            answer = answers.recv() => match answer {
                Some(answer) => answer,
                None => return,
            },
            request = requests.recv() => match request {
                Some(request) => request,
                None => return,
            },
        };
        {
            let Ok(pending) = close.pending.lock() else {
                return;
            };
            // This check and the `closed` arm above overlap: each stops the writer once the
            // connection has ended. Without them a queued request would still be skipped
            // below, since its caller has failed by then, and only an answer or a
            // notification queued before the end could still be written.
            if pending.closed {
                return;
            }
            if line.id.is_some_and(|id| !pending.waiting.contains_key(&id)) {
                continue;
            }
        }
        let written = tokio::select! {
            biased;
            _ = closed.wait_for(|closed| *closed) => return,
            written = async {
                stdin.write_all(&line.bytes).await?;
                stdin.flush().await
            } => written,
        };
        if let Err(e) = written {
            close.error = Some(e);
            return;
        }
    }
}

/// Read the server's output and hand each reply to the request with its `id`.
///
/// The server's `ping` requests whose `id` is a number or a string of at most
/// [`ANSWERED_ID_BYTES`] get an empty result and its other requests with such an `id` a
/// "method not found" error, both through `answers`;
/// an answer that finds that queue full is dropped, so reading never waits on the writer.
/// Server messages with a method and any other `id`, or none, and replies to ids no caller
/// waits for, are skipped. An error reply with a null `id`, which a server sends when it
/// could not read a request, cannot name its request, so it ends every request then
/// waiting. A line that is not UTF-8 or not JSON also ends every waiting request, with an
/// `InvalidData` error, and reading goes on with the next line. When the output ends, a
/// line is longer than [`LINE_BYTES`], or reading fails, every waiting and later request
/// fails, the waiting ones with the read error if there was one.
async fn read_replies(stdout: ChildStdout, answers: mpsc::Sender<Line>, mut close: CloseOnExit) {
    let mut stdout = BufReader::new(stdout);
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = (&mut stdout)
            .take(LINE_BYTES as u64 + 1)
            .read_until(b'\n', &mut line)
            .await;
        match read {
            Ok(0) => break,
            Ok(_) if line.len() > LINE_BYTES => {
                close.error = Some(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "a line from the MCP server is longer than 64 MiB",
                ));
                break;
            }
            Ok(_) => {}
            Err(e) => {
                close.error = Some(io::Error::new(
                    e.kind(),
                    format!("reading from the MCP server failed: {e}"),
                ));
                break;
            }
        }
        let trimmed = line.trim_ascii();
        if trimmed.is_empty() {
            continue;
        }
        // Parsed before the lock is taken, so callers are not kept out meanwhile.
        let parsed = serde_json::from_slice::<Value>(trimmed);
        let Ok(mut pending) = close.pending.lock() else {
            break;
        };
        let msg = match parsed {
            Ok(msg) => msg,
            Err(e) => {
                for (_, waiter) in pending.waiting.drain() {
                    let _ = waiter.send(Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        e.to_string(),
                    )));
                }
                continue;
            }
        };
        if let Some(method) = msg.get("method") {
            drop(pending);
            match msg.get("id") {
                Some(id) if is_answered_id(id) => {
                    // When the answer queue is full the answer is dropped rather than
                    // waited for: waiting would stop reading, and a server that sends
                    // requests before it reads its input would then block on its output.
                    let answer = Line {
                        bytes: answer_server_request(id, method),
                        id: None,
                        _room: None,
                    };
                    if let Err(mpsc::error::TrySendError::Closed(_)) = answers.try_send(answer) {
                        break;
                    }
                }
                // No `id`, one that is not a string or a number, or a string longer than
                // the limit: nothing to answer.
                _ => {}
            }
            continue;
        }
        match msg.get("id") {
            Some(Value::Null) if msg.get("error").is_some() => {
                for (_, waiter) in pending.waiting.drain() {
                    let _ = waiter.send(Ok(msg.clone()));
                }
            }
            Some(id) => {
                if let Some(waiter) = id.as_u64().and_then(|id| pending.waiting.remove(&id)) {
                    let _ = waiter.send(Ok(msg));
                }
            }
            None => {}
        }
    }
}

/// Whether a server request with this `id` gets an answer: a number, or a string of at
/// most [`ANSWERED_ID_BYTES`].
fn is_answered_id(id: &Value) -> bool {
    match id {
        Value::Number(_) => true,
        Value::String(id) => id.len() <= ANSWERED_ID_BYTES,
        _ => false,
    }
}

/// The line answering a request from the server: an empty result for `ping`, which every
/// MCP party must answer, and a "method not found" error for anything else, since this
/// client offers no capabilities.
fn answer_server_request(id: &Value, method: &Value) -> Vec<u8> {
    let answer = if method == "ping" {
        json!({"jsonrpc": "2.0", "id": id, "result": {}})
    } else {
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {"code": -32601, "message": "Method not found"},
        })
    };
    let mut line = answer.to_string().into_bytes();
    line.push(b'\n');
    line
}

impl McpClient {
    /// Spawn an MCP server process, initialize it, and list its tools.
    ///
    /// The server gets only the variables in [`BASE_ENV`] from this process's environment.
    pub async fn start(command: &str, args: &[String]) -> io::Result<Self> {
        Self::start_with_env(command, args, &[]).await
    }

    /// Like [`McpClient::start`], and the server also gets each variable `env` names, when
    /// this process has it. A name it lacks is left unset. A name that is empty or contains
    /// `=` or NUL is an error.
    pub async fn start_with_env(
        command: &str,
        args: &[String],
        env: &[String],
    ) -> io::Result<Self> {
        check_env_names(env)?;
        let mut cmd = tokio::process::Command::new(command);
        cmd.env_clear();
        for name in BASE_ENV
            .iter()
            .copied()
            .chain(env.iter().map(String::as_str))
        {
            if let Some(value) = std::env::var_os(name) {
                cmd.env(name, value);
            }
        }
        // Its own process group on Unix, so a launcher's children can be stopped with it.
        #[cfg(unix)]
        cmd.process_group(0);
        // `ServerProcess` stops the server from a thread when the client drops. `kill_on_drop`
        // kills the process at once when that thread cannot be started, and no test fails
        // without it.
        let mut child = cmd
            .args(args)
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("no stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("no stdout"))?;

        let pending = Arc::new(std::sync::Mutex::new(Pending::default()));
        let room = Arc::new(Semaphore::new(QUEUED_BYTES));
        let closed = Arc::new(watch::Sender::new(false));
        let close = || CloseOnExit {
            pending: pending.clone(),
            room: room.clone(),
            closed: closed.clone(),
            error: None,
        };
        let (requests, queued) = mpsc::unbounded_channel();
        let (answer_tx, answer_rx) = mpsc::channel(QUEUED_ANSWERS);
        let reader = tokio::spawn(read_replies(stdout, answer_tx, close()));
        let input = ServerInput(Arc::new(std::sync::Mutex::new(Some(stdin))));
        let writer = tokio::spawn(write_lines(input.clone(), queued, answer_rx, close()));
        let mut client = Self {
            requests,
            room,
            pending,
            _reader: AbortOnDrop(reader),
            _writer: AbortOnDrop(writer),
            _server: ServerProcess {
                child: Some(child),
                _input: input,
            },
            next_id: AtomicU64::new(1),
            tools: Vec::new(),
        };

        // Initialize
        client
            .request(
                "initialize",
                json!({
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "clientInfo": {"name": "strands-shell", "version": env!("CARGO_PKG_VERSION")}
                }),
            )
            .await?;

        // Send initialized notification (no response expected)
        client
            .notify("notifications/initialized", json!({}))
            .await?;

        // List tools
        let result = client.request("tools/list", json!({})).await?;
        if let Some(tools) = result.get("tools").and_then(|t| t.as_array()) {
            for tool in tools {
                let name = tool
                    .get("name")
                    .and_then(|n| n.as_str())
                    .unwrap_or("")
                    .to_string();
                let description = tool
                    .get("description")
                    .and_then(|d| d.as_str())
                    .unwrap_or("")
                    .to_string();
                let input_schema = tool.get("inputSchema").cloned().unwrap_or(json!({}));
                client.tools.push(McpTool {
                    name,
                    description,
                    input_schema,
                });
            }
        }

        Ok(client)
    }

    /// Queue `msg` as one whole line for the writer task, waiting while the queue has no
    /// room for it (see [`QUEUED_BYTES`]). `id` is the request's id when its caller waits
    /// for a reply. A caller dropped while it waits queues nothing, and one dropped later
    /// leaves the whole line queued, so no partial line is left behind.
    async fn send(&self, msg: &Value, id: Option<u64>) -> io::Result<()> {
        let mut bytes =
            serde_json::to_vec(msg).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        bytes.push(b'\n');
        let size = u32::try_from(bytes.len().min(QUEUED_BYTES)).unwrap_or(u32::MAX);
        let room = self
            .room
            .clone()
            .acquire_many_owned(size)
            .await
            .map_err(|_| server_closed())?;
        self.requests
            .send(Line {
                bytes,
                id,
                _room: Some(room),
            })
            .map_err(|_| server_closed())
    }

    /// Send a request and wait for its reply. It awaits room in the queue and then the
    /// reply, and no lock is held across either, so other requests to the same server go
    /// out and get their replies meanwhile, and dropping the call at any point forgets its
    /// id. A call that fails while it waits for room, because the connection ended or a
    /// line from the server could not be read, stops waiting and queues nothing.
    async fn request(&self, method: &str, params: Value) -> io::Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (reply, mut replied) = oneshot::channel();
        {
            let mut pending = self.pending.lock().map_err(|_| server_closed())?;
            if pending.closed {
                return Err(server_closed());
            }
            pending.waiting.insert(id, reply);
        }
        let _waiting = Waiting {
            pending: &self.pending,
            id,
        };
        let msg = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let resp = tokio::select! {
            biased;
            resp = &mut replied => resp,
            sent = self.send(&msg, Some(id)) => {
                sent?;
                replied.await
            }
        };
        let resp = resp.map_err(|_| server_closed())??;
        if let Some(err) = resp.get("error") {
            return Err(io::Error::other(
                err.get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or("MCP error"),
            ));
        }
        Ok(resp.get("result").cloned().unwrap_or(Value::Null))
    }

    async fn notify(&self, method: &str, params: Value) -> io::Result<()> {
        self.send(
            &json!({
                "jsonrpc": "2.0",
                "method": method,
                "params": params,
            }),
            None,
        )
        .await
    }

    /// Call a tool by name with the given arguments object.
    ///
    /// The call fails with the server's message when the server answers with an error,
    /// including an error with a null `id`, which fails every call then waiting. It fails
    /// with [`io::ErrorKind::InvalidData`] when a line that is not UTF-8 or not JSON
    /// arrives while it waits; later calls go on. Once the server's output has ended, the
    /// server has sent a line longer than 64 MiB, or reading from or writing to the server
    /// has failed, this and every later call fails.
    pub async fn call_tool(&self, name: &str, arguments: Value) -> io::Result<Value> {
        self.request(
            "tools/call",
            json!({
                "name": name,
                "arguments": arguments,
            }),
        )
        .await
    }
}

/// Named MCP client with its module name.
pub struct NamedMcpClient {
    pub module_name: String,
    pub client: McpClient,
}

/// Start all MCP clients from config entries.
///
/// Each server gets only the variables in [`BASE_ENV`]: an [`McpConfigEntry`] does not
/// carry its `[[mcp]]` table's `env` list. To start servers with the variables their
/// `env` lists name, load the config file with
/// [`ShellBuilder::config_file`](crate::ShellBuilder::config_file).
///
/// The first server that fails to start ends the call, with an error that names its entry.
pub async fn start_clients(entries: &[McpConfigEntry]) -> io::Result<Vec<NamedMcpClient>> {
    let mut clients = Vec::new();
    for entry in entries {
        let server = McpServer {
            entry: entry.clone(),
            env: Vec::new(),
        };
        clients.push(start_server(&server).await?);
    }
    Ok(clients)
}

/// One `[[mcp]]` server, with the variable names its `env` list gives.
#[derive(Clone)]
pub(crate) struct McpServer {
    pub(crate) entry: McpConfigEntry,
    pub(crate) env: Vec<String>,
}

/// Start one server with the variables its `env` list names. An error names the server's
/// entry, and says which variables a server starts with when the server closed before it
/// finished starting.
pub(crate) async fn start_server(server: &McpServer) -> io::Result<NamedMcpClient> {
    let McpServer { entry, env } = server;
    let client = McpClient::start_with_env(&entry.command, &entry.args, env)
        .await
        .map_err(|e| start_error(&entry.name, &e))?;
    // Convert name to valid Lua module name (replace - with _)
    let module_name = entry.name.replace('-', "_");
    Ok(NamedMcpClient {
        module_name,
        client,
    })
}

/// Whether `error` says the server's connection ended: its output ended, or a write to
/// its input found it closed.
pub(crate) fn is_server_closed(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::UnexpectedEof | io::ErrorKind::BrokenPipe
    )
}

/// Which variables a server starts with and where to add one, for the error shown when a
/// server has closed.
pub(crate) fn env_hint() -> String {
    format!(
        "a server starts with only {} and the variables its env list names; \
         if it needs another variable from this process's environment, \
         add its name to env in its [[mcp]] table",
        BASE_ENV.join(", ")
    )
}

/// The error for the `[[mcp]]` entry `name` whose server failed to start with `error`.
fn start_error(name: &str, error: &io::Error) -> io::Error {
    let message = if is_server_closed(error) {
        format!(
            "[[mcp]] {name}: the server closed before it finished starting; {}",
            env_hint()
        )
    } else {
        format!("[[mcp]] {name}: {error}")
    };
    io::Error::new(error.kind(), message)
}

/// Config entry for an MCP server (parsed from TOML).
///
/// The entry's `env` list is read from the config file separately by
/// [`ShellBuilder::config_file`](crate::ShellBuilder::config_file), so this struct keeps
/// its fields. Deserializing an entry, or a [`crate::vfs_config::VfsConfig`], any other way
/// fails for a table with a non-empty `env`, since the entry could not carry it:
///
/// ```
/// let entry = strands_shell::mcp_client::McpConfigEntry {
///     name: "tools".to_string(),
///     command: "/path/to/server".to_string(),
///     args: vec!["--stdio".to_string()],
/// };
/// # let _ = entry;
/// ```
#[derive(Clone, serde::Deserialize)]
#[serde(try_from = "McpConfigToml")]
pub struct McpConfigEntry {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
}

/// An `[[mcp]]` table as written in TOML, with its `env` list.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct McpConfigToml {
    name: String,
    command: String,
    #[serde(default)]
    args: Vec<String>,
    /// Names of variables in this process's environment to pass to the server, on top of
    /// [`BASE_ENV`].
    #[serde(default)]
    env: EnvValue,
}

/// What an `[[mcp]]` table's `env` key holds. A value of any type is read, and one that is
/// not a list of strings is refused afterwards by [`McpConfigToml::into_entry_and_env`],
/// in a message that shows nothing the file holds but the keys of a table. The TOML
/// parser's own error for a wrong type would show the source line, and for a string the
/// string.
enum EnvValue {
    Text(String),
    List(Vec<EnvValue>),
    /// A table, as its keys.
    Table(Vec<String>),
    /// A boolean, a number or a date.
    Other,
}

impl Default for EnvValue {
    fn default() -> Self {
        EnvValue::List(Vec::new())
    }
}

impl EnvValue {
    /// The names, when this is a list of strings; otherwise what it is instead.
    fn into_names(self) -> Result<Vec<String>, String> {
        match self {
            EnvValue::List(entries) => entries
                .into_iter()
                .map(|entry| match entry {
                    EnvValue::Text(name) => Ok(name),
                    _ => Err("a list with an entry that is not a string".to_string()),
                })
                .collect(),
            EnvValue::Table(keys) => Err(format!("a table with the keys {}", keys.join(", "))),
            EnvValue::Text(_) => Err("a string".to_string()),
            EnvValue::Other => Err("a value that is not a list".to_string()),
        }
    }
}

impl<'de> serde::Deserialize<'de> for EnvValue {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::{IgnoredAny, MapAccess, SeqAccess, Visitor};

        struct AnyValue;

        impl<'de> Visitor<'de> for AnyValue {
            type Value = EnvValue;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a list of variable names")
            }

            fn visit_str<E>(self, text: &str) -> Result<EnvValue, E> {
                Ok(EnvValue::Text(text.to_string()))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<EnvValue, A::Error> {
                let mut entries = Vec::new();
                while let Some(entry) = seq.next_element()? {
                    entries.push(entry);
                }
                Ok(EnvValue::List(entries))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<EnvValue, A::Error> {
                let mut keys = Vec::new();
                while let Some((key, _value)) = map.next_entry::<String, IgnoredAny>()? {
                    keys.push(key);
                }
                Ok(EnvValue::Table(keys))
            }

            fn visit_bool<E>(self, _: bool) -> Result<EnvValue, E> {
                Ok(EnvValue::Other)
            }

            fn visit_i64<E>(self, _: i64) -> Result<EnvValue, E> {
                Ok(EnvValue::Other)
            }

            fn visit_u64<E>(self, _: u64) -> Result<EnvValue, E> {
                Ok(EnvValue::Other)
            }

            fn visit_f64<E>(self, _: f64) -> Result<EnvValue, E> {
                Ok(EnvValue::Other)
            }
        }
        d.deserialize_any(AnyValue)
    }
}

impl McpConfigToml {
    /// The entry and its `env` list, for a caller that passes the list to the server, or
    /// an error naming the entry when `env` is not a list of strings.
    pub(crate) fn into_entry_and_env(self) -> Result<(McpConfigEntry, Vec<String>), String> {
        let env = self.env.into_names().map_err(|found| {
            format!(
                "[[mcp]] {}: env must be a list of variable names, such as env = [\"NAME\"]; \
                 each value is read from this process's environment; found {found}",
                self.name
            )
        })?;
        let entry = McpConfigEntry {
            name: self.name,
            command: self.command,
            args: self.args,
        };
        Ok((entry, env))
    }
}

/// An entry cannot carry `env`, so a table that sets a non-empty one is refused rather
/// than have its variables dropped.
impl TryFrom<McpConfigToml> for McpConfigEntry {
    type Error = String;

    fn try_from(toml: McpConfigToml) -> Result<Self, String> {
        let (entry, env) = toml.into_entry_and_env()?;
        if !env.is_empty() {
            return Err(format!(
                "[[mcp]] {}: McpConfigEntry cannot carry env; \
                 load the file with ShellBuilder::config_file",
                entry.name
            ));
        }
        Ok(entry)
    }
}

/// Refuse an `env` name that is empty or contains `=` or NUL, which no variable has.
///
/// For an entry written as `NAME=value` the error shows only the part before the first
/// `=`, so a value put in the list by mistake is not printed.
pub(crate) fn check_env_names(env: &[String]) -> io::Result<()> {
    let Some(name) = env
        .iter()
        .find(|name| name.is_empty() || name.contains(['=', '\0']))
    else {
        return Ok(());
    };
    let message = match name.split_once('=') {
        Some((before, _value)) => format!(
            "invalid variable name in env: {before:?} is followed by `=`; \
             list the name only, its value is read from this process's environment"
        ),
        None => format!("invalid variable name in env: {name:?}"),
    };
    Err(io::Error::new(io::ErrorKind::InvalidInput, message))
}

/// Variables every MCP server gets from this process's environment, when set: what a
/// launcher such as `npx` or `uvx` needs to find programs and its cache.
#[cfg(not(windows))]
pub const BASE_ENV: &[&str] = &["PATH", "HOME"];

/// Variables every MCP server gets from this process's environment on Windows, when set:
/// what Windows programs need to start and find programs, and the user's profile, temp
/// and application data folders.
#[cfg_attr(not(windows), allow(dead_code))]
const WINDOWS_BASE_ENV: &[&str] = &[
    "PATH",
    "PATHEXT",
    "SYSTEMROOT",
    "WINDIR",
    "COMSPEC",
    "TEMP",
    "TMP",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
];

/// Variables every MCP server gets from this process's environment, when set: what a
/// launcher such as `npx` or `uvx` needs to find programs and its cache, and what Windows
/// programs need to start.
#[cfg(windows)]
pub const BASE_ENV: &[&str] = WINDOWS_BASE_ENV;

#[cfg(test)]
/// Tests that run on every OS.
mod portable_tests {
    use super::*;

    /// A bad `env` name is refused before the server is spawned or any variable is read:
    /// the command does not exist, so a later check would fail with `NotFound` instead.
    #[test]
    fn env_name_that_is_not_a_plain_name_is_refused_before_the_server_starts() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let missing = "/nonexistent/mcp-server".to_string();
        let with_value = "\"NAME\" is followed by `=`; list the name only, \
                          its value is read from this process's environment";
        for (name, shown) in [
            ("NAME=value", with_value),
            ("NAME=a=b", with_value),
            ("", r#""""#),
            ("A\0B", r#""A\0B""#),
        ] {
            let env = ["PATH".to_string(), name.to_string()];
            let err = rt
                .block_on(McpClient::start_with_env(&missing, &[], &env))
                .err()
                .expect("start must fail");
            assert_eq!(
                (err.kind(), err.to_string()),
                (
                    io::ErrorKind::InvalidInput,
                    format!("invalid variable name in env: {shown}")
                ),
                "{name:?}"
            );
        }
        let err = rt
            .block_on(McpClient::start_with_env(
                &missing,
                &[],
                &["PATH".to_string()],
            ))
            .err()
            .expect("start must fail");
        assert_eq!(err.kind(), io::ErrorKind::NotFound, "{err}");
    }

    #[test]
    fn windows_base_env_is_exactly_this_list() {
        assert_eq!(
            WINDOWS_BASE_ENV,
            [
                "PATH",
                "PATHEXT",
                "SYSTEMROOT",
                "WINDIR",
                "COMSPEC",
                "TEMP",
                "TMP",
                "USERPROFILE",
                "APPDATA",
                "LOCALAPPDATA",
            ]
        );
    }

    /// A server whose output ended, or whose input was found closed, before it finished
    /// starting is reported by its entry's name with the variables a server starts with.
    /// Any other failure keeps its own text after the name.
    #[test]
    fn start_error_names_the_entry_and_for_a_closed_server_points_to_env() {
        let closed = format!(
            "[[mcp]] my-tools: the server closed before it finished starting; \
             a server starts with only {} and the variables its env list names; \
             if it needs another variable from this process's environment, \
             add its name to env in its [[mcp]] table",
            BASE_ENV.join(", ")
        );
        for kind in [io::ErrorKind::UnexpectedEof, io::ErrorKind::BrokenPipe] {
            let err = start_error("my-tools", &io::Error::new(kind, "the cause"));
            assert_eq!((err.kind(), err.to_string()), (kind, closed.clone()));
        }
        let err = start_error(
            "my-tools",
            &io::Error::new(io::ErrorKind::NotFound, "the cause"),
        );
        assert_eq!(
            (err.kind(), err.to_string()),
            (
                io::ErrorKind::NotFound,
                "[[mcp]] my-tools: the cause".to_string()
            )
        );
    }

    #[cfg(windows)]
    #[test]
    fn base_env_is_the_windows_list_on_windows() {
        assert_eq!(BASE_ENV, WINDOWS_BASE_ENV);
    }

    #[cfg(not(windows))]
    #[test]
    fn base_env_is_path_and_home_elsewhere() {
        assert_eq!(BASE_ENV, ["PATH", "HOME"]);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    const INIT_REPLY: &str = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"fake","version":"0"}}}"#;

    /// Run `body` as a stdio server under `/bin/sh` after it has answered `initialize` and read
    /// the `initialized` notification. `body` then reads `tools/list` itself.
    async fn start_fake(body: &str, env: &[String]) -> io::Result<McpClient> {
        let script = format!("read l; echo '{INIT_REPLY}'; read l; {body}");
        McpClient::start_with_env("/bin/sh", &["-c".to_string(), script], env).await
    }

    fn tool_names(client: &McpClient) -> Vec<String> {
        client.tools.iter().map(|t| t.name.clone()).collect()
    }

    /// A `tools/list` reply whose one tool is named by the shell word `name`.
    fn list_reply(id: &str, name: &str) -> String {
        format!(
            r#"echo "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"tools\":[{{\"name\":\"{name}\"}}]}}}}""#
        )
    }

    /// The names of the variables a server started with `env` has, sorted, apart from the
    /// ones a shell or the OS sets for a new process by itself.
    async fn server_variable_names(env: &[String]) -> Vec<String> {
        const SET_BY_SH_OR_OS: [&str; 5] =
            ["PWD", "OLDPWD", "SHLVL", "_", "__CF_USER_TEXT_ENCODING"];
        let names = "$(env | cut -d= -f1 | sort | tr '\\n' ' ')";
        let body = format!("read l; {}; read l", list_reply("2", names));
        let client = start_fake(&body, env).await.unwrap();
        client.tools[0]
            .name
            .split_whitespace()
            .filter(|name| !SET_BY_SH_OR_OS.contains(name))
            .map(str::to_string)
            .collect()
    }

    /// Those of `names` this process has, sorted.
    fn set_here(names: &[&str]) -> Vec<String> {
        let mut names: Vec<_> = names
            .iter()
            .filter(|name| std::env::var_os(name).is_some())
            .map(|name| name.to_string())
            .collect();
        names.sort();
        names
    }

    #[tokio::test]
    async fn server_does_not_get_the_callers_environment() {
        // Cargo sets these variables, and more, for the test process.
        assert_eq!(set_here(&["CARGO_MANIFEST_DIR", "CARGO_PKG_NAME"]).len(), 2);
        assert_eq!(
            server_variable_names(&[]).await,
            set_here(&["HOME", "PATH"])
        );
    }

    #[tokio::test]
    async fn server_gets_the_variables_its_entry_names() {
        assert_eq!(
            server_variable_names(&["CARGO_MANIFEST_DIR".to_string()]).await,
            set_here(&["CARGO_MANIFEST_DIR", "HOME", "PATH"])
        );
    }

    /// The server gets this process's values for the base variables, not a default that
    /// `sh` would fill in for a missing `PATH`.
    #[tokio::test]
    async fn server_gets_the_callers_path_and_home() {
        let body = format!("read l; {}; read l", list_reply("2", "$PATH $HOME"));
        let client = start_fake(&body, &[]).await.unwrap();
        let here = |name| std::env::var(name).unwrap_or_default();
        assert_eq!(
            tool_names(&client),
            [format!("{} {}", here("PATH"), here("HOME"))]
        );
    }

    #[tokio::test]
    async fn reply_with_another_id_is_not_taken_as_the_answer() {
        let body = format!(
            "read l; {}; {}",
            list_reply("999", "other"),
            list_reply("2", "listed")
        );
        let client = start_fake(&format!("{body}; read l"), &[]).await.unwrap();
        assert_eq!(tool_names(&client), ["listed"]);
    }

    #[tokio::test]
    async fn only_a_reply_with_the_same_number_id_is_the_answer() {
        let body = [
            list_reply(r#"\"2\""#, "string-id"),
            list_reply("null", "null-id"),
            list_reply("2.0", "float-id"),
            r#"echo '{"jsonrpc":"2.0","id":2,"method":"ping"}'"#.to_string(),
            r#"echo '{"jsonrpc":"2.0","method":"notifications/message","params":{}}'"#.to_string(),
            r#"echo '{"jsonrpc":"2.0","result":{"tools":[{"name":"no-id"}]}}'"#.to_string(),
            list_reply("2", "listed"),
            list_reply("2", "duplicate"),
        ]
        .join("; ");
        let client = start_fake(&format!("read l; {body}; read l"), &[])
            .await
            .unwrap();
        assert_eq!(tool_names(&client), ["listed"]);
    }

    #[tokio::test]
    async fn late_reply_to_an_earlier_call_is_not_the_answer_to_the_next() {
        let call_reply = |id: &str, text: &str| {
            format!(
                r#"echo "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"content\":[{{\"type\":\"text\",\"text\":\"{text}\"}}]}}}}""#
            )
        };
        // The server answers the first call twice, so the second reply to id 3 comes before
        // the reply to id 4.
        let body = format!(
            "read l; {}; read l; {}; {}; read l; {}; {}; read l",
            list_reply("2", "t"),
            call_reply("3", "first"),
            call_reply("3", "first-again"),
            call_reply("4", "second"),
            call_reply("5", "unasked"),
        );
        let client = start_fake(&body, &[]).await.unwrap();
        let first = client.call_tool("t", json!({})).await.unwrap();
        assert_eq!(first["content"][0]["text"], "first");
        let second = client.call_tool("t", json!({})).await.unwrap();
        assert_eq!(second["content"][0]["text"], "second");
    }

    #[tokio::test]
    async fn server_that_closes_without_the_answer_is_an_error() {
        let body = format!("read l; {}", list_reply("999", "other"));
        let err = start_fake(&body, &[]).await.err().expect("start must fail");
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[tokio::test]
    async fn error_reply_with_a_null_id_ends_the_call() {
        let body = format!(
            "read l; {}; read l; {}; read l; sleep 30",
            list_reply("2", "t"),
            r#"echo '{"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}}'"#,
        );
        let client = start_fake(&body, &[]).await.unwrap();
        let called = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            client.call_tool("t", json!({})),
        )
        .await
        .expect("the call ended");
        let err = called.expect_err("the call failed");
        assert!(err.to_string().contains("Parse error"), "{err}");
    }

    #[tokio::test]
    async fn result_reply_with_a_null_id_is_not_the_answer() {
        let body = format!(
            "read l; {}; {}",
            list_reply("null", "null-id"),
            list_reply("2", "listed")
        );
        let client = start_fake(&format!("{body}; read l"), &[]).await.unwrap();
        assert_eq!(tool_names(&client), ["listed"]);
    }

    #[tokio::test]
    async fn concurrent_calls_whose_replies_depend_on_each_other_both_end() {
        let call_reply = |id: &str, text: &str| {
            format!(
                r#"echo "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"content\":[{{\"type\":\"text\",\"text\":\"{text}\"}}]}}}}""#
            )
        };
        // The server answers the first call only after the second call arrives.
        let body = format!(
            "read l; {}; read l; read l; {}; {}; read l",
            list_reply("2", "t"),
            call_reply("4", "second"),
            call_reply("3", "first"),
        );
        let client = start_fake(&body, &[]).await.unwrap();
        let both = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(
                client.call_tool("t", json!({"n": 1})),
                client.call_tool("t", json!({"n": 2}))
            )
        })
        .await
        .expect("both calls ended");
        assert_eq!(both.0.unwrap()["content"][0]["text"], "first");
        assert_eq!(both.1.unwrap()["content"][0]["text"], "second");
    }

    #[tokio::test]
    async fn a_dropped_call_does_not_hold_up_the_next() {
        let call_reply = |id: &str, text: &str| {
            format!(
                r#"echo "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"content\":[{{\"type\":\"text\",\"text\":\"{text}\"}}]}}}}""#
            )
        };
        // The first call is never answered; its reply would come after the second's.
        let body = format!(
            "read l; {}; read l; read l; {}; {}; read l",
            list_reply("2", "t"),
            call_reply("4", "second"),
            call_reply("3", "late"),
        );
        let client = start_fake(&body, &[]).await.unwrap();
        let first = tokio::time::timeout(
            std::time::Duration::from_millis(50),
            client.call_tool("t", json!({"n": 1})),
        )
        .await;
        assert!(first.is_err(), "the first call is still waiting");
        let second = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            client.call_tool("t", json!({"n": 2})),
        )
        .await
        .expect("the second call ended")
        .unwrap();
        assert_eq!(second["content"][0]["text"], "second");
        assert!(client.pending.lock().unwrap().waiting.is_empty());
    }

    fn call_reply(id: &str, text: &str) -> String {
        format!(
            r#"echo "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"content\":[{{\"type\":\"text\",\"text\":\"{text}\"}}]}}}}""#
        )
    }

    /// The result [`call_reply`] sends.
    fn text_result(text: &str) -> Value {
        json!({"content": [{"type": "text", "text": text}]})
    }

    /// Assert that `result` is the error a call gets once the server's connection ended.
    fn assert_closed(result: io::Result<Value>) {
        let err = result.expect_err("the call failed");
        assert_eq!(
            (err.kind(), err.to_string()),
            (
                io::ErrorKind::UnexpectedEof,
                "MCP server closed".to_string()
            )
        );
    }

    #[tokio::test]
    async fn call_dropped_mid_write_does_not_corrupt_the_next_request() {
        // The server waits before it reads, so a 1 MiB request fills the pipe and the call
        // is dropped part-way through. It answers a line holding two requests, as a glued
        // partial line would, with a Parse error, and every other request with "ok".
        let body = format!(
            r#"read l; {}; sleep 1; while read -r l; do if [ "$(printf '%s\n' "$l" | grep -o '"jsonrpc"' | wc -l)" -ne 1 ]; then echo '{{"jsonrpc":"2.0","id":null,"error":{{"code":-32700,"message":"Parse error"}}}}'; else id=$(printf '%s\n' "$l" | sed 's/^{{"id":\([0-9]*\),.*/\1/'); {}; fi; done"#,
            list_reply("2", "t"),
            call_reply("$id", "ok"),
        );
        let client = start_fake(&body, &[]).await.unwrap();
        let dropped = tokio::time::timeout(
            std::time::Duration::from_millis(50),
            client.call_tool("t", json!({"text": "a".repeat(1 << 20)})),
        )
        .await;
        assert!(
            dropped.is_err(),
            "the first call was dropped before its reply"
        );
        assert!(client.pending.lock().unwrap().waiting.is_empty());
        let next = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            client.call_tool("t", json!({})),
        )
        .await
        .expect("the next call ended");
        assert_eq!(next.unwrap(), text_result("ok"));
        assert!(client.pending.lock().unwrap().waiting.is_empty());
    }

    /// When the runtime that started the client shuts down, a later call from another
    /// runtime fails instead of waiting for a reply nobody will route.
    #[test]
    fn call_after_the_reader_runtime_shut_down_ends() {
        let body = format!(
            "read l; {}; while read l; do {}; done",
            list_reply("2", "t"),
            call_reply("3", "x"),
        );
        let first = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let client = first.block_on(start_fake(&body, &[])).unwrap();
        drop(first);
        let second = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let called = second.block_on(async {
            tokio::time::timeout(
                std::time::Duration::from_secs(5),
                client.call_tool("t", json!({})),
            )
            .await
        });
        assert_closed(called.expect("the call ended"));
    }

    #[tokio::test]
    async fn very_large_reply_arrives() {
        let body = format!(
            "read l; {}; read l; printf '{{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{{\"content\":[{{\"type\":\"text\",\"text\":\"'; head -c 8388608 /dev/zero | tr '\\0' a; printf '\"}}]}}}}\\n'; read l",
            list_reply("2", "t"),
        );
        let client = start_fake(&body, &[]).await.unwrap();
        let reply = client.call_tool("t", json!({})).await.unwrap();
        assert_eq!(reply, text_result(&"a".repeat(8 << 20)));
    }

    /// A line from the server longer than [`LINE_BYTES`] ends the connection as soon as
    /// that many bytes have come, without waiting for the line's end: the call waiting
    /// then fails with an error that says so, and a later call fails as closed.
    #[tokio::test]
    async fn line_longer_than_the_limit_ends_the_connection() {
        // The server sends more than the limit with no newline and then waits.
        let body = format!(
            "read l; {}; read l; printf '{{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":\"'; head -c {LINE_BYTES} /dev/zero | tr '\\0' a; read l",
            list_reply("2", "t"),
        );
        let client = start_fake(&body, &[]).await.unwrap();
        let err = tokio::time::timeout(
            std::time::Duration::from_secs(20),
            client.call_tool("t", json!({})),
        )
        .await
        .expect("the call ended")
        .expect_err("the call failed");
        assert_eq!(
            (err.kind(), err.to_string()),
            (
                io::ErrorKind::InvalidData,
                "a line from the MCP server is longer than 64 MiB".to_string()
            )
        );
        assert_closed(client.call_tool("t", json!({})).await);
    }

    /// Replies in reverse order of the requests, mixed with a server request and a
    /// notification, each reach their own caller.
    #[tokio::test]
    async fn out_of_order_replies_with_interleaved_server_messages() {
        let body = format!(
            "read l; {}; read l; read l; read l; echo '{{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\",\"params\":{{}}}}'; {}; echo '{{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"roots/list\"}}'; {}; {}; read l",
            list_reply("2", "t"),
            call_reply("5", "c"),
            call_reply("4", "b"),
            call_reply("3", "a"),
        );
        let client = start_fake(&body, &[]).await.unwrap();
        let (a, b, c) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(
                client.call_tool("t", json!({})),
                async {
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    client.call_tool("t", json!({})).await
                },
                async {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    client.call_tool("t", json!({})).await
                },
            )
        })
        .await
        .expect("all calls ended");
        assert_eq!(a.unwrap(), text_result("a"));
        assert_eq!(b.unwrap(), text_result("b"));
        assert_eq!(c.unwrap(), text_result("c"));
        assert!(client.pending.lock().unwrap().waiting.is_empty());
    }

    /// When the server exits with calls pending, each of them fails, and so does a later
    /// call.
    #[tokio::test]
    async fn server_exit_wakes_every_pending_call() {
        let body = format!("read l; {}; read l; read l; exit 0", list_reply("2", "t"));
        let client = start_fake(&body, &[]).await.unwrap();
        let both = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(
                client.call_tool("t", json!({})),
                client.call_tool("t", json!({}))
            )
        })
        .await
        .expect("both calls ended");
        assert_closed(both.0);
        assert_closed(both.1);
        let later = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            client.call_tool("t", json!({})),
        )
        .await
        .expect("the later call ended");
        assert_closed(later);
    }

    /// A line that is not UTF-8 fails the waiting call, as a line that is not JSON does,
    /// and the next call still gets its reply.
    #[tokio::test]
    async fn line_that_is_not_utf8_does_not_end_the_connection() {
        let body = format!(
            "read l; {}; read l; printf '\\377\\376\\n'; read l; {}; read l",
            list_reply("2", "t"),
            call_reply("4", "second"),
        );
        let client = start_fake(&body, &[]).await.unwrap();
        let first = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            client.call_tool("t", json!({})),
        )
        .await
        .expect("the first call ended");
        let err = first.expect_err("the first call failed");
        assert_eq!(
            (err.kind(), err.to_string()),
            (
                io::ErrorKind::InvalidData,
                "expected value at line 1 column 1".to_string()
            )
        );
        let second = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            client.call_tool("t", json!({})),
        )
        .await
        .expect("the second call ended");
        assert_eq!(second.unwrap(), text_result("second"));
    }

    /// Start a server that sends `request` once the call arrives, saves the line it gets
    /// back, and only then answers the call. Return the call's result and that line.
    async fn call_after_server_request(tag: &str, request: &str) -> (Value, Value) {
        let saved = std::env::temp_dir().join(format!(
            "lsh_mcp_server_request_{tag}_{}",
            std::process::id()
        ));
        let body = format!(
            "read l; {}; read l; echo '{request}'; read answer; printf '%s\\n' \"$answer\" > '{}'; {}; read l",
            list_reply("2", "t"),
            saved.display(),
            call_reply("3", "answered"),
        );
        let client = start_fake(&body, &[]).await.unwrap();
        let called = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            client.call_tool("t", json!({})),
        )
        .await
        .expect("the call ended")
        .unwrap();
        let answer = std::fs::read_to_string(&saved).unwrap();
        std::fs::remove_file(&saved).unwrap();
        (called, serde_json::from_str(&answer).unwrap())
    }

    /// A server may send `ping` before it answers and wait for the answer.
    #[tokio::test]
    async fn server_ping_before_the_reply_is_answered() {
        let (called, answer) =
            call_after_server_request("ping", r#"{"jsonrpc":"2.0","id":"s1","method":"ping"}"#)
                .await;
        assert_eq!(called, text_result("answered"));
        assert_eq!(answer, json!({"jsonrpc": "2.0", "id": "s1", "result": {}}));
    }

    /// A request from the server other than `ping` gets a "method not found" error, so a
    /// server that waits for its answer still answers the call.
    #[tokio::test]
    async fn other_server_request_gets_method_not_found() {
        let (called, answer) = call_after_server_request(
            "roots",
            r#"{"jsonrpc":"2.0","id":"s2","method":"roots/list"}"#,
        )
        .await;
        assert_eq!(called, text_result("answered"));
        assert_eq!(
            answer,
            json!({
                "jsonrpc": "2.0",
                "id": "s2",
                "error": {"code": -32601, "message": "Method not found"},
            })
        );
    }

    /// A server message with a method and a null or missing `id` is a notification: the
    /// next line the server reads is the next request, not an answer.
    #[tokio::test]
    async fn server_notification_gets_no_answer() {
        let saved = std::env::temp_dir().join(format!(
            "lsh_mcp_server_notification_{}",
            std::process::id()
        ));
        let body = format!(
            "read l; {}; read l; echo '{}'; echo '{}'; {}; read next; \
             printf '%s\\n' \"$next\" > '{}'; {}; read l",
            list_reply("2", "t"),
            r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/message"}"#,
            call_reply("3", "first"),
            saved.display(),
            call_reply("4", "second"),
        );
        let client = start_fake(&body, &[]).await.unwrap();
        for text in ["first", "second"] {
            let called = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                client.call_tool("t", json!({})),
            )
            .await
            .expect("the call ended")
            .unwrap();
            assert_eq!(called, text_result(text));
        }
        let next = std::fs::read_to_string(&saved).unwrap();
        std::fs::remove_file(&saved).unwrap();
        let next: Value = serde_json::from_str(&next).unwrap();
        assert_eq!(
            (&next["method"], &next["id"]),
            (&json!("tools/call"), &json!(4)),
            "the server read: {next}"
        );
    }

    /// A server request whose `id` is an object, an array or a boolean gets no answer, and
    /// one whose `id` is a number does: the first line the server reads after sending them
    /// is the answer to the number.
    #[tokio::test]
    async fn server_request_gets_an_answer_only_for_a_string_or_number_id() {
        let saved = log_path("request_id_types");
        let body = format!(
            "read l; {}; read l; echo '{}'; echo '{}'; echo '{}'; echo '{}'; read answer; \
             printf '%s\\n' \"$answer\" > '{}'; {}; read l",
            list_reply("2", "t"),
            r#"{"jsonrpc":"2.0","id":{"n":1},"method":"ping"}"#,
            r#"{"jsonrpc":"2.0","id":[1],"method":"ping"}"#,
            r#"{"jsonrpc":"2.0","id":true,"method":"roots/list"}"#,
            r#"{"jsonrpc":"2.0","id":7,"method":"ping"}"#,
            saved.display(),
            call_reply("3", "answered"),
        );
        let client = start_fake(&body, &[]).await.unwrap();
        let called = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            client.call_tool("t", json!({})),
        )
        .await
        .expect("the call ended")
        .unwrap();
        assert_eq!(called, text_result("answered"));
        let answer = std::fs::read_to_string(&saved).unwrap();
        std::fs::remove_file(&saved).unwrap();
        let answer: Value = serde_json::from_str(&answer).unwrap();
        assert_eq!(answer, json!({"jsonrpc": "2.0", "id": 7, "result": {}}));
    }

    /// A server request whose `id` is a string longer than [`ANSWERED_ID_BYTES`] gets no
    /// answer, and one whose `id` has exactly that length does: the first line the server
    /// reads after sending both is the answer to the second.
    #[tokio::test]
    async fn server_request_with_an_id_longer_than_the_limit_gets_no_answer() {
        let saved = log_path("request_id_length");
        let longer = "a".repeat(ANSWERED_ID_BYTES + 1);
        let longest = "b".repeat(ANSWERED_ID_BYTES);
        let body = format!(
            "read l; {}; read l; echo '{}'; echo '{}'; read answer; \
             printf '%s\\n' \"$answer\" > '{}'; {}; read l",
            list_reply("2", "t"),
            json!({"jsonrpc": "2.0", "id": longer, "method": "ping"}),
            json!({"jsonrpc": "2.0", "id": longest, "method": "ping"}),
            saved.display(),
            call_reply("3", "answered"),
        );
        let client = start_fake(&body, &[]).await.unwrap();
        let called = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            client.call_tool("t", json!({})),
        )
        .await
        .expect("the call ended")
        .unwrap();
        assert_eq!(called, text_result("answered"));
        let answer = std::fs::read_to_string(&saved).unwrap();
        std::fs::remove_file(&saved).unwrap();
        let answer: Value = serde_json::from_str(&answer).unwrap();
        assert_eq!(
            answer,
            json!({"jsonrpc": "2.0", "id": longest, "result": {}})
        );
    }

    /// Once the server's output has ended the client is marked closed, and a call made
    /// then fails.
    #[tokio::test]
    async fn output_ending_marks_the_client_closed() {
        let body = format!(
            "read l; {}; exec 1>&-; cat > /dev/null",
            list_reply("2", "t")
        );
        let client = start_fake(&body, &[]).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !client.pending.lock().unwrap().closed {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the client was marked closed");
        assert_closed(client.call_tool("t", json!({})).await);
    }

    /// A call made after the client is marked closed fails without being sent, even while
    /// the writer task still runs: the mark is set here as the reader sets it, on a server
    /// that logs each line it reads and would answer. With the mark taken off again the
    /// next call is answered, and its request is the only line the server has read.
    #[tokio::test]
    async fn call_on_a_client_marked_closed_is_not_sent() {
        let log = log_path("marked_closed");
        let body = format!(
            "read l; {}; while read -r l; do printf '%s\\n' \"$l\" >> '{}'; {}; done",
            list_reply("2", "t"),
            log.display(),
            call_reply("4", "next"),
        );
        let client = start_fake(&body, &[]).await.unwrap();
        client.pending.lock().unwrap().closed = true;
        let called = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            client.call_tool("t", json!({"n": 1})),
        )
        .await
        .expect("the call ended");
        assert_closed(called);
        client.pending.lock().unwrap().closed = false;
        let next = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            client.call_tool("t", json!({"n": 2})),
        )
        .await
        .expect("the next call ended");
        assert_eq!(next.unwrap(), text_result("next"));
        // The server logs a line before it answers it, so the log is complete here.
        let read = std::fs::read_to_string(&log).unwrap();
        std::fs::remove_file(&log).unwrap();
        let read: Vec<Value> = read
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(
            read,
            [json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {"name": "t", "arguments": {"n": 2}},
            })]
        );
    }

    /// Read `path` until it holds `done` or five seconds pass.
    async fn read_until(path: &std::path::Path, done: &str) -> String {
        for _ in 0..50 {
            let text = std::fs::read_to_string(path).unwrap_or_default();
            if text.contains(done) {
                return text;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        std::fs::read_to_string(path).unwrap_or_default()
    }

    /// Size of each request in the full-queue tests: five fit in [`QUEUED_BYTES`].
    const BIG: usize = 200_000;

    /// Start 20 calls of [`BIG`] bytes to `client`: the first is written while the server
    /// does not read, four more fill the queue, and the rest wait for room.
    fn fill_the_queue(client: &Arc<McpClient>) -> tokio::task::JoinSet<io::Result<Value>> {
        let mut calls = tokio::task::JoinSet::new();
        for _ in 0..20 {
            let client = client.clone();
            calls.spawn(async move {
                client
                    .call_tool("t", json!({"text": "a".repeat(BIG)}))
                    .await
            });
        }
        calls
    }

    /// Bytes of the request queue in use.
    fn queued_bytes(client: &McpClient) -> usize {
        QUEUED_BYTES - client.room.available_permits()
    }

    /// Wait for every call in `calls` for up to `secs` seconds and return their errors.
    async fn errors(
        mut calls: tokio::task::JoinSet<io::Result<Value>>,
        secs: u64,
    ) -> Vec<(io::ErrorKind, String)> {
        tokio::time::timeout(std::time::Duration::from_secs(secs), async {
            let mut errors = Vec::new();
            while let Some(call) = calls.join_next().await {
                let err = call.unwrap().expect_err("the call failed");
                errors.push((err.kind(), err.to_string()));
            }
            errors
        })
        .await
        .expect("every call ended")
    }

    /// The server's log once it holds `done`, read again half a second later so that a
    /// line written after it would show.
    async fn settled_log(path: &std::path::Path, done: &str) -> String {
        read_until(path, done).await;
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let log = std::fs::read_to_string(path).unwrap_or_default();
        let _ = std::fs::remove_file(path);
        log
    }

    fn log_path(tag: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("lsh_mcp_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        path
    }

    /// A shell loop that logs the first 8 bytes of each line the server reads.
    fn log_lines(path: &std::path::Path) -> String {
        format!(
            "while read -r l; do printf '%s\\n' \"$l\" | cut -c1-8 >> '{}'; done",
            path.display()
        )
    }

    /// Queued request lines hold at most [`QUEUED_BYTES`], counting the one being written;
    /// later calls wait for room, and dropping them queues nothing.
    #[tokio::test]
    async fn queue_for_a_server_that_stops_reading_is_bounded_in_bytes() {
        let body = format!("read l; {}; exec sleep 30", list_reply("2", "t"));
        let client = Arc::new(start_fake(&body, &[]).await.unwrap());
        let line = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {"name": "t", "arguments": {"text": "a".repeat(BIG)}},
        }))
        .unwrap()
        .len()
            + 1;
        let mut calls = fill_the_queue(&client);
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        assert_eq!(
            (
                queued_bytes(&client),
                client.pending.lock().unwrap().waiting.len()
            ),
            (QUEUED_BYTES, 20)
        );
        // Five lines hold room; the next caller holds the rest while it waits for more.
        calls.abort_all();
        while calls.join_next().await.is_some() {}
        // The five lines stay queued, the waiting callers' room is given back, and no
        // dropped caller waits for a reply.
        assert_eq!(
            (
                queued_bytes(&client),
                client.pending.lock().unwrap().waiting.len()
            ),
            (5 * line, 0)
        );
    }

    /// When the server's output ends while the queue is full, every call ends, including
    /// those waiting for room, the line being written is cut off and no queued request is
    /// written.
    #[tokio::test]
    async fn output_ending_while_the_queue_is_full_ends_every_call_and_writes_nothing_more() {
        let log = log_path("full_closed");
        let body = format!(
            "read l; {}; sleep 1; exec 1>&-; sleep 1; {}; echo end >> '{}'",
            list_reply("2", "t"),
            log_lines(&log),
            log.display(),
        );
        let client = Arc::new(start_fake(&body, &[]).await.unwrap());
        let errors = errors(fill_the_queue(&client), 10).await;
        assert_eq!(
            errors,
            vec![
                (
                    io::ErrorKind::UnexpectedEof,
                    "MCP server closed".to_string()
                );
                20
            ]
        );
        assert_eq!(settled_log(&log, "end").await, "end\n");
    }

    /// The answer to a server's ping goes before every queued request, so a full queue
    /// cannot hold it up.
    #[tokio::test]
    async fn ping_while_the_queue_is_full_is_answered_first() {
        let log = log_path("full_ping");
        let body = format!(
            r#"read l; {}; sleep 1; echo '{{"jsonrpc":"2.0","id":"s1","method":"ping"}}'; while read -r l; do case "$l" in *'"s1"'*) echo pong >> '{log}';; *) printf '%s\n' "$l" | cut -c1-8 >> '{log}';; esac; done"#,
            list_reply("2", "t"),
            log = log.display(),
        );
        let client = Arc::new(start_fake(&body, &[]).await.unwrap());
        let mut calls = fill_the_queue(&client);
        let logged = settled_log(&log, "pong").await;
        calls.abort_all();
        // Only the line being written when the ping came goes before the answer.
        assert_eq!(
            logged.lines().take(2).collect::<Vec<_>>(),
            ["{\"id\":3,", "pong"]
        );
    }

    /// A line that is not JSON fails every waiting call while the queue is full, including
    /// those waiting for room, and the queued requests of those calls are not written.
    #[tokio::test]
    async fn bad_line_while_the_queue_is_full_fails_every_call_and_skips_their_requests() {
        let log = log_path("full_bad_line");
        let body = format!(
            "read l; {}; sleep 1; echo 'not json'; sleep 4; {}",
            list_reply("2", "t"),
            log_lines(&log),
        );
        let client = Arc::new(start_fake(&body, &[]).await.unwrap());
        // The server reads nothing for four seconds after the bad line, so calls waiting
        // for room must end without it.
        let errors = errors(fill_the_queue(&client), 3).await;
        assert_eq!(
            errors,
            vec![
                (
                    io::ErrorKind::InvalidData,
                    "expected ident at line 1 column 2".to_string()
                );
                20
            ]
        );
        // The line being written when the bad line came is finished; the four queued
        // requests are skipped.
        assert_eq!(settled_log(&log, "{\"id\":3,").await, "{\"id\":3,\n");
        assert_eq!(queued_bytes(&client), 0);
    }

    /// Dropping a client stops its server even when the runtime that started it does not
    /// run again.
    #[test]
    fn dropping_a_client_stops_the_server_without_the_runtime() {
        let pid_file = log_path("pid");
        let body = format!(
            "read l; echo $$ > '{}'; {}; while read l; do :; done",
            pid_file.display(),
            list_reply("2", "t"),
        );
        let rt = current_thread_runtime();
        let client = rt.block_on(start_fake(&body, &[])).unwrap();
        let pid = written_pid(&pid_file);
        assert!(alive(&pid), "the server is running");
        drop(client);
        let gone = gone_after(&pid);
        drop(rt);
        assert!(gone.is_some(), "the server still runs");
    }

    /// Whether process `pid` runs: it exists and is not a zombie.
    fn alive(pid: &str) -> bool {
        let out = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", pid.trim()])
            .output()
            .unwrap();
        let state = String::from_utf8_lossy(&out.stdout).trim().to_string();
        !state.is_empty() && !state.starts_with('Z')
    }

    /// A server that sends 5000 pings (about 200 KB) before it reads anything still gets
    /// the call: answers that find the answer queue full are dropped, so reading goes on.
    #[tokio::test]
    async fn server_request_flood_before_reading_does_not_hang_the_call() {
        let body = format!(
            r#"read l; {}; i=0; while [ $i -lt 5000 ]; do echo "{{\"jsonrpc\":\"2.0\",\"id\":\"p$i\",\"method\":\"ping\"}}"; i=$((i+1)); done; while read -r l; do case "$l" in *tools/call*) {};; esac; done"#,
            list_reply("2", "t"),
            call_reply("3", "answered"),
        );
        let client = start_fake(&body, &[]).await.unwrap();
        let called = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            client.call_tool("t", json!({})),
        )
        .await
        .expect("the call ended");
        assert_eq!(called.unwrap(), text_result("answered"));
    }

    /// A server started by a launcher, here a `sh` that runs it as a child, stops when
    /// the client is dropped, even when the runtime that started the client does not run
    /// again.
    #[test]
    fn dropping_a_client_stops_a_grandchild_server_without_the_runtime() {
        let pid_file = log_path("gc");
        let body = format!(
            "read l; {}; sh -c 'echo $$ > {}; while read l; do :; done'; echo after",
            list_reply("2", "t"),
            pid_file.display(),
        );
        let rt = current_thread_runtime();
        let client = rt.block_on(start_fake(&body, &[])).unwrap();
        let pid = written_pid(&pid_file);
        assert!(alive(&pid), "the grandchild server runs");
        drop(client);
        let gone = gone_after(&pid);
        drop(rt);
        assert!(
            gone.is_some(),
            "the grandchild server still runs after the client was dropped"
        );
    }

    fn current_thread_runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    /// The process id a server wrote to `path`, waiting up to five seconds for it.
    fn written_pid(path: &std::path::Path) -> String {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let pid = std::fs::read_to_string(path).unwrap_or_default();
            if pid.ends_with('\n') {
                let _ = std::fs::remove_file(path);
                return pid.trim().to_string();
            }
            assert!(Instant::now() < deadline, "no process id in {path:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// How long it takes until process `pid` no longer runs, or `None` when it still runs
    /// after ten seconds. It is then killed here, so a failing test leaves nothing behind.
    fn gone_after(pid: &str) -> Option<Duration> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            if !alive(pid) {
                return Some(start.elapsed());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = std::process::Command::new("kill")
            .args(["-KILL", pid])
            .status();
        None
    }

    /// The text of `path` once it holds `done`, waiting up to five seconds for it.
    fn log_holding(path: &std::path::Path, done: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let text = std::fs::read_to_string(path).unwrap_or_default();
            if text.contains(done) || Instant::now() >= deadline {
                let _ = std::fs::remove_file(path);
                return text;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// A server that shuts down when its input ends gets to do so when the client is
    /// dropped: it is not stopped by a signal first. The runtime does not run again, so
    /// only the drop itself can have ended the server's input.
    #[test]
    fn dropping_a_client_lets_the_server_shut_down_when_its_input_ends() {
        let log = log_path("clean_shutdown");
        let body = format!(
            "read l; {}; while read l; do :; done; echo 'shut down after end of input' >> '{}'",
            list_reply("2", "t"),
            log.display(),
        );
        let rt = current_thread_runtime();
        let client = rt.block_on(start_fake(&body, &[])).unwrap();
        drop(client);
        let logged = log_holding(&log, "shut down");
        drop(rt);
        assert_eq!(logged, "shut down after end of input\n");
    }

    /// A server that goes on after its input ends is asked to stop with `SIGTERM`, one
    /// grace period after the drop and not before.
    #[test]
    fn server_that_ignores_end_of_input_gets_sigterm_after_the_grace_period() {
        let log = log_path("asked_to_stop");
        let pid_file = log_path("asked_to_stop_pid");
        let body = format!(
            "trap 'echo asked to stop >> {log}; exit 0' TERM; read l; echo $$ > '{}'; {}; \
             while read l; do :; done; echo input ended >> {log}; while :; do sleep 0.05; done",
            pid_file.display(),
            list_reply("2", "t"),
            log = log.display(),
        );
        let rt = current_thread_runtime();
        let client = rt.block_on(start_fake(&body, &[])).unwrap();
        let pid = written_pid(&pid_file);
        drop(client);
        let gone = gone_after(&pid);
        let logged = log_holding(&log, "asked to stop");
        drop(rt);
        assert_eq!(logged, "input ended\nasked to stop\n");
        let gone = gone.expect("the server stopped");
        assert!(gone >= STOP_GRACE, "stopped after {gone:?}");
    }

    /// A server that ignores both the end of its input and `SIGTERM` is killed, two grace
    /// periods after the drop and not before.
    #[test]
    fn server_that_ignores_end_of_input_and_sigterm_is_killed_after_two_grace_periods() {
        let pid_file = log_path("ignores_pid");
        let body = format!(
            "trap '' TERM; read l; echo $$ > '{}'; {}; while :; do sleep 0.05; done",
            pid_file.display(),
            list_reply("2", "t"),
        );
        let rt = current_thread_runtime();
        let client = rt.block_on(start_fake(&body, &[])).unwrap();
        let pid = written_pid(&pid_file);
        drop(client);
        let gone = gone_after(&pid);
        drop(rt);
        let gone = gone.expect("the server stopped");
        assert!(gone >= 2 * STOP_GRACE, "stopped after {gone:?}");
    }

    /// The signals go to the server's whole process group: a server that a launcher runs
    /// as a child, and that ignores the end of its input and `SIGTERM`, is killed too. The
    /// launcher has a command left to run after the server, so that the shell does not
    /// replace itself with the server.
    #[test]
    fn grandchild_server_that_ignores_end_of_input_and_sigterm_is_killed() {
        let pid_file = log_path("gc_ignores_pid");
        let body = format!(
            "read l; {}; sh -c 'trap \"\" TERM; echo $$ > {}; while :; do sleep 0.05; done'; \
             exit 0",
            list_reply("2", "t"),
            pid_file.display(),
        );
        let rt = current_thread_runtime();
        let client = rt.block_on(start_fake(&body, &[])).unwrap();
        let pid = written_pid(&pid_file);
        assert!(alive(&pid), "the grandchild server runs");
        drop(client);
        let gone = gone_after(&pid);
        drop(rt);
        assert!(gone.is_some(), "the grandchild server still runs");
    }

    /// When the process the client started exits once its input ends, what it left
    /// running in its process group is killed.
    #[test]
    fn process_left_behind_by_a_server_that_exited_is_killed() {
        let pid_file = log_path("left_behind_pid");
        let body = format!(
            "read l; {}; sh -c 'trap \"\" TERM HUP; echo $$ > {}; while :; do sleep 0.05; done' & \
             while read l; do :; done",
            list_reply("2", "t"),
            pid_file.display(),
        );
        let rt = current_thread_runtime();
        let client = rt.block_on(start_fake(&body, &[])).unwrap();
        let pid = written_pid(&pid_file);
        assert!(alive(&pid), "the process left behind runs");
        drop(client);
        let gone = gone_after(&pid);
        drop(rt);
        let gone = gone.expect("the process left behind stopped");
        // Killed when the server exited, not after the grace periods.
        assert!(gone < STOP_GRACE, "stopped after {gone:?}");
    }

    /// When something else has already waited for the server process, its id may belong
    /// to another process by now, so nothing is sent to it or to its group: a process left
    /// in the group still runs afterwards.
    #[test]
    fn server_that_was_already_waited_for_gets_no_signal() {
        let pid_file = log_path("waited_pid");
        let rt = current_thread_runtime();
        let child = {
            let _in_runtime = rt.enter();
            tokio::process::Command::new("/bin/sh")
                .args([
                    "-c",
                    &format!("sleep 30 & echo $! > '{}'", pid_file.display()),
                ])
                .process_group(0)
                .spawn()
                .unwrap()
        };
        let left_behind = written_pid(&pid_file);
        let leader = libc::pid_t::try_from(child.id().unwrap()).unwrap();
        // Wait for the leader behind the back of `child`, as code elsewhere in a process
        // might.
        let mut status = 0;
        // SAFETY: waitpid on a child of this process, writing its status to a local.
        assert_eq!(unsafe { libc::waitpid(leader, &mut status, 0) }, leader);
        assert!(matches!(server_state(leader), ServerState::Unknown));
        stop_server(child);
        let still_runs = alive(&left_behind);
        // SAFETY: the group still holds the process left behind, so the id is its own.
        unsafe {
            libc::killpg(leader, libc::SIGKILL);
        }
        drop(rt);
        assert!(still_runs, "the process left in the group was stopped");
    }

    /// A child that runs, and one that has exited and is not waited for yet.
    #[test]
    fn server_state_tells_a_running_child_from_one_that_exited() {
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "read l; exit 0"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = libc::pid_t::try_from(child.id()).unwrap();
        assert!(matches!(server_state(pid), ServerState::Running));
        drop(child.stdin.take());
        assert!(matches!(server_state_after_grace(pid), ServerState::Exited));
        // Looking did not wait for it.
        assert!(child.wait().unwrap().success());
    }
}
