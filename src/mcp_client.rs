use std::collections::HashMap;
use std::io;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

/// A tool discovered from an MCP server.
#[derive(Clone, Debug)]
pub struct McpTool {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

/// How many request lines can wait for the writer task. A call made while the queue is
/// full waits for room before its request is queued.
const QUEUED_LINES: usize = 16;

/// A running MCP server connection.
///
/// Starting a client spawns two tasks on the current tokio runtime: one writes requests to
/// the server's stdin, and one reads its stdout and hands each reply to the call with the
/// same `id`. Calls to one server can therefore be in flight at the same time, and each may
/// be dropped at any point. A call dropped before its request is queued sends nothing. A
/// dropped call's request, once queued, is still written as one whole line, so the server
/// may still run it; its reply, if one comes, is discarded. Requests are written one after
/// another, and at most 16 wait in the queue: a server that reads its input slowly delays
/// every request queued after the one it is reading, and once the queue is full a new call
/// waits for room. When the connection ends, every call waiting fails, and requests still
/// in the queue are dropped without being written. A request whose line was being written
/// when the connection ended may still have reached the server. A line from the server that is not
/// UTF-8 or not JSON fails every call waiting at that moment, not only the one it was
/// meant for. The client answers a server request that has a non-null `id`: `ping` with an
/// empty result, and anything else with JSON-RPC error -32601 (method not found). A server
/// request with a null or missing `id` is a notification and gets no answer. Dropping the
/// client stops both tasks and kills the server process at once, without waiting for the
/// runtime to run again.
///
/// The tasks run only while the tokio runtime that started the client runs. Between calls
/// on a current-thread runtime, such as the shell's between commands, a `ping` from the
/// server is not read or answered until the runtime runs again.
pub struct McpClient {
    /// Whole lines for the task that writes the server's input.
    outgoing: mpsc::Sender<Vec<u8>>,
    /// Requests sent and not yet answered, filled by the task that reads the server's output.
    pending: Arc<std::sync::Mutex<Pending>>,
    _reader: AbortOnDrop,
    _writer: AbortOnDrop,
    _child: Child,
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

fn server_closed() -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, "MCP server closed")
}

/// Ends the connection when the task holding it stops, however it stops: every waiting
/// request fails with `error`, and so does every later one.
struct CloseOnExit {
    pending: Arc<std::sync::Mutex<Pending>>,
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
    }
}

/// Write each line from `lines` to the server's input, whole and in order. Callers only
/// queue lines, so a caller that stops waiting cannot leave half a line behind. Once the
/// connection has ended, the lines still queued are dropped without being written, since
/// their callers have already failed. When a write fails, every waiting and later request
/// fails with that error.
async fn write_lines(
    mut stdin: ChildStdin,
    mut lines: mpsc::Receiver<Vec<u8>>,
    pending: Arc<std::sync::Mutex<Pending>>,
) {
    let mut close = CloseOnExit {
        pending,
        error: None,
    };
    while let Some(line) = lines.recv().await {
        let closed = match close.pending.lock() {
            Ok(pending) => pending.closed,
            Err(_) => true,
        };
        if closed {
            return;
        }
        let written = match stdin.write_all(&line).await {
            Ok(()) => stdin.flush().await,
            Err(e) => Err(e),
        };
        if let Err(e) = written {
            close.error = Some(e);
            return;
        }
    }
}

/// Read the server's output and hand each reply to the request with its `id`.
///
/// The server's `ping` requests with a non-null `id` get an empty result and its other
/// requests with a non-null `id` a "method not found" error, both through `outgoing`. Notifications from the server, and replies to
/// ids no caller waits for, are skipped. An error reply with a null `id`, which a server sends when it could not
/// read a request, cannot name its request, so it ends every request then waiting.
/// A line that is not UTF-8 or not JSON also ends every waiting request, with an
/// `InvalidData` error, and reading goes on with the next line. When the output ends,
/// or reading it fails, every waiting and later request fails, with the read error if
/// there was one.
async fn read_replies(
    stdout: ChildStdout,
    pending: Arc<std::sync::Mutex<Pending>>,
    outgoing: mpsc::Sender<Vec<u8>>,
) {
    let mut close = CloseOnExit {
        pending,
        error: None,
    };
    let mut stdout = BufReader::new(stdout);
    let mut line = Vec::new();
    loop {
        line.clear();
        match stdout.read_until(b'\n', &mut line).await {
            Ok(0) => break,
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
        let Ok(mut pending) = close.pending.lock() else {
            break;
        };
        let msg: Value = match serde_json::from_slice(trimmed) {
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
                None | Some(Value::Null) => {}
                Some(id) => {
                    // Waits while the queue is full, so a server that sends requests
                    // faster than it reads the answers is not read from meanwhile.
                    if outgoing
                        .send(answer_server_request(id, method))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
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
        let (outgoing, lines) = mpsc::channel(QUEUED_LINES);
        let reader = tokio::spawn(read_replies(stdout, pending.clone(), outgoing.clone()));
        let writer = tokio::spawn(write_lines(stdin, lines, pending.clone()));
        let mut client = Self {
            outgoing,
            pending,
            _reader: AbortOnDrop(reader),
            _writer: AbortOnDrop(writer),
            _child: child,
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

    /// Queue `msg` as one whole line for the writer task, waiting while the queue is full.
    /// A caller dropped while it waits queues nothing, and one dropped later leaves the
    /// whole line queued, so no partial line is left behind.
    async fn send(&self, msg: &Value) -> io::Result<()> {
        let mut line =
            serde_json::to_vec(msg).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        line.push(b'\n');
        self.outgoing.send(line).await.map_err(|_| server_closed())
    }

    /// Send a request and wait for its reply. It awaits room in the queue and then the
    /// reply, and no lock is held across either, so other requests to the same server go out and get
    /// their replies meanwhile, and dropping the call at any point forgets its id.
    async fn request(&self, method: &str, params: Value) -> io::Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (reply, replied) = oneshot::channel();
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
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .await?;

        let resp = replied.await.map_err(|_| server_closed())??;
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
        self.send(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        }))
        .await
    }

    /// Call a tool by name with the given arguments object.
    ///
    /// The call fails with the server's message when the server answers with an error,
    /// including an error with a null `id`, which fails every call then waiting. It fails
    /// with [`io::ErrorKind::InvalidData`] when a line that is not UTF-8 or not JSON
    /// arrives while it waits; later calls go on. Once the server's output has ended, or
    /// reading from or writing to the server has failed, this and every later call fails.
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
pub async fn start_clients(entries: &[McpConfigEntry]) -> io::Result<Vec<NamedMcpClient>> {
    let servers: Vec<_> = entries
        .iter()
        .map(|entry| McpServer {
            entry: entry.clone(),
            env: Vec::new(),
        })
        .collect();
    start_servers(&servers).await
}

/// One `[[mcp]]` server, with the variable names its `env` list gives.
#[derive(Clone)]
pub(crate) struct McpServer {
    pub(crate) entry: McpConfigEntry,
    pub(crate) env: Vec<String>,
}

/// Start each server with the variables its `env` list names.
pub(crate) async fn start_servers(servers: &[McpServer]) -> io::Result<Vec<NamedMcpClient>> {
    let mut clients = Vec::new();
    for McpServer { entry, env } in servers {
        let client = McpClient::start_with_env(&entry.command, &entry.args, env).await?;
        // Convert name to valid Lua module name (replace - with _)
        let module_name = entry.name.replace('-', "_");
        clients.push(NamedMcpClient {
            module_name,
            client,
        });
    }
    Ok(clients)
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

/// An `[[mcp]]` table as written in TOML.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct McpConfigToml {
    name: String,
    command: String,
    #[serde(default)]
    args: Vec<String>,
    /// Read again by [`mcp_env_lists`].
    #[serde(default)]
    env: Vec<String>,
}

thread_local! {
    /// Set while [`with_mcp_env_read_separately`] runs.
    static ENV_READ_SEPARATELY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Run `parse` with `[[mcp]]` `env` lists accepted, for a caller that reads them itself
/// with [`mcp_env_lists`]. Anywhere else a non-empty `env` fails to deserialize.
pub(crate) fn with_mcp_env_read_separately<T>(parse: impl FnOnce() -> T) -> T {
    struct Reset(bool);
    impl Drop for Reset {
        fn drop(&mut self) {
            ENV_READ_SEPARATELY.with(|flag| flag.set(self.0));
        }
    }
    let _reset = Reset(ENV_READ_SEPARATELY.with(|flag| flag.replace(true)));
    parse()
}

impl TryFrom<McpConfigToml> for McpConfigEntry {
    type Error = String;

    fn try_from(toml: McpConfigToml) -> Result<Self, String> {
        if !toml.env.is_empty() && !ENV_READ_SEPARATELY.with(|flag| flag.get()) {
            return Err(format!(
                "[[mcp]] {}: McpConfigEntry cannot carry env; \
                 load the file with ShellBuilder::config_file",
                toml.name
            ));
        }
        Ok(Self {
            name: toml.name,
            command: toml.command,
            args: toml.args,
        })
    }
}

/// The `env` list of each `[[mcp]]` table in `toml_str`, in order. Names of variables in
/// this process's environment to pass to that server, on top of [`BASE_ENV`].
pub(crate) fn mcp_env_lists(toml_str: &str) -> io::Result<Vec<Vec<String>>> {
    #[derive(serde::Deserialize)]
    struct File {
        #[serde(default)]
        mcp: Vec<Table>,
    }
    #[derive(serde::Deserialize)]
    struct Table {
        #[serde(default)]
        env: Vec<String>,
    }
    let file: File = toml::from_str(toml_str)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
    Ok(file.mcp.into_iter().map(|table| table.env).collect())
}

/// Refuse an `env` name that is empty or contains `=` or NUL, which no variable has.
pub(crate) fn check_env_names(env: &[String]) -> io::Result<()> {
    match env
        .iter()
        .find(|name| name.is_empty() || name.contains(['=', '\0']))
    {
        Some(name) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid variable name in env: {name:?}"),
        )),
        None => Ok(()),
    }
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
        for (name, shown) in [
            ("NAME=value", r#""NAME=value""#),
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

    #[tokio::test]
    async fn server_does_not_get_the_callers_environment() {
        // Cargo sets this variable for the test process.
        assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some());
        let body = format!(
            "read l; {}; read l",
            list_reply(
                "2",
                "${CARGO_MANIFEST_DIR:+inherited}${CARGO_MANIFEST_DIR:-clean}"
            )
        );
        let script = format!("read l; echo '{INIT_REPLY}'; read l; {body}");
        let client = McpClient::start("/bin/sh", &["-c".to_string(), script])
            .await
            .unwrap();
        assert_eq!(tool_names(&client), ["clean"]);
    }

    #[tokio::test]
    async fn server_gets_the_variables_its_entry_names() {
        let body = format!(
            "read l; {}; read l",
            list_reply(
                "2",
                "${CARGO_MANIFEST_DIR:+named}${CARGO_PKG_NAME:+-unnamed}"
            )
        );
        let client = start_fake(&body, &["CARGO_MANIFEST_DIR".to_string()])
            .await
            .unwrap();
        assert_eq!(tool_names(&client), ["named"]);
    }

    #[tokio::test]
    async fn server_keeps_path() {
        let body = format!("read l; {}; read l", list_reply("2", "${PATH:+has-path}"));
        let client = start_fake(&body, &[]).await.unwrap();
        assert_eq!(tool_names(&client), ["has-path"]);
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

    /// A request still queued when the connection ends is never written: its caller has
    /// already been told the server closed.
    #[tokio::test]
    async fn request_queued_when_the_connection_ends_is_not_written() {
        let log = std::env::temp_dir().join(format!("lsh_mcp_queued_{}", std::process::id()));
        let _ = std::fs::remove_file(&log);
        // The server closes its output before it reads anything else, then logs the start
        // of each line it reads, and "end" once its input ends.
        let body = format!(
            "read l; {}; sleep 1; exec 1>&-; sleep 1; while read -r l; do printf '%s\\n' \"$l\" | cut -c1-8 >> '{log}'; done; echo end >> '{log}'",
            list_reply("2", "t"),
            log = log.display(),
        );
        let client = start_fake(&body, &[]).await.unwrap();
        // The 1 MiB request (id 3) fills the pipe, so the next one (id 4) waits in the queue.
        let (big, small) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            tokio::join!(
                client.call_tool("t", json!({"text": "a".repeat(1 << 20)})),
                client.call_tool("t", json!({})),
            )
        })
        .await
        .expect("both calls ended");
        assert_closed(big);
        assert_closed(small);
        let logged = read_until(&log, "end").await;
        drop(client);
        let _ = std::fs::remove_file(&log);
        assert_eq!(logged, "{\"id\":3,\nend\n");
    }

    /// At most [`QUEUED_LINES`] requests wait for a server that has stopped reading; later
    /// calls wait for room, and dropping them queues nothing.
    #[tokio::test]
    async fn queue_for_a_server_that_stops_reading_is_bounded() {
        let body = format!("read l; {}; exec sleep 30", list_reply("2", "t"));
        let client = Arc::new(start_fake(&body, &[]).await.unwrap());
        let mut calls = tokio::task::JoinSet::new();
        for _ in 0..QUEUED_LINES + 4 {
            let client = client.clone();
            calls.spawn(async move {
                client
                    .call_tool("t", json!({"text": "a".repeat(200_000)}))
                    .await
            });
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        // One line is being written, QUEUED_LINES wait in the queue, and the rest wait
        // for room.
        assert_eq!(
            (
                client.outgoing.max_capacity() - client.outgoing.capacity(),
                client.pending.lock().unwrap().waiting.len()
            ),
            (QUEUED_LINES, QUEUED_LINES + 4)
        );
        calls.abort_all();
        while calls.join_next().await.is_some() {}
        assert_eq!(
            (
                client.outgoing.max_capacity() - client.outgoing.capacity(),
                client.pending.lock().unwrap().waiting.len()
            ),
            (QUEUED_LINES, 0)
        );
    }

    /// Dropping a client stops its server even when the runtime that started it does not
    /// run again.
    #[test]
    fn dropping_a_client_stops_the_server_without_the_runtime() {
        let pid_file = std::env::temp_dir().join(format!("lsh_mcp_pid_{}", std::process::id()));
        let body = format!(
            "read l; echo $$ > '{}'; {}; while read l; do :; done",
            pid_file.display(),
            list_reply("2", "t"),
        );
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let client = rt.block_on(start_fake(&body, &[])).unwrap();
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        std::fs::remove_file(&pid_file).unwrap();
        let state = || {
            let out = std::process::Command::new("ps")
                .args(["-o", "stat=", "-p", pid.trim()])
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        assert!(!state().is_empty(), "the server is running");
        drop(client);
        let mut last = state();
        for _ in 0..50 {
            if last.is_empty() || last.starts_with('Z') {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
            last = state();
        }
        drop(rt);
        assert!(
            last.is_empty() || last.starts_with('Z'),
            "the server still runs, state {last:?}"
        );
    }
}
